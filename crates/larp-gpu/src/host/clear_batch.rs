//! A single independent group on a fresh COPY list. The caller closes
//! and executes this list alone before any uploads can target these slots.
//! https://microsoft.github.io/DirectX-Specs/d3d/D3D12AsyncCommands.html

use std::ffi::c_void;
use std::sync::{Once, OnceLock};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_COPY, D3D12_FEATURE, ID3D12Device, ID3D12GraphicsCommandList,
    ID3D12GraphicsCommandList10_Vtbl, ID3D12Resource,
};
use windows::core::{GUID, IUnknown, Interface};

const MIN: usize = 4;
const MAX: usize = 128;
const ASYNC: D3D12_FEATURE = D3D12_FEATURE(63);
const NATIVE: i32 = 2;
const LIST12: GUID = GUID::from_u128(0x9524ea5e_c1b0_4fe5_a203_a75abc5d8e3a);

// v1.620.2 d3d12.h. List11 adds WaitBarrier and SignalBarrier. The first
// new method on List12 is CopyBufferRegions. Never call through List10.
#[repr(C)]
struct ListPrefix {
    list10: ID3D12GraphicsCommandList10_Vtbl,
    wait_barrier: *const c_void,
    signal_barrier: *const c_void,
    copy_regions: unsafe extern "system" fn(
        *mut c_void, u32, *const *mut c_void, *const u64,
        *const *mut c_void, *const u64, *const u64,
    ),
}

const _: () = assert!(std::mem::offset_of!(ListPrefix, copy_regions) == 88 * size_of::<usize>());

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Off,
    Observe,
    Native,
}

fn select(input: Option<&str>, continuation: bool, wine: bool) -> Mode {
    match (input, continuation, wine) {
        (Some("native"), false, false) => Mode::Native,
        (Some("observe"), false, false) => Mode::Observe,
        _ => Mode::Off,
    }
}

fn native(result: bool, implementation: i32) -> bool {
    result && implementation == NATIVE
}

fn available(device: &ID3D12Device) -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        let mut implementation = 0i32;
        // SAFETY: D3D12_FEATURE_DATA_ASYNC_COMMANDS contains one 32-bit enum.
        let result = unsafe {
            device.CheckFeatureSupport(ASYNC, (&raw mut implementation).cast(), size_of::<i32>() as u32)
        };
        let supported = native(result.is_ok(), implementation);
        tracing::info!(supported, "D3D12 native asynchronous copy commands");
        supported
    })
}

struct Regions<R> {
    targets: [R; MAX],
    sizes: [u64; MAX],
    count: usize,
}

fn prepare<T, R: Copy + Eq>(
    fresh: bool, source: R, zeros: &[(T, u64)], id: impl Fn(&T) -> R,
) -> Option<Regions<R>> {
    if !fresh || !(MIN..=MAX).contains(&zeros.len()) {
        return None;
    }
    let mut group = Regions { targets: [source; MAX], sizes: [0; MAX], count: zeros.len() };
    for (i, (resource, bytes)) in zeros.iter().enumerate() {
        let target = id(resource);
        if *bytes == 0 || *bytes > crate::ownedslab::LARGEST
            || target == source || group.targets[..i].contains(&target)
        {
            return None;
        }
        group.targets[i] = target;
        group.sizes[i] = *bytes;
    }
    Some(group)
}

fn interface(list: &ID3D12GraphicsCommandList) -> Option<IUnknown> {
    // SAFETY: a live list, the returned enum needs no initialization.
    if unsafe { list.GetType() } != D3D12_COMMAND_LIST_TYPE_COPY {
        return None;
    }
    let mut raw = std::ptr::null_mut();
    // SAFETY: a live list and an output for one owned ID3D12GraphicsCommandList12.
    let result = unsafe { list.query(&LIST12, &mut raw) };
    if result.is_err() || raw.is_null() {
        return None;
    }
    // SAFETY: the queried interface has an IUnknown prefix and owns one reference.
    Some(unsafe { IUnknown::from_raw(raw) })
}

#[cfg(test)]
pub(crate) fn require_native_test_device(device: &ID3D12Device) {
    let raw = std::env::var("LARP_COPY_SLAB_BATCH").ok();
    assert_eq!(
        select(raw.as_deref(), cfg!(feature = "continuation"), super::on_wine()),
        Mode::Native,
        "run alone on native Windows with the development build and LARP_COPY_SLAB_BATCH=native",
    );
    assert!(
        available(device),
        "test process lacks native async copies. Check its loaded D3D12Core and driver. \
         The library test executable does not inherit the application SDK exports.",
    );
}

#[cfg(test)]
pub(crate) static RECORDED: AtomicU64 = AtomicU64::new(0);

