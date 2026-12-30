//! Bounded scratch for translation-queue searches. The index borrows
//! the locked queue or a frozen pending slice. It never owns a recording,
//! caches a changing weight or survives a removal.

use super::{Recording, pending_position, work_key};
use std::collections::VecDeque;
use std::ops::Index;
use std::sync::{Arc, OnceLock};

const SLOTS: usize = 128;
const BUCKETS: usize = 256;
const EMPTY: u8 = u8::MAX;
pub(super) const RANKS: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Mode {
    pub(super) lookup: bool,
    pub(super) rank: bool,
    pub(super) reuse: bool,
}

static MODE: OnceLock<Mode> = OnceLock::new();

fn select(value: &str, native: bool, no_mods: bool, joint: bool) -> Mode {
    if !native || !no_mods || joint {
        return Mode::default();
    }
    Mode {
        lookup: matches!(value, "lookup" | "combined" | "reuse"),
        rank: matches!(value, "rank" | "combined" | "reuse"),
        reuse: value == "reuse",
    }
}

// Read settings during pool startup, before any critical section.
pub(super) fn arm() {
    let _ = MODE.get_or_init(|| {
        let Ok(value) = crate::trial_env::var("LARP_THIN_LARGEST_FIRST") else { return Mode::default() };
        if !matches!(value.as_str(), "rank" | "lookup" | "combined" | "reuse") {
            return Mode::default();
        }
        select(
            &value,
            cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
            std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
            crate::joint::active() || std::env::var_os("VODKA_TEST_JOINT").is_some(),
        )
    });
}

pub(super) fn mode() -> Mode {
    MODE.get().copied().unwrap_or_default()
}

#[cfg(feature = "diagnostics")]
mod counts {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    pub(super) static SORTS: AtomicU64 = AtomicU64::new(0);
    pub(super) static PROMOTIONS: AtomicU64 = AtomicU64::new(0);
    pub(super) static SEARCHES: AtomicU64 = AtomicU64::new(0);

    // Only the frame reporter emits text, outside READY.
    pub(super) fn report() {
        static SEEN: AtomicU64 = AtomicU64::new(0);
        let sorts = SORTS.load(Relaxed);
        let promotions = PROMOTIONS.load(Relaxed);
        let searches = SEARCHES.load(Relaxed);
        let flags = u64::from(sorts > 0) | (u64::from(promotions > 0) << 1) | (u64::from(searches > 0) << 2);
        if flags != 0 && SEEN.fetch_or(flags, Relaxed) & flags != flags {
            tracing::info!(sorts, promotions, searches, "deferred lists: bounded queue work");
        }
    }
}

#[cfg(feature = "diagnostics")]
pub(super) fn report() {
    counts::report();
}

/// Links refer to live positions in the borrowed container.
/// Insert backwards to return the first occurrence even on a
/// collision or duplicate. A hash alone never establishes membership.
pub(super) struct Positions<'a, T: ?Sized> {
    source: &'a T,
    head: [u8; BUCKETS],
    next: [u8; SLOTS],
}

fn bucket(rec: &Arc<Recording>) -> usize {
    let key = Arc::as_ptr(rec) as usize as u64;
    (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 56) as usize
}

impl<'a, T: Index<usize, Output = Arc<Recording>> + ?Sized> Positions<'a, T> {
    fn new(source: &'a T, len: usize) -> Self {
        assert!(len <= SLOTS);
        let mut out = Self { source, head: [EMPTY; BUCKETS], next: [EMPTY; SLOTS] };
        for i in (0..len).rev() {
            let b = bucket(&source[i]);
            out.next[i] = out.head[b];
            out.head[b] = i as u8;
        }
        out
    }

    pub(super) fn first(&self, target: &Arc<Recording>) -> Option<usize> {
        let mut at = self.head[bucket(target)];
        while at != EMPTY {
            let pos = usize::from(at);
            if Arc::ptr_eq(&self.source[pos], target) {
                return Some(pos);
            }
            at = self.next[pos];
        }
        None
    }
}

pub(super) fn ranks(pending: &[Arc<Recording>]) -> Positions<'_, [Arc<Recording>]> {
    #[cfg(feature = "diagnostics")]
    {
        counts::PROMOTIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        crate::trial_counts::QUEUE_RANK.add(1);
    }
    Positions::new(pending, pending.len())
}

