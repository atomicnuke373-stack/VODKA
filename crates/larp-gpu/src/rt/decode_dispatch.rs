//! Batch only actual RT decoder invocations. The hit/miss decision and
//! every geometry address still come from DecodeCursor. Indirect work
//! is always last in a phase. Refusal replays the entire phase directly.

use std::sync::Once;
use windows::Win32::Graphics::Direct3D12::*;

use crate::host::DecoderSpace;
use crate::joint_gpu::retained;
use super::record_storage::{Slot, Storage};
use super::{HostList, Pass, decoded_indices, decoded_positions, input_writes};

const MAX: usize = 1024;
const WORDS: usize = 12;
const STRIDE: u32 = WORDS as u32 * 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Policy {
    indices: bool,
    positions: bool,
    min: usize,
    space: DecoderSpace,
    tail: bool,
}

fn select(value: &str, native: bool, hardware: bool, unmodified: bool, mixed: bool) -> Option<Policy> {
    if !native || !hardware || !unmodified || mixed {
        return None;
    }
    use DecoderSpace::*;
    let (indices, positions, min, space) = match value {
        "indices" => (true, false, 8, Current),
        "positions" => (false, true, 8, Current),
        "both" | "tail" => (true, true, 8, Current),
        "dense" => (true, true, 32, Current),
        "grow" => (true, true, 8, Grow),
        "slack" => (true, true, 8, Slack),
        "reuse" => (true, true, 8, Reuse),
        "guarded" => (true, true, 8, Guarded),
        _ => return None,
    };
    let tail = matches!(value, "tail" | "slack" | "reuse" | "guarded");
    Some(Policy { indices, positions, min, space, tail })
}

fn policy() -> Option<Policy> {
    let request = std::env::var("LARP_RT_DECODE_DISPATCH").ok()?;
    let mixed = ["VODKA_TEST_JOINT", "VODKA_TEST_RT_DECODE_PACK", "VODKA_TEST_RT_DECODE_COUNTS"]
        .into_iter()
        .any(|k| std::env::var_os(k).is_some());
    select(
        &request,
        cfg!(target_os = "windows") && !crate::host::on_wine(),
        std::env::var("LARP_RT").as_deref() == Ok("hardware"),
        std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
        mixed || crate::joint::active(),
    )
}

// Both addresses start at eight-byte boundaries. Constants immediately
// precede the dispatch. Padding, if any, is only at the end of the record.
fn arguments<const N: usize>() -> [D3D12_INDIRECT_ARGUMENT_DESC; 4] {
    let arg = |kind| D3D12_INDIRECT_ARGUMENT_DESC { Type: kind, ..Default::default() };
    let mut src = arg(D3D12_INDIRECT_ARGUMENT_TYPE_SHADER_RESOURCE_VIEW);
    let mut dst = arg(D3D12_INDIRECT_ARGUMENT_TYPE_UNORDERED_ACCESS_VIEW);
    let mut words = arg(D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT);
    src.Anonymous.ShaderResourceView = D3D12_INDIRECT_ARGUMENT_DESC_0_3 { RootParameterIndex: 1 };
    dst.Anonymous.UnorderedAccessView = D3D12_INDIRECT_ARGUMENT_DESC_0_4 { RootParameterIndex: 2 };
    words.Anonymous.Constant = D3D12_INDIRECT_ARGUMENT_DESC_0_1 {
        RootParameterIndex: 0, DestOffsetIn32BitValues: 0, Num32BitValuesToSet: N as u32,
    };
    [src, dst, words, arg(D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH)]
}

struct Program<const N: usize> {
    signature: ID3D12CommandSignature,
    policy: Policy,
    used: Once,
}

impl<const N: usize> Program<N> {
    fn make(device: &ID3D12Device, pass: &Pass, policy: Policy) -> Option<Self> {
        if !matches!(N, 4 | 5) {
            return None;
        }
        let args = arguments::<N>();
        let desc = D3D12_COMMAND_SIGNATURE_DESC {
            ByteStride: STRIDE, NumArgumentDescs: args.len() as u32, pArgumentDescs: args.as_ptr(), NodeMask: 0,
        };
        let mut signature: Option<ID3D12CommandSignature> = None;
        // SAFETY: the descriptor array lives through the call. Each program
        // is constructed for the exact decoder root used in its phase.
        unsafe { device.CreateCommandSignature(&desc, &pass.root, &mut signature) }.ok()?;
        Some(Self { signature: signature?, policy, used: Once::new() })
    }
}

