//! Optional device-wide cache observations at existing preparation and play
//! checkpoints. No registration, compilation or driver changes.
//! https://microsoft.github.io/DirectX-Specs/d3d/D3D12DeviceCacheStatistics.html

use std::ffi::c_void;
use std::sync::OnceLock;
use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface};

// ID3D12DeviceStatistics in the v1.620.2 DirectX-Headers d3d12.h.
// This is a separate IUnknown interface, not a slot on ID3D12Device.
const IID: GUID = GUID::from_u128(0x3d5ca1a8_a39e_4619_95e0_f9b0a40340f5);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    created: u32,
    psdb_missed: u32,
    total_missed: u32,
    unknown: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Snapshot {
    default_registered: i32,
    pipeline: Counts,
    state: Counts,
}

#[repr(C)]
struct StatisticsVtable {
    base: IUnknown_Vtbl,
    get: unsafe extern "system" fn(*mut c_void, *mut Snapshot) -> HRESULT,
}

const _: () = {
    assert!(size_of::<Counts>() == 16);
    assert!(size_of::<Snapshot>() == 36);
    assert!(align_of::<Snapshot>() == 4);
    assert!(size_of::<StatisticsVtable>() == 4 * size_of::<usize>());
};

// Own exactly the reference from QueryInterface for the two adjacent
// observations. Do not retain the device beyond this checkpoint.
struct Statistics(IUnknown);

impl Statistics {
    fn open(device: &ID3D12Device) -> Option<Self> {
        let mut raw = std::ptr::null_mut();
        // SAFETY: the live device is queried for the exact IID above. The
        // output accepts a single COM pointer, owned only upon success.
        let result = unsafe { device.query(&IID, &mut raw) };
        if result.is_err() || raw.is_null() {
            return None;
        }
        // SAFETY: this interface inherits IUnknown with its standard prefix.
        Some(Self(unsafe { IUnknown::from_raw(raw) }))
    }

