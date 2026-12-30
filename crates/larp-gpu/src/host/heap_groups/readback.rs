//! Record the production shaders against a guarded synthetic upload.
//! The long page crosses the entry limit before a second, mixed page.

use super::{Dispatch, Mode, PAGE, ScatterEntry, build, pages};
use super::super::make_heap_scatter;
use crate::device_test::{submit, warp, warp_heap_buffer};
use crate::host::transition;
use windows::Win32::Graphics::Direct3D12::*;

#[cfg(all(windows, not(feature = "diagnostics")))]
mod crossover;

const MODES: [Mode; 8] = [
    Mode::Original, Mode::Vector, Mode::Uniform, Mode::Mixed, Mode::Bucket, Mode::Split, Mode::Fill, Mode::Bands,
];
const POISON: u32 = 0xcdcd_cdcd;

struct Arm {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    jobs: Vec<Dispatch>,
}

fn inputs() -> Vec<Vec<u32>> {
    vec![
        vec![1; PAGE + 1],
        (0..128).map(|i| if i % 2 == 0 { 513 } else { 3 }).collect(),
        (0..256).map(|i| if i % 33 == 0 { 191 } else { 9 }).collect(),
        vec![1, 2, 3, 4, 5, 7, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 255, 256, 257, 4095, 4096],
    ]
}

// Sort only in the test. Compute a straightforward reference in descending
// copy length and map each group back to the submitted table. Probe arms
// use one reserved word per entry to report the group and active width.
fn expect_schedule(page: &[ScatterEntry], job: Dispatch, expected: &mut [u32]) {
    let mut ordered: Vec<_> = page.iter().map(|e| e.len_dw).collect();
    ordered.sort_unstable_by(|a, b| b.cmp(a));
    let width = |words| match words {
        0..=16 => 4u32,
        17..=32 => 3,
        33..=64 => 2,
        65..=128 => 1,
        _ => 0,
    };
    let low = width(ordered[0]);
    let mut runs = Vec::new();
    let mut at = 0;
    while at < ordered.len() {
        let shift = width(ordered[at]);
        runs.push(shift);
        at += 1 << shift;
    }
    let uniform = page.len().div_ceil(1 << low);
    if runs.len() * 8 > uniform * 7 {
        runs = vec![low; uniform];
    }
    assert_eq!(runs.len(), job.groups as usize);
    let mut left = page.iter();
    for (group, shift) in runs.into_iter().enumerate() {
        for e in left.by_ref().take(1 << shift) {
            assert!(width(e.len_dw) >= shift);
            let word = (e.dst_off / 4 + e.len_dw) as usize;
            assert_eq!(expected[word], POISON);
            expected[word] = ((group as u32) << 3) | shift;
        }
    }
    assert!(left.next().is_none());
}