#[derive(Default)]
pub(super) struct Programs {
    pooled: bool,
    indices: Option<Program<5>>,
    positions: Option<Program<4>>,
}

impl Programs {
    pub(super) fn prepare(device: &ID3D12Device, indices: &Pass, positions: &Pass) -> Self {
        let Some(policy) = policy() else { return Self::default() };
        let result = Self {
            pooled: retained::mode(false, false) == retained::Mode::Pooled,
            indices: if policy.indices { Program::make(device, indices, policy) } else { None },
            positions: if policy.positions { Program::make(device, positions, policy) } else { None },
        };
        #[cfg(feature = "diagnostics")]
        {
            let failed = usize::from(policy.indices && result.indices.is_none())
                + usize::from(policy.positions && result.positions.is_none());
            crate::trial_counts::RT_NO_SIGNATURE.add(failed as u64);
        }
        tracing::info!(
            ?policy, indices = result.indices.is_some(), positions = result.positions.is_some(),
            "RT decode indirect signatures available"
        );
        result
    }

    pub(super) fn indices(&self, list: &HostList, jobs: &[super::Job]) -> Option<Batch<'_, 5>> {
        let program = self.indices.as_ref()?;
        Batch::start(
            program, jobs.iter().map(|j| j.decodes.len()), || list.decoder_argument_room(program.policy.space),
            self.pooled.then_some(&INDEX_CALLS),
        )
    }

    pub(super) fn positions(&self, list: &HostList, jobs: &[super::Job]) -> Option<Batch<'_, 4>> {
        let program = self.positions.as_ref()?;
        Batch::start(
            program, jobs.iter().map(|j| j.positions.len()), || list.decoder_argument_room(program.policy.space),
            self.pooled.then_some(&POSITION_CALLS),
        )
    }
}

#[derive(Clone, Copy, Debug)]
struct Call<const N: usize> {
    source: u64,
    output: u64,
    words: [u32; N],
    groups: u32,
}

impl<const N: usize> Call<N> {
    fn encode(self) -> [u32; WORDS] {
        let mut row = [0; WORDS];
        row[0] = self.source as u32;
        row[1] = (self.source >> 32) as u32;
        row[2] = self.output as u32;
        row[3] = (self.output >> 32) as u32;
        row[4..4 + N].copy_from_slice(&self.words);
        row[4 + N..7 + N].copy_from_slice(&[self.groups, 1, 1]);
        row
    }
}

fn eligible<const N: usize>(calls: &[Call<N>], minimum: usize) -> bool {
    if !matches!(N, 4 | 5) || !(minimum..=MAX).contains(&calls.len()) || calls.is_empty() {
        return false;
    }
    let mut end = 0;
    for call in calls {
        if call.source == 0 || call.source % 16 != 0 || call.output == 0 || call.output % 256 != 0
            || call.output < end || call.words[0] == 0
            || !(1..=D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION).contains(&call.groups)
        {
            return false;
        }
        let count = call.words[0];
        let (bytes, groups) = if N == 5 {
            (decoded_indices(count), count.div_ceil(2).div_ceil(64))
        } else {
            (decoded_positions(count), count.div_ceil(64))
        };
        if groups != call.groups {
            return false;
        }
        let Some(stop) = call.output.checked_add(bytes) else { return false };
        end = stop;
    }
    true
}

const KEEP: usize = 256;
type Staging<const N: usize> = Storage<Call<N>, KEEP>;

thread_local! {
    static INDEX_CALLS: std::cell::Cell<Vec<Call<5>>> = const { std::cell::Cell::new(Vec::new()) };
    static POSITION_CALLS: std::cell::Cell<Vec<Call<4>>> = const { std::cell::Cell::new(Vec::new()) };
}

pub(super) struct Batch<'a, const N: usize> {
    program: &'a Program<N>,
    calls: Staging<N>,
    limit: usize,
}

