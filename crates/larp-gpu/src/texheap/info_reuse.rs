//! Per-allocator texture metadata. The shim owns the table. Only the
//! original device may reuse valid size and alignment answers.
#[cfg(any(test, feature = "diagnostics"))]
use std::ffi::c_void;

const LOCAL: u32 = 4;
const ROLLING: u32 = 8;
const TRACK: u32 = 16;
#[cfg(any(test, feature = "diagnostics"))]
const COUNT: usize = 10;

fn select(cache: bool, raw: Option<&str>, log: bool, allowed: impl FnOnce() -> bool) -> u32 {
    if !cache {
        return 0;
    }
    let mode = match raw {
        Some("local") => LOCAL,
        Some("rolling") => ROLLING,
        Some("combined") => LOCAL | ROLLING,
        _ => 0,
    };
    if (mode != 0 || log) && allowed() {
        mode | if log { TRACK } else { 0 }
    } else {
        0
    }
}

pub(super) fn flags(cache: bool) -> u32 {
    let raw = crate::trial_env::var("LARP_TEXTURE_INFO_REUSE").ok();
    let log = cfg!(feature = "diagnostics")
        && std::env::var("LARP_LOG_TRIAL_COUNTS").as_deref() == Ok("1");
    select(cache, raw.as_deref(), log, || {
        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine()
            && std::env::var("LARP_NO_MODS").as_deref() == Ok("1")
            && std::env::var("LARP_RT").as_deref() == Ok("hardware")
            && std::env::var_os("VODKA_TEST_JOINT").is_none()
            && !crate::joint::active()
    })
}

#[cfg(feature = "diagnostics")]
pub(crate) fn sample() {
    unsafe extern "C" {
        fn larp_texture_info_counts(heaps: *mut c_void, out: *mut u64, n: u32) -> u32;
    }
    use crate::trial_counts as counts;
    let Some(allocator) = super::ALLOCATOR.get().and_then(Option::as_ref) else { return };
    let mut values = [0_u64; COUNT];
    // SAFETY: process allocator, writable local array, no retained output.
    let n = unsafe { larp_texture_info_counts(allocator.raw, values.as_mut_ptr(), COUNT as u32) };
    if n != COUNT as u32 {
        return;
    }
    let counters: [_; COUNT] = [
        &counts::TX_QUERY, &counts::TX_LOCAL, &counts::TX_SHARED, &counts::TX_DRIVER, &counts::TX_INVALID,
        &counts::TX_CLEAR, &counts::TX_STORE, &counts::TX_REPLACE, &counts::TX_RACE, &counts::TX_BYPASS,
    ];
    for (counter, value) in counters.into_iter().zip(values) {
        counter.publish(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::core::Interface;

    unsafe extern "C" {
        fn larp_texture_info_test(which: u32) -> u32;
        fn larp_texture_info_replay(
            device: *mut c_void, flags: u32,
            desc: *const D3D12_RESOURCE_DESC, results: *mut D3D12_RESOURCE_ALLOCATION_INFO, n: u32,
            out: *mut u64, length: u32,
        ) -> u32;
    }

    fn check(n: u32) {
        // SAFETY: scalar selector, local fixtures, no borrowed memory.
        assert_eq!(unsafe { larp_texture_info_test(n) }, 1, "native texture metadata check {n}");
    }

    #[test]
    fn flags_require_the_original_cache_and_the_trial_environment() {
        let stock = super::super::INFO_CACHE | super::super::NARROW_SEARCH;
        assert_eq!(stock & (LOCAL | ROLLING | TRACK), 0);
        for (word, mode) in [("local", LOCAL), ("rolling", ROLLING), ("combined", LOCAL | ROLLING)] {
            assert_eq!(select(true, Some(word), false, || true), mode);
            assert_eq!(select(true, Some(word), true, || true), mode | TRACK);
            assert_eq!(select(true, Some(word), true, || false), 0);
            assert_eq!(select(false, Some(word), true, || panic!("no cache")), 0);
        }
        for raw in [None, Some("1"), Some("0"), Some("local "), Some("Combined")] {
            assert_eq!(select(true, raw, false, || panic!("no trial")), 0);
            assert_eq!(select(true, raw, true, || true), TRACK);
        }
    }

    #[test]
    fn metadata_rotation_rechecks_duplicates_and_survives_rehash() {
        check(1);
    }

    #[test]
    fn failed_reinsertion_never_leaves_a_dangling_victim() {
        check(2);
    }

    #[test]
    fn both_local_slots_match_complete_keys_and_require_the_same_owner() {
        check(3);
    }

    #[test]
    fn reentrant_publication_and_owner_change_keep_the_answers_separate() {
        check(4);
    }

    #[test]
    fn invalid_answers_are_retried_until_the_device_returns_a_size() {
        check(5);
    }

    #[test]
    fn a_complete_turn_at_the_real_limit_leaves_the_new_working_set() {
        check(6);
    }

    #[test]
    #[ignore = "requires the Windows software adapter"]
    fn warp_matches_device_sizes_and_alignments_for_all_lookup_modes() {
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};

        let device = crate::device_test::warp().expect("WARP device required");
        let base = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 64, Height: 64, DepthOrArraySize: 1, MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            ..Default::default()
        };
        let mut cases = Vec::new();
        for i in 0..64_u32 {
            let ordinary = D3D12_RESOURCE_DESC {
                Width: 64 + u64::from(i) * 4, Height: 64 + i * 2, ..base
            };
            let alternate = D3D12_RESOURCE_DESC { MipLevels: 2, ..ordinary };
            cases.extend([ordinary, alternate, ordinary, alternate]);
        }
        // SAFETY: each query has one fully initialised live description.
        let expected: Vec<_> = cases.iter().map(|&desc| unsafe {
            device.GetResourceAllocationInfo(0, &[desc])
        }).collect();
        assert!(expected.iter().all(|v| v.SizeInBytes != u64::MAX && v.SizeInBytes != 0 && v.Alignment != 0));
        for flags in [0, LOCAL, ROLLING, LOCAL | ROLLING] {
            let mut actual = vec![D3D12_RESOURCE_ALLOCATION_INFO::default(); cases.len()];
            let mut values = [0_u64; COUNT];
            // SAFETY: live WARP device and distinct, equally sized arrays.
            // The native fixture neither retains pointers nor submits work.
            let n = unsafe { larp_texture_info_replay(
                device.as_raw(), flags, cases.as_ptr(), actual.as_mut_ptr(), cases.len() as u32,
                values.as_mut_ptr(), COUNT as u32,
            ) };
            assert_eq!(n, COUNT as u32);
            for (i, (got, want)) in actual.iter().zip(&expected).enumerate() {
                assert_eq!((got.SizeInBytes, got.Alignment), (want.SizeInBytes, want.Alignment), "{i}");
            }
            let (local, shared) = if flags & LOCAL != 0 { (128, 0) } else { (0, 128) };
            assert_eq!(values, [256, local, shared, 128, 0, 0, 128, 0, 0, 0]);
        }
        eprintln!("WARP texture info verified 1024 sizes and alignments across four lookup modes");
    }
}