    fn get(&self) -> Option<Snapshot> {
        let raw = self.0.as_raw();
        let mut out = Snapshot::default();
        // SAFETY: open obtained ID3D12DeviceStatistics. Its vtable has
        // exactly one method beyond IUnknown, GetStateObjectStatistics.
        // out is the matching D3D12_STATE_OBJECT_STATISTICS layout.
        let result = unsafe {
            let table = *raw.cast::<*const StatisticsVtable>();
            ((*table).get)(raw, &mut out)
        };
        result.is_ok().then_some(out)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Hits {
    precompiled: u32,
    other_cache: u32,
}

fn hits(first: Counts, second: Counts) -> Option<Hits> {
    // Each counter is atomic, the group is not. Never subtract unknown
    // results as misses or present a changing/inconsistent sample as hits.
    if first != second || second.created == 0 {
        return None;
    }
    let known = second.created.checked_sub(second.unknown)?;
    let precompiled = known.checked_sub(second.psdb_missed)?;
    let other_cache = second.psdb_missed.checked_sub(second.total_missed)?;
    Some(Hits { precompiled, other_cache })
}

fn enabled() -> bool {
    static LOG: OnceLock<bool> = OnceLock::new();
    *LOG.get_or_init(|| !cfg!(feature = "continuation")
        && std::env::var("LARP_LOG_D3D12_CACHE").ok().as_deref() == Some("1")
        && !crate::vendor::runs_under_wine())
}

// An equal pair alone is insufficient while a creation is in flight.
// VODKA registers no explicit PSDB, so a nonzero precompiled count
// without a default database is inconsistent for this process.
fn derived(first: Counts, last: Counts, registered: bool, drained: bool) -> Option<Hits> {
    if !drained {
        return None;
    }
    let split = hits(first, last)?;
    (registered || split.precompiled == 0).then_some(split)
}

fn report(device: &ID3D12Device, checkpoint: &'static str, drained: bool) {
    let Some(stats) = Statistics::open(device) else {
        tracing::info!(checkpoint, "D3D12 device cache statistics unsupported");
        return;
    };
    let Some(first) = stats.get() else {
        tracing::info!(checkpoint, "D3D12 device cache statistics unavailable");
        return;
    };
    let later = drained.then(|| stats.get()).flatten();
    let last = later.unwrap_or(first);
    let consistent = later.is_some() && first.default_registered == last.default_registered;
    for (kind, prior, counts) in [
        ("pipeline", first.pipeline, last.pipeline),
        ("state", first.state, last.state),
    ] {
        let result = derived(prior, counts, last.default_registered != 0, drained && consistent);
        tracing::info!(
            checkpoint, kind, drained, default_psdb = last.default_registered != 0,
            created = counts.created, psdb_missed = counts.psdb_missed,
            total_missed = counts.total_missed, unknown = counts.unknown,
            psdb_hits = ?result.as_ref().map(|r| r.precompiled),
            other_hits = ?result.as_ref().map(|r| r.other_cache),
            "D3D12 device cache snapshot"
        );
    }
}

/// Call only after all preparation workers and canaries have completed.
/// Translation-only preparation does not need a device.
pub fn report_preparation_cache(device: &ID3D12Device) {
    if enabled() {
        report(device, "preparation", true);
    }
}

pub(crate) fn report_play_cache(checkpoint: &'static str) {
    if enabled() && let Some(Ok(host)) = super::HOST.get() {
        report(&host.device, checkpoint, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_observations_partition_created_objects_without_promoting_unknowns() {
        for created in 1..=18 {
            for unknown in 0..=created {
                for psdb_missed in 0..=created - unknown {
                    for total_missed in 0..=psdb_missed {
                        let counts = Counts { created, psdb_missed, total_missed, unknown };
                        let hit = hits(counts, counts).unwrap();
                        assert_eq!(hit.precompiled + hit.other_cache + total_missed + unknown, created);
                        assert_eq!(hit.precompiled + unknown + psdb_missed, created);
                        assert_eq!(hit.other_cache + total_missed, psdb_missed);
                    }
                }
            }
        }
        let all_unknown = Counts { created: 10, unknown: 10, ..Counts::default() };
        assert_eq!(hits(all_unknown, all_unknown), Some(Hits { precompiled: 0, other_cache: 0 }));
        let full = Counts { created: u32::MAX, ..Counts::default() };
        assert_eq!(hits(full, full), Some(Hits { precompiled: u32::MAX, other_cache: 0 }));
    }

    #[test]
    fn no_derived_hits_for_empty_changing_or_inconsistent_counters() {
        let valid = Counts { created: 100, psdb_missed: 35, total_missed: 12, unknown: 5 };
        assert_eq!(hits(valid, valid), Some(Hits { precompiled: 60, other_cache: 23 }));
        assert_eq!(hits(valid, Counts { created: 101, ..valid }), None);
        for sample in [
            Counts::default(),
            Counts { psdb_missed: 96, ..valid },
            Counts { total_missed: 36, ..valid },
            Counts { unknown: u32::MAX, ..valid },
        ] {
            assert_eq!(hits(sample, sample), None);
        }
    }

    #[test]
    fn live_counters_cannot_establish_a_hit_even_when_they_match() {
        let partial = Counts { created: 1, ..Counts::default() };
        assert_eq!(derived(partial, partial, true, false), None);
        assert_eq!(derived(partial, partial, false, false), None);
        assert_eq!(derived(partial, partial, false, true), None);
        assert_eq!(derived(partial, partial, true, true), Some(Hits { precompiled: 1, other_cache: 0 }));
        let local = Counts { psdb_missed: 1, ..partial };
        assert_eq!(derived(local, local, false, true), Some(Hits { precompiled: 0, other_cache: 1 }));
    }

    #[test]
    #[ignore = "requires a native Direct3D 12 runtime with device statistics, run alone"]
    fn device_cache_query_observes_real_pipeline_creation() {
        let host = super::super::offline_host().expect("offline hardware device");
        let stats = Statistics::open(&host.device).expect("ID3D12DeviceStatistics");
        let before = stats.get().unwrap();
        assert!(host.card_ready(), "the isolated compare pipeline must be created");
        let after = stats.get().unwrap();
        assert!(after.pipeline.created > before.pipeline.created);
        assert!(hits(after.pipeline, stats.get().unwrap().pipeline).is_some());
    }
}
