//! Optional, cumulative observation of work actually recorded in a single
//! diagnostic process. Counters have no role in rendering decisions. Read
//! each total independently. Concurrent workers can straddle a report.

use std::fmt::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

#[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
pub(crate) mod bind_windows;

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
        if std::env::var("VODKA_TEST_NATIVE_BANDS").as_deref() == Ok("1") {
            DETAIL_INVALID.0.store(1, Relaxed);
        }
        #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
        bind_windows::configure();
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
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    pub(crate) fn publish(&self, total: u64) {
        // Cumulative native counts may be sampled by concurrent observers.
        self.0.fetch_max(total, Relaxed);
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
    CLAMP_CHECKED, CLAMP_ELIGIBLE, CLAMP_SINGLE, SPLIT_SCALAR,
    SPLIT_ELIGIBLE, SPLIT_PACKED, SPLIT_PARTS, SPLIT_PREFIX,
    SPLIT_GROUP_TWO, SPLIT_GROUP_THREE, SPLIT_GROUP_FOUR, SPLIT_GROUP_FIVE, SPLIT_GROUP_SIX,
    SPLIT_LATE_TWO, SPLIT_LATE_THREE, SPLIT_LATE_FOUR, SPLIT_LATE_FIVE, SPLIT_LATE_SIX,
    PREBUILD_PROJECT, PREBUILD_COPIES, PREBUILD_AVOIDED_BYTES,
    PREBUILD_KEY_NEW, PREBUILD_KEY_REUSED,
    SCRATCH_SPARE_SMALL, SCRATCH_SPARE_FULL, SCRATCH_NEW_SMALL, SCRATCH_NEW_FULL,
    SCRATCH_FAILED_SMALL, SCRATCH_FAILED_FULL,
    RT_ARGUMENT_EARLIER_BYTES, RT_ARGUMENT_ACTIVE_BYTES, RT_ARGUMENT_GROW_BYTES,
    RT_GUIDE_READ, RT_GUIDE_WRITE, RT_GUIDE_MISS, RT_GUIDE_UNUSED,
    RT_GUIDE_EXTRA, RT_GUIDE_REFUSED,
    RT_POOL_READY, RT_POOL_SHORT, RT_POOL_BYPASS, RT_POOL_READY_BYTES,
    HEAP_CONTROL, HEAP_DECLINED, HEAP_PAGES, HEAP_GROUPS, HEAP_SAVED,
    HEAP_INDEXED, HEAP_SPLIT, HEAP_BANDS,
    SNAP_LOCAL, SNAP_SPILL, SNAP_CHECK, SNAP_MISMATCH,
    RETURN_BORROW, RETURN_REBUILD, RETURN_VIEW, RETURN_JOIN, RETURN_SPILL,
    RETURN_CHECK, RETURN_MISMATCH,
    SCAN_SMALL, SCAN_PARTS, SCAN_OWNERS, SCAN_WAITS, SCAN_CHECK, SCAN_MISMATCH,
    MERGE_LAZY, MERGE_ALLOC, MERGE_ACCEPT, MERGE_DECLINE, MERGE_STREAM_BYTES, MERGE_CHECK,
    RT_LOOKUP_TWO, RT_LOOKUP_THREE, RT_LOOKUP_WIDE, RT_LOOKUP_PIVOT,
    RT_LOOKUP_PIVOT_PAIR, RT_LOOKUP_REFUSED, RT_LOOKUP_NO_KEY, RT_LOOKUP_SHORT,
    RT_LOOKUP_ORIGINAL, RT_LOOKUP_EMPTY, RT_LOOKUP_ENCODED_INPUTS, RT_TABLE_FIRST,
    RT_TABLE_SECOND, RT_TABLE_MAP, RT_TABLE_WALKS, RT_TABLE_PAUSED,
    RT_TABLE_RESUMED, BIN_SHORTENED, BIN_ORDINARY, BIN_OMITTED_BYTES,
    SLOT_DIRECT, SLOT_MOVED, SLOT_SCAN, SCAN_LINEAR,
    SCAN_SORT, SCAN_INPUT, SCAN_OUTPUT, SCAN_REFERENCE,
    TRI_PAIR, TRI_SHARED, TRI_REFUSED, TRI_GENERIC,
    TRI_ORIGINAL, TRI_INPUTS, TRI_PAIRS, TRI_GROUPS_AVOIDED,
    CUT_SKIPPED, CUT_SENT_EXTRA, CUT_RESTRICTED, CUT_TAIL,
    CUT_VETO, CUT_CHECK, CUT_REJECTED, CUT_SELECTED,
    CUT_REPORT, CUT_SENT_BASE, CUT_WAIT, CUT_MISMATCH,
    CUT_ORDER, CUT_DEPENDENCY, CUT_UNMATCHED, CUT_VISITED,
    PACK_BLOCKS, PACK_WORDS, PACK_REFUSED, PACK_ORIGINAL,
    PACK_INPUTS, PACK_EMPTY, PACK_REUSED, REFRESH_RESUMED,
    REFRESH_NARROWED, REFRESH_AVOIDED, REFRESH_ROWS, REFRESH_CHECK,
    REFRESH_MISMATCH, REFRESH_TRY_RESUME, REFRESH_TRY_NARROW, REFRESH_TRY_AVOID,
    REFRESH_TRY_ROWS, BLOB_RECYCLED, BLOB_EMPTY, BLOB_LOCKS,
    BLOB_BYPASS, BLOB_REUSED_BYTES, BLOB_FRESH, BLOB_BUSY,
    RECORD_MOVED, RECORD_RETRY, RECORD_STARTED, RECORD_INIT_BYTES,
    RECORD_WARM_BYTES, RECORD_MOVED_BYTES,
    ORDER_INLINE, ORDER_RUNS, ORDER_BARRIERS, ORDER_TREES, ORDER_CHECK,
    ORDER_MISMATCH,
    TARGET_DEFERRED, TARGET_SKIPPED, TARGET_SELECTED, TARGET_OVERFLOW, TARGET_CHECK,
    TARGET_MISMATCH,
    SPAN_ORDERED, SPAN_SAME, SPAN_NEXT, SPAN_BACK, SPAN_SEARCH,
    SPAN_STOP, SPAN_SMALL, SPAN_CHECK, SPAN_MISMATCH,
    TRI_QUADS, TRI_TILES, TRI_LINEAR, TRI_BLOCKS, TRI_EDGES,
    POS_ADJACENT, POS_STRIPED, POS_REFUSED, POS_ORIGINAL, POS_INPUTS, POS_REUSED, POS_PAIRS, POS_WIDE,
    DS_INDEX, DS_JOIN, DS_HINT, DS_COMPACT, DS_SMALL, DS_DISABLED, DS_FAILED,
    DS_ORIGINAL, DS_JOINED, DS_CACHED, DS_NEW,
    BS_TEXTURE, BS_SNAPSHOT, BS_COMBINED, BS_FALLBACK, BS_CHECK, BS_MISMATCH,
    BS_PREFIX, BS_TABLE, BS_SINGLE, BS_SOURCE,
    SS_VECTOR, SS_PAIR, SS_QUAD, SS_BALANCED, SS_TRIMMED, SS_MIXED, SS_FALLBACK,
    SS_ORIGINAL, SS_CLEAN, SS_RUNS, SS_SLOTS, SS_COPIES, SS_BYTES,
    QUEUE_SORT, QUEUE_RANK, QUEUE_LOOKUP, QUEUE_STOP, QUEUE_FRONT, QUEUE_BACK, QUEUE_WEIGHTS,
    CBV_LOCAL, CBV_CHECKED, CBV_REPEAT, CBV_WINDOW, CBV_INDEX, CBV_RECENT, CBV_REUSED, CBV_LEGACY, CBV_MISMATCH,
    TURN_HANDOFF, TURN_WIDE, TURN_SPREAD, TURN_ORIGINAL, TURN_RELEASE,
    SS_CHUNKS, SS_CHUNK_SLOTS, SS_CHUNK_ENTRIES, SS_CHUNK_GROUPS, SS_PREVIOUS_GROUPS,
    RTP_LOCAL, RTP_SHARED, RTP_EMPTY, RTP_DRAIN, RTP_FIT, RTP_MISS, RTP_MISS_BYTES,
    RTP_REFUSED, RTP_ELIGIBLE, RTP_LOAN, RTP_EXTRA_BYTES, RTP_RESERVED, RTP_YIELD,
    DETAIL_CHOICES, DETAIL_COARSER, DETAIL_INVALID, DETAIL_SAMPLES,
    BH_BOUND, BH_PREFIX, BH_REFILL, BH_LINEAR, BH_VISITS, BH_REFILL_LINEAR, BH_MISMATCH,
    ZLIB_WATCH, ZLIB_READ, ZLIB_DECODE, ZLIB_FRESH, ZLIB_SPARE, ZLIB_BUSY,
    ZLIB_READY, ZLIB_DONE, ZLIB_BYTES, ZLIB_FAILED,
    LAYOUT_LOOKUP, LAYOUT_BUFFERS, LAYOUT_PARAMS, LAYOUT_SAMPLERS, LAYOUT_REPACK,
    LAYOUT_QUIET, LAYOUT_PROBE, LAYOUT_BUSY, LAYOUT_PEER, LAYOUT_CREATE,
    TX_QUERY, TX_LOCAL, TX_SHARED, TX_DRIVER, TX_INVALID, TX_CLEAR, TX_STORE, TX_REPLACE, TX_RACE, TX_BYPASS,
    TB_TOTAL_FAST, TB_TOTAL_FULL, TB_TOTAL_DUE, TB_PAGE_FAST, TB_PAGE_FULL, TB_PAGE_DUE,
    CR_INDEXED, CR_REPEATED, CR_LINEAR, CR_CHECKED, CR_PROBES, CR_ORIGINAL, CR_MISMATCH,
    FP_EXACT, FP_LAYER, FP_DRIVER, FP_BYPASS, FP_CHECKED, FP_UPLOAD, FP_READ, FP_MISMATCH,
    MR_DENSE, MR_LISTED, MR_REUSE, MR_ADVANCE, MR_BANDS, MR_FULL, MR_BYTES, MR_SKIPPED, MR_MISMATCH,
    DW_SAME, DW_PARTIAL, DW_FULL, DW_WORDS, DW_MISMATCH,
    UH_SOURCE, UH_SCRATCH, UH_MOVE, UH_QUERIES, UH_FIRST, UH_INLINE, UH_MISMATCH,
    ZLIB_RECOVERED, ZLIB_DEFER, ZLIB_RESUME, ZLIB_FAILURE_PROBE, ZLIB_PIN,
    SP_TAKE, SP_LARGE, SP_BUSY, SP_POST, SP_CHECK, SP_BYTES,
    PH_DUAL, PH_FRESH, PH_UPGRADE, PH_ROOT, PH_DIRECT, PH_MISMATCH,
    TM_REQUESTS, TM_VISITS, TM_SKIP, TM_AUDIT, TM_MISMATCH,
    RQ_CHECKED, RQ_BATCHES, RQ_STEPS, RQ_BYTES, RQ_PRESSURE, RQ_MISMATCH,
}

