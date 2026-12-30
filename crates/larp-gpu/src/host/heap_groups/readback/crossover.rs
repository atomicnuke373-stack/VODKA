//! Offscreen, single-source crossover. No queue contention, alias views,
//! per-frame recording costs or waits for other work are modeled here.

use super::*;
use std::mem::{ManuallyDrop, size_of_val};
use std::time::{Duration, Instant};
use windows::core::Interface;

const WARM: usize = 2;
const SAMPLES: usize = 10;
const LIMIT: usize = 8 << 20;
const MIX: &[usize] = &[64, 64, 128, 64, 256, 64, 2048, 64, 64, 128, 256, 64, 512, 64, 8192, 64];
type Shader = (ID3D12RootSignature, ID3D12PipelineState);

struct Data {
    upload: ID3D12Resource,
    source: u64,
    poison: u64,
    expected: Vec<u32>,
    entries: Vec<ScatterEntry>,
    jobs: Vec<Dispatch>,
}

fn data(device: &ID3D12Device, n: usize, sizes: &[usize]) -> Data {
    // The table and data share one immutable upload. Deliberately use
    // different gaps in the source and destination to catch offset errors.
    let mut upload = vec![0u32; (n * 4).next_multiple_of(64)];
    let source = (upload.len() * 4) as u64;
    let mut expected = vec![POISON; 16];
    let mut entries = Vec::with_capacity(n);
    for (i, &bytes) in sizes.iter().cycle().take(n).enumerate() {
        assert!(bytes.is_multiple_of(64) && (64..=16384).contains(&bytes));
        upload.extend([0xade0_0002; 4]);
        let first = expected.len();
        entries.push(ScatterEntry {
            src_off: (upload.len() * 4) as u32 - source as u32,
            dst_off: (first * 4) as u32,
            len_dw: (bytes / 4) as u32,
            _pad: 0,
        });
        expected.extend((0..bytes / 4).map(|k| ((i as u32) << 16 | k as u32) ^ 0x512e_cafe));
        upload.extend_from_slice(&expected[first..]);
        expected.extend([POISON; 16]);
    }
    let mut jobs = Vec::new();
    pages(&mut entries, 0, Mode::Mixed, |job, page| {
        let at = job.constants[0] as usize * 4;
        for (out, e) in upload[at..].chunks_exact_mut(4).zip(page) {
            out.copy_from_slice(&[e.src_off, e.dst_off, e.len_dw, e._pad]);
        }
        jobs.push(job);
    });
    let poison = (upload.len() * 4) as u64;
    upload.resize(upload.len() + expected.len(), POISON);
    let src = warp_heap_buffer(device, (upload.len() * 4) as u64, D3D12_HEAP_TYPE_UPLOAD).expect("upload");
    // SAFETY: exactly the mapped buffer length, before any GPU access.
    unsafe {
        let mut ptr = std::ptr::null_mut();
        src.Map(0, None, Some(&mut ptr)).unwrap();
        std::ptr::copy_nonoverlapping(upload.as_ptr(), ptr.cast::<u32>(), upload.len());
        src.Unmap(0, None);
    }
    Data { upload: src, source, poison, expected, entries, jobs }
}

#[derive(Clone)]
struct Lane {
    queue: ID3D12CommandQueue,
    kind: D3D12_COMMAND_LIST_TYPE,
    clock: Option<(ID3D12QueryHeap, u64)>,
}

fn lane(device: &ID3D12Device, kind: D3D12_COMMAND_LIST_TYPE) -> Lane {
    // SAFETY: new queues on the host device. COPY timestamp support is
    // optional and requires a different query heap from DIRECT.
    unsafe {
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: kind, ..Default::default()
        }).expect("local queue");
        let clock = (|| {
            let ty = if kind == D3D12_COMMAND_LIST_TYPE_COPY {
                let mut opts = D3D12_FEATURE_DATA_D3D12_OPTIONS3::default();
                device.CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS3, (&raw mut opts).cast(), size_of_val(&opts) as u32,
                ).ok()?;
                if !opts.CopyQueueTimestampQueriesSupported.as_bool() {
                    return None;
                }
                D3D12_QUERY_HEAP_TYPE_COPY_QUEUE_TIMESTAMP
            } else {
                D3D12_QUERY_HEAP_TYPE_TIMESTAMP
            };
            let hz = queue.GetTimestampFrequency().ok().filter(|&v| v > 0)?;
            let mut heap = None;
            device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC {
                Type: ty, Count: 2, NodeMask: 0,
            }, &mut heap).ok()?;
            Some((heap?, hz))
        })();
        Lane { queue, kind, clock }
    }
}

