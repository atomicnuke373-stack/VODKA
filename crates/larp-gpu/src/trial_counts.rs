//! Optional, cumulative observation of work actually recorded in a single
//! diagnostic process. Counters have no role in rendering decisions. Read
//! each total independently. Concurrent workers can straddle a report.

use std::fmt::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

static ENABLED: AtomicBool = AtomicBool::new(false);
static SERIAL: AtomicU64 = AtomicU64::new(0);

fn requested(value: Option<&str>, trials: bool, continuation: bool) -> bool {
    value == Some("1") && trials && !continuation
}

/// Run after logging is ready, before opening any queues. Never perform
/// environment lookups, allocate or emit tracing events under worker locks.
pub fn configure() {
    let value = std::env::var("LARP_LOG_TRIAL_COUNTS").ok();
    if requested(value.as_deref(), cfg!(feature = "compiler-trials"), cfg!(feature = "continuation")) {
        ENABLED.store(true, Relaxed);
    }
}

#[repr(align(64))]
pub struct Counter(AtomicU64);

impl Counter {
    #[inline]
    fn record(&self, enabled: bool, amount: u64) {
        if enabled && amount != 0 {
            self.0.fetch_add(amount, Relaxed);
        }
    }

    #[inline]
    pub fn add(&self, amount: u64) {
        self.record(ENABLED.load(Relaxed), amount);
    }
}

macro_rules! counters {
    ($($name:ident),+ $(,)?) => {
        $(pub static $name: Counter = Counter(AtomicU64::new(0));)+
        const FIELDS: &[(&str, &Counter)] = &[$((stringify!($name), &$name)),+];
    };
}

counters! {
    SLAB_SEARCH, SLAB_BOUND_SKIP,
    CLEAR_GROUPS, CLEAR_REGIONS, CLEAR_UNSUPPORTED, CLEAR_DECLINED,
    HASH_TIGHT, HASH_PADDING_BYTES, HASH_UNSUPPORTED, HASH_REFUSED,
    BLOB_BORROW_BYTES, BLOB_UNALIGNED,
    RT_EXTRA_HITS, RT_SPILL_HITS, RT_COMPACT, RT_REQUEST_REDUCTION,
    RT_INDEX_ROWS, RT_POSITION_ROWS, RT_GROUPS, RT_DIRECT_PREFIX, RT_REPLAY_ROWS, RT_SMALL_GAP, RT_ALLOC_REFUSED, RT_NO_SIGNATURE,
    RT_TRACKED, RT_WORDS_AVOIDED, RT_SRV_AVOIDED,
    ROOT_INDEX_HIT, ROOT_GROUP_SCAN,
    PSO_REMEMBERED, PSO_PAIRED, PSO_ROOT,
    INFLATE_INSERT, INFLATE_SPARE, INFLATE_EMPTY,
    PAGING_ISSUED, PAGING_PROBE_HIT, PAGING_EARLY_RELEASE, PAGING_FALLBACK, PAGING_REFUSED,
    TILED_UPLOADS, TILED_ROW_FALLBACK, TILE_GROUPS_AVOIDED, TILE_PASS_FALLBACK,
}

// Keep the original v1 record and its offline reader compatible.
pub(crate) static CLAMP_CHECKED: Counter = Counter(AtomicU64::new(0));
pub(crate) static CLAMP_ELIGIBLE: Counter = Counter(AtomicU64::new(0));
pub(crate) static CLAMP_SINGLE: Counter = Counter(AtomicU64::new(0));

pub(crate) static SPLIT_ELIGIBLE: Counter = Counter(AtomicU64::new(0));
pub(crate) static SPLIT_PACKED: Counter = Counter(AtomicU64::new(0));
pub(crate) static SPLIT_PARTS: Counter = Counter(AtomicU64::new(0));
pub(crate) static SPLIT_PREFIX: Counter = Counter(AtomicU64::new(0));
pub(crate) static SPLIT_GROUPED: Counter = Counter(AtomicU64::new(0));
pub(crate) static SPLIT_LATE: Counter = Counter(AtomicU64::new(0));

fn line(phase: &str, sample: u64, fields: &[(&str, &Counter)]) -> String {
    let mut text = format!("VODKA trials v1 phase={phase} sample={sample}");
    for &(name, counter) in fields {
        let value = counter.0.load(Relaxed);
        let _ = write!(text, " {name}={value}");
    }
    text
}

fn report(phase: &str) {
    if ENABLED.load(Relaxed) {
        let sample = SERIAL.fetch_add(1, Relaxed) + 1;
        tracing::info!("{}", line(phase, sample, FIELDS));
        let eligible = SPLIT_ELIGIBLE.0.load(Relaxed);
        if eligible > 0 {
            tracing::info!(
                phase, sample, eligible,
                packed = SPLIT_PACKED.0.load(Relaxed),
                parts = SPLIT_PARTS.0.load(Relaxed),
                prefix = SPLIT_PREFIX.0.load(Relaxed),
                grouped = SPLIT_GROUPED.0.load(Relaxed),
                late = SPLIT_LATE.0.load(Relaxed),
                "Split dispatch selection"
            );
        }
        let checked = CLAMP_CHECKED.0.load(Relaxed);
        if checked > 0 {
            tracing::info!(
                phase, sample, checked,
                eligible = CLAMP_ELIGIBLE.0.load(Relaxed),
                single = CLAMP_SINGLE.0.load(Relaxed),
                "Indirect argument clamp selection"
            );
        }
    }
}

pub fn preparation() {
    report("prepare");
}

pub(crate) fn play() {
    report("play");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_explicit_diagnostics_and_independent_trials() {
        for value in [None, Some(""), Some("0"), Some("1"), Some("1 "), Some("on")] {
            for trials in [true, false] {
                for continuation in [true, false] {
                    let yes = matches!((value, trials, continuation), (Some("1"), true, false));
                    assert_eq!(requested(value, trials, continuation), yes);
                }
            }
        }
    }

    #[test]
    fn totals_hold_concurrent_updates_and_are_never_drained() {
        let a = Counter(AtomicU64::new(0));
        let b = Counter(AtomicU64::new(0));
        a.record(false, 7000);
        b.record(true, 0);
        let fields = [("A", &a), ("B", &b)];
        assert_eq!(line("prepare", 1, &fields), "VODKA trials v1 phase=prepare sample=1 A=0 B=0");
        std::thread::scope(|scope| {
            for i in 1..=4u64 {
                let a = &a;
                scope.spawn(move || {
                    for _ in 0..1000 {
                        a.record(true, i);
                    }
                });
            }
        });
        b.record(true, 1 << 42);
        for sample in [2, 3] {
            assert_eq!(
                line("play", sample, &fields),
                format!("VODKA trials v1 phase=play sample={sample} A=10000 B=4398046511104")
            );
        }
    }

    #[test]
    fn every_field_has_a_unique_stable_integer_slot() {
        let mut names = std::collections::BTreeSet::new();
        let mut slots = std::collections::BTreeSet::new();
        for &(name, counter) in FIELDS {
            assert!(name.bytes().all(|c| c.is_ascii_uppercase() || c == b'_'));
            assert!(names.insert(name));
            assert!(slots.insert(std::ptr::from_ref(counter)));
        }
        assert_eq!(names.len(), 44);
        assert_eq!(line("play", 1, FIELDS).split_whitespace().count(), names.len() + 5);
    }
}