fn verify(device: &ID3D12Device, kind: D3D12_COMMAND_LIST_TYPE) {
    let mut data = vec![0xade0_0001; 5];
    let mut expected = vec![POISON; 64];
    let batches: Vec<Vec<_>> = inputs().into_iter().map(|lengths| {
        lengths.into_iter().map(|len_dw| {
            let src_off = (data.len() * 4) as u32;
            let dst_off = (expected.len() * 4) as u32;
            for _ in 0..len_dw {
                let word = (data.len() as u32).wrapping_mul(0x065f_4123) ^ 0x5240_0a87;
                data.push(word);
                expected.push(word);
            }
            data.push(0xade0_0002);
            expected.push(POISON);
            ScatterEntry { src_off, dst_off, len_dw, _pad: 0 }
        }).collect()
    }).collect();
    assert_eq!(batches.iter().map(Vec::len).sum::<usize>(), 65_943);
    expected.resize(expected.len().next_multiple_of(64), POISON);
    let mut upload = vec![0u32; 16];
    // Verify all ordinary outputs, then independently check scheduling.
    // A shader can still copy the correct bytes with too few active lanes.
    let cases: Vec<_> = MODES.into_iter().map(|m| (m, false))
        .chain([(Mode::Fill, true), (Mode::Bands, true)]).collect();
    let mut wanted = Vec::with_capacity(cases.len() * expected.len());
    let arms: Vec<_> = cases.iter().map(|&(mode, probe)| {
        let mut region = expected.clone();
        let ((root, pso), used) = build(mode, |source, words| {
            if probe {
                make_heap_scatter(device, &format!("#define TEST_GROUP_MAP 1\n{source}"), words)
            } else {
                make_heap_scatter(device, source, words)
            }
        }).expect("compile upload shader");
        assert_eq!(used, mode, "unexpected shader fallback");
        let mut jobs = Vec::new();
        for mut entries in batches.iter().cloned() {
            let base = (upload.len() / 4) as u32;
            pages(&mut entries, base, mode, |job, page| {
                assert_eq!(job.words, mode.root_words());
                let first = job.constants[0];
                let offset = if mode == Mode::Split { first & super::BASE_MASK } else { first };
                assert_eq!(offset as usize * 4, upload.len());
                if probe {
                    expect_schedule(page, job, &mut region);
                }
                for e in page {
                    upload.extend([e.src_off, e.dst_off, e.len_dw, e._pad]);
                }
                jobs.push(job);
            });
        }
        assert_eq!(jobs.len(), 5);
        if matches!(mode, Mode::Mixed | Mode::Bucket | Mode::Fill | Mode::Bands) {
            assert!(jobs.iter().any(|job| job.constants[1] >> 16 == super::MIXED));
        }
        if mode == Mode::Split {
            assert_eq!(jobs[2].constants[1] >> 16, 64);
            assert_eq!(jobs[2].groups, 68);
        }
        if mode == Mode::Bands {
            assert_eq!(jobs[2].groups, 68);
            assert_eq!(jobs[2].constants[2..], [64 | (64 << 16); 2]);
        }
        // The next mode uses the same source ranges. A one-entry shift
        // must hit a guard, never the next mode's identical first record.
        upload.extend([0, 0, 1, 0]);
        wanted.extend(region);
        Arm { root, pso, jobs }
    }).collect();
    upload.resize(upload.len().next_multiple_of(64), 0);
    let source = (upload.len() * 4) as u64;
    upload.extend(data);
    upload.resize(upload.len().next_multiple_of(64), 0);
    let stride = (expected.len() * 4) as u64;
    let bytes = stride * arms.len() as u64;
    let initial = (upload.len() * 4) as u64;
    upload.resize(upload.len() + bytes as usize / 4, POISON);
    let src = warp_heap_buffer(device, initial + bytes, D3D12_HEAP_TYPE_UPLOAD).expect("upload");
    let dst = warp_heap_buffer(device, bytes, D3D12_HEAP_TYPE_DEFAULT).expect("output");
    let back = warp_heap_buffer(device, bytes, D3D12_HEAP_TYPE_READBACK).expect("readback");
    // SAFETY: all views are aligned and within these buffers. Each run
    // writes disjoint slots, and each arm has a separate output region.
    // Keep every queue resource and pipeline alive through the fence.
    unsafe {
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: kind, ..Default::default()
        }).expect("queue");
        let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).expect("allocator");
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, kind, &alloc, Some(&arms[0].pso)).expect("list");
        let mut ptr = std::ptr::null_mut();
        src.Map(0, None, Some(&mut ptr)).expect("upload map");
        std::ptr::copy_nonoverlapping(upload.as_ptr(), ptr.cast::<u32>(), upload.len());
        src.Unmap(0, None);
        let copy = D3D12_RESOURCE_STATE_COPY_DEST;
        let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        list.ResourceBarrier(&[transition(&dst, D3D12_RESOURCE_STATE_COMMON, copy)]);
        list.CopyBufferRegion(&dst, 0, &src, initial, bytes);
        list.ResourceBarrier(&[transition(&dst, copy, uav)]);
        let table = src.GetGPUVirtualAddress();
        for (arm, shader) in arms.iter().enumerate() {
            let base = dst.GetGPUVirtualAddress() + arm as u64 * stride;
            list.SetComputeRootSignature(&shader.root);
            list.SetPipelineState(&shader.pso);
            list.SetComputeRootShaderResourceView(1, table);
            list.SetComputeRootShaderResourceView(2, table + source);
            list.SetComputeRootUnorderedAccessView(3, base);
            for job in &shader.jobs {
                job.record(&list);
            }
        }
        list.ResourceBarrier(&[transition(&dst, uav, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        list.CopyBufferRegion(&back, 0, &dst, 0, bytes);
        list.Close().expect("close heap upload test list");
        let (back, ..) = submit(device, &queue, &alloc, &list, (back, src, dst, arms));
        back.Map(0, None, Some(&mut ptr)).expect("readback map");
        let actual = std::slice::from_raw_parts(ptr.cast::<u32>(), bytes as usize / 4);
        let wrong = actual.iter().enumerate().find_map(|(i, &got)| {
            let word = i % expected.len();
            let want = wanted[i];
            (got != want).then_some((cases[i / expected.len()], word, got, want))
        });
        back.Unmap(0, None);
        assert_eq!(wrong, None, "heap upload data or guards changed on {kind:?}");
    }
}

#[test]
#[ignore = "requires a D3D12 software device"]
fn warp_compares_guarded_heap_uploads_on_a_graphics_list() {
    let device = warp().expect("WARP adapter");
    verify(&device, D3D12_COMMAND_LIST_TYPE_DIRECT);
    eprintln!("WARP heap scatter verified 65943 entries and guards for eight paths plus two schedule probes");
}
