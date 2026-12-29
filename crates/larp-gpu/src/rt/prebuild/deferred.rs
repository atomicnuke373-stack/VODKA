//! Avoid building a temporary array just to look up a BLAS size.
//! Only address presence is projected. Actual driver calls get the
//! ordinary fully adjusted descriptions. Never patch a live job.

use super::super::{Job, PERFORM_UPDATE, Ready, SizingGeometry, geom_signature_with, host_inputs, sizing_geometries};
use super::{Geometry, Info, Inputs, MAX_TRIANGLES, Memo, Site, shape_with};
use windows::Win32::Graphics::Direct3D12::D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES;

fn select(native: bool, hardware: bool, clean: bool, mixed: bool) -> bool {
    native && hardware && clean && !mixed
}

pub(super) fn allowed() -> bool {
    let mixed = ["VODKA_TEST_JOINT", "VODKA_TEST_RT_DECODE_PACK", "VODKA_TEST_RT_DECODE_COUNTS"]
        .into_iter()
        .any(|key| std::env::var_os(key).is_some());
    select(
        cfg!(target_os = "windows") && !crate::host::on_wine(),
        std::env::var("LARP_RT").as_deref() == Ok("hardware"),
        std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
        mixed || crate::joint::active(),
    )
}

// Each byte augments only its own descriptor. OR preserves any addresses
// that were already present before the late buffer bindings.
struct Presence([u8; MAX_TRIANGLES]);

impl Presence {
    fn from_job(job: &Job, stand_in: u64) -> Option<Self> {
        let count = job.geometries.len();
        if stand_in == 0 || job.top || count != job.count as usize || !(1..=MAX_TRIANGLES).contains(&count)
            || (job.transforms.is_empty() && job.decodes.is_empty() && job.positions.is_empty())
        {
            return None;
        }
        let mut bits = [0; MAX_TRIANGLES];
        let live = &mut bits[..count];
        for item in &job.transforms {
            *live.get_mut(item.0)? |= 1;
        }
        for item in &job.decodes {
            *live.get_mut(item.0)? |= 2;
        }
        for item in &job.positions {
            *live.get_mut(item.0)? |= 4;
        }
        job.geometries.iter().all(|g| g.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES).then_some(Self(bits))
    }
}

#[cfg(feature = "diagnostics")]
#[derive(Default)]
pub(super) struct Totals {
    requests: super::Counter,
    materialized: super::Counter,
    avoided_bytes: super::Counter,
}

#[cfg(feature = "diagnostics")]
impl Totals {
    pub(super) fn report(&self, site: &str) {
        use std::sync::atomic::Ordering::Relaxed;
        let requests = self.requests.0.load(Relaxed);
        if requests != 0 {
            tracing::debug!(
                site, requests, materialized = self.materialized.0.load(Relaxed),
                avoided_bytes = self.avoided_bytes.0.load(Relaxed),
                "RT prebuild descriptor copies"
            );
        }
    }
}

fn size(
    memo: &Memo, job: &Job, stand_in: u64, healthy: impl Fn() -> bool,
    driver: impl FnOnce(&Inputs, &[Geometry]) -> Info,
) -> Option<(Info, u64)> {
    if !memo.defer {
        return None;
    }
    let pending = Presence::from_job(job, stand_in)?;
    let flags = job.flags & !PERFORM_UPDATE;
    let inputs = host_inputs(false, flags, job.count, &job.geometries, 0);
    let signature = geom_signature_with(false, job.count, &job.geometries, |i| pending.0[i] & 1 != 0);
    #[cfg(feature = "diagnostics")]
    let mut copied = false;
    let info = memo.query_with(
        &inputs,
        Site::Job,
        || shape_with(&inputs, &job.geometries, |i| u32::from(pending.0[i])),
        healthy,
        |timer| {
            // Miss, validation sample or bypass. No pointer into the
            // original slice can reach the driver through this call.
            let mut adjusted = SizingGeometry::new();
            let geometries = sizing_geometries(job, stand_in, &mut adjusted);
            let actual = host_inputs(false, flags, job.count, geometries, 0);
            #[cfg(feature = "diagnostics")]
            {
                copied = true;
            }
            timer.time(|| driver(&actual, geometries))
        },
    );
    #[cfg(feature = "diagnostics")]
    {
        let totals = &memo.stats[Site::Job as usize * 2].deferred;
        totals.requests.add(1);
        if copied {
            totals.materialized.add(1);
        } else {
            totals.avoided_bytes.add(std::mem::size_of_val(job.geometries.as_slice()) as u64);
        }
    }
    Some((info, signature))
}

