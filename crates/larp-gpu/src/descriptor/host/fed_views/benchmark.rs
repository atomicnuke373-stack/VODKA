//! Private CPU call-cost experiment only. Two separately populated CPU
//! slots name the same raw view. The live pool has only one such slot.
//! This does not assume duplicate source ranges are legal or charge the
//! test for constructing a second source on a pool miss.

use std::mem::ManuallyDrop;
use std::time::Instant;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_TYPELESS;
use windows::core::s;

use super::super::{ViewShadow, cpu_srv_storage};
use crate::device_test::{submit, warp_heap_buffer};
use crate::host::{compile, root_param_descriptor, root_signature_from_params, transition};

const KIND: D3D12_DESCRIPTOR_HEAP_TYPE = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
const N: u32 = 512;
const WORDS: usize = N as usize * 8 + 8; // one guard vector at either end
const BYTES: u64 = WORDS as u64 * 4;
const POISON: u32 = 0xcdcd_cdcd;
const WARM: usize = 4;
const SAMPLES: usize = 20;
const PASSES: usize = 16;

use crate::device_test::local_device as device;

const READ: &str = r#"
ByteAddressBuffer visible : register(t0);
ByteAddressBuffer mirror : register(t1);
RWByteAddressBuffer result : register(u0);
[numthreads(1,1,1)] void main() {
    result.Store4(0, mirror.Load4(0));
    result.Store4(16, visible.Load4(0));
}
"#;

fn pipeline(device: &ID3D12Device) -> (ID3D12RootSignature, ID3D12PipelineState) {
    let range = D3D12_DESCRIPTOR_RANGE {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV, NumDescriptors: 2, ..Default::default()
    };
    let table = D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: &range },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let root = root_signature_from_params(device, &[table, root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)])
        .expect("readback root");
    let code = compile(READ, s!("main"), s!("cs_5_1")).expect("readback shader");
    let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
        pRootSignature: ManuallyDrop::new(Some(root.clone())),
        CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
        ..Default::default()
    };
    // SAFETY: both inputs outlive the synchronous call.
    let result = unsafe { device.CreateComputePipelineState::<ID3D12PipelineState>(&desc) };
    drop(ManuallyDrop::into_inner(desc.pRootSignature));
    (root, result.expect("readback pipeline"))
}

type Handle = D3D12_CPU_DESCRIPTOR_HANDLE;
struct Pair {
    src: [Handle; 2],
    dst: [Handle; 2],
}

#[derive(Clone)]
struct Fixture {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    upload: ID3D12Resource,
    sources: ViewShadow,
    shadow: ViewShadow,
    visible: ID3D12DescriptorHeap,
    stride: usize,
}

