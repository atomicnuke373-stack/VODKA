//! Keep generated data away from ExecuteIndirect in these checks.
//! First verify both writers against the CPU. Then exercise the real
//! consumer with small, CPU-authored, bounded commands and private roots.

use super::*;
use crate::device_test::{submit, warp, warp_heap_buffer};
use crate::host::{root_param_constants, root_param_descriptor, root_signature_from_params, transition};

const SLOT: usize = 32;
const PAD: usize = 4;
const POISON: u32 = 0xcdcd_cdcd;
const LIMIT: u32 = super::super::BUDGET;

fn check_buffers<T: 'static>(
    device: &ID3D12Device,
    kind: D3D12_COMMAND_LIST_TYPE,
    inputs: &[u32],
    initial: &[u32],
    expected: &[u32],
    record: impl FnOnce(&ID3D12GraphicsCommandList, &ID3D12Resource, &ID3D12Resource, &ID3D12Resource) -> T,
) {
    assert_eq!(initial.len(), expected.len());
    assert_eq!(initial.len() % 2, 0);
    let bytes = initial.len() as u64 * 2;
    let init = std::mem::size_of_val(inputs) as u64;
    let buffer = |n, heap| warp_heap_buffer(device, n, heap).expect("test buffer");
    let upload = buffer(init + 2 * bytes, D3D12_HEAP_TYPE_UPLOAD);
    let first = buffer(bytes, D3D12_HEAP_TYPE_DEFAULT);
    let second = buffer(bytes, D3D12_HEAP_TYPE_DEFAULT);
    let result = buffer(2 * bytes, D3D12_HEAP_TYPE_READBACK);
    // SAFETY: the upload holds the inputs then the two initial images.
    // Every pass returns its owned COM references for submission. No
    // output is read until the private fence signals and the device is live.
    unsafe {
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: kind, ..Default::default()
        }).expect("queue");
        let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).expect("allocator");
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(
            0, kind, &alloc, None::<&ID3D12PipelineState>,
        ).expect("list");
        let mut ptr = std::ptr::null_mut();
        upload.Map(0, None, Some(&mut ptr)).expect("upload");
        let words = ptr.cast::<u32>();
        std::ptr::copy_nonoverlapping(inputs.as_ptr(), words, inputs.len());
        std::ptr::copy_nonoverlapping(initial.as_ptr(), words.add(inputs.len()), initial.len());
        upload.Unmap(0, None);
        let copy = D3D12_RESOURCE_STATE_COPY_DEST;
        let common = D3D12_RESOURCE_STATE_COMMON;
        let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let src = D3D12_RESOURCE_STATE_COPY_SOURCE;
        list.ResourceBarrier(&[transition(&first, common, copy), transition(&second, common, copy)]);
        list.CopyBufferRegion(&first, 0, &upload, init, bytes);
        list.CopyBufferRegion(&second, 0, &upload, init + bytes, bytes);
        list.ResourceBarrier(&[transition(&first, copy, uav), transition(&second, copy, uav)]);
        let pins = record(&list, &upload, &first, &second);
        list.ResourceBarrier(&[transition(&first, uav, src), transition(&second, uav, src)]);
        list.CopyBufferRegion(&result, 0, &first, 0, bytes);
        list.CopyBufferRegion(&result, bytes, &second, 0, bytes);
        list.Close().expect("close");
        let (result, ..) = submit(device, &queue, &alloc, &list, (result, upload, first, second, pins));
        result.Map(0, None, Some(&mut ptr)).expect("readback");
        let actual = std::slice::from_raw_parts(ptr.cast::<u32>(), expected.len());
        let first_error = actual.iter().zip(expected).enumerate()
            .find_map(|(i, (&a, &b))| (a != b).then_some((i, a, b)));
        result.Unmap(0, None);
        assert_eq!(first_error, None, "split command readback on {kind:?}");
    }
}

fn layout(out: &mut [u32], n: u32, [x, y, z]: [u32; 3]) {
    if n <= SHORT {
        for i in 0..n {
            let at = i as usize * 4;
            out[at..at + 4].copy_from_slice(&[i * PART, x.saturating_sub(i * PART).min(PART), y, z]);
        }
    } else {
        // Count complete rows while reserving a nonempty final row
        // whenever the request can run.
        let mut count = 0;
        let mut remaining = x;
        while count + 1 < n && remaining > PART && y == 1 && z == 1 {
            count += 1;
            remaining -= PART;
        }
        out[..5].copy_from_slice(&[count, count * PART, remaining.min(PART), y, z]);
        let mut left = x;
        let rows = if n == 5 { 4 } else { 3 };
        for row in out[5..].chunks_exact_mut(3).take(rows) {
            row.copy_from_slice(&[left.min(PART), y, z]);
            left = left.saturating_sub(PART);
        }
        if n == 5 {
            out[17] = u32::from(count == 4);
        } else {
            out[14] = u32::from(count >= 4);
            out[15..18].fill(0);
            if count >= 3 {
                out[12 + count as usize] = 1;
            }
        }
    }
}