struct Replay {
    lane: Lane,
    commands: [Option<ID3D12CommandList>; 3],
    _allocator: ID3D12CommandAllocator,
    _dst: ID3D12Resource,
    back: ID3D12Resource,
    fence: ID3D12Fence,
}

fn record(device: &ID3D12Device, lane: &Lane, shader: &Shader, data: &Data) -> Replay {
    let bytes = (data.expected.len() * 4) as u64;
    let dst = warp_heap_buffer(device, bytes, D3D12_HEAP_TYPE_DEFAULT).expect("output");
    let back = warp_heap_buffer(device, bytes + 16, D3D12_HEAP_TYPE_READBACK).expect("readback");
    let common = D3D12_RESOURCE_STATE_COMMON;
    let copy = D3D12_RESOURCE_STATE_COPY_DEST;
    let read = D3D12_RESOURCE_STATE_COPY_SOURCE;
    let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    // SAFETY: lists are closed one at a time on a fresh allocator. Each
    // begins and ends in COMMON. All destinations are disjoint, within
    // the output allocation, and all root addresses are buffer addresses.
    unsafe {
        let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(lane.kind).unwrap();
        let open = || -> ID3D12GraphicsCommandList {
            device.CreateCommandList(0, lane.kind, &alloc, None).unwrap()
        };
        let init = open();
        init.CopyBufferRegion(&dst, 0, &data.upload, data.poison, bytes);
        init.ResourceBarrier(&[transition(&dst, copy, common)]);
        init.Close().unwrap();

        let work = open();
        let mark = |i| {
            if let Some((heap, _)) = &lane.clock {
                work.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, i);
            }
        };
        mark(0);
        if lane.kind == D3D12_COMMAND_LIST_TYPE_DIRECT {
            work.ResourceBarrier(&[transition(&dst, common, uav)]);
            work.SetComputeRootSignature(&shader.0);
            work.SetPipelineState(&shader.1);
            let table = data.upload.GetGPUVirtualAddress();
            work.SetComputeRootShaderResourceView(1, table);
            work.SetComputeRootShaderResourceView(2, table + data.source);
            work.SetComputeRootUnorderedAccessView(3, dst.GetGPUVirtualAddress());
            for job in &data.jobs {
                job.record(&work);
            }
            work.ResourceBarrier(&[transition(&dst, uav, common)]);
        } else {
            // Match the copy path's implicit COPY_DEST promotion and
            // explicit return to COMMON after the final disjoint write.
            for e in &data.entries {
                work.CopyBufferRegion(&dst, e.dst_off as u64, &data.upload,
                    data.source + e.src_off as u64, e.len_dw as u64 * 4);
            }
            work.ResourceBarrier(&[transition(&dst, copy, common)]);
        }
        mark(1);
        if let Some((heap, _)) = &lane.clock {
            work.ResolveQueryData(heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &back, bytes);
        }
        work.Close().unwrap();

        let check = open();
        check.CopyBufferRegion(&back, 0, &dst, 0, bytes);
        check.ResourceBarrier(&[transition(&dst, read, common)]);
        check.Close().unwrap();
        Replay {
            lane: lane.clone(),
            commands: [init, work, check].map(|list| Some(list.cast().unwrap())),
            _allocator: alloc, _dst: dst, back,
            fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap(),
        }
    }
}