#[cfg(any(test, all(feature = "compiler-trials", not(feature = "continuation"))))]
#[derive(Clone, Copy)]
pub(crate) enum ChunkSource {
    Spare,
    New,
    Failed,
}

// One counter per completed attempt, including failed requests. The
// recorded capacity is traffic through the list pool, never peak VRAM.
#[cfg(any(test, all(feature = "compiler-trials", not(feature = "continuation"))))]
pub(crate) fn scratch(small: bool, source: ChunkSource) -> &'static Counter {
    match (small, source) {
        (true, ChunkSource::Spare) => &SCRATCH_SPARE_SMALL,
        (false, ChunkSource::Spare) => &SCRATCH_SPARE_FULL,
        (true, ChunkSource::New) => &SCRATCH_NEW_SMALL,
        (false, ChunkSource::New) => &SCRATCH_NEW_FULL,
        (true, ChunkSource::Failed) => &SCRATCH_FAILED_SMALL,
        (false, ChunkSource::Failed) => &SCRATCH_FAILED_FULL,
    }
}

// Each issue adds to exactly one slot. Sampling several running workers
// cannot separate an issue from its part count or its chosen route.
#[cfg(any(test, all(feature = "compiler-trials", not(feature = "continuation"))))]
fn split_slot(parts: u32, grouped: bool) -> Option<&'static Counter> {
    Some(match (parts, grouped) {
        (2, true) => &SPLIT_GROUP_TWO,
        (3, true) => &SPLIT_GROUP_THREE,
        (4, true) => &SPLIT_GROUP_FOUR,
        (5, true) => &SPLIT_GROUP_FIVE,
        (6, true) => &SPLIT_GROUP_SIX,
        (2, false) => &SPLIT_LATE_TWO,
        (3, false) => &SPLIT_LATE_THREE,
        (4, false) => &SPLIT_LATE_FOUR,
        (5, false) => &SPLIT_LATE_FIVE,
        (6, false) => &SPLIT_LATE_SIX,
        _ => return None,
    })
}

