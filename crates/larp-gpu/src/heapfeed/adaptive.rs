//! Route an entire drain, never a subset. Large uploads can start on the
//! copy queue during preparation. Keep sparse, short entries on the existing
//! grouped graphics path where issuing many copy commands is expensive.
//! The owner of queued data and the original overlap plan never change.
use super::{AtomicU64, Ordering, CopyUp};

#[cfg(test)]
const LARGE: u64 = 64 << 10;
const LIMIT: u64 = crate::host::EARLY_COPY_BYTES;
// In the local alternating GPU query test, only the high-count,
// short-write groups consistently amortized the dispatch. Retain all
// original waits and never split a drain across queues for this hint.
const MIN_COPIES: usize = 512;
const SHORT_COPY: u64 = 64;
const PER_COPY: u64 = 128;
const ENTRY_LIMIT: u64 = 4096;

// Availability depends on the complete launch and on the qualified GPU.
// An independent scatter trial must still exercise its original policy.
#[inline]
pub(crate) fn enabled() -> bool {
    crate::joint::combined_experiments() && crate::joint::rendering()
}

// Most of the small entries stay in per-shard scratch. Approximate
// bulk only with separately staged pieces. Stop touching a contended
// cache line once a full early list has accumulated.
static BULK: AtomicU64 = AtomicU64::new(0);

/// This hint never publishes data. A stale hint only changes when we ask
/// for a drain. The real queue and final take remain authoritative.
#[inline]
pub(super) fn staged(len: u64) {
    if len > super::SMALL_MAX as u64 && enabled() {
        note(&BULK, len);
    }
}

#[inline]
fn note(pending: &AtomicU64, len: u64) {
    if pending.load(Ordering::Relaxed) < LIMIT {
        pending.fetch_add(len.min(LIMIT), Ordering::Relaxed);
    }
}

pub(super) fn taking() {
    if BULK.load(Ordering::Relaxed) != 0 {
        BULK.store(0, Ordering::Relaxed);
    }
}

#[inline]
pub(crate) fn start_early() -> bool {
    BULK.load(Ordering::Relaxed) >= LIMIT && enabled()
}

/// Charge all submitted lengths before overlap elimination. Overlap can
/// only lower the number of bytes actually issued. Any overflow or outlier
/// takes the normal copy path, which handles all alignments and sizes.
fn short<R>(copies: &[CopyUp<R>]) -> bool {
    if copies.len() < MIN_COPIES {
        return false;
    }
    let unit = if copies.len() < 2 * MIN_COPIES { SHORT_COPY } else { PER_COPY };
    let mut remaining = (copies.len() as u64).saturating_mul(unit).min(LIMIT);
    let mut aligned = 0;
    for c in copies {
        if c.len > ENTRY_LIMIT || c.len > remaining {
            return false;
        }
        remaining -= c.len;
        if c.len != 0 && (c.at | c.offset | c.len) & 3 == 0 {
            aligned += 1;
        }
    }
    aligned >= MIN_COPIES && aligned >= copies.len() - copies.len() / 8
}

// A small final batch can join a graphics submission that is already
// about to run. Only do this when it would otherwise need a separate
// copy list, signal and dependency. Never delay an early transfer.
// Entries exceeding one short group stay on CopyBufferRegion in the
// same prelude, after the common copy planner resolves all overlap.
pub(crate) const INLINE_BYTES: u64 = 128;
const MAX_TAIL: u64 = 128 << 10;
const MIN_TINY: usize = 8;

