//! Avoid building a temporary array just to look up a BLAS size.
//! Only address presence is projected. Actual driver calls get the
//! ordinary fully adjusted descriptions. Never patch a live job.

use super::super::{Job, PERFORM_UPDATE, Ready, SizingGeometry, geom_signature_with, host_inputs, sizing_geometries};
use super::{Geometry, Info, Inputs, MAX_TRIANGLES, Memo, Site, encode_shape};
use windows::Win32::Graphics::Direct3D12::D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES;

fn select(native: bool, hardware: bool, clean: bool, mixed: bool) -> bool {
    native && hardware && clean && !mixed
}

pub(super) fn allowed() -> bool {
    let mixed = ["VODKA_TEST_JOINT", "VODKA_TEST_RT_DECODE_PACK", "VODKA_TEST_RT_DECODE_COUNTS"]
        .into_iter()
        .any(|key| std::env::var_os(key).is_some());
    select(
        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
        std::env::var("LARP_RT").as_deref() == Ok("hardware"),
        std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
        mixed || crate::joint::active(),
    )
}

// An OS thread retains space for at most one large, empty key. None of
// the cache's Arc slices reference this allocation. Take ownership before
// calling into the memo so even a reentrant driver call gets private space.
const WORDS: usize = 2 + 4 * MAX_TRIANGLES;
// Permit allocator rounding while bounding retained capacity to 2 KiB.
const MAX_SPARE: usize = 256;

thread_local! {
    static SPARE: std::cell::Cell<Option<super::Key>> = const { std::cell::Cell::new(None) };
}

pub(super) fn options(value: &std::ffi::OsStr) -> Option<(bool, bool)> {
    match value.to_str()? {
        "defer" => Some((true, false)),
        "pooled" => Some((false, true)),
        "combined" => Some((true, true)),
        _ => None,
    }
}

pub(super) fn large(inputs: &Inputs) -> bool {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_ELEMENTS_LAYOUT_ARRAY, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
    };
    inputs.Type == D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL
        && inputs.DescsLayout == D3D12_ELEMENTS_LAYOUT_ARRAY
        && (3..=MAX_TRIANGLES).contains(&(inputs.NumDescs as usize))
}

pub(super) fn with_key<T>(f: impl FnOnce(&mut super::Key) -> T) -> (T, bool) {
    let loan = SPARE.try_with(|slot| slot.take()).ok().flatten();
    let reused = loan.is_some();
    let mut key = loan.unwrap_or_else(|| super::Key::with_capacity(WORDS));
    debug_assert!(key.is_empty());
    let result = f(&mut key);
    key.clear();
    // No TLS borrow or cache mutex spans a driver call. On a
    // nested return discard the surplus allocation outside TLS access.
    // An unavailable slot or unwinding just drops the temporary key.
    if (WORDS..=MAX_SPARE).contains(&key.capacity()) {
        let _ = SPARE.try_with(|slot| slot.replace(Some(key)));
    }
    (result, reused)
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
    key_loans: super::Counter,
    key_reuses: super::Counter,
}

#[cfg(feature = "diagnostics")]
impl Totals {
    pub(super) fn record_key(&self, reused: bool) {
        self.key_loans.add(1);
        self.key_reuses.add(u64::from(reused));
        if reused {
            crate::trial_counts::PREBUILD_KEY_REUSED.add(1);
        } else {
            crate::trial_counts::PREBUILD_KEY_NEW.add(1);
        }
    }

