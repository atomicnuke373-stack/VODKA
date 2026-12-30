//! Input arguments for one uninterrupted ray-tracing preparation pass.
//! This state belongs to the command list, never to a cached geometry.

use std::ops::Range;
use std::sync::{Once, OnceLock};
use windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Changed,
    Span,
    Word,
}

fn select(
    request: Option<&str>, rt: Option<&str>, no_mods: Option<&str>, mixed: bool, native: bool,
) -> Option<Mode> {
    if mixed || !native || rt != Some("hardware") || no_mods != Some("1") {
        return None;
    }
    match request {
        Some("changed") => Some(Mode::Changed),
        Some("span") => Some(Mode::Span),
        Some("word") => Some(Mode::Word),
        _ => None,
    }
}

fn configured() -> Option<Mode> {
    static MODE: OnceLock<Option<Mode>> = OnceLock::new();
    *MODE.get_or_init(|| {
        let request = crate::trial_env::var("LARP_RT_INPUT_WRITES").ok()?;
        let mixed = ["VODKA_TEST_JOINT", "VODKA_TEST_RT_DECODE_PACK", "VODKA_TEST_RT_DECODE_COUNTS"]
            .into_iter()
            .any(|key| std::env::var_os(key).is_some());
        select(
            Some(&request),
            std::env::var("LARP_RT").ok().as_deref(),
            std::env::var("LARP_NO_MODS").ok().as_deref(),
            mixed || crate::joint::active(),
            cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
        )
    })
}

