//! Compare the group shader, the scalar shader and actual pipeline selection.
//! Read back argument words and budgets only. Never execute generated commands.

use super::super::{BUDGET, Clamp, PART, make_for, record_clamp_at};
use super::{FINAL_GATHER, IN_PARTS, Mode, SPLIT, Trial, make_pass, pipeline, source};
use crate::device_test::{submit, warp, warp_heap_buffer};
use crate::host::transition;
use windows::Win32::Graphics::Direct3D12::*;

const SLOT: usize = 32;
const PREFIX: usize = 4;
const POISON: u32 = 0xcdcd_cdcd;
const MAX: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Case {
    kind: u32,
    words: usize,
    request: [u32; 3],
    flags: u32,
    count: Option<u32>,
    spent: u32,
}

impl Case {
    // Use a wide product for the CPU check. The shader uses a division
    // to reject the same excess without overflowing a 32-bit product.
    fn bounded(self) -> ([u32; 3], u32) {
        let [x, y, z] = self.request;
        if self.kind <= 1 {
            if x >= 1 << 23 {
                return ([0; 3], 0);
            }
            let instances = y.min((1 << 26) / x.max(1));
            return ([x, instances, 0], x * instances);
        }
        if self.kind == 10 {
            if x > PART {
                return ([0; 3], 0);
            }
            return ([x, y.min(1), z.min(1)], x * y.min(1) * z.min(1) * 128);
        }
        let split = self.flags & IN_PARTS != 0 && x <= SPLIT * PART && y <= 1 && z <= 1;
        let groups = [if split { x } else { x.min(PART) }, y.min(PART), z.min(PART)];
        let volume = groups.into_iter().map(u64::from).product::<u64>();
        if volume > 1 << 20 {
            ([0; 3], 0)
        } else {
            (groups, volume as u32 * 64)
        }
    }

    fn prepare(self, src: &mut [u32], seed: &mut [u32], dst: &mut [u32], budget: &mut [u32]) {
        let [x, y, z] = self.request;
        src[0] = self.count.unwrap_or(MAX);
        let input = &mut src[PREFIX..][..self.words];
        input[..3].copy_from_slice(&self.request);
        for (i, v) in input[3..].iter_mut().enumerate() {
            *v = 0xabcd_0100 + i as u32;
        }
        let values = [self.spent, 7, MAX - 15, 17, MAX, MAX, 9, 77, 88, 99];
        seed[PREFIX..][..10].copy_from_slice(&values);
        let data = &mut budget[PREFIX..][..10];
        data.copy_from_slice(&values);
        if self.count == Some(0) {
            return;
        }
        let (mut record, work) = self.bounded();
        if self.kind == 10 && record[0] > 0 {
            data[1] = data[1].max(record[0]);
            data[2] = data[2].wrapping_add(record[0]);
        }
        if self.flags & FINAL_GATHER != 0 && y == 1 && z == 1 {
            data[3] = data[3].max(x);
            data[4] = data[4].wrapping_add(u32::from(x > SPLIT * PART));
        }
        if work > BUDGET.saturating_sub(self.spent) {
            record = [0; 3];
        }
        if self.spent < BUDGET {
            data[0] = BUDGET.min(self.spent + work);
        }
        let words = if self.kind <= 1 { 2 } else { 3 };
        data[5] = data[5].wrapping_add(u32::from(record[..words] != input[..words]));
        data[6] = data[6].wrapping_add(1);
        let out = &mut dst[PREFIX..];
        if self.flags & IN_PARTS != 0 {
            for i in 0..SPLIT {
                let at = i as usize * 3;
                let n = record[0].saturating_sub(i * PART).min(PART);
                out[at..at + 3].copy_from_slice(&[n, record[1], record[2]]);
            }
        } else {
            out[..self.words].copy_from_slice(input);
            out[..words].copy_from_slice(&record[..words]);
        }
    }
}