fn expected_groups(request: [u32; 3], words: &mut [u32]) -> [u32; 3] {
    let [x, y, z] = request;
    if FINAL_GATHER != 0 && y == 1 && z == 1 {
        words[3] = words[3].max(x);
        words[4] = words[4].wrapping_add(u32::from(x > SPLIT * PART));
    }
    let wide = y <= 1 && z <= 1 && x <= SPLIT * PART;
    let mut groups = [if wide { x } else { x.min(PART) }, y.min(PART), z.min(PART)];
    let volume = groups.into_iter().map(u64::from).product::<u64>();
    if volume > 1 << 20 {
        groups = [0; 3];
    } else {
        let cost = volume as u32 * 64;
        if cost > LIMIT.saturating_sub(words[0]) {
            groups = [0; 3];
        }
        if words[0] < LIMIT {
            words[0] = LIMIT.min(words[0] + cost);
        }
    }
    words[5] = words[5].wrapping_add(u32::from(request != groups));
    words[6] = words[6].wrapping_add(1);
    groups
}

fn check_writers(device: &ID3D12Device, kind: D3D12_COMMAND_LIST_TYPE) {
    let requests = [
        [0, 1, 1], [1, 1, 1], [PART - 1, 1, 1], [PART, 1, 1], [PART + 1, 1, 1],
        [2 * PART, 1, 1], [4 * PART + 9, 1, 1], [SPLIT * PART, 1, 1],
        [SPLIT * PART + 1, 1, 1], [u32::MAX, 1, 1], [PART + 1, 0, 1],
        [PART + 1, 2, 1], [PART, PART, 2], [256, 256, 16], [0, 2, 0],
    ];
    let mut rows = Vec::new();
    for program in 0..2 {
        for n in 2..=SPLIT {
            for request in requests {
                for spent in [0, LIMIT - PART * 64, LIMIT - PART * 64 + 1, LIMIT] {
                    rows.push((program, n, request, spent));
                }
            }
        }
    }
    assert_eq!(rows.len(), 600);
    let words = rows.len() * SLOT;
    let mut input = vec![POISON; words];
    let mut initial = vec![POISON; 2 * words];
    let mut expected = initial.clone();
    for (i, &(_, n, request, spent)) in rows.iter().enumerate() {
        let at = i * SLOT + PAD;
        let seed = [spent, 7, 41, 11, u32::MAX, u32::MAX, 13, 14, 15, 16];
        input[at..at + 3].copy_from_slice(&request);
        initial[words + at..][..10].copy_from_slice(&seed);
        let budget = &mut expected[words + at..][..10];
        budget.copy_from_slice(&seed);
        let groups = expected_groups(request, budget);
        layout(&mut expected[at..][..18], n, groups);
    }
    let programs = [false, true].map(|scalar| make_from(device, &source(scalar)).expect("packed writer"));
    check_buffers(device, kind, &input, &initial, &expected, |list, args, dst, budget| {
        // SAFETY: an initialized budget and private 72-byte range per
        // dispatch. No passes write into the guards or the other rows.
        let address = unsafe { budget.GetGPUVirtualAddress() };
        for (i, &(program, n, _, _)) in rows.iter().enumerate() {
            let offset = ((i * SLOT + PAD) * 4) as u64;
            assert!(super::super::record_clamp_at(
                &programs[program], list, (dst, offset), address + offset,
                (args, offset), None, (2, 12, 1), IN_PARTS | FINAL_GATHER | (n << 8),
            ));
        }
        programs
    });
}