/// # Safety
/// Only for live ownedslab destinations with disjoint pinned slots and
/// a permanent, separate zero source. A fresh list must be empty, executed
/// alone and kept with its destinations through submission completion.
/// False guarantees that no command was recorded.
pub(super) unsafe fn record(
    device: &ID3D12Device, list: &ID3D12GraphicsCommandList, fresh: bool,
    source: &ID3D12Resource, zeros: &[(ID3D12Resource, u64)],
) -> bool {
    if cfg!(feature = "continuation") || !fresh || !(MIN..=MAX).contains(&zeros.len()) {
        return false;
    }
    static MODE: OnceLock<Mode> = OnceLock::new();
    let mode = *MODE.get_or_init(|| {
        let raw = crate::trial_env::var("LARP_COPY_SLAB_BATCH").ok();
        select(raw.as_deref(), cfg!(feature = "continuation"), raw.is_some() && crate::vendor::runs_under_wine())
    });
    if mode == Mode::Off || !available(device) {
        #[cfg(feature = "diagnostics")]
        if mode == Mode::Native {
            crate::trial_counts::CLEAR_UNSUPPORTED.add(1);
        }
        return false;
    }
    let Some(group) = prepare(fresh, source.as_raw(), zeros, |item| item.as_raw()) else {
        #[cfg(feature = "diagnostics")]
        if mode == Mode::Native {
            crate::trial_counts::CLEAR_DECLINED.add(1);
        }
        return false;
    };
    let Some(extended) = interface(list) else {
        #[cfg(feature = "diagnostics")]
        if mode == Mode::Native {
            crate::trial_counts::CLEAR_UNSUPPORTED.add(1);
        }
        return false;
    };
    if mode == Mode::Observe {
        static GROUPS: AtomicU64 = AtomicU64::new(0);
        static COPIES: AtomicU64 = AtomicU64::new(0);
        let copies = COPIES.fetch_add(group.count as u64, Relaxed) + group.count as u64;
        let groups = GROUPS.fetch_add(1, Relaxed) + 1;
        if groups.is_power_of_two() {
            tracing::info!(groups, copies, "eligible slab clear batches, ordinary calls retained");
        }
        return false;
    }
    let sources = [source.as_raw(); MAX];
    let offsets = [0u64; MAX];
    let raw = extended.as_raw();
    // SAFETY: List12 was queried on this exact open copy list. All arrays
    // contain count entries. Concurrent reads of the same source are safe.
    // The caller guarantees disjoint destinations and a separate execution
    // boundary before any dependent command, even on the same queue.
    unsafe {
        let table = *raw.cast::<*const ListPrefix>();
        ((*table).copy_regions)(
            raw, group.count as u32, group.targets.as_ptr(), offsets.as_ptr(),
            sources.as_ptr(), offsets.as_ptr(), group.sizes.as_ptr(),
        );
    }
    #[cfg(feature = "diagnostics")]
    {
        crate::trial_counts::CLEAR_GROUPS.add(1);
        crate::trial_counts::CLEAR_REGIONS.add(group.count as u64);
    }
    #[cfg(test)]
    RECORDED.fetch_add(1, Relaxed);
    static FIRST: Once = Once::new();
    FIRST.call_once(|| tracing::info!(regions = group.count, "D3D12 batched slab clears recorded"));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_native_only_and_no_runtime_emulation() {
        assert_eq!(select(Some("native"), false, false), Mode::Native);
        assert_eq!(select(Some("observe"), false, false), Mode::Observe);
        assert_eq!(select(Some("native"), false, true), Mode::Off);
        assert_eq!(select(Some("native"), true, false), Mode::Off);
        for value in [None, Some("1"), Some("native "), Some("auto")] {
            assert_eq!(select(value, false, false), Mode::Off);
        }
        for implementation in [-1, 0, 1, 2, 3] {
            assert!(!native(false, implementation));
            assert_eq!(native(true, implementation), implementation == 2);
        }
    }

    #[test]
    fn independent_group_preserves_each_destination_and_size() {
        for n in 0..=MAX + 2 {
            let zeros: Vec<_> = (1..=n).map(|i| (i, i as u64 * 17)).collect();
            assert!(prepare(false, 0, &zeros, |x| *x).is_none());
            let result = prepare(true, 0, &zeros, |x| *x);
            if !(MIN..=MAX).contains(&n) {
                assert!(result.is_none());
                continue;
            }
            let group = result.unwrap();
            assert_eq!(group.count, n);
            for (i, entry) in zeros.iter().enumerate() {
                assert_eq!((group.targets[i], group.sizes[i]), *entry);
            }
        }
    }

    #[test]
    fn any_conflict_or_invalid_size_declines_the_entire_batch() {
        let clean = [(1, 1), (2, 3), (3, 65536), (4, crate::ownedslab::LARGEST)];
        assert!(prepare(true, 0, &clean, |x| *x).is_some());
        for i in 0..clean.len() {
            for bad in [(0, 8), (clean[(i + 1) % clean.len()].0, 8), (8, 0), (8, crate::ownedslab::LARGEST + 1)] {
                let mut entries = clean;
                entries[i] = bad;
                assert!(prepare(true, 0, &entries, |x| *x).is_none());
            }
        }
    }
}