pub(in crate::rt) fn try_job(ready: &Ready, job: &Job) -> Option<(Info, u64)> {
    size(
        ready.prebuild.as_deref()?, job, ready.empty_gpu,
        // SAFETY: same live device as the ordinary prebuild memo.
        || unsafe { ready.device.GetDeviceRemovedReason() }.is_ok(),
        |inputs, _| {
            let mut info = Info::default();
            // SAFETY: the adjusted triangle array lives through this
            // synchronous call. The driver does not dereference GPU addresses.
            unsafe { ready.device.GetRaytracingAccelerationStructurePrebuildInfo(inputs, &mut info) };
            info
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rt::{ALLOW_UPDATE, Placement, geom_signature, prebuild::shape};
    use std::cell::Cell;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE, D3D12_RAYTRACING_GEOMETRY_DESC_0,
        D3D12_RAYTRACING_GEOMETRY_FLAGS, D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC,
        D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R16_UINT, DXGI_FORMAT_R32G32B32_FLOAT};

    const STAND_IN: u64 = 0x1_0000_1000;

    fn fixture(n: usize, present: u8, pending: u8) -> Job {
        let mut job = Job {
            dest: 0, top: false, flags: ALLOW_UPDATE | PERFORM_UPDATE, count: n as u32,
            geometries: Vec::new(), decodes: Vec::new(), positions: Vec::new(), transforms: Vec::new(),
            instances: None, array: None, info: Info::default(), geom_sig: 0, placement: Placement::Slab,
            reuse_slab: false, scratch: None, posts: Vec::new(),
            #[cfg(feature = "diagnostics")]
            described: Vec::new(),
            #[cfg(feature = "diagnostics")]
            sources: Vec::new(),
            #[cfg(feature = "diagnostics")]
            decode_counts: Default::default(),
        };
        for i in 0..n {
            let has = (present + i as u8) & 7;
            let add = (pending + 3 * i as u8) & 7;
            let address = |bit: u8| if has & bit == 0 { 0 } else { 0x2000 + 256 * i as u64 };
            let vertices = (i + 10) as u32;
            job.geometries.push(Geometry {
                Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
                Flags: D3D12_RAYTRACING_GEOMETRY_FLAGS(i as i32 & 3),
                Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                    Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                        Transform3x4: address(1), IndexFormat: DXGI_FORMAT_R16_UINT,
                        VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT, IndexCount: 12,
                        VertexCount: vertices, IndexBuffer: address(2),
                        VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                            StartAddress: address(4), StrideInBytes: 12,
                        },
                    },
                },
            });
            if add & 1 != 0 { job.transforms.push((i, 0, [0; 12])); }
            if add & 2 != 0 { job.decodes.push((i, (512, 0), 4, false, 256)); }
            if add & 4 != 0 { job.positions.push((i, (1024, 0), vertices, 8)); }
        }
        job
    }

    fn info(n: u64) -> Info {
        Info { ResultDataMaxSizeInBytes: n, ScratchDataSizeInBytes: 2 * n, UpdateScratchDataSizeInBytes: n / 2 }
    }

    fn addresses(geometries: &[Geometry]) -> Vec<[u64; 3]> {
        geometries.iter().map(|g| {
            assert_eq!(g.Type, D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES);
            // SAFETY: this fixture creates only triangle descriptions.
            let t = unsafe { g.Anonymous.Triangles };
            [t.Transform3x4, t.IndexBuffer, t.VertexBuffer.StartAddress]
        }).collect()
    }

    #[test]
    fn require_a_supported_pending_triangle_job() {
        for mask in 0..16 {
            assert_eq!(select(mask & 1 != 0, mask & 2 != 0, mask & 4 != 0, mask & 8 != 0), mask == 7);
        }
        let test = |job: &Job| Presence::from_job(job, STAND_IN).is_some();
        assert!(!test(&fixture(0, 0, 0)));
        assert!(!test(&fixture(1, 7, 0)));
        assert!(!test(&fixture(33, 0, 7)));
        let mut job = fixture(32, 0, 7);
        assert!(test(&job));
        assert!(Presence::from_job(&job, 0).is_none());
        assert!(size(&Memo::new(), &job, STAND_IN, || true, |_, _| unreachable!()).is_none());
        job.top = true;
        assert!(!test(&job));
        job.top = false;
        job.count -= 1;
        assert!(!test(&job));
        job.count += 1;
        job.decodes.push((32, (0, 0), 1, false, 1));
        assert!(!test(&job));
        let _ = job.decodes.pop();
        job.geometries[0].Type = D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS;
        assert!(!test(&job));
    }

    #[test]
    fn projected_keys_and_refit_signatures_match_full_copies() {
        for n in [1, 2, 3, 4, 5, 8, 16, 32] {
            for present in 0..8 {
                for pending in 0..8 {
                    let job = fixture(n, present, pending);
                    let Some(mask) = Presence::from_job(&job, STAND_IN) else {
                        assert_eq!((n, pending), (1, 0));
                        continue;
                    };
                    let mut adjusted = SizingGeometry::new();
                    let actual = sizing_geometries(&job, STAND_IN, &mut adjusted);
                    let inputs = |slice: &[Geometry]| host_inputs(false, ALLOW_UPDATE, n as u32, slice, 0);
                    let projected = shape_with(&inputs(&job.geometries), &job.geometries, |i| u32::from(mask.0[i]));
                    assert!(projected.is_some());
                    assert_eq!(projected, shape(&inputs(actual), actual));
                    let signature = geom_signature_with(false, job.count, &job.geometries, |i| mask.0[i] & 1 != 0);
                    assert_eq!(signature, geom_signature(false, job.count, actual));
                }
            }
        }
    }

    #[test]
    fn title_hits_skip_copies_but_bypasses_keep_adjusted_inputs() {
        let memo = Memo { defer: true, ..Memo::new() };
        let job = fixture(17, 2, 7);
        let old = addresses(&job.geometries);
        let mut adjusted = SizingGeometry::new();
        let actual = sizing_geometries(&job, STAND_IN, &mut adjusted);
        let inputs = host_inputs(false, ALLOW_UPDATE, job.count, actual, 0);
        let sig = geom_signature(false, job.count, actual);
        assert_eq!(memo.query(&inputs, actual, Site::Title, || true, || info(4096)), info(4096));
        let hit = size(&memo, &job, STAND_IN, || true, |_, _| panic!("unexpected driver call"));
        assert_eq!(hit, Some((info(4096), sig)));
        let calls = Cell::new(0);
        let driver = |inputs: &Inputs, slice: &[Geometry]| {
            assert_ne!(slice.as_ptr(), job.geometries.as_ptr());
            assert_eq!(addresses(slice), addresses(actual));
            assert_eq!(shape(inputs, slice), shape(&host_inputs(false, ALLOW_UPDATE, job.count, actual, 0), actual));
            calls.set(calls.get() + 1);
            info(8192)
        };
        assert_eq!(size(&memo, &job, STAND_IN, || false, driver), Some((info(8192), sig)));
        assert_eq!(size(&memo, &job, STAND_IN, || true, driver), hit);
        let fresh = Memo { defer: true, ..Memo::new() };
        assert_eq!(size(&fresh, &job, STAND_IN, || true, driver), Some((info(8192), sig)));
        assert_eq!(size(&fresh, &job, STAND_IN, || true, driver), Some((info(8192), sig)));
        *fresh.cache.lock().unwrap() = None;
        assert_eq!(size(&fresh, &job, STAND_IN, || true, driver), Some((info(8192), sig)));
        assert_eq!(calls.get(), 3);
        assert_eq!(addresses(&job.geometries), old);
    }

    #[cfg(feature = "diagnostics")]
    #[test]
    fn sampled_projected_disagreement_disables_the_same_device_cache() {
        let job = fixture(8, 0, 7);
        let memo = Memo { defer: true, ..Memo::new() };
        let query = |n| size(&memo, &job, STAND_IN, || true, |_, _| info(n)).unwrap().0;
        assert_eq!(query(256), info(256));
        for _ in 1..1024 {
            assert_eq!(query(512), info(256));
        }
        assert_eq!(query(512), info(512));
        assert!(memo.cache.lock().unwrap().is_none());
        assert_eq!(query(768), info(768));
        let totals = &memo.stats[2].deferred;
        let read = |count: &super::super::Counter| count.0.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(read(&totals.requests), 1026);
        assert_eq!(read(&totals.materialized), 3);
        assert_eq!(read(&totals.avoided_bytes), 1023 * 8 * size_of::<Geometry>() as u64);
    }
}
