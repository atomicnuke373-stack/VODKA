//! Direct3D 12 tight alignment for the private change-tracking UAV only.
//! These buffers hold 16 bytes per piece plus guards. Keep their entire
//! logical width. Title buffers and alias placements have separate contracts.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::{AcqRel, Acquire, Relaxed}};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_FLAGS,
    ID3D12Device, ID3D12Resource,
};

use super::{Host, Pool};

// d3d12.h, Agility SDK. The workspace's Windows projection predates this
// feature. D3D12_FEATURE_DATA_TIGHT_ALIGNMENT contains just one 32-bit tier.
// https://microsoft.github.io/DirectX-Specs/d3d/D3D12TightPlacedResourceAlignment.html
const FEATURE: D3D12_FEATURE = D3D12_FEATURE(54);
const TIGHT: D3D12_RESOURCE_FLAGS = D3D12_RESOURCE_FLAGS(0x400);
const STANDARD: u64 = 64 << 10;
const COMMITTED: u64 = 4 << 10;

fn supported(device: &ID3D12Device) -> bool {
    let mut tier = 0i32;
    // SAFETY: a live device and the exact size and alignment of the single
    // D3D12_TIGHT_ALIGNMENT_TIER field. A failed query grants no support.
    let result = unsafe {
        device.CheckFeatureSupport(FEATURE, (&raw mut tier).cast(), size_of::<i32>() as u32)
    };
    result.is_ok() && tier == 1
}

// GetResourceAllocationInfo describes placed resources. A committed
// buffer is a separate allocation with a 4 KiB minimum even on Tier 1.
pub(crate) fn committed_buffer_bytes(width: u64, flags: D3D12_RESOURCE_FLAGS) -> u64 {
    width.next_multiple_of(if flags.contains(TIGHT) { COMMITTED } else { STANDARD })
}

fn saving(width: u64) -> Option<u64> {
    if width == 0 || !width.is_multiple_of(16) {
        return None;
    }
    let regular = width.checked_next_multiple_of(STANDARD)?;
    let compact = width.checked_next_multiple_of(COMMITTED)?;
    (compact < regular).then_some(regular - compact)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    Observe,
    Try,
}

fn select(input: Option<&str>, continuation: bool, wine: bool) -> Mode {
    match (input, continuation, wine) {
        (Some("observe"), false, false) => Mode::Observe,
        (Some("1"), false, false) => Mode::Try,
        _ => Mode::Off,
    }
}

// Higher states cannot be overwritten by a concurrent refusal.
const REFUSED: u8 = 1;
const REMOVED: u8 = 2;

#[derive(Default)]
struct Trial {
    support: OnceLock<bool>,
    state: AtomicU8,
    inspected: AtomicU64,
    potential: AtomicU64,
}

impl Trial {
    fn run<T>(
        &self, mode: Mode, width: u64,
        probe: impl FnOnce() -> bool, make: impl FnOnce() -> Option<T>,
        healthy: impl FnOnce() -> bool, regular: impl FnOnce() -> Option<T>,
    ) -> Option<T> {
        match self.state.load(Acquire) {
            REMOVED => return None,
            REFUSED => return regular(),
            _ if mode == Mode::Off => return regular(),
            _ => {}
        }
        let Some(padding) = saving(width) else { return regular() };
        if !*self.support.get_or_init(probe) {
            return regular();
        }
        if mode == Mode::Observe {
            // Cumulative across creations, never a claim about peak VRAM.
            let bytes = self.potential.fetch_add(padding, Relaxed) + padding;
            let count = self.inspected.fetch_add(1, Relaxed) + 1;
            if count.is_power_of_two() {
                tracing::info!(count, bytes, "tight hash buffers: cumulative eligible padding, ordinary allocations");
            }
            return regular();
        }
        if let Some(buffer) = make() {
            return Some(buffer);
        }
        // Disable further attempts for this device. Do not issue another
        // creation on a device that reports removal.
        let status = if healthy() { REFUSED } else { REMOVED };
        let previous = self.state.fetch_max(status, AcqRel);
        if previous == REMOVED || status == REMOVED { None } else { regular() }
    }
}