/// Read each moving key once. The original position breaks all ties.
/// Apply permutation cycles with swaps, never cloning or dropping an Arc.
pub(super) fn order(pending: &mut [Arc<Recording>], by_size: bool) {
    use std::cmp::Reverse;
    assert!(pending.len() <= RANKS);
    let mut rows = [(Reverse((false, 0u64)), 0u8); RANKS];
    let rows = &mut rows[..pending.len()];
    for (i, rec) in pending.iter().enumerate() {
        rows[i] = (Reverse(work_key(rec, by_size)), i as u8);
    }
    rows.sort_unstable();
    for start in 0..rows.len() {
        let mut pos = start;
        loop {
            let from = usize::from(rows[pos].1);
            rows[pos].1 = pos as u8;
            if from == start {
                break;
            }
            pending.swap(pos, from);
            pos = from;
        }
    }
    #[cfg(feature = "diagnostics")]
    {
        counts::SORTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        crate::trial_counts::QUEUE_SORT.add(1);
    }
}

pub(super) fn eligible(ready: usize, pending: usize) -> bool {
    (8..=SLOTS).contains(&ready) && pending >= 6
}

// A zero is a lower bound on all later unsigned samples. Preserve
// first-on-tie order and sample a changing weight at most once per
// visited element. No earlier sample is used to choose the fallback.
fn least<T>(rows: &[T], mut weight: impl FnMut(&T) -> u64) -> Option<(usize, usize)> {
    let mut index = 0;
    let mut low = u64::MAX;
    for (i, row) in rows.iter().enumerate() {
        let size = weight(row);
        if size == 0 {
            return Some((i, rows.len() - 1 - i));
        }
        if size < low {
            index = i;
            low = size;
        }
    }
    (!rows.is_empty()).then_some((index, 0))
}

// The queue is still held and unchanged. Only trim an endpoint which
// just failed an exact identity search. Passing the same suffix length
// and scan budget to the index preserves its construction threshold.
fn retry<T>(pending: &[T], missed: usize) -> (&[T], usize, usize) {
    debug_assert!(missed < pending.len());
    if missed == 0 {
        (&pending[1..], 2, 0)
    } else if missed == pending.len() - 1 {
        (&pending[..missed], 1, 1)
    } else {
        (pending, 1, 0)
    }
}

pub(super) fn lightest(
    ready: &VecDeque<Arc<Recording>>, pending: &[Arc<Recording>],
) -> Option<usize> {
    let (index, _later) = least(pending, |job| job.remaining_work())?;
    #[cfg(feature = "diagnostics")]
    if _later != 0 {
        crate::trial_counts::QUEUE_STOP.add(1);
        crate::trial_counts::QUEUE_WEIGHTS.add(_later as u64);
    }
    if let Some(at) = ready.iter().position(|r| Arc::ptr_eq(r, &pending[index])) {
        return Some(at);
    }
    let (rest, scans, tail) = retry(pending, index);
    #[cfg(feature = "diagnostics")]
    if scans == 2 {
        crate::trial_counts::QUEUE_FRONT.add(1);
    } else if tail == 1 {
        crate::trial_counts::QUEUE_BACK.add(1);
    }
    if eligible(ready.len(), pending.len()) {
        indexed(ready, rest, true, scans * ready.len(), tail)
    } else {
        pending_position(rest, true, |rec, _| ready.iter().position(|r| Arc::ptr_eq(r, rec)))
    }
}

/// On a failed smallest-first lookup, the caller already examined the
/// whole queue. Wait for at least one more queue's worth of pointer
/// checks and four later candidates before building anything.
pub(super) fn claim(
    ready: &VecDeque<Arc<Recording>>,
    pending: &[Arc<Recording>],
    smallest: bool,
) -> Option<usize> {
    debug_assert!(eligible(ready.len(), pending.len()));
    indexed(ready, pending, smallest, if smallest { ready.len() } else { 0 }, 0)
}

