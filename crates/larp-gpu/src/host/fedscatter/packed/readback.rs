//! Compile and run the production snapshot shaders on an isolated WARP
//! device. Keep guard words before, after and between writable slots.

use super::{Mode, Shader, build};
use super::super::{FedSnapshot, SCATTER_HLSL, entry, plan};
use crate::device_test::{submit, warp, warp_heap_buffer};
use crate::host::transition;
use windows::Win32::Graphics::Direct3D12::*;

const MODES: [Mode; 6] = [
    Mode::Original, Mode::Vector, Mode::Pair, Mode::Quad, Mode::Balanced, Mode::Trimmed,
];
const POISON: u32 = 0xcdcd_cdcd;
const SLOTS: usize = 103;

fn inputs() -> Vec<Vec<(usize, usize)>> {
    vec![
        (1..=19).map(|i| (i - 1, i)).collect(),
        (0..=64).map(|n| (n, 64)).collect(),
        vec![(126, 127), (127, 128), (0, 127), (128, 128), (63, 64)],
        vec![(129, 129), (256, 256), (3, 255)],
        vec![(255, 257), (1021, 1021), (1030, 4097)],
        vec![(16448, 16450), (16384, 16384)],
        vec![(262141, 262144)],
        vec![(0, 1), (0, 2), (0, 3), (0, 5), (0, 64)],
    ]
}

struct Fixture {
    upload: Vec<u32>,
    copies: Vec<FedSnapshot>,
    expected: Vec<u32>,
    slabs: Vec<u64>,
    source: u64,
}

fn fixture() -> Fixture {
    let mut copies = Vec::new();
    let mut expected = vec![POISON; 64];
    let mut slabs = Vec::new();
    let mut data = vec![0xa5a5_a5a5; 4];
    for (slab, cases) in inputs().into_iter().enumerate() {
        let start = expected.len();
        slabs.push((start * 4) as u64);
        for (payload, words) in cases {
            assert!(payload <= words && words <= 262_144 && words - payload <= 16_384);
            let dst_offset = ((expected.len() - start) * 4) as u32;
            data.push(0x7654_3210);
            let src_offset = if payload == 0 { u64::MAX } else { (data.len() * 4) as u64 };
            for _ in 0..payload {
                let value = (data.len() as u32).wrapping_mul(0x9e37_79b1) | 1;
                data.push(value);
                expected.push(value);
            }
            expected.resize(expected.len() + words - payload, 0);
            expected.resize(expected.len().next_multiple_of(64) + 64, POISON);
            copies.push(FedSnapshot {
                src_offset, src_idx: 0,
                dst_offset, slab_idx: slab as u32,
                copy_len: (payload * 4) as u32,
                pad_len: ((words - payload) * 4) as u32,
            });
        }
    }
    assert_eq!(copies.len(), SLOTS);
    let mut upload = Vec::new();
    for copy in &copies {
        upload.extend(entry(copy).unwrap());
    }
    upload.resize(upload.len().next_multiple_of(64), 0);
    let source = (upload.len() * 4) as u64;
    upload.extend(data);
    upload.resize(upload.len().next_multiple_of(64), 0);
    Fixture { upload, copies, expected, slabs, source }
}

fn verify(device: &ID3D12Device, kind: D3D12_COMMAND_LIST_TYPE) {
    let Fixture { mut upload, copies, expected, slabs, source } = fixture();
    let runs = plan(&copies).expect("valid production plan");
    assert_eq!(runs.len(), slabs.len());
    assert_eq!(runs.last().unwrap().src, None);
    let arms = MODES.map(|mode| {
        let shader = match mode {
            Mode::Original => Shader::build(device, SCATTER_HLSL, 1),
            _ => build(device, mode),
        }.expect("compile snapshot shader");
        assert_eq!(shader.mode, mode);
        shader
    });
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
            for run in &runs {
                let data = if run.src.is_some() { table + source } else { table };
                list.SetComputeRootShaderResourceView(2, data);
                list.SetComputeRootUnorderedAccessView(3, base + slabs[run.slab as usize]);
                shader.dispatch(&list, run);
            }
        }
        list.ResourceBarrier(&[transition(&dst, uav, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        list.CopyBufferRegion(&back, 0, &dst, 0, bytes);
        list.Close().expect("close snapshot test list");
        let (back, ..) = submit(device, &queue, &alloc, &list, (back, src, dst, arms));
        back.Map(0, None, Some(&mut ptr)).expect("readback map");
        let actual = std::slice::from_raw_parts(ptr.cast::<u32>(), bytes as usize / 4);
        let wrong = actual.iter().enumerate().find_map(|(i, &got)| {
            let word = i % expected.len();
            let want = expected[word];
            (got != want).then_some((MODES[i / expected.len()], word, got, want))
        });
        back.Unmap(0, None);
        assert_eq!(wrong, None, "snapshot data or guards changed on {kind:?}");
    }
}

#[test]
#[ignore = "requires a D3D12 software device"]
fn warp_checks_vector_snapshots_and_padding_on_both_queues() {
    let device = warp().expect("WARP adapter");
    for kind in [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COMPUTE] {
        verify(&device, kind);
    }
    eprintln!("WARP fed snapshots verified 103 slots on both queues for six paths");
}