fn valid(buffer: &ID3D12Resource, width: u64) -> bool {
    // SAFETY: a newly created buffer still owned by the caller.
    let (desc, at) = unsafe { (buffer.GetDesc(), buffer.GetGPUVirtualAddress()) };
    desc.Width == width && desc.Flags.contains(TIGHT | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)
        && at != 0 && at.is_multiple_of(COMMITTED)
}

pub(super) fn buffer(host: &Host, width: u64) -> Option<ID3D12Resource> {
    // The host uses a single device for the lifetime of this process.
    static MODE: OnceLock<Mode> = OnceLock::new();
    static TRIAL: OnceLock<Trial> = OnceLock::new();
    let regular = || host.uav_buffer(Pool::Copies, width);
    if cfg!(feature = "continuation") {
        return regular();
    }
    let mode = *MODE.get_or_init(|| {
        let input = crate::trial_env::var("LARP_TIGHT_HASH_BUFFERS").ok();
        select(input.as_deref(), cfg!(feature = "continuation"), input.is_some() && crate::vendor::runs_under_wine())
    });
    if mode == Mode::Off {
        return regular();
    }
    TRIAL.get_or_init(Trial::default).run(
        mode, width,
        || {
            let available = supported(&host.device);
            #[cfg(feature = "diagnostics")]
            if !available && mode == Mode::Try {
                crate::trial_counts::HASH_UNSUPPORTED.add(1);
            }
            tracing::info!(?mode, available, "D3D12 tight alignment for change-tracking buffers");
            available
        },
        || {
            let result = host.uav_buffer_with_flags(Pool::Copies, width, TIGHT)
                .filter(|resource| valid(resource, width));
            #[cfg(feature = "diagnostics")]
            if result.is_some() {
                crate::trial_counts::HASH_TIGHT.add(1);
                crate::trial_counts::HASH_PADDING_BYTES.add(saving(width).unwrap_or(0));
            } else {
                crate::trial_counts::HASH_REFUSED.add(1);
            }
            if result.is_none() {
                tracing::warn!("tight alignment refused for a change-tracking buffer, disabling trial");
            }
            result
        },
        // SAFETY: query the device that handled this creation.
        || unsafe { host.device.GetDeviceRemovedReason() }.is_ok(),
        regular,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn policy_is_native_development_only() {
        for v in [None, Some(""), Some("0"), Some("yes"), Some("1 "), Some("try")] {
            assert_eq!(select(v, false, false), Mode::Off);
        }
        for (v, mode) in [("1", Mode::Try), ("observe", Mode::Observe)] {
            assert_eq!(select(Some(v), false, false), mode);
            assert_eq!(select(Some(v), true, false), Mode::Off);
            assert_eq!(select(Some(v), false, true), Mode::Off);
        }
    }

    #[test]
    fn accounting_tracks_flags_without_changing_the_requested_width() {
        let normal = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        assert_eq!(crate::shadow::card_hash_bytes(1 << 20), 288);
        assert_eq!(saving(0), None);
        assert_eq!(saving(287), None);
        assert_eq!(saving(u64::MAX - 15), None);
        for (width, regular, tight) in [
            (288, STANDARD, COMMITTED),
            (COMMITTED, STANDARD, COMMITTED),
            (COMMITTED + 16, STANDARD, 2 * COMMITTED),
            (STANDARD - COMMITTED, STANDARD, STANDARD - COMMITTED),
            (STANDARD - 16, STANDARD, STANDARD),
            (STANDARD, STANDARD, STANDARD),
            (STANDARD + 16, 2 * STANDARD, STANDARD + COMMITTED),
        ] {
            assert_eq!(committed_buffer_bytes(width, normal), regular);
            assert_eq!(committed_buffer_bytes(width, normal | TIGHT), tight);
            assert_eq!(saving(width), (tight < regular).then_some(regular - tight));
        }
        for pieces in 16..16384 {
            let width = crate::shadow::card_hash_bytes(pieces << 16);
            let regular = width.div_ceil(STANDARD) * STANDARD;
            let tight = width.div_ceil(COMMITTED) * COMMITTED;
            assert!(width <= tight && tight <= regular);
            assert_eq!(saving(width).unwrap_or(0), regular - tight);
        }
    }

    #[test]
    fn skip_ineligible_sizes_and_remember_a_negative_probe() {
        let trial = Trial::default();
        for (mode, width) in [(Mode::Off, 288), (Mode::Try, STANDARD), (Mode::Observe, 0)] {
            let result = trial.run(mode, width, || unreachable!(), || unreachable!(), || unreachable!(), || Some(1));
            assert_eq!(result, Some(1));
        }
        assert!(trial.support.get().is_none());
        let probes = Cell::new(0);
        for _ in 0..4 {
            assert_eq!(trial.run(Mode::Try, 288, || {
                probes.set(probes.get() + 1);
                false
            }, || unreachable!(), || unreachable!(), || Some(1)), Some(1));
        }
        assert_eq!(probes.get(), 1);
    }

    #[test]
    fn observation_keeps_the_existing_resource_and_try_keeps_a_valid_compact_one() {
        let trial = Trial::default();
        for width in [288, 4096] {
            let value = trial.run(Mode::Observe, width, || true, || unreachable!(), || unreachable!(), || Some(1));
            assert_eq!(value, Some(1));
        }
        assert_eq!(trial.inspected.load(Relaxed), 2);
        assert_eq!(trial.potential.load(Relaxed), 2 * (STANDARD - COMMITTED));
        let value = trial.run(Mode::Try, 288, || unreachable!(), || Some(2), || unreachable!(), || unreachable!());
        assert_eq!(value, Some(2));
        assert_eq!(trial.inspected.load(Relaxed), 2);
    }

    #[test]
    fn refusal_falls_back_once_on_a_live_device_and_skips_later_attempts() {
        for live in [true, false] {
            let trial = Trial::default();
            let calls = Cell::new(0);
            let regular = || {
                calls.set(calls.get() + 1);
                Some(1)
            };
            let value = trial.run(Mode::Try, 288, || true, || None, || live, regular);
            assert_eq!(value, live.then_some(1));
            assert_eq!(calls.get(), i32::from(live));
            assert_eq!(trial.state.load(Acquire), if live { REFUSED } else { REMOVED });
            for width in [288, STANDARD] {
                assert_eq!(trial.run(Mode::Try, width, || unreachable!(), || unreachable!(),
                    || unreachable!(), regular), live.then_some(1));
            }
            assert_eq!(calls.get(), if live { 3 } else { 0 });
        }
    }

    #[test]
    fn late_refusal_cannot_reactivate_a_removed_device() {
        let trial = Trial::default();
        let value: Option<u8> = trial.run(Mode::Try, 288, || true, || {
            let nested: Option<u8> = trial.run(Mode::Try, 288, || unreachable!(),
                || None, || false, || unreachable!());
            assert!(nested.is_none());
            None
        }, || true, || unreachable!());
        assert!(value.is_none());
        assert_eq!(trial.state.load(Acquire), REMOVED);
    }

    #[test]
    #[ignore = "run alone on a native Tier 1 device with LARP_TIGHT_HASH_BUFFERS=1"]
    fn tight_hash_committed_buffer_preserves_every_byte_on_d3d12() {
        assert!(!cfg!(feature = "continuation"));
        let host = super::super::host().expect("D3D12 host");
        assert!(supported(&host.device), "this device must support D3D12 tight alignment");
        for width in [288, COMMITTED + 16, STANDARD + 16] {
            let dst = buffer(host, width).unwrap();
            assert!(valid(&dst, width), "ordinary fallback cannot prove a tight allocation");
            let (upload, mapped) = host.upload_buffer(Pool::Copies, width).unwrap();
            let readback = host.read_back_buffer(Pool::Copies, width).unwrap();
            // SAFETY: the test holds the mapping until both synchronous transfers finish.
            unsafe { mapped.write_bytes(0x97, width as usize) };
            host.slab_test_copy(&upload, &dst, width);
            host.slab_test_copy(&dst, &readback, width);
            let mut data = std::ptr::null_mut();
            // SAFETY: the copy helper has signalled and waited for the fence.
            let matches = unsafe {
                readback.Map(0, None, Some(&mut data)).unwrap();
                let ok = std::slice::from_raw_parts(data.cast::<u8>(), width as usize)
                    .iter().all(|&v| v == 0x97);
                readback.Unmap(0, None);
                ok
            };
            assert!(matches);
        }
    }
}
