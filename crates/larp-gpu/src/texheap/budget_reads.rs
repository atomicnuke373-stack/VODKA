//! Select texture budget work before publishing the process allocator.
//! No change to memory limits, eviction, growth admission or texture choice.
#[cfg(any(test, feature = "diagnostics"))]
use std::ffi::c_void;

const TOTALS: u32 = 32;
const PAGES: u32 = 64;
const TRACK: u32 = 128;
#[cfg(any(test, feature = "diagnostics"))]
const COUNT: usize = 6;

fn select(value: Option<&str>, track: bool, allowed: impl FnOnce() -> bool) -> u32 {
    let picked = match value {
        Some("totals") => TOTALS,
        Some("pages") => PAGES,
        Some("combined") => TOTALS | PAGES,
        _ => 0,
    };
    if (picked == 0 && !track) || !allowed() {
        return 0;
    }
    picked | if track { TRACK } else { 0 }
}

pub(super) fn flags() -> u32 {
    let raw = std::env::var("LARP_TEXTURE_BUDGET_READS").ok();
    let track = cfg!(feature = "diagnostics")
        && std::env::var("LARP_LOG_TRIAL_COUNTS").as_deref() == Ok("1");
    select(raw.as_deref(), track, || {
        cfg!(target_os = "windows") && !crate::host::on_wine()
            && std::env::var("LARP_NO_MODS").as_deref() == Ok("1")
            && std::env::var("LARP_RT").as_deref() == Ok("hardware")
            && std::env::var_os("VODKA_TEST_JOINT").is_none()
            && !crate::joint::active()
    })
}

#[cfg(feature = "diagnostics")]
pub(crate) fn sample() {
    unsafe extern "C" {
        fn larp_texture_budget_counts(heaps: *mut c_void, out: *mut u64, n: u32) -> u32;
    }
    use crate::trial_counts as c;
    let Some(allocator) = super::ALLOCATOR.get().and_then(Option::as_ref) else { return };
    let mut values = [0u64; COUNT];
    // SAFETY: the live process allocator returns cumulative counts into
    // the provided fixed-size array and does not retain the pointer.
    let n = unsafe { larp_texture_budget_counts(allocator.raw, values.as_mut_ptr(), COUNT as u32) };
    if n != COUNT as u32 {
        return;
    }
    let targets: [_; COUNT] = [
        &c::TB_TOTAL_FAST, &c::TB_TOTAL_FULL, &c::TB_TOTAL_DUE,
        &c::TB_PAGE_FAST, &c::TB_PAGE_FULL, &c::TB_PAGE_DUE,
    ];
    for (counter, value) in targets.into_iter().zip(values) {
        counter.publish(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn larp_texture_budget_policy(which: u32) -> u32;
        fn larp_texture_budget_replay(device: *mut c_void, adapter: *mut c_void, flags: u32,
            out: *mut u64, n: u32) -> u32;
    }

    fn policy(n: u32) {
        // SAFETY: integer selector, private counters, no borrowed inputs.
        assert_eq!(unsafe { larp_texture_budget_policy(n) }, 1, "budget test {n}");
    }

    #[test]
    fn totals_and_pages_have_independent_flags_and_require_the_trial_environment() {
        for (word, expected) in [("combined", TOTALS | PAGES), ("totals", TOTALS), ("pages", PAGES)] {
            assert_eq!(select(Some(word), false, || true), expected);
            assert_eq!(select(Some(word), true, || true), expected | TRACK);
            assert_eq!(select(Some(word), true, || false), 0);
            assert_eq!(select(Some(word), false, || false), 0);
        }
        for raw in [None, Some(""), Some("true"), Some("0"), Some("total"), Some("pages ")] {
            assert_eq!(select(raw, false, || panic!("ordinary")), 0);
            assert_eq!(select(raw, true, || true), TRACK);
        }
        assert_eq!((TOTALS | PAGES | TRACK) & 31, 0);
    }

    #[test]
    fn constrained_growth_cannot_lose_its_free_memory_check() {
        policy(1);
    }

    #[test]
    fn both_shortcuts_take_the_full_path_for_every_pending_refresh() {
        policy(2);
    }

    #[test]
    fn local_totals_follow_live_block_and_allocation_counts_only() {
        policy(3);
    }

    #[test]
    fn ordinary_reads_and_untracked_pages_leave_counters_alone() {
        policy(4);
    }

    #[test]
    #[ignore = "requires the Windows software adapter"]
    fn warp_checks_each_placement_and_release_against_full_budget_counts() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Direct3D12::{D3D12CreateDevice, ID3D12Device};
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
        use windows::core::Interface;

        // SAFETY: isolated software adapter and matching device. The native
        // fixture owns its allocator. The only output is the local array.
        unsafe {
            let adapter: IDXGIAdapter = CreateDXGIFactory1::<IDXGIFactory4>().unwrap()
                .EnumWarpAdapter().expect("WARP adapter required");
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).unwrap();
            let device = device.expect("WARP device required");
            for mode in [0, TOTALS, PAGES, TOTALS | PAGES] {
                let ordinary = super::super::INFO_CACHE | super::super::NARROW_SEARCH;
                let mut counts = [0u64; COUNT];
                let written = larp_texture_budget_replay(device.as_raw(), adapter.as_raw(),
                    ordinary | mode, counts.as_mut_ptr(), COUNT as u32);
                assert_eq!(written, COUNT as u32, "read comparison failed for mode {mode}");
                let [fast, full, due, skip, read, refresh] = counts;
                assert_eq!(fast + full, 192);
                assert!(skip + read >= 96);
                assert_eq!(fast != 0, mode & TOTALS != 0);
                assert_eq!(skip != 0, mode & PAGES != 0);
                assert!(due <= full && refresh <= read);
            }
        }
        eprintln!("WARP texture budget verified 384 placements and 384 returns across four modes");
    }
}