    pub(super) fn report(&self, site: &str) {
        use std::sync::atomic::Ordering::Relaxed;
        let loans = self.key_loans.0.load(Relaxed);
        if loans != 0 {
            tracing::debug!(
                site, loans, reused = self.key_reuses.0.load(Relaxed),
                "RT prebuild key storage"
            );
        }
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
        |key| encode_shape(key, &inputs, &job.geometries, |i| u32::from(pending.0[i])),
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
        crate::trial_counts::PREBUILD_PROJECT.add(1);
        if copied {
            totals.materialized.add(1);
            crate::trial_counts::PREBUILD_COPIES.add(1);
        } else {
            let bytes = std::mem::size_of_val(job.geometries.as_slice()) as u64;
            totals.avoided_bytes.add(bytes);
            crate::trial_counts::PREBUILD_AVOIDED_BYTES.add(bytes);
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
    use crate::rt::{ALLOW_UPDATE, Placement, geom_signature, prebuild::{shape, shape_with}};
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
    fn large_key_storage_has_an_explicit_mode_and_size_boundary() {
        let mode = |s: &str| options(std::ffi::OsStr::new(s));
        assert_eq!(mode("defer"), Some((true, false)));
        assert_eq!(mode("pooled"), Some((false, true)));
        assert_eq!(mode("combined"), Some((true, true)));
        for other in ["", "0", "1", "on", " pooled"] {
            assert_eq!(mode(other), None);
        }
        for n in 0..=33 {
            let job = fixture(n, 0, 7);
            let inputs = host_inputs(false, ALLOW_UPDATE, job.count, &job.geometries, 0);
            assert_eq!(large(&inputs), (3..=32).contains(&n));
            assert!(!large(&host_inputs(true, 0, n as u32, &[], STAND_IN)));
        }
    }

    #[test]
    fn storage_is_empty_on_return_and_never_shared_with_nested_queries() {
        let _ = SPARE.with(|slot| slot.take());
        let (address, reused) = with_key(|outer| {
            assert!(outer.is_empty());
            outer.extend_from_slice(&[17; WORDS]);
            let (_, inner_reused) = with_key(|inner| {
                assert!(inner.is_empty());
                assert_ne!(inner.as_ptr(), outer.as_ptr());
                inner.extend_from_slice(&[19; WORDS]);
            });
            assert!(!inner_reused);
            assert_eq!(outer.as_slice(), &[17; WORDS]);
            outer.as_ptr()
        });
        assert!(!reused);
        let (_, reused) = with_key(|key| {
            assert!(key.is_empty());
            assert_eq!(key.as_ptr(), address);
            key.reserve_exact(MAX_SPARE + 1);
        });
        assert!(reused);
        assert!(SPARE.with(|slot| slot.take()).is_none());
    }

    #[test]
    fn nested_misses_kept_across_key_reuse_and_invalid_encodings() {
        let memo = Memo { defer: true, pooled: true, ..Memo::new() };
        let first = fixture(32, 0, 7);
        let second = fixture(3, 5, 1);
        let outer = size(&memo, &first, STAND_IN, || true, |_, _| {
            let inner = size(&memo, &second, STAND_IN, || true, |_, _| info(128));
            assert_eq!(inner.unwrap().0, info(128));
            info(2048)
        });
        assert_eq!(outer.unwrap().0, info(2048));

        let mut broken = fixture(13, 1, 7);
        broken.geometries[9].Type = D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS;
        let inputs = host_inputs(false, 0, broken.count, &broken.geometries, 0);
        assert_eq!(memo.query(&inputs, &broken.geometries, Site::Title, || true, || info(1024)), info(1024));
        for (job, value) in [(&first, 2048), (&second, 128), (&first, 2048)] {
            let result = size(&memo, job, STAND_IN, || true, |_, _| unreachable!());
            assert_eq!(result.unwrap().0, info(value));
            let mut adjusted = SizingGeometry::new();
            let actual = sizing_geometries(job, STAND_IN, &mut adjusted);
            let inputs = host_inputs(false, ALLOW_UPDATE, job.count, actual, 0);
            assert_eq!(memo.query(&inputs, actual, Site::Title, || true, || unreachable!()), info(value));
        }
        assert_eq!(memo.cache.lock().unwrap().as_ref().unwrap().entries.len(), 2);
    }

    #[test]
    fn pooled_workers_publish_owned_keys_and_keep_devices_independent() {
        let shared = Memo { pooled: true, ..Memo::new() };
        std::thread::scope(|scope| {
            for worker in 0..4 {
                let shared = &shared;
                scope.spawn(move || {
                    let private = Memo { pooled: true, ..Memo::new() };
                    for i in 0..90 {
                        let n = 3 + (i + worker * 7) % 30;
                        let job = fixture(n, 0, 7);
                        let g = &job.geometries;
                        let inputs = host_inputs(false, 0, job.count, g, 0);
                        for (memo, value) in [(shared, n as u64), (&private, (n + 100) as u64)] {
                            assert_eq!(memo.query(&inputs, g, Site::Title, || true, || info(value)), info(value));
                        }
                    }
                    assert_eq!(private.cache.lock().unwrap().as_ref().unwrap().entries.len(), 30);
                });
            }
        });
        assert_eq!(shared.cache.lock().unwrap().as_ref().unwrap().entries.len(), 30);
    }

    #[cfg(feature = "diagnostics")]
    #[test]
    fn key_loan_counts_exclude_inline_queries_and_include_unhealthy_bypasses() {
        let _ = SPARE.with(|slot| slot.take());
        let memo = Memo { pooled: true, defer: true, ..Memo::new() };
        for (n, healthy) in [(1, true), (2, true), (3, true), (32, true), (3, false), (32, true)] {
            let job = fixture(n, 0, 7);
            let answer = size(&memo, &job, STAND_IN, || healthy, |_, _| info(1024));
            assert_eq!(answer.unwrap().0, info(1024));
        }
        let totals = &memo.stats[2].deferred;
        let read = |count: &super::super::Counter| count.0.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(read(&totals.key_loans), 4);
        assert_eq!(read(&totals.key_reuses), 3);
        assert_eq!(read(&totals.requests), 6);
        assert_eq!(read(&totals.materialized), 5);
        assert_eq!(read(&totals.avoided_bytes), 32 * size_of::<Geometry>() as u64);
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