fn indexed(
    ready: &VecDeque<Arc<Recording>>, pending: &[Arc<Recording>],
    smallest: bool, mut checked: usize, tail: usize,
) -> Option<usize> {
    let mut map = None;
    pending_position(pending, smallest, |rec, left| {
        if map.is_none() && checked >= 2 * ready.len() && left + tail >= 4 {
            map = Some(Positions::new(ready, ready.len()));
            #[cfg(feature = "diagnostics")]
            {
                counts::SEARCHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                crate::trial_counts::QUEUE_LOOKUP.add(1);
            }
        }
        if let Some(positions) = &map {
            return positions.first(rec);
        }
        let found = ready.iter().position(|item| Arc::ptr_eq(item, rec));
        checked += found.map_or(ready.len(), |i| i + 1);
        found
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{ReadyQueue, held, promote_ranked, take_required};
    use std::sync::Mutex;
    use std::sync::atomic::Ordering::Release;

    fn job(i: usize) -> Arc<Recording> {
        let r = Arc::new(Recording::new(if i % 5 == 0 { 2 } else { 0 }));
        r.handed_words.store((i % 17 + 1) as u64, Release);
        r.required.store(true, Release);
        r
    }

    fn id(r: &Arc<Recording>) -> usize {
        Arc::as_ptr(r) as usize
    }

    #[test]
    fn queue_trial_is_explicit_and_excludes_joint_and_modified_runs() {
        for (name, rank, lookup) in [("rank", true, false), ("lookup", false, true), ("combined", true, true), ("reuse", true, true)] {
            assert_eq!(select(name, true, true, false), Mode { rank, lookup, reuse: name == "reuse" });
            assert_eq!(select(name, false, true, false), Mode::default());
            assert_eq!(select(name, true, false, false), Mode::default());
            assert_eq!(select(name, true, true, true), Mode::default());
        }
        for name in ["", "0", "1", "auto", "Combined", "rank "] {
            assert_eq!(select(name, true, true, false), Mode::default());
        }
        for len in [0, 1, 7, 8, 127, 128, 129, usize::MAX] {
            assert_eq!(eligible(len, 6), (8..=128).contains(&len));
            assert!(!eligible(len, 5));
        }
    }

    #[test]
    fn permutation_preserves_largest_first_class_and_duplicate_ties() {
        let jobs: Vec<_> = (0..RANKS).map(job).collect();
        for by_size in [true, false] {
            for n in 0..=RANKS {
                let mut p: Vec<_> = (0..n).map(|i| jobs[(11 * i + i % 4) % RANKS].clone()).collect();
                for turn in 0..4 {
                    if turn == 1 { p.reverse(); }
                    if turn == 2 && n > 1 { p.rotate_left(1); }
                    let mut reference = p.clone();
                    reference.sort_by_cached_key(|r| std::cmp::Reverse(work_key(r, by_size)));
                    order(&mut p, by_size);
                    assert!(p.iter().zip(&reference).all(|(a, b)| Arc::ptr_eq(a, b)));
                }
            }
        }
    }

    #[test]
    fn all_collisions_keep_first_identity_and_missing_entries() {
        let mut q: VecDeque<_> = (0..SLOTS).map(job).collect();
        q.rotate_left(7);
        q[127] = q[3].clone();
        let mut map = Positions::new(&q, q.len());
        // Force even unrelated keys into the same full bucket.
        map.head.fill(0);
        for i in 0..SLOTS - 1 {
            map.next[i] = (i + 1) as u8;
        }
        map.next[SLOTS - 1] = EMPTY;
        for rec in &q {
            assert_eq!(map.first(rec), q.iter().position(|r| Arc::ptr_eq(r, rec)));
        }
        assert_eq!(map.first(&job(9)), None);
        assert_eq!(map.first(&q[127]), Some(3));
    }

    #[test]
    fn ranked_promotion_reuses_the_locked_moves_and_wake_count() {
        let jobs: Vec<_> = (0..87).map(job).collect();
        for i in (0..jobs.len()).step_by(7) { jobs[i].done.store(true, Release); }
        for n in [16, 17, 31, 32, 63, 64] {
            let mut pending: Vec<_> = (0..n).map(|i| jobs[(31 * i) % 53].clone()).collect();
            order(&mut pending, true);
            let map = ranks(&pending);
            for workers_first in [false, true] {
                let mut source = VecDeque::from(jobs[3..].to_vec());
                source.rotate_left(n);
                let run = |indexed| {
                    let queue = Mutex::new(ReadyQueue { queue: source.clone(), idle: 7, ..ReadyQueue::new() });
                    let mut slots = vec![None; n];
                    let (picked, wake) = promote_ranked(
                        &queue, workers_first, &mut slots,
                        |rec| if indexed { map.first(rec) } else { pending.iter().position(|r| Arc::ptr_eq(r, rec)) },
                        |state, count| state.idle.min(count),
                    );
                    assert!(slots.iter().all(Option::is_none));
                    let left: Vec<_> = held(&queue).queue.iter().map(id).collect();
                    (picked.as_ref().map(id), wake, left)
                };
                assert_eq!(run(false), run(true));
            }
        }
    }

    #[test]
    fn fallback_matches_a_linear_search_of_wrapped_and_changing_queues() {
        let jobs: Vec<_> = (0..191).map(job).collect();
        for n in [8, 15, 16, 17, 48, 64, 127, 128] {
            let mut q = VecDeque::from(jobs[19..19 + n].to_vec());
            q.rotate_left(n / 3);
            let mut pending = jobs[..65].to_vec();
            for j in 0..64 {
                jobs[j].translated_words.store(j as u64 % 13, Release);
                pending.rotate_left(1);
                for smallest in [true, false] {
                    // Independent bounds, including ties and zero-work jobs.
                    let expected = pending.iter().filter_map(|rec| {
                        let at = q.iter().position(|r| Arc::ptr_eq(r, rec))?;
                        Some((if smallest { rec.remaining_work() } else { 0 }, at))
                    }).min_by_key(|item| item.0).map(|item| item.1);
                    assert_eq!(claim(&q, &pending, smallest), expected);
                }
                q.rotate_right(1);
            }
        }
    }

    #[test]
    fn the_first_zero_ends_sampling_and_all_ties_keep_the_first_recording() {
        for n in [0, 1, 2, 6, 7, 16, 32, 63, 128, 129] {
            for zero in 0..=n {
                let mut rows = vec![u64::MAX; n];
                if zero < n { rows[zero..].fill(0); }
                for i in [n, 0, 2, n / 2] {
                    if i < zero { rows[i] = 9; }
                    let mut seen = 0;
                    let found = least(&rows, |&w| { seen += 1; w });
                    let expected = rows.iter().enumerate().min_by_key(|&(_, w)| *w).map(|x| x.0);
                    assert_eq!(found.map(|(at, _)| at), expected);
                    assert_eq!(seen, (zero + 1).min(n));
                    assert_eq!(found.map_or(0, |(_, left)| left), n - seen);
                }
            }
        }
    }

    #[test]
    fn missed_edges_preserve_rank_counts_and_live_tie_order() {
        let jobs: Vec<_> = (0..192).map(job).collect();
        for n in [1, 7, 8, 17, 63, 128, 129] {
            let mut ready = VecDeque::from(jobs[4..4 + n].to_vec());
            if n > 1 { ready[1] = jobs[4].clone(); }
            for len in [1, 2, 5, 6, 7, 32, 64, 129] {
                let mut pending: Vec<_> = (0..len).map(|i| jobs[(i * 13 % 157) + 4].clone()).collect();
                for bad in 0..len {
                    let saved = std::mem::replace(&mut pending[bad], jobs[1].clone());
                    let (rest, scans, tail) = retry(&pending, bad);
                    assert_eq!(scans, if bad == 0 { 2 } else { 1 });
                    assert_eq!(tail, usize::from(bad != 0 && bad + 1 == len));
                    assert_eq!(rest.len() + tail + (scans - 1), len);
                    jobs[1].translated_words.store(u64::MAX, Release);
                    for i in [0, 1, 3, 8] {
                        jobs[4].translated_words.store(i, Release);
                        let expected = pending.iter().filter_map(|r| {
                            Some((r.remaining_work(), ready.iter().position(|q| Arc::ptr_eq(q, r))?))
                        }).min_by_key(|&(size, _)| size).map(|x| x.1);
                        assert_eq!(lightest(&ready, &pending), expected);
                        ready.rotate_left(1 % n);
                    }
                    pending[bad] = saved;
                }
            }
            assert_eq!(lightest(&ready, &[]), None);
            assert_eq!(lightest(&ready, &vec![jobs[1].clone(); 20]), None);
        }
    }

    #[test]
    fn simultaneous_worker_and_indexed_fallback_take_each_job_once() {
        let jobs: Vec<_> = (0..96).map(job).collect();
        let ready = Mutex::new(VecDeque::from(jobs[8..].to_vec()));
        let go = std::sync::Barrier::new(2);
        let mut taken = std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                go.wait();
                std::iter::from_fn(|| take_required(&mut held(&ready), true)).collect::<Vec<_>>()
            });
            go.wait();
            let mut picked: Vec<_> = std::iter::from_fn(|| {
                let mut q = held(&ready);
                if !eligible(q.len(), jobs.len()) { return q.pop_front(); }
                let at = claim(&q, &jobs, true)?;
                q.remove(at)
            }).collect();
            picked.extend(worker.join().unwrap());
            picked
        });
        assert_eq!(taken.len(), jobs.len() - 8);
        taken.sort_unstable_by_key(id);
        let mut expected = jobs[8..].to_vec();
        expected.sort_unstable_by_key(id);
        assert!(taken.iter().zip(&expected).all(|(a, b)| Arc::ptr_eq(a, b)));
    }
}
