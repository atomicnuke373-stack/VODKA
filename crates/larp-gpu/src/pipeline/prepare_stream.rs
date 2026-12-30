//! Extend the one closed mesh stream constructed by Host::mesh_pipeline_with.
//! Other streams, non-mesh checks and any descriptor already carrying cached
//! state stay on the original path. No translator, root or shader changes.
use super::{OFFLINE, create_inner};
use super::super::{Sub, cached_pso};
use crate::pipeline::{blobs, prepare_blobs as cache};
use larp_shader::{HwStage, emit::host::PipelineDesc};
use std::mem::{MaybeUninit, offset_of};
use windows::Win32::Graphics::{Direct3D12::*, Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC}};
use windows::core::Result;

// Exactly the subobjects in emit/host.rs, used only for layout. Never turn
// the originating allocation into a reference of another type or take
// ownership of its root, shaders or uninitialised padding.
#[repr(C)]
struct Mesh {
    root: Sub<*mut std::ffi::c_void>,
    ms: Sub<D3D12_SHADER_BYTECODE>,
    ps: Sub<D3D12_SHADER_BYTECODE>,
    blend: Sub<D3D12_BLEND_DESC>,
    mask: Sub<u32>,
    raster: Sub<D3D12_RASTERIZER_DESC>,
    depth: Sub<D3D12_DEPTH_STENCIL_DESC>,
    targets: Sub<D3D12_RT_FORMAT_ARRAY>,
    dsv: Sub<DXGI_FORMAT>,
    samples: Sub<DXGI_SAMPLE_DESC>,
}

const TAGS: [(usize, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE); 10] = [
    (offset_of!(Mesh, root), D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE),
    (offset_of!(Mesh, ms), D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS),
    (offset_of!(Mesh, ps), D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS),
    (offset_of!(Mesh, blend), D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND),
    (offset_of!(Mesh, mask), D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK),
    (offset_of!(Mesh, raster), D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER),
    (offset_of!(Mesh, depth), D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL),
    (offset_of!(Mesh, targets), D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS),
    (offset_of!(Mesh, dsv), D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT),
    (offset_of!(Mesh, samples), D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC),
];

#[repr(C)]
struct Appended {
    original: MaybeUninit<Mesh>,
    topology: Sub<D3D12_PRIMITIVE_TOPOLOGY_TYPE>,
    cached: Sub<D3D12_CACHED_PIPELINE_STATE>,
}

const _: () = {
    assert!(align_of::<Mesh>() == size_of::<usize>());
    assert!(offset_of!(Appended, topology) == size_of::<Mesh>());
    assert!(offset_of!(Appended, cached) == size_of::<Mesh>() + size_of::<Sub<D3D12_PRIMITIVE_TOPOLOGY_TYPE>>());
    assert!(size_of::<Appended>() == offset_of!(Appended, cached) + size_of::<Sub<D3D12_CACHED_PIPELINE_STATE>>());
};

// SAFETY: caller supplies a readable, valid D3D12 stream and retains all
// referenced data through the synchronous call. Test each tag before stepping
// past its body. Never treat padding as initialised bytes.
unsafe fn exact(desc: &D3D12_PIPELINE_STATE_STREAM_DESC) -> bool {
    let ptr = desc.pPipelineStateSubobjectStream.cast::<u8>();
    if desc.SizeInBytes != size_of::<Mesh>() || ptr.is_null() || !ptr.cast::<Mesh>().is_aligned() {
        return false;
    }
    for (offset, expected) in TAGS {
        // SAFETY: preceding tags matched in order, so this is the next tag.
        let tag = unsafe { ptr.add(offset).cast::<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE>().read() };
        if tag != expected {
            return false;
        }
    }
    true
}

// SAFETY: desc is an exact, live stream as above. Forward the original
// descriptor unchanged on a cache miss and on any driver retry.
unsafe fn with_blob<T>(
    desc: &D3D12_PIPELINE_STATE_STREAM_DESC, bytes: Option<&[u8]>,
    call: impl FnOnce(&D3D12_PIPELINE_STATE_STREAM_DESC) -> T,
) -> T {
    let Some(bytes) = bytes.filter(|v| !v.is_empty()) else { return call(desc) };
    let mut full = Appended {
        original: MaybeUninit::uninit(),
        // Mesh translation accepts triangles only (emit/lower.rs). The live
        // mesh stream spells this out. The offline stream omits it. On Agility
        // 620 an immediate GetCachedBlob round trip without that explicit
        // subobject fails validation (message 887). Supply it on a load only.
        topology: Sub(
            D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
            D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        ),
        cached: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO, cached_pso(Some(bytes))),
    };
    // SAFETY: copy the full representation into separate aligned storage.
    // The original owns all resources through call. No Rust field read or drop.
    unsafe {
        std::ptr::copy_nonoverlapping(
            desc.pPipelineStateSubobjectStream.cast::<MaybeUninit<u8>>(),
            full.original.as_mut_ptr().cast::<MaybeUninit<u8>>(),
            size_of::<Mesh>(),
        );
    }
    call(&D3D12_PIPELINE_STATE_STREAM_DESC {
        SizeInBytes: size_of::<Appended>(),
        pPipelineStateSubobjectStream: (&raw mut full).cast(),
    })
}