fn cases() -> Vec<Case> {
    let mut records = Vec::new();
    let mut add = |kind, words, request, flags, count| {
        let case = Case { kind, words, request, flags, count, spent: 0 };
        let fit = BUDGET - case.bounded().1;
        for spent in [0, fit.saturating_sub(1), fit, fit + 1, BUDGET, BUDGET + 7] {
            records.push(Case { spent, ..case });
        }
    };
    for (kind, words, request) in [
        (0, 4, [0, 27, 13]),
        (0, 12, [11, 12, 91]),
        (0, 4, [1 << 23, 1, 31]),
        (1, 5, [(1 << 23) - 1, MAX, 12]),
        (1, 9, [10, 5, 8]),
        (1, 5, [MAX; 3]),
        (2, 3, [0, 1, 1]),
        (2, 7, [64, 16, 32]),
        (2, 3, [PART + 1, 1, 1]),
        (2, 5, [256, 256, 16]),
        (2, 3, [PART, PART, 2]),
        (2, 3, [MAX, 0, 123]),
        (10, 3, [0, 3, 5]),
        (10, 7, [PART, 4, 7]),
        (10, 3, [PART + 1, 3, 8]),
        (10, 4, [17, 0, 2]),
    ] {
        for count in [None, Some(0), Some(1), Some(MAX)] {
            add(kind, words, request, 0, count);
        }
    }
    for request in [
        [2 * PART + 9, 1, 1], [SPLIT * PART, 1, 1], [SPLIT * PART + 1, 1, 1],
        [PART + 1, 2, 1], [PART + 1, 1, 0],
    ] {
        add(2, 3, request, IN_PARTS | FINAL_GATHER, None);
    }
    records
}