#[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
pub(crate) fn split(parts: u32, grouped: bool) {
    if let Some(counter) = split_slot(parts, grouped) {
        counter.add(1);
    }
}

fn line(phase: &str, sample: u64, fields: &[(&str, &Counter)]) -> String {
    let mut text = format!("VODKA trials v31 phase={phase} sample={sample}");
    for &(name, counter) in fields {
        let value = counter.0.load(Relaxed);
        let _ = write!(text, " {name}={value}");
    }
    text
}

fn report(phase: &str) {
    if ENABLED.load(Relaxed) {
        #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
        if phase == "play" {
            bind_windows::checkpoint();
            let (choices, reduced, invalid) = crate::cardmem::detail::interim();
            DETAIL_CHOICES.0.store(choices, Relaxed);
            DETAIL_COARSER.add(u64::from(reduced));
            DETAIL_INVALID.add(u64::from(invalid));
            DETAIL_SAMPLES.add(1);
        }
        #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
        crate::texheap::info_reuse::sample();
        #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
        crate::texheap::budget_reads::sample();
        let sample = SERIAL.fetch_add(1, Relaxed) + 1;
        tracing::info!("{}", line(phase, sample, FIELDS));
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
        assert_eq!(line("prepare", 1, &fields), "VODKA trials v31 phase=prepare sample=1 A=0 B=0");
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
                format!("VODKA trials v31 phase=play sample={sample} A=10000 B=4398046511104")
            );
        }
    }

    #[test]
    fn split_counts_keep_routes_and_part_counts_together() {
        let mut visited = std::collections::BTreeSet::new();
        for parts in 0..=7 {
            for group in [false, true] {
                let Some(slot) = split_slot(parts, group) else {
                    assert!(!(2..=6).contains(&parts));
                    continue;
                };
                assert!((2..=6).contains(&parts));
                assert!(visited.insert(std::ptr::from_ref(slot)));
                let name = FIELDS.iter()
                    .find_map(|&(name, item)| std::ptr::eq(slot, item).then_some(name))
                    .expect("published route");
                let suffix = ["TWO", "THREE", "FOUR", "FIVE", "SIX"][(parts - 2) as usize];
                let route = if group { "GROUP" } else { "LATE" };
                assert_eq!(name, format!("SPLIT_{route}_{suffix}"));
            }
        }
        assert_eq!(visited.len(), 10);
    }

    #[test]
    fn each_chunk_attempt_has_one_size_and_outcome() {
        let mut seen = std::collections::BTreeSet::new();
        for small in [false, true] {
            for (outcome, tag) in [
                (ChunkSource::New, "NEW"), (ChunkSource::Spare, "SPARE"), (ChunkSource::Failed, "FAILED"),
            ] {
                let slot = scratch(small, outcome);
                let (_, counter) = FIELDS.iter()
                    .find(|(name, _)| *name == format!("SCRATCH_{tag}_{}", if small { "SMALL" } else { "FULL" }))
                    .unwrap();
                assert!(std::ptr::eq(slot, *counter));
                assert!(seen.insert(std::ptr::from_ref(slot)));
            }
        }
        assert_eq!(seen.len(), 6);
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
        assert_eq!(names.len(), 417);
        assert_eq!(line("play", 1, FIELDS).split_whitespace().count(), names.len() + 5);
    }
}