impl Fixture {
    fn new() -> Self {
        let device = device().expect("native 10de:2c05");
        let (root, pso) = pipeline(&device);
        let upload = warp_heap_buffer(&device, BYTES * 2, D3D12_HEAP_TYPE_UPLOAD).expect("upload");
        let sources = cpu_srv_storage(&device, 2 * N + 1).expect("two distinct source descriptors per pair");
        let shadow = cpu_srv_storage(&device, N).expect("CPU-only shadow");
        let mut data = [POISON; WORDS * 2];
        for (i, word) in data[4..WORDS - 4].iter_mut().enumerate() {
            *word = 0x4100_0000 + i as u32;
        }
        // SAFETY: the upload has room for the data and an equally sized
        // poison block. No GPU work starts before the upload is unmapped.
        unsafe {
            let mut ptr = std::ptr::null_mut();
            upload.Map(0, Some(&D3D12_RANGE::default()), Some(&mut ptr)).expect("upload map");
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u32>(), data.len());
            upload.Unmap(0, None);
            let stride = device.GetDescriptorHandleIncrementSize(KIND) as usize;
            let visible = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: KIND, NumDescriptors: 2 * N, Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, NodeMask: 0,
            }).expect("visible view heap");
            let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default()
            }).expect("test queue");
            Self { device, queue, root, pso, upload, sources, shadow, visible, stride }
        }
    }

    fn source(&self, index: u32, word: u32) {
        assert!(index <= 2 * N && word.is_multiple_of(4) && word as usize + 4 <= WORDS);
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV {
                    FirstElement: u64::from(word), NumElements: 4,
                    StructureByteStride: 0, Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                },
            },
        };
        // SAFETY: private CPU heap and aligned 16-byte view of the held upload.
        unsafe { self.device.CreateShaderResourceView(&self.upload, Some(&desc), self.sources.at(index)) };
    }

    fn cases(&self, twins: bool) -> (Vec<Pair>, Vec<u32>) {
        let mut expected = vec![POISON; WORDS];
        self.source(2 * N, 0);
        // SAFETY: even slots are visible destinations. Odd slots are
        // reserved for the subsequent independent shadow readback.
        let first = unsafe { self.visible.GetCPUDescriptorHandleForHeapStart() }.ptr;
        let pairs = (0..N).map(|i| {
            for side in 0..2 {
                let word = 4 + 8 * i + if twins { 0 } else { 4 * side };
                self.source(2 * i + side, word);
                for j in 0..4 {
                    expected[(4 + 8 * i + 4 * side + j) as usize] = 0x4100_0000 + word - 4 + j;
                }
            }
            Pair {
                src: [self.sources.at(2 * i), self.sources.at(2 * i + 1)],
                dst: [self.shadow.at(i), Handle { ptr: first + (2 * i) as usize * self.stride }],
            }
        }).collect();
        (pairs, expected)
    }

    fn measure<const PAIRED: bool>(&self, pairs: &[Pair]) -> f64 {
        // SAFETY: all previous GPU reads have finished. Every source slot
        // is defined, CPU-only and disjoint from both private destinations.
        // Each range has length one, including the two distinct sources.
        unsafe {
            for pair in pairs {
                for dst in pair.dst {
                    self.device.CopyDescriptorsSimple(1, dst, self.sources.at(2 * N), KIND);
                }
            }
            let start = Instant::now();
            for _ in 0..PASSES {
                for pair in pairs {
                    if PAIRED {
                        self.device.CopyDescriptors(2, pair.dst.as_ptr(), None, 2, pair.src.as_ptr(), None, KIND);
                    } else {
                        self.device.CopyDescriptorsSimple(1, pair.dst[0], pair.src[0], KIND);
                        self.device.CopyDescriptorsSimple(1, pair.dst[1], pair.src[1], KIND);
                    }
                }
            }
            start.elapsed().as_secs_f64() * 1e9 / (pairs.len() * PASSES) as f64
        }
    }

    fn verify(&self, expected: &[u32]) {
        let device = &self.device;
        let output = warp_heap_buffer(device, BYTES, D3D12_HEAP_TYPE_DEFAULT).expect("result UAV");
        let back = warp_heap_buffer(device, BYTES, D3D12_HEAP_TYPE_READBACK).expect("readback");
        let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
        // SAFETY: odd visible slots are a disjoint mirror of the shadow.
        // Each dispatch writes a separate 32-byte range between the guards.
        // Pin every referenced object until this private queue is fenced.
        unsafe {
            let first = self.visible.GetCPUDescriptorHandleForHeapStart().ptr;
            for i in 0..N {
                let dst = Handle { ptr: first + (2 * i + 1) as usize * self.stride };
                device.CopyDescriptorsSimple(1, dst, self.shadow.at(i), KIND);
            }
            let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).expect("allocator");
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &alloc, Some(&self.pso)).expect("list");
            let copy = D3D12_RESOURCE_STATE_COPY_DEST;
            let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
            list.ResourceBarrier(&[transition(&output, D3D12_RESOURCE_STATE_COMMON, copy)]);
            list.CopyBufferRegion(&output, 0, &self.upload, BYTES, BYTES);
            list.ResourceBarrier(&[transition(&output, copy, uav)]);
            list.SetDescriptorHeaps(&[Some(self.visible.clone())]);
            list.SetComputeRootSignature(&self.root);
            let gpu = self.visible.GetGPUDescriptorHandleForHeapStart().ptr;
            for i in 0..u64::from(N) {
                list.SetComputeRootDescriptorTable(0, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu + 2 * i * self.stride as u64 });
                list.SetComputeRootUnorderedAccessView(1, output.GetGPUVirtualAddress() + 16 + 32 * i);
                list.Dispatch(1, 1, 1);
            }
            list.ResourceBarrier(&[transition(&output, uav, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            list.CopyBufferRegion(&back, 0, &output, 0, BYTES);
            list.Close().expect("close readback list");
            let (back, ..) = submit(device, &self.queue, &alloc, &list, (back, output, self.clone()));
            let mut ptr = std::ptr::null_mut();
            back.Map(0, None, Some(&mut ptr)).expect("map readback");
            let words = std::slice::from_raw_parts(ptr.cast::<u32>(), WORDS);
            let mismatch = words.iter().zip(expected).enumerate()
                .find_map(|(i, (&got, &want))| (got != want).then_some((i, got, want)));
            back.Unmap(0, Some(&D3D12_RANGE::default()));
            assert_eq!(mismatch, None, "raw SRV pair or poison guard changed");
        }
    }
}

#[test]
#[ignore = "run alone on native 10de:2c05 with LARP_DESCRIPTOR_REUSE=verified"]
fn native_fed_source_descriptor_copy_pair() {
    assert_eq!(std::env::var("LARP_DESCRIPTOR_REUSE").as_deref(), Ok("verified"));
    assert!(std::env::var_os("VODKA_TEST_WARP").is_none() && !crate::vendor::runs_under_wine());
    let fixture = Fixture::new();
    // Detect a swapped source or destination before measuring two
    // independently defined descriptors of the same view.
    let (distinct, expected) = fixture.cases(false);
    fixture.measure::<false>(&distinct);
    fixture.verify(&expected);
    fixture.measure::<true>(&distinct);
    fixture.verify(&expected);
    let (twins, expected) = fixture.cases(true);
    let mut samples = [[0.0; SAMPLES]; 2];
    for cycle in 0..WARM + SAMPLES {
        for arm in [cycle % 2, 1 - cycle % 2] {
            let ns = if arm == 0 { fixture.measure::<false>(&twins) } else { fixture.measure::<true>(&twins) };
            fixture.verify(&expected);
            if cycle >= WARM {
                samples[arm][cycle - WARM] = ns;
            }
        }
    }
    for (name, mut values) in ["two_simple", "paired"].into_iter().zip(samples) {
        values.sort_unstable_by(f64::total_cmp);
        let median = (values[SAMPLES / 2 - 1] + values[SAMPLES / 2]) / 2.0;
        let p95 = values[SAMPLES * 95 / 100 - 1];
        eprintln!("fed descriptors arm={name} pairs={N} passes={PASSES} warm={WARM} samples={SAMPLES} \
            median_ns_pair={median:.3} p95_ns_pair={p95:.3} readback=verified");
    }
}