fn measure(device: &ID3D12Device, lanes: &[Lane; 2], shader: &Shader, data: &Data) -> [f64; 2] {
    let runs = lanes.each_ref().map(|lane| record(device, lane, shader, data));
    let bytes = data.expected.len() * 4;
    let mut samples = [[0.0; SAMPLES]; 2];
    // As in device_test::submit, never drop possibly live objects on
    // failed Signal, timeout or removal. The host device is process-wide.
    let pinned = ManuallyDrop::new((runs, data.upload.clone(), shader.0.clone(), shader.1.clone()));
    for cycle in 0..WARM + SAMPLES {
        let verify = cycle == 0;
        let serial = cycle as u64 + 1;
        // One completed submission at a time. Alternate AB/BA, including
        // both warm-ups. Only the first run brackets work with fill/check.
        for i in [cycle % 2, 1 - cycle % 2] {
            let run = &pinned.0[i];
            let commands = if verify { &run.commands[..] } else { &run.commands[1..2] };
            // SAFETY: each closed list belongs to its private queue type,
            // no list is reused before completion, and the readback is
            // mapped only after the matching fence has completed.
            unsafe {
                let start = Instant::now();
                run.lane.queue.ExecuteCommandLists(commands);
                run.lane.queue.Signal(&run.fence, serial).expect("signal crossover");
                loop {
                    let done = run.fence.GetCompletedValue();
                    if done == serial {
                        break;
                    }
                    assert!(done < serial, "device removed or unexpected fence value {done}");
                    let elapsed = start.elapsed();
                    assert!(elapsed < Duration::from_secs(3), "crossover fence timeout");
                    if elapsed < Duration::from_micros(100) {
                        std::hint::spin_loop();
                    } else {
                        std::thread::yield_now();
                    }
                }
                let mut us = start.elapsed().as_secs_f64() * 1e6;
                device.GetDeviceRemovedReason().expect("crossover device status");
                if verify || run.lane.clock.is_some() {
                    let mut ptr = std::ptr::null_mut();
                    let range = D3D12_RANGE {
                        Begin: if verify { 0 } else { bytes },
                        End: bytes + if run.lane.clock.is_some() { 16 } else { 0 },
                    };
                    run.back.Map(0, Some(&range), Some(&mut ptr)).unwrap();
                    let mismatch = if verify {
                        let got = std::slice::from_raw_parts(ptr.cast::<u32>(), data.expected.len());
                        got.iter().zip(&data.expected).position(|(a, b)| a != b)
                    } else {
                        None
                    };
                    let times = run.lane.clock.as_ref().map(|(_, hz)| {
                        let stamp = ptr.cast::<u8>().add(bytes).cast::<u64>();
                        (*stamp, *stamp.add(1), *hz)
                    });
                    run.back.Unmap(0, Some(&D3D12_RANGE::default()));
                    assert_eq!(mismatch, None, "data or poison mismatch on {:?}", run.lane.kind);
                    if let Some((a, b, hz)) = times {
                        us = b.checked_sub(a).expect("backwards GPU timestamps") as f64 * 1e6 / hz as f64;
                    }
                }
                if cycle >= WARM {
                    samples[i][cycle - WARM] = us;
                }
            }
        }
    }
    drop(ManuallyDrop::into_inner(pinned));
    samples.map(|mut values| {
        values.sort_unstable_by(f64::total_cmp);
        (values[SAMPLES / 2 - 1] + values[SAMPLES / 2]) / 2.0
    })
}

#[test]
#[ignore = "run alone on native D3D12 with VODKA_TEST_HEAP_CROSSOVER=1"]
fn native_heap_mixed_copy_crossover() {
    assert_eq!(std::env::var("VODKA_TEST_HEAP_CROSSOVER").as_deref(), Ok("1"));
    assert!(std::env::var_os("VODKA_TEST_WARP").is_none() && !crate::vendor::runs_under_wine());
    let device = &crate::host::host().expect("native D3D12 host").device;
    let (shader, used) = build(Mode::Mixed, |src, words| make_heap_scatter(device, src, words)).unwrap();
    assert_eq!(used, Mode::Mixed, "no fallback shader in the comparison");
    let mut lanes = [lane(device, D3D12_COMMAND_LIST_TYPE_DIRECT), lane(device, D3D12_COMMAND_LIST_TYPE_COPY)];
    let timer = if lanes.iter().all(|lane| lane.clock.is_some()) {
        "gpu"
    } else {
        for lane in &mut lanes {
            lane.clock = None;
        }
        "wall_execute_through_fence"
    };
    eprintln!("heap crossover timer={timer} samples={SAMPLES} warm={WARM} direct=Mixed copy=CopyBufferRegion");
    let start = Instant::now();
    for size in [64, 128, 256, 512, 1024, 2048, 8192, 16384, 0] {
        let sizes = if size == 0 { MIX } else { std::slice::from_ref(&size) };
        let label = if size == 0 { "mixed".to_string() } else { size.to_string() };
        for n in [16, 32, 64, 128, 256, 512, 1024, 2048, 4096] {
            let payload = sizes.iter().sum::<usize>() * (n / sizes.len());
            if payload > LIMIT {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(25), "crossover time budget exhausted");
            let data = data(device, n, sizes);
            let groups = data.jobs.iter().map(|job| job.groups).sum::<u32>();
            let [scatter, copy] = measure(device, &lanes, &shader, &data);
            eprintln!("heap crossover timer={timer} entries={n} bytes_each={label} payload={payload} \
                groups={groups} mixed_median_us={scatter:.3} copy_median_us={copy:.3}");
        }
    }
}