fn capacity(mut counts: impl Iterator<Item = usize>, min: usize) -> Option<usize> {
    let count = counts.try_fold(0usize, |total, next| total.checked_add(next).filter(|&n| n <= MAX))?;
    (count >= min).then_some(count)
}

fn staging_limit(policy: Policy, room: impl FnOnce() -> u64) -> Option<usize> {
    if policy.space == DecoderSpace::Grow {
        return Some(MAX);
    }
    let records = (room() / u64::from(STRIDE)).min(MAX as u64) as usize;
    (records >= policy.min).then_some(records)
}

fn suffix(policy: Policy, count: usize, limit: usize) -> usize {
    if count < policy.min || count > MAX || limit < policy.min || (!policy.tail && count > limit) {
        return 0;
    }
    count.min(limit)
}

impl<'a, const N: usize> Batch<'a, N> {
    fn start(
        program: &'a Program<N>, counts: impl Iterator<Item = usize>, room: impl FnOnce() -> u64,
        home: Option<&'static Slot<Call<N>>>,
    ) -> Option<Self> {
        let capacity = capacity(counts, program.policy.min)?;
        let Some(limit) = staging_limit(program.policy, room) else {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::RT_SMALL_GAP.add(1);
            return None;
        };
        let mut calls = Staging::new(home, capacity);
        calls.try_reserve_exact(capacity).ok()?;
        Some(Self { program, calls, limit })
    }

    #[inline]
    pub(super) fn push(&mut self, source: u64, output: u64, words: [u32; N], groups: u32) {
        // Each original request can issue at most once, including on
        // fallback from compact storage to the ordinary reservation.
        debug_assert!(self.calls.len() < self.calls.capacity());
        self.calls.push(Call { source, output, words, groups });
    }

    /// # Safety
    /// The original phase must still be bound. All sources and outputs
    /// remain valid for execution. No previous input writes or new work
    /// on the list may intervene in a collected phase.
    pub(super) unsafe fn finish(self, list: &HostList, inputs: &mut Option<input_writes::Inputs<N>>) {
        // SAFETY: decoder_arguments grants an exclusive list-owned range
        // for the requested words. Ready holds the matching program.
        let grouped = unsafe {
            self.record(&list.list, inputs, |words, space| {
                let range = list.decoder_arguments(words, space);
                #[cfg(feature = "diagnostics")]
                if range.is_none() {
                    crate::trial_counts::RT_ALLOC_REFUSED.add(1);
                }
                range
            })
        };
        #[cfg(feature = "diagnostics")]
        if grouped == 0 {
            crate::trial_counts::RT_REPLAY_ROWS.add(self.calls.len() as u64);
        } else {
            let rows = if N == 5 { &crate::trial_counts::RT_INDEX_ROWS } else { &crate::trial_counts::RT_POSITION_ROWS };
            rows.add(grouped as u64);
            crate::trial_counts::RT_GROUPS.add(1);
            crate::trial_counts::RT_DIRECT_PREFIX.add((self.calls.len() - grouped) as u64);
        }
        if grouped != 0 {
            self.program.used.call_once(|| {
                tracing::info!(
                    constants = N, count = grouped, direct = self.calls.len() - grouped,
                    "RT decode indirect group used"
                );
            });
        }
    }