fn verify(device: &ID3D12Device, kind: D3D12_COMMAND_LIST_TYPE, cases: &[Case]) {
    let baseline = make_for(device).expect("ordinary clamp");
    let scalar = make_pass(device, &source(), &baseline.root).expect("single-record clamp");
    let forced = Clamp { root: baseline.root.clone(), pso: scalar.clone(), single: None };
    let selected = Clamp {
        root: baseline.root.clone(),
        pso: baseline.pso.clone(),
        single: Some(Trial { mode: Mode::All, scalar: Some(scalar) }),
    };
    // Model an unavailable extra PSO before recording either variant.
    let probe = [(16, 16, 32, [2, 12, 1, 0, 0, 0], 1)];
    for mode in [Mode::All, Mode::Observe] {
        let unavailable = Clamp {
            root: baseline.root.clone(),
            pso: baseline.pso.clone(),
            single: Some(Trial { mode, scalar: None }),
        };
        assert!(std::ptr::eq(pipeline(&unavailable, &probe), &unavailable.pso));
    }
    let repeat = [(16, 16, 32, [2, 12, 1, 0, 129, 0], 1)];
    assert!(std::ptr::eq(pipeline(&selected, &repeat), &selected.pso));
    let arms = [baseline, forced, selected];
    let per_arm = cases.len() * SLOT;
    let total = per_arm * arms.len();
    let bytes = (total * 4) as u64;
    let mut upload_words = vec![POISON; per_arm + 2 * total];
    let mut expected = vec![POISON; 2 * total];
    let (arguments, initial) = upload_words.split_at_mut(per_arm);
    let (expected_args, expected_budget) = expected.split_at_mut(total);
    for arm in 0..arms.len() {
        for (i, &case) in cases.iter().enumerate() {
            let at = arm * per_arm + i * SLOT;
            case.prepare(
                &mut arguments[i * SLOT..][..SLOT],
                &mut initial[total + at..][..SLOT],
                &mut expected_args[at..][..SLOT],
                &mut expected_budget[at..][..SLOT],
            );
        }
    }

    let buffer = |size, heap| warp_heap_buffer(device, size, heap).expect("isolated clamp buffer");
    let upload = buffer((upload_words.len() * 4) as u64, D3D12_HEAP_TYPE_UPLOAD);
    let dst = buffer(bytes, D3D12_HEAP_TYPE_DEFAULT);
    let budget = buffer(bytes, D3D12_HEAP_TYPE_DEFAULT);
    let readback = buffer(2 * bytes, D3D12_HEAP_TYPE_READBACK);
    // SAFETY: all offsets address private, disjoint output slots with
    // initialized padding. Submission owns the resources and both PSOs
    // until the fence completes. No generated command is executed.
    unsafe {
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: kind, ..Default::default()
        }).expect("queue");
        let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).expect("allocator");
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, kind, &alloc, Some(&arms[0].pso)).expect("list");
        let mut ptr = std::ptr::null_mut();
        upload.Map(0, None, Some(&mut ptr)).expect("upload map");
        std::ptr::copy_nonoverlapping(upload_words.as_ptr(), ptr.cast::<u32>(), upload_words.len());
        upload.Unmap(0, None);
        let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let copy = D3D12_RESOURCE_STATE_COPY_DEST;
        let common = D3D12_RESOURCE_STATE_COMMON;
        list.ResourceBarrier(&[transition(&dst, common, copy), transition(&budget, common, copy)]);
        let init = (per_arm * 4) as u64;
        list.CopyBufferRegion(&dst, 0, &upload, init, bytes);
        list.CopyBufferRegion(&budget, 0, &upload, init + bytes, bytes);
        list.ResourceBarrier(&[transition(&dst, copy, uav), transition(&budget, copy, uav)]);
        for (arm, clamp) in arms.iter().enumerate() {
            for (i, case) in cases.iter().enumerate() {
                let slot = (i * SLOT * 4) as u64;
                let input = slot + (PREFIX * 4) as u64;
                let output = input + (arm * per_arm * 4) as u64;
                let stride = (case.words * 4) as u32;
                let count = case.count.map(|_| (&upload, slot));
                let flags = case.flags | u32::from(count.is_some());
                let pass = [(
                    upload.GetGPUVirtualAddress(), upload.GetGPUVirtualAddress(), dst.GetGPUVirtualAddress() + output,
                    [case.kind, stride, 1, input as u32, flags, if count.is_some() { slot as u32 } else { 0 }], 1,
                )];
                let wanted = if arm == 2 && case.kind == 2 {
                    clamp.single.as_ref().unwrap().scalar.as_ref().unwrap()
                } else {
                    &clamp.pso
                };
                assert!(std::ptr::eq(pipeline(clamp, &pass), wanted));
                assert!(record_clamp_at(
                    clamp, &list, (&dst, output), budget.GetGPUVirtualAddress() + output,
                    (&upload, input), count, (case.kind, stride, 1), case.flags,
                ));
            }
        }
        let source_state = D3D12_RESOURCE_STATE_COPY_SOURCE;
        list.ResourceBarrier(&[transition(&dst, uav, source_state), transition(&budget, uav, source_state)]);
        list.CopyBufferRegion(&readback, 0, &dst, 0, bytes);
        list.CopyBufferRegion(&readback, bytes, &budget, 0, bytes);
        list.Close().expect("close clamp list");
        let (readback, ..) = submit(device, &queue, &alloc, &list, (readback, upload, dst, budget, arms));
        readback.Map(0, None, Some(&mut ptr)).expect("readback map");
        let actual = std::slice::from_raw_parts(ptr.cast::<u32>(), expected.len());
        let wrong = actual.iter().zip(&expected).enumerate()
            .find_map(|(i, (&got, &want))| (got != want).then_some((i, got, want)));
        readback.Unmap(0, None);
        assert_eq!(wrong, None, "clamp comparison on {kind:?}");
    }
}

#[test]
#[ignore = "requires a D3D12 software device"]
fn warp_matches_scalar_and_selected_clamps_to_groups_and_cpu() {
    let device = warp().expect("WARP adapter");
    let records = cases();
    assert_eq!(records.len(), 414);
    for kind in [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COMPUTE] {
        verify(&device, kind, &records);
    }
    eprintln!("WARP clamp verified 414 cases on two queues for three paths");
}