/// # Safety
/// Only for the valid mesh stream borrowed by the offline host creator.
pub(super) unsafe fn try_create(
    device: &ID3D12Device2, desc: &D3D12_PIPELINE_STATE_STREAM_DESC,
) -> Option<Result<ID3D12PipelineState>> {
    if !matches!(OFFLINE.get(), Some((_, HwStage::Ms))) {
        return None;
    }
    let name = cache::name("mesh")?;
    // SAFETY: forwarded from the offline creator. Unknown layouts fail closed.
    if !unsafe { exact(desc) } {
        return None;
    }
    Some(blobs::pipeline(&name, "mesh", |attempt| {
        // SAFETY: the exact stream, device, shader pointers, root and
        // optional validated blob remain live for the synchronous call.
        let before = std::time::Instant::now();
        let result = unsafe {
            with_blob(desc, attempt.cached, |d| create_inner(PipelineDesc::Stream(device, d), None, "offline"))
        };
        cache::attempt(cache::Descriptor::Mesh, attempt.cached.is_some(), result.is_ok(), before.elapsed());
        result
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[repr(C, align(8))]
    struct Fixture([u8; size_of::<Mesh>()]);

    impl Fixture {
        fn valid() -> Self {
            let mut data = Self([0x5a; size_of::<Mesh>()]);
            for (offset, tag) in TAGS {
                data.0[offset..offset + 4].copy_from_slice(&tag.0.to_ne_bytes());
            }
            data
        }

        fn desc(&mut self) -> D3D12_PIPELINE_STATE_STREAM_DESC {
            D3D12_PIPELINE_STATE_STREAM_DESC {
                SizeInBytes: self.0.len(),
                pPipelineStateSubobjectStream: self.0.as_mut_ptr().cast(),
            }
        }
    }

    #[test]
    fn offline_mesh_refuses_wrong_layout_or_an_existing_cached_subobject() {
        let mut v = Fixture::valid();
        let d = v.desc();
        // SAFETY: every tag is explicitly initialized. No objects are used.
        assert!(unsafe { exact(&d) });
        for (offset, _) in TAGS {
            let mut copy = Fixture::valid();
            copy.0[offset..offset + 4].copy_from_slice(&D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO.0.to_ne_bytes());
            assert!(!unsafe { exact(&copy.desc()) });
        }
        let mut wrong = d;
        for size in [0, size_of::<Mesh>() - 1, size_of::<Mesh>() + 1, size_of::<Appended>()] {
            wrong.SizeInBytes = size;
            // SAFETY: rejected on size before reading any tags.
            assert!(!unsafe { exact(&wrong) });
        }
        wrong.SizeInBytes = size_of::<Mesh>();
        wrong.pPipelineStateSubobjectStream = std::ptr::null_mut();
        assert!(!unsafe { exact(&wrong) });
        wrong.pPipelineStateSubobjectStream = v.0.as_mut_ptr().wrapping_add(1).cast();
        assert!(!unsafe { exact(&wrong) });
    }

    #[test]
    fn offline_mesh_borrows_all_bytes_and_adds_explicit_topology_and_cache_only_on_load() {
        let mut v = Fixture::valid();
        let d = v.desc();
        let before = v.0;
        let data = [1u8, 5, 8, 9, 2];
        // SAFETY: the mock only inspects the initialized payload and trailer.
        for c in [None, Some(&[][..]), Some(data.as_slice()), None] {
            unsafe {
                with_blob(&d, c, |attempt| {
                    let p = attempt.pPipelineStateSubobjectStream;
                    assert!(p.cast::<Mesh>().is_aligned());
                    assert_eq!(std::slice::from_raw_parts(p.cast::<u8>(), before.len()), before);
                    match c.filter(|x| !x.is_empty()) {
                        None => {
                            assert!(std::ptr::eq(attempt, &d));
                            assert_eq!(attempt.SizeInBytes, size_of::<Mesh>());
                        }
                        Some(blob) => {
                            assert_ne!(p, d.pPipelineStateSubobjectStream);
                            assert_eq!(attempt.SizeInBytes, size_of::<Appended>());
                            let topology = p.cast::<u8>().add(before.len()).cast::<Sub<D3D12_PRIMITIVE_TOPOLOGY_TYPE>>();
                            assert!(topology.is_aligned());
                            assert_eq!((*topology).0, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY);
                            assert_eq!((*topology).1, D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE);
                            let tail = topology.add(1).cast::<Sub<D3D12_CACHED_PIPELINE_STATE>>();
                            assert!(tail.is_aligned());
                            let sub = &*tail;
                            assert_eq!(sub.0, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO);
                            assert_eq!(sub.1.pCachedBlob, blob.as_ptr().cast());
                            assert_eq!(sub.1.CachedBlobSizeInBytes, blob.len());
                        }
                    }
                });
            }
        }
        assert_eq!(v.0, before);
    }
}