    /// # Safety
    /// Same phase and lifetime requirements as finish. On success the
    /// callback supplies a valid, exclusive mapped range of the requested
    /// word count at the given buffer offset, held through execution.
    /// The caller must end the phase here and discard the input tracker.
    unsafe fn record(
        &self, list: &ID3D12GraphicsCommandList, inputs: &mut Option<input_writes::Inputs<N>>,
        reserve: impl FnOnce(usize, DecoderSpace) -> Option<(ID3D12Resource, u64, *mut u8)>,
    ) -> usize {
        let policy = self.program.policy;
        let count = suffix(policy, self.calls.len(), self.limit);
        let range = if count != 0 && eligible(&self.calls, policy.min)
            // SAFETY: the caller holds this live list.
            && matches!(unsafe { list.GetType() }, D3D12_COMMAND_LIST_TYPE_DIRECT | D3D12_COMMAND_LIST_TYPE_COMPUTE)
        {
            reserve(count * WORDS, policy.space)
        } else {
            None
        };
        // Resolve every fallible decision, including the second check of
        // the live upload cursor, before emitting even the first command.
        let grouped = if range.is_some() { count } else { 0 };
        let (direct, indirect) = self.calls.split_at(self.calls.len() - grouped);
        for call in direct {
            // SAFETY: same live phase and arguments as the original direct loop.
            unsafe {
                if !input_writes::bind(inputs, list, call.source, call.words) {
                    list.SetComputeRoot32BitConstants(0, N as u32, call.words.as_ptr().cast(), 0);
                    list.SetComputeRootShaderResourceView(1, call.source);
                }
                list.SetComputeRootUnorderedAccessView(2, call.output);
                list.Dispatch(call.groups, 1, 1);
            }
        }
        if let Some((buffer, offset, data)) = range {
            debug_assert_eq!(offset % 4, 0);
            // SAFETY: exactly one tightly packed row per remaining call.
            // Write only. The resource and program stay live. ExecuteIndirect
            // clears the touched roots, so nothing may follow in this phase.
            unsafe {
                for (i, call) in indirect.iter().enumerate() {
                    let row = call.encode();
                    std::ptr::copy_nonoverlapping(
                        row.as_ptr().cast::<u8>(), data.add(i * STRIDE as usize), STRIDE as usize,
                    );
                }
                list.ExecuteIndirect(
                    &self.program.signature, grouped as u32, &buffer, offset, None::<&ID3D12Resource>, 0,
                );
            }
        }
        grouped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_reuses_only_small_empty_vectors_and_respects_the_worker_bound() {
        INDEX_CALLS.with(|s| s.set(Vec::new()));
        let mut calls = Staging::new(Some(&INDEX_CALLS), 12);
        calls.try_reserve_exact(12).unwrap();
        calls.push(Call { source: 0x1000, output: 0x2000, words: [1, 0, 0, 22, 4096], groups: 1 });
        let p = calls.as_ptr();
        drop(calls);
        let mut full = Staging::new(Some(&INDEX_CALLS), MAX);
        full.try_reserve_exact(MAX).unwrap();
        assert_ne!(full.as_ptr(), p);
        drop(full);
        let again = Staging::new(Some(&INDEX_CALLS), 8);
        assert_eq!(again.as_ptr(), p);
        assert!(again.is_empty());
        let tables = 64 * (std::mem::size_of::<Option<(u64, [u32; 4], u64)>>()
            + std::mem::size_of::<Option<(u64, [u32; 5], u64)>>());
        let commands = KEEP * (std::mem::size_of::<Call<4>>() + std::mem::size_of::<Call<5>>());
        assert!(commands + tables + 2 * 1024 <= 28 * 1024);
    }

    #[test]
    fn require_an_independent_native_decoder_and_bounded_requests() {
        for name in ["indices", "positions", "both", "dense", "grow", "tail", "slack", "reuse", "guarded"] {
            let p = select(name, true, true, true, false).unwrap();
            assert_eq!(p.min, if name == "dense" { 32 } else { 8 });
            assert_eq!(p.indices, name != "positions");
            assert_eq!(p.positions, name != "indices");
            let space = match name {
                "slack" => DecoderSpace::Slack,
                "reuse" => DecoderSpace::Reuse,
                "guarded" => DecoderSpace::Guarded,
                "grow" => DecoderSpace::Grow,
                _ => DecoderSpace::Current,
            };
            assert_eq!(p.space, space);
            assert_eq!(p.tail, matches!(name, "tail" | "slack" | "reuse" | "guarded"));
            for skip in 0..4 {
                assert!(select(name, skip != 0, skip != 1, skip != 2, skip == 3).is_none());
            }
        }
        for name in ["0", "1", "", "Both", "both ", "on"] {
            assert!(select(name, true, true, true, false).is_none());
        }
        assert_eq!(capacity([0, 2, 5].into_iter(), 8), None);
        assert_eq!(capacity([3, 5].into_iter(), 8), Some(8));
        assert_eq!(capacity([1, MAX - 1].into_iter(), 8), Some(MAX));
        assert_eq!(capacity([MAX, 1].into_iter(), 8), None);
        assert_eq!(capacity([1, usize::MAX].into_iter(), 8), None);
    }

    #[test]
    fn group_only_a_fitting_suffix_after_counting_real_misses() {
        let both = select("both", true, true, true, false).unwrap();
        let tail = select("tail", true, true, true, false).unwrap();
        let dense = select("dense", true, true, true, false).unwrap();
        let grow = select("grow", true, true, true, false).unwrap();
        assert_eq!(staging_limit(grow, || panic!("growth should skip the space check")), Some(MAX));
        assert_eq!(staging_limit(tail, || u64::MAX), Some(MAX));
        assert_eq!(staging_limit(dense, || 32 * 48 - 1), None);
        assert_eq!(staging_limit(dense, || 32 * 48), Some(32));
        for room in 0..=MAX + 1 {
            let bytes = room as u64 * 48 + 47;
            let limit = staging_limit(tail, || bytes);
            assert_eq!(limit, (room >= 8).then_some(room.min(MAX)));
            assert_eq!(staging_limit(both, || bytes), limit);
            for misses in [0, 7, 8, 9, 32, room.saturating_sub(1), room, room + 1, MAX, MAX + 1] {
                let valid = (8..=MAX).contains(&misses) && room >= 8;
                let full = if valid && misses <= room { misses } else { 0 };
                let partial = if valid { misses.min(room) } else { 0 };
                assert_eq!(suffix(both, misses, limit.unwrap_or(0)), full);
                assert_eq!(suffix(tail, misses, limit.unwrap_or(0)), partial);
                for mode in ["slack", "reuse", "guarded"] {
                    let p = select(mode, true, true, true, false).unwrap();
                    assert_eq!(staging_limit(p, || bytes), limit);
                    assert_eq!(suffix(p, misses, limit.unwrap_or(0)), partial);
                }
            }
        }
    }

    #[test]
    fn indirect_layout_preserves_every_word_address_and_dispatch() {
        for (args, n) in [(arguments::<4>(), 4), (arguments::<5>(), 5)] {
            assert_eq!(args[0].Type, D3D12_INDIRECT_ARGUMENT_TYPE_SHADER_RESOURCE_VIEW);
            assert_eq!(args[1].Type, D3D12_INDIRECT_ARGUMENT_TYPE_UNORDERED_ACCESS_VIEW);
            assert_eq!(args[2].Type, D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT);
            assert_eq!(args[3].Type, D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH);
            // SAFETY: the tags above identify the active fields.
            unsafe {
                assert_eq!(args[0].Anonymous.ShaderResourceView.RootParameterIndex, 1);
                assert_eq!(args[1].Anonymous.UnorderedAccessView.RootParameterIndex, 2);
                let c = args[2].Anonymous.Constant;
                assert_eq!((c.RootParameterIndex, c.DestOffsetIn32BitValues, c.Num32BitValuesToSet), (0, 0, n));
            }
        }
        let source = 0x1020_3040_5060_7080;
        let output = 0x90a0_b0c0_d0e0_f000;
        let pos = Call { source, output, words: [65, 8, 12, 0], groups: 2 };
        let idx = Call { source, output, words: [129, 1, 4, 70000, 1024], groups: 2 };
        assert_eq!(pos.encode(), [0x50607080, 0x10203040, 0xd0e0f000, 0x90a0b0c0, 65, 8, 12, 0, 2, 1, 1, 0]);
        assert_eq!(idx.encode(), [0x50607080, 0x10203040, 0xd0e0f000, 0x90a0b0c0, 129, 1, 4, 70000, 1024, 2, 1, 1]);
        assert_eq!(std::mem::size_of_val(&idx.encode()), STRIDE as usize);
        assert!(eligible(&[pos], 1) && eligible(&[idx], 1));
    }

    #[test]
    fn one_invalid_or_overlapping_output_keeps_the_whole_phase_direct() {
        let mut calls: Vec<_> = (0..32u64).map(|i| Call {
            source: 0x10000 + i * 2048, output: 0x1000000 + i * 1024, words: [65, 8, 0, 0], groups: 2,
        }).collect();
        assert!(eligible(&calls, 32));
        assert!(eligible(&calls[..8], 8));
        assert!(!eligible(&calls[..7], 8));
        let end = calls[31];
        for bad in [
            Call { source: 0, ..end }, Call { source: end.source + 4, ..end },
            Call { output: 0, ..end }, Call { output: end.output - 256, ..end },
            Call { output: end.output + 4, ..end }, Call { output: u64::MAX - 255, ..end },
            Call { groups: 0, ..end }, Call { groups: 65536, ..end }, Call { groups: 1, ..end },
            Call { words: [0, 8, 0, 0], ..end },
        ] {
            calls[31] = bad;
            assert!(!eligible(&calls, 8), "{bad:?}");
        }
        calls[31] = end;
        calls.swap(8, 9);
        assert!(!eligible(&calls, 8));
    }

    #[test]
    fn compact_hits_emit_only_actual_jobs_and_preserve_a_direct_tail() {
        use super::super::{DecodeCursor, RecentDecodes, position_key};
        let base = 0x1_0000_0000;
        for unique in [7, 8, 9, 31, 32] {
            let mut cursor = DecodeCursor { base, at: 0, packed: true };
            let mut cache = RecentDecodes::default();
            let mut calls = Vec::new();
            for i in 0..unique {
                let source = base + 0x8000 + 4096 * i;
                let words = position_key(3, 8, 0);
                for _ in 0..4 {
                    let result = cursor.output(&mut cache, source, words, decoded_positions(3), |output| {
                        calls.push(Call { source, output, words, groups: 1 });
                    });
                    assert_eq!(result, base + 256 * i);
                }
            }
            assert_eq!(calls.len(), unique as usize);
            assert_eq!(cursor.at, 256 * unique);
            for min in [8, 32] {
                assert_eq!(eligible(&calls, min), unique as usize >= min);
            }
        }
    }

    // One full padded group at the end of every input and output, even
    // for 129 vertices. Leave a visible guard in each destination slot.
    const SLOT: usize = 4096;
    const COUNT: usize = 12;
    const BYTES: usize = SLOT * COUNT;

    fn verify<const N: usize>(
        device: &ID3D12Device, pass: &Pass, kind: D3D12_COMMAND_LIST_TYPE,
        input: &[u8], roots: &[([u32; N], u32)], expected: &[u8], mode: &str,
        home: Option<&'static Slot<Call<N>>>,
    ) {
        use super::super::cpu_overhaul_tests::warp_heap_buffer;
        use crate::host::transition;
        let buffer = |bytes, heap| warp_heap_buffer(device, bytes as u64, heap).expect("WARP buffer");
        let (policy, room, grouped) = match mode {
            "full" => ("both", COUNT, COUNT),
            "tail" => ("tail", 8, 8),
            "refuse" => ("tail", 8, 0),
            "slack" => ("slack", 8, 8),
            "reuse" => ("reuse", 8, 8),
            "guarded" => ("guarded", 8, 8),
            "stale" => ("slack", 8, 0),
            _ => unreachable!(),
        };
        let program = Program::<N>::make(device, pass, select(policy, true, true, true, false).unwrap())
            .expect("decoder command signature");
        assert_eq!((input.len(), roots.len(), expected.len()), (BYTES, COUNT, BYTES));
        const OFFSET: usize = 16;
        let in_buffer = buffer(BYTES, D3D12_HEAP_TYPE_UPLOAD);
        let poison = buffer(BYTES * 2, D3D12_HEAP_TYPE_UPLOAD);
        let output = buffer(BYTES * 2, D3D12_HEAP_TYPE_DEFAULT);
        let visible = OFFSET + room * STRIDE as usize;
        let width = if mode == "guarded" { 8 * visible } else { visible };
        let args = buffer(width, D3D12_HEAP_TYPE_UPLOAD);
        let readback = buffer(BYTES * 2, D3D12_HEAP_TYPE_READBACK);

        // SAFETY: every source and destination span is backed through the
        // entire launch, including inactive lanes. Direct and indirect
        // phases write disjoint halves. The helper holds every reference.
        unsafe {
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: kind, ..Default::default()
            }).unwrap();
            let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).unwrap();
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &alloc, Some(&pass.pso)).unwrap();
            let mut ptr = std::ptr::null_mut();
            in_buffer.Map(0, None, Some(&mut ptr)).unwrap();
            std::ptr::copy_nonoverlapping(input.as_ptr(), ptr.cast::<u8>(), BYTES);
            in_buffer.Unmap(0, None);
            poison.Map(0, None, Some(&mut ptr)).unwrap();
            ptr.cast::<u8>().write_bytes(0xcd, BYTES * 2);
            poison.Unmap(0, None);
            list.ResourceBarrier(&[transition(&output, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST)]);
            list.CopyBufferRegion(&output, 0, &poison, 0, (BYTES * 2) as u64);
            list.ResourceBarrier(&[transition(
                &output, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )]);
            let mut argument_ptr = std::ptr::null_mut();
            args.Map(0, None, Some(&mut argument_ptr)).unwrap();
            let skipped = matches!(mode, "slack" | "reuse" | "stale");
            let mut staging = crate::host::decoder_space::Fixture::new(
                &args, argument_ptr.cast(), OFFSET as u64, skipped,
            );
            let space = program.policy.space;
            assert_eq!(staging.room(space), (room * STRIDE as usize) as u64);
            // Seed the spare with a stale record. Require the same empty
            // allocation on entry and after recording, even on refusal.
            let saved = home.map(|slot| {
                let mut v = Staging::new(Some(slot), COUNT);
                v.try_reserve_exact(COUNT).unwrap();
                v.push(Call { source: 0, output: 0, words: [u32::MAX; N], groups: 0 });
                let p = v.as_ptr();
                drop(v);
                p
            });
            let mut batch = Batch::start(&program, [COUNT].into_iter(), || staging.room(space), home).unwrap();
            assert!(batch.calls.is_empty());
            if let Some(p) = saved {
                assert_eq!(p, batch.calls.as_ptr());
            }
            list.SetComputeRootSignature(&pass.root);
            for (i, &(words, groups)) in roots.iter().enumerate() {
                let source = in_buffer.GetGPUVirtualAddress() + (i * SLOT) as u64;
                let out = output.GetGPUVirtualAddress() + (i * SLOT) as u64;
                list.SetComputeRoot32BitConstants(0, N as u32, words.as_ptr().cast(), 0);
                list.SetComputeRootShaderResourceView(1, source);
                list.SetComputeRootUnorderedAccessView(2, out);
                list.Dispatch(groups, 1, 1);
                batch.push(source, out + BYTES as u64, words, groups);
            }
            assert!(eligible(&batch.calls, program.policy.min));
            argument_ptr.cast::<u8>().write_bytes(0, OFFSET);
            if matches!(mode, "refuse" | "stale") {
                // Consume this range after the hint but before the live
                // reservation. The full phase must replay directly.
                assert!(staging.reserve(space, room * WORDS).is_some());
            }
            let pass_id = if N == 5 { input_writes::Pass::Indices } else { input_writes::Pass::Positions };
            let mut inputs = Some(input_writes::test_span::<N>(pass_id));
            let mut reserved = false;
            let count = batch.record(&list, &mut inputs, |words, requested| {
                assert_eq!(words, room * WORDS);
                assert_eq!(requested, space);
                reserved = true;
                let result = staging.reserve(requested, words);
                if let Some((_, at, data)) = result.as_ref() {
                    assert_eq!(*at, OFFSET as u64);
                    assert_eq!(*data, argument_ptr.cast::<u8>().add(OFFSET));
                }
                result
            });
            assert!(reserved);
            assert_eq!(count, grouped);
            drop(batch);
            if let Some(p) = saved {
                let spare = Staging::new(home, COUNT);
                assert!(spare.is_empty());
                assert_eq!(p, spare.as_ptr());
            }
            assert_eq!(staging.room(space), 0);
            drop(staging);
            args.Unmap(0, None);
            list.ResourceBarrier(&[transition(
                &output, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            list.CopyBufferRegion(&readback, 0, &output, 0, (BYTES * 2) as u64);
            list.Close().unwrap();
            let (readback, ..) = crate::device_test::submit(
                device, &queue, &alloc, &list,
                (readback, in_buffer, poison, output, args, program.signature.clone(), pass.root.clone(), pass.pso.clone()),
            );
            readback.Map(0, None, Some(&mut ptr)).unwrap();
            let result = std::slice::from_raw_parts(ptr.cast::<u8>(), BYTES * 2);
            let direct = result[..BYTES].iter().zip(expected).position(|(a, b)| a != b);
            let grouped = result[BYTES..].iter().zip(expected).position(|(a, b)| a != b);
            readback.Unmap(0, None);
            assert_eq!((direct, grouped), (None, None), "decoder {N} on {kind:?}, {mode}");
        }
    }

    #[test]
    #[ignore = "isolated WARP decoder dispatch parity"]
    fn warp_compares_indirect_geometry_on_direct_and_compute_queues() {
        use super::super::{DECODE, DECODE_ROOT, POSITIONS, POSITIONS_ROOT, index_key, pass, position_key};
        let device = crate::device_test::warp().expect("WARP device");
        let indices = pass(&device, "test indices", DECODE, &DECODE_ROOT).unwrap();
        let positions = pass(&device, "test positions", POSITIONS, &POSITIONS_ROOT).unwrap();
        let mut ib = vec![0u8; BYTES];
        let mut vb = vec![0u8; BYTES];
        let mut decoded = vec![0xcdu8; BYTES];
        let mut xyz = vec![0xcdu8; BYTES];
        let mut ir = Vec::new();
        let mut vr = Vec::new();
        let write = |buf: &mut [u8], at: usize, value: u32| {
            buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
        };
        for (i, n) in [1usize, 2, 3, 4, 5, 7, 17, 63, 64, 65, 128, 129].into_iter().enumerate() {
            let base = i * SLOT;
            let bias = (i % 4) * 4;
            let start = base + bias;
            let swap = i % 2 != 0;
            let first = 28;
            let stream = first + 4 * n;
            assert!(bias + stream + 8 <= SLOT);
            write(&mut ib, start, 1);
            write(&mut ib, start + 4, n as u32);
            let a = (i * 3 + 1) as u16;
            for (offset, value) in [a, a + 1, a + 2, a + 3].into_iter().enumerate() {
                let at = start + stream + 2 * offset;
                ib[at..at + 2].copy_from_slice(&value.to_le_bytes());
            }
            for triangle in 0..n {
                write(&mut ib, start + first + triangle * 4, (1 << 7) | (2 << 14));
                let order = if swap { [a + 2, a + 1, a] } else { [a, a + 1, a + 2] };
                for (j, value) in order.into_iter().enumerate() {
                    let at = base + triangle * 6 + j * 2;
                    decoded[at..at + 2].copy_from_slice(&value.to_le_bytes());
                }
            }
            if n % 2 != 0 {
                decoded[base + n * 6..base + n * 6 + 6].fill(0);
            }
            ir.push((index_key(n as u32, swap, bias as u64, 1024, (stream + 8) as u32), n.div_ceil(128) as u32));

            let stride = if swap { 12 } else { 8 };
            assert!(bias + 32 + n.div_ceil(64) * 64 * stride <= SLOT);
            assert!(n.div_ceil(64) * 64 * 12 < SLOT);
            for j in 0..3 {
                write(&mut vb, start + j * 4, (i as f32).to_bits());
                write(&mut vb, start + 16 + j * 4, 1.0f32.to_bits());
            }
            write(&mut vb, start + 12, 2);
            for v in 0..n {
                let at = start + 32 + v * stride;
                write(&mut vb, at, ((v as u32 + 1) << 8) | 3);
                write(&mut vb, at + 4, 7 << 16);
                for (j, value) in [v + 1, 3, 7].into_iter().enumerate() {
                    write(&mut xyz, base + v * 12 + j * 4, ((value + i) as f32).to_bits());
                }
            }
            vr.push((position_key(n as u32, stride as u32, bias as u64), n.div_ceil(64) as u32));
        }
        for kind in [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COMPUTE] {
            for mode in ["full", "tail", "refuse", "slack", "reuse", "guarded", "stale"] {
                for pooled in [false, true] {
                    verify(&device, &indices, kind, &ib, &ir, &decoded, mode, pooled.then_some(&INDEX_CALLS));
                    verify(&device, &positions, kind, &vb, &vr, &xyz, mode, pooled.then_some(&POSITION_CALLS));
                }
            }
        }
        eprintln!("WARP decoder dispatch verified for 992 direct and 352 indirect outputs");
    }
}