fn fits_tail<R>(copies: &[CopyUp<R>]) -> bool {
    if copies.len() < MIN_TINY { return false; }
    let mut tiny = 0;
    let mut left = MAX_TAIL;
    for c in copies {
        if c.len > left { return false; }
        left -= c.len;
        if (1..=INLINE_BYTES).contains(&c.len) && (c.at | c.offset | c.len) & 3 == 0 {
            tiny += 1;
        }
    }
    tiny >= MIN_TINY && tiny >= copies.len().div_ceil(2)
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub(crate) enum Delivery { Copy, Grouped, Tail }

fn choose<R>(early: bool, alone: bool, copies: &[CopyUp<R>]) -> Delivery {
    if early {
        Delivery::Copy
    } else if short(copies) {
        Delivery::Grouped
    } else if alone && fits_tail(copies) {
        Delivery::Tail
    } else {
        Delivery::Copy
    }
}

#[inline]
pub(crate) fn delivery<R>(early: bool, alone: bool, copies: &[CopyUp<R>]) -> Delivery {
    if enabled() { choose(early, alone, copies) } else { Delivery::Grouped }
}

// Aggregate only during the separate timestamp probe. Count requests as
// submitted before overlap elimination, and record actual route acceptance.
static TOTALS: [AtomicU64; 18] = [const { AtomicU64::new(0) }; 18];

pub(crate) fn tail(entries: usize, others: usize) {
    if crate::local_performance::combined::profiling() {
        TOTALS[15].fetch_add(1, Ordering::Relaxed);
        TOTALS[16].fetch_add(entries as u64, Ordering::Relaxed);
        TOTALS[17].fetch_add(others as u64, Ordering::Relaxed);
    }
}

pub(crate) fn publishing(heap_bytes: u64) {
    if heap_bytes != 0 && crate::local_performance::combined::profiling() {
        TOTALS[9].fetch_add(1, Ordering::Relaxed);
        TOTALS[10].fetch_add(heap_bytes, Ordering::Relaxed);
    }
}

pub(crate) fn sample<R>(early: bool, issued: bool, copies: &[CopyUp<R>]) {
    if !crate::local_performance::combined::profiling() {
        return;
    }
    let base = if issued { 6 } else if early { 0 } else { 3 };
    let (mut bytes, mut tiny, mut small) = (0u64, 0u64, 0u64);
    for c in copies {
        bytes = bytes.saturating_add(c.len);
        if c.len != 0 && (c.at | c.offset | c.len) & 3 == 0 {
            tiny += u64::from(c.len <= PER_COPY);
            small += u64::from(c.len <= ENTRY_LIMIT);
        }
    }
    let base_tiny = if early { 11 } else { 13 };
    TOTALS[base_tiny].fetch_add(tiny, Ordering::Relaxed);
    TOTALS[base_tiny + 1].fetch_add(small, Ordering::Relaxed);
    for (i, n) in [1, copies.len() as u64, bytes].into_iter().enumerate() {
        TOTALS[base + i].fetch_add(n, Ordering::Relaxed);
    }
}

pub(crate) fn line() {
    if !crate::local_performance::combined::profiling() {
        return;
    }
    let [early, early_entries, early_bytes, late, late_entries, late_bytes, grouped,
        grouped_entries, grouped_bytes, early_lists, early_heap_bytes, early_tiny, early_small, final_tiny,
        final_small, tails, tail_entries, tail_copies] = TOTALS.each_ref().map(|n| n.swap(0, Ordering::Relaxed));
    tracing::info!(early, early_entries, early_bytes, late, late_entries, late_bytes, grouped,
        grouped_entries, grouped_bytes, early_lists, early_heap_bytes, early_tiny, early_small, final_tiny,
        final_small, tails, tail_entries, tail_copies, "heap upload routes v1");
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entries(n: usize, bytes: u64) -> Vec<CopyUp<u32>> {
        (0..n).map(|i| CopyUp {
            class: crate::host::CopyClass::Heap,
            from: 1, to: 2, at: i as u64 * 4096, offset: 0, len: bytes,
        }).collect()
    }

    #[test]
    fn medium_uploads_accumulate_and_a_single_small_piece_does_not_force_a_list() {
        let pending = AtomicU64::new(0);
        note(&pending, LARGE);
        assert!(pending.load(Ordering::Relaxed) < LIMIT);
        for _ in 0..(LIMIT - LARGE) / 32768 {
            note(&pending, 32768);
        }
        assert_eq!(pending.load(Ordering::Relaxed), LIMIT);
        note(&pending, u64::MAX);
        assert_eq!(pending.load(Ordering::Relaxed), LIMIT);
        pending.store(0, Ordering::Relaxed);
        note(&pending, u64::MAX);
        assert_eq!(pending.load(Ordering::Relaxed), LIMIT);
    }

    #[test]
    fn only_small_aligned_batches_fit_the_per_copy_and_total_budgets() {
        assert!(!short(&entries(0, 4)));
        assert!(!short(&entries(MIN_COPIES - 1, 64)));
        assert!(short(&entries(MIN_COPIES, SHORT_COPY)));
        assert!(!short(&entries(MIN_COPIES, SHORT_COPY + 4)));
        assert!(!short(&entries(2 * MIN_COPIES - 1, PER_COPY)));
        assert!(short(&entries(2 * MIN_COPIES, PER_COPY)));
        assert!(!short(&entries(2 * MIN_COPIES, PER_COPY + 4)));
        let n = (LIMIT / PER_COPY) as usize;
        assert!(short(&entries(n, PER_COPY)));
        assert!(!short(&entries(n + 1, PER_COPY)));
        for bytes in [0, 3, 1023, LARGE, u64::MAX] {
            assert!(!short(&entries(2 * MIN_COPIES, bytes)));
        }
    }

    #[test]
    fn only_a_small_final_drain_that_avoids_a_separate_list_can_use_the_tail() {
        use Delivery::*;
        let mut v = entries(16, 64);
        for c in &mut v[8..] { c.len = 4096; }
        assert_eq!(choose(true, true, &v), Copy);
        assert_eq!(choose(false, false, &v), Copy);
        assert_eq!(choose(false, true, &v), Tail);
        v[0].at += 1;
        assert_eq!(choose(false, true, &v), Copy);
        v[0].at -= 1;
        v[15].len = MAX_TAIL - 7 * 4096 - 8 * 64;
        assert_eq!(choose(false, true, &v), Tail);
        v[15].len += 1;
        assert_eq!(choose(false, true, &v), Copy);
        v[15].len = u64::MAX;
        assert_eq!(choose(false, true, &v), Copy);
        assert_eq!(choose(false, true, &v[..7]), Copy);
        assert_eq!(choose(false, true, &v[..8]), Tail);
        assert_eq!(choose(false, true, &entries(512, 64)), Grouped);
        let mut mixed = entries(1_017, 12);
        mixed[0].len = 5_120;
        for c in &mut mixed[1_000..] { c.len = 2; }
        assert_eq!(choose(false, true, &mixed), Tail);
        assert_eq!(choose(true, true, &entries(512, 64)), Copy);
    }

    #[test]
    fn one_bulk_piece_moves_the_whole_drain_and_odd_writes_are_preserved() {
        let mut batch = entries(2 * MIN_COPIES, 64);
        batch[3].len = ENTRY_LIMIT;
        assert!(short(&batch));
        batch[3].len = ENTRY_LIMIT + 4;
        assert!(!short(&batch));
        batch[3].len = 64;
        let odd = batch.len() / 8;
        for c in &mut batch[..odd] {
            c.at += 2;
        }
        assert!(short(&batch));
        batch[odd].offset = 1;
        assert!(!short(&batch));
        assert_eq!(batch[odd].offset, 1);
        assert_eq!(batch[0].at, 2);
        assert_eq!(batch[3].len, 64);
    }
}