// Use tiny group counts in the consumer test. The writer check above
// covers real limits. Check all neighbouring root words and count every
// invocation, even when a wrong command repeats the same group base.
const WITNESS: &str = r#"
cbuffer Inputs : register(b0) { uint4 first; uint4 second; };
RWStructuredBuffer<uint> results : register(u0);
[numthreads(1, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint slot = min(5u, first.w / 65535u) * 16u;
    uint was;
    InterlockedAdd(results[slot], 1u, was);
    if (id.x == 0u && id.y == 0u && id.z == 0u) {
        results[slot + 1u] = first.x;
        results[slot + 2u] = first.y;
        results[slot + 3u] = first.z;
        results[slot + 4u] = first.w;
        results[slot + 5u] = second.x;
        results[slot + 6u] = second.y;
        results[slot + 7u] = second.z;
        results[slot + 8u] = second.w;
    }
}
"#;

fn dispatch_only(device: &ID3D12Device) -> ID3D12CommandSignature {
    let arg = D3D12_INDIRECT_ARGUMENT_DESC {
        Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, ..Default::default()
    };
    let desc = D3D12_COMMAND_SIGNATURE_DESC {
        ByteStride: 12, NumArgumentDescs: 1, pArgumentDescs: &arg, NodeMask: 0,
    };
    let mut result = None;
    // SAFETY: one dispatch descriptor with no root bindings.
    unsafe { device.CreateCommandSignature(&desc, None::<&ID3D12RootSignature>, &mut result) }.unwrap();
    result.unwrap()
}

fn check_consumers(device: &ID3D12Device, kind: D3D12_COMMAND_LIST_TYPE) {
    let root = root_signature_from_params(device, &[
        root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
        root_param_constants(0, 8),
    ]).unwrap();
    let pso = super::super::make_pass(device, WITNESS, &root).expect("witness");
    let location = Root::checked((1, 3), (1, 8)).unwrap();
    let command = location.create(device, &root).expect("constant and dispatch");
    let ordinary = dispatch_only(device);
    const WIDTH: usize = 6 * 16 + 8;
    const IMAGE: [u32; 8] = [11, 22, 33, 0, 55, 66, 77, 88];
    let mut rows = Vec::new();
    for n in 2..=SPLIT {
        for last in 0..n {
            for route in 0..4 {
                rows.push((n, last, route));
            }
        }
    }
    assert_eq!(rows.len(), 80);
    let words = rows.len() * WIDTH;
    let mut input = vec![POISON; (rows.len() + 1) * SLOT];
    // Bound full rows to three groups. The last row always has two.
    // Every command and count is CPU-authored in the upload heap.
    for (i, [base, _, _, _]) in full_rows().into_iter().enumerate() {
        input[4 * i..][..4].copy_from_slice(&[base, 3, 1, 1]);
    }
    let mut initial = vec![POISON; 2 * words];
    let mut expected = initial.clone();
    for (i, &(n, last, _)) in rows.iter().enumerate() {
        let at = (1 + i) * SLOT + PAD;
        let slot = &mut input[at..][..18];
        layout(slot, n, [last * PART + 2, 1, 1]);
        if n <= SHORT {
            for j in 0..last as usize {
                slot[4 * j + 1] = 3;
            }
        } else {
            for j in 0..last.min(if n == 5 { 4 } else { 3 }) as usize {
                slot[5 + j * 3] = 3;
            }
        }
        for j in 0..6 {
            let pos = i * WIDTH + PAD + j * 16;
            initial[pos] = 0;
            initial[words + pos] = 0;
            expected[pos] = 0;
            expected[words + pos] = 0;
            if j as u32 <= last {
                expected[pos] = if j as u32 == last { 2 } else { 3 };
                expected[pos + 1..][..8].copy_from_slice(&IMAGE);
                expected[pos + 4] = j as u32 * PART;
            }
            if j == 0 {
                expected[words + pos] = 1;
                expected[words + pos + 1..][..8].copy_from_slice(&IMAGE);
            }
        }
    }
    check_buffers(device, kind, &input, &initial, &expected, |list, args, calls, after| {
        // SAFETY: every allowed command in this private upload requests
        // at most three groups. The two result regions per row are
        // disjoint, including the final proof of restored constants.
        unsafe {
            list.SetComputeRootSignature(&root);
            list.SetPipelineState(&pso);
            for (i, &(parts, _, route)) in rows.iter().enumerate() {
                let batch = Batch {
                    location, parts, command: &command, full: (parts > SHORT).then_some(args),
                };
                let at = (((1 + i) * SLOT + PAD) * 4) as u64;
                let output = ((i * WIDTH + PAD) * 4) as u64;
                list.SetComputeRootUnorderedAccessView(0, calls.GetGPUVirtualAddress() + output);
                list.SetComputeRoot32BitConstants(1, 8, IMAGE.as_ptr().cast(), 0);
                let mut invalid = IMAGE;
                invalid[3] = 9;
                let image = match route {
                    0 => Some(IMAGE.as_slice()),
                    1 => None,
                    2 => Some(&IMAGE[..7]),
                    _ => Some(invalid.as_slice()),
                };
                batch.issue(list, &ordinary, args, at, image);
                list.SetComputeRootUnorderedAccessView(0, after.GetGPUVirtualAddress() + output);
                list.Dispatch(1, 1, 1);
            }
        }
        (root, pso, command, ordinary)
    });
}

#[test]
#[ignore = "requires an isolated WARP compute device"]
fn warp_checks_split_writers_and_constant_dispatch_consumers() {
    let device = warp().expect("WARP device");
    for kind in [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COMPUTE] {
        check_writers(&device, kind);
        check_consumers(&device, kind);
    }
    eprintln!("WARP split dispatch verified 600 writer and 80 consumer cases on both queues");
}