// The triangle pass already has its own view tracking and partial writer.
pub(super) fn narrow_copies() -> bool {
    matches!(configured(), Some(Mode::Span | Mode::Word))
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Pass {
    Indices,
    Positions,
    Instances,
}

pub(super) struct Inputs<const N: usize> {
    mode: Mode,
    pass: Pass,
    last: Option<(u64, [u32; N])>,
}

pub(super) fn begin<const N: usize>(pass: Pass) -> Option<Inputs<N>> {
    Some(Inputs { mode: configured()?, pass, last: None })
}

/// Start a WARP pass independently of environment and global settings.
#[cfg(test)]
pub(super) fn test_span<const N: usize>(pass: Pass) -> Inputs<N> {
    Inputs { mode: Mode::Span, pass, last: None }
}

#[derive(Debug, PartialEq, Eq)]
struct Update {
    words: Range<usize>,
    source: bool,
    immediate: bool,
}

impl<const N: usize> Inputs<N> {
    #[inline]
    fn update(&mut self, source: u64, now: [u32; N]) -> Update {
        let Some((old, words)) = self.last.replace((source, now)) else {
            return Update { words: 0..N, source: true, immediate: false };
        };
        let changed = if now == words {
            0..0
        } else if self.mode == Mode::Changed || (now[0] != words[0] && now[N - 1] != words[N - 1]) {
            0..N
        } else {
            let first = (0..N).find(|&i| now[i] != words[i]).unwrap_or(0);
            let end = (first..N).rfind(|&i| now[i] != words[i]).unwrap_or(N - 1) + 1;
            first..end
        };
        Update {
            immediate: self.mode == Mode::Word && changed.len() == 1,
            words: changed,
            source: source == 0 || source != old,
        }
    }

    /// Only update from inside the actual dispatch path. An earlier decode
    /// reused by the cursor did not change either root parameter.
    ///
    /// # Safety
    ///
    /// A live open list must have this pass's root signature bound. Slot 0
    /// must have N words and slot 1 must be the live input SRV. No other
    /// operation may replace either slot during this interval.
    unsafe fn emit(
        &mut self, list: &ID3D12GraphicsCommandList, source: u64, words: [u32; N],
    ) -> Update {
        let patch = self.update(source, words);
        // SAFETY: the pass owns both slots. The patch stays within 0..N.
        unsafe {
            let offset = patch.words.start;
            if patch.immediate {
                list.SetComputeRoot32BitConstant(0, words[offset], offset as u32);
            } else if !patch.words.is_empty() {
                let values = &words[patch.words.clone()];
                list.SetComputeRoot32BitConstants(0, values.len() as u32, values.as_ptr().cast(), offset as u32);
            }
            if patch.source {
                list.SetComputeRootShaderResourceView(1, source);
            }
        }
        patch
    }
}

/// # Safety
///
/// Same requirements as Inputs::emit. False leaves the caller's normal
/// writer in charge. The output UAV and dispatch always remain with the caller.
#[inline]
pub(super) unsafe fn bind<const N: usize>(
    trial: &mut Option<Inputs<N>>, list: &ID3D12GraphicsCommandList, source: u64, words: [u32; N],
) -> bool {
    let Some(inputs) = trial else { return false };
    // SAFETY: the caller holds the list and has just selected this pass.
    let patch = unsafe { inputs.emit(list, source, words) };
    #[cfg(feature = "diagnostics")]
    {
        crate::trial_counts::RT_TRACKED.add(1);
        crate::trial_counts::RT_WORDS_AVOIDED.add(N.saturating_sub(patch.words.len()) as u64);
        crate::trial_counts::RT_SRV_AVOIDED.add(u64::from(!patch.source));
    }
    if !patch.source || patch.words.len() < N {
        static FIRST: [Once; 3] = [const { Once::new() }; 3];
        FIRST[inputs.pass as usize].call_once(|| {
            tracing::info!(pass = ?inputs.pass, mode = ?inputs.mode, "RT preparation: input writes reduced");
        });
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_native_hardware_rt_without_another_comparison() {
        for value in ["changed", "span", "word"] {
            let run = |rt, mods, mixed, native| select(Some(value), rt, mods, mixed, native);
            assert!(run(Some("hardware"), Some("1"), false, true).is_some());
            assert_eq!(run(Some("off"), Some("1"), false, true), None);
            assert_eq!(run(Some("hardware"), None, false, true), None);
            assert_eq!(run(Some("hardware"), Some("1"), true, true), None);
            assert_eq!(run(Some("hardware"), Some("1"), false, false), None);
        }
        for value in [None, Some("0"), Some("on"), Some("SPAN")] {
            assert_eq!(select(value, Some("hardware"), Some("1"), false, true), None);
        }
    }

    #[test]
    fn first_write_and_all_change_masks_reconstruct_the_full_arguments() {
        fn check<const N: usize>(pass: Pass) {
            for mode in [Mode::Changed, Mode::Span, Mode::Word] {
                for round in 0..3 {
                    let mut inputs = Inputs::<N> { mode, pass, last: None };
                    let mut seen = [0u32; N];
                    let mut src = 0;
                    for mask in 0..(1u32 << N) {
                        let now: [u32; N] = std::array::from_fn(|i| {
                            if mask & (1 << i) == 0 { seen[i] } else { !seen[i] }
                        });
                        let source = [0x1_0000_0020, 0x2_0000_0020, 0x2_0000_0020, 0, 0][(mask as usize + round) % 5];
                        let patch = inputs.update(source, now);
                        let expected = if mask == 0 || mode == Mode::Changed {
                            0..N
                        } else {
                            mask.trailing_zeros() as usize..(32 - mask.leading_zeros()) as usize
                        };
                        assert_eq!(patch.words, expected);
                        assert_eq!(patch.immediate, mode == Mode::Word && expected.len() == 1);
                        assert_eq!(patch.source, mask == 0 || source == 0 || src != source);
                        seen[expected.clone()].copy_from_slice(&now[expected]);
                        if patch.source {
                            src = source;
                        }
                        assert_eq!((seen, src), (now, source));
                        assert_eq!(inputs.update(source, now), Update {
                            words: 0..0, source: source == 0, immediate: false,
                        });
                    }
                }
            }
        }
        check::<4>(Pass::Instances);
        check::<4>(Pass::Positions);
        check::<5>(Pass::Indices);
    }

    #[test]
    fn decoder_hits_do_not_change_inputs_for_the_next_dispatch() {
        use super::super::{DecodeCursor, RecentDecodes, decoded_positions, position_key};
        use crate::joint_gpu::retained::Mode as Reuse;
        let size = decoded_positions(2);
        for mode in [Mode::Changed, Mode::Span, Mode::Word] {
            for reuse in [Reuse::Direct, Reuse::Spill, Reuse::Adaptive] {
                let mut previous = RecentDecodes::<4>::default();
                let mut cursor = DecodeCursor { base: 4096, at: 0, packed: false };
                previous.extra = reuse.cache(cursor.base, size * 6, false);
                let mut inputs = Inputs::<4> { mode, pass: Pass::Positions, last: None };
                let mut seen = None;
                let mut issued = 0;
                let mut outputs = Vec::new();
                for (src, n) in [(16, 1), (32, 2), (16, 1), (16, 2), (32, 2), (16, 1)] {
                    let now = position_key(n, 8, 0);
                    outputs.push(cursor.output(&mut previous, src, now, size, |_| {
                        let patch = inputs.update(src, now);
                        let (address, words) = seen.get_or_insert((0u64, [0u32; 4]));
                        if patch.source {
                            *address = src;
                        }
                        words[patch.words.clone()].copy_from_slice(&now[patch.words]);
                        assert_eq!((*address, *words), (src, now));
                        issued += 1;
                    }));
                }
                assert_eq!(issued, 3);
                assert_eq!((outputs[2], outputs[4], outputs[5]), (outputs[0], outputs[1], outputs[0]));
                assert_ne!(outputs[0], outputs[3]);
            }
        }
    }

    #[test]
    fn spill_hit_between_real_dispatches_does_not_advance_the_source_or_output() {
        use super::super::{DecodeCursor, RecentDecodes, decoded_positions, position_key};
        use crate::joint_gpu::Extra;
        let size = decoded_positions(2);
        let base = 4096;
        let mut cursor = DecodeCursor { base, at: 0, packed: true };
        let mut cache = RecentDecodes::<4>::default();
        let reserved = Extra::<4>::forecast(10 * size).unwrap();
        cache.extra = Some(reserved.for_recording(base, 7 * size).unwrap());
        let mut inputs = Inputs::<4> { mode: Mode::Word, pass: Pass::Positions, last: None };
        let mut patches = Vec::new();
        for (i, count) in [(0u64, 1), (1, 1), (2, 1), (3, 1), (4, 1), (5, 1), (0, 1), (0, 2), (0, 1), (0, 2)] {
            let source = 0x1000 | (i << 32);
            let key = position_key(count, 8, 0);
            let at = cursor.output(&mut cache, source, key, size, |_| {
                patches.push(inputs.update(source, key));
            });
            let slot = if count == 2 { 6 } else { i };
            assert_eq!(at, base + slot * size);
        }
        assert_eq!(cursor.at, size * 7);
        assert_eq!(patches.len(), 7);
        // The spill hit returned source 0, but the hardware still has 5.
        assert_eq!(patches[6], Update { source: true, words: 0..1, immediate: true });
    }

    #[test]
    #[ignore = "requires D3D12 WARP, run alone"]
    fn warp_replays_compact_positions_with_partial_inputs() {
        use super::super::{
            DecodeCursor, POSITIONS, POSITIONS_ROOT, RecentDecodes,
            cpu_overhaul_tests::warp_heap_buffer, decoded_positions, pass, position_key,
        };
        use crate::host::transition;
        use crate::joint_gpu::retained::{self, Mode as Reuse};
        use windows::Win32::Graphics::Direct3D12::*;

        const DATA: u64 = 10 * 1024;
        const STEP: u64 = 1024;
        const REQUESTS: [(u64, u32); 11] = [
            (0, 1), (1, 1), (2, 1), (3, 1), (4, 1), (5, 1),
            (0, 1), (0, 2), (0, 1), (0, 2), (0, 3),
        ];
        let device = crate::device_test::warp().expect("D3D12 WARP device");
        let shader = pass(&device, "position patch test", POSITIONS, &POSITIONS_ROOT).expect("positions PSO");
        let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
        let buffer = |bytes, heap| warp_heap_buffer(&device, bytes, heap).expect("test storage");
        let size = decoded_positions(3);
        assert_eq!(size, 256);
        let raw = size * REQUESTS.len() as u64;
        let compact = size * 8;
        // Back at least one entire group from the final compact slot, even
        // if a shader bounds check regresses. Verify every unused byte too.
        assert!(raw >= compact - size + 64 * 12);
        // SAFETY: every input and output is a subrange of initialized local
        // buffers. No work escapes the test submission helper.
        unsafe {
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: kind, ..Default::default()
            }).unwrap();
            for (reuse, mode) in [Reuse::Compact, Reuse::Indexed, Reuse::Guided, Reuse::Pooled].into_iter().flat_map(|reuse| {
                [None, Some(Mode::Changed), Some(Mode::Span), Some(Mode::Word)].map(|mode| (reuse, mode))
            }) {
                let input = buffer(DATA, D3D12_HEAP_TYPE_UPLOAD);
                let poison = buffer(raw, D3D12_HEAP_TYPE_UPLOAD);
                let output = buffer(raw, D3D12_HEAP_TYPE_DEFAULT);
                let readback = buffer(raw, D3D12_HEAP_TYPE_READBACK);
                let gpu = input.GetGPUVirtualAddress();
                let start = gpu.next_multiple_of(4096);
                let base = output.GetGPUVirtualAddress();
                let mut data = vec![0u8; DATA as usize];
                for i in 0..6u64 {
                    let at = (start - gpu + STEP * i) as usize;
                    assert!(at + 32 + 64 * 8 <= data.len());
                    for j in 0..3 {
                        let off = (i as f32 * 16.0).to_le_bytes();
                        data[at + j * 4..at + j * 4 + 4].copy_from_slice(&off);
                        data[at + 16 + j * 4..at + 20 + j * 4].copy_from_slice(&1.0f32.to_le_bytes());
                    }
                    data[at + 12..at + 16].copy_from_slice(&2u32.to_le_bytes());
                    for v in 0..3u32 {
                        let pos = at + 32 + v as usize * 8;
                        let a = ((1 + v) << 8) | (4 + v);
                        let b = (7 + v) << 16;
                        data[pos..pos + 4].copy_from_slice(&a.to_le_bytes());
                        data[pos + 4..pos + 8].copy_from_slice(&b.to_le_bytes());
                    }
                }
                let mut ptr = std::ptr::null_mut();
                input.Map(0, None, Some(&mut ptr)).unwrap();
                std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u8>(), data.len());
                input.Unmap(0, None);
                poison.Map(0, None, Some(&mut ptr)).unwrap();
                ptr.cast::<u8>().write_bytes(0xcd, raw as usize);
                poison.Unmap(0, None);
                let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).unwrap();
                let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &alloc, Some(&shader.pso)).unwrap();
                list.ResourceBarrier(&[transition(&output, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST)]);
                list.CopyBufferRegion(&output, 0, &poison, 0, raw);
                list.ResourceBarrier(&[transition(&output, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
                list.SetComputeRootSignature(&shader.root);
                let mut cache = RecentDecodes::<4>::default();
                let mut forecast = RecentDecodes::<4> {
                    extra: Some(retained::forecast_positions(raw, reuse).unwrap()), ..Default::default()
                };
                let mut predicted = DecodeCursor { base: 0, at: 0, packed: true };
                for (i, count) in REQUESTS {
                    predicted.output(&mut forecast, start + i * STEP, position_key(count, 8, 0), size, |_| {});
                }
                assert_eq!(predicted.at, compact);
                cache.extra = Some(forecast.extra.unwrap().for_recording(base, compact).unwrap());
                let mut cursor = DecodeCursor { base, at: 0, packed: true };
                let mut trial = mode.map(|mode| Inputs::<4> { mode, pass: Pass::Positions, last: None });
                let mut expected = vec![0xcdu8; raw as usize];
                let mut issued = 0;
                for (i, count) in REQUESTS {
                    let src = start + i * STEP;
                    let words = position_key(count, 8, 0);
                    let address = cursor.output(&mut cache, src, words, size, |out| {
                        if !bind(&mut trial, &list, src, words) {
                            list.SetComputeRoot32BitConstants(0, 4, words.as_ptr().cast(), 0);
                            list.SetComputeRootShaderResourceView(1, src);
                        }
                        list.SetComputeRootUnorderedAccessView(2, out);
                        list.Dispatch(1, 1, 1);
                        issued += 1;
                    });
                    let slot = match count { 1 => i, 2 => 6, _ => 7 };
                    assert_eq!(address, base + slot * size);
                    let start_byte = (slot * size) as usize;
                    for v in 0..count as usize {
                        for (axis, value) in [1, 4, 7].into_iter().enumerate() {
                            let k = start_byte + v * 12 + axis * 4;
                            let x = (i as usize * 16 + v + value) as f32;
                            expected[k..k + 4].copy_from_slice(&x.to_le_bytes());
                        }
                    }
                }
                assert_eq!((issued, cursor.at), (8, compact));
                list.ResourceBarrier(&[transition(&output, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                list.CopyBufferRegion(&readback, 0, &output, 0, raw);
                list.Close().unwrap();
                let (readback, ..) = crate::device_test::submit(
                    &device, &queue, &alloc, &list,
                    (readback, input, output, poison, shader.root.clone(), shader.pso.clone()),
                );
                readback.Map(0, None, Some(&mut ptr)).unwrap();
                let actual = std::slice::from_raw_parts(ptr.cast::<u8>(), raw as usize);
                let difference = actual.iter().zip(&expected).position(|(a, b)| a != b);
                readback.Unmap(0, None);
                assert_eq!(difference, None, "unexpected position or modified padding in {mode:?} with {reuse:?}");
            }
        }
        eprintln!("WARP compact positions verified for four input paths and four reuse policies");
    }
}
