//! Enumerate foreign writes for a refresh exactly once, preserving
//! the original owner order. A directory is private to one immutable
//! snapshot. No pointers into the flight queue survive planning.

use super::{Summary, search::Mode};

type Write = (usize, usize, usize);
type Interval = (usize, usize);
const LIMIT: usize = 65_536;
const END: u32 = u32::MAX;

struct Directory {
    // First row and row count in each joined interval.
    heads: Vec<(u32, u32)>,
    next: Vec<u32>,
}

impl Directory {
    fn build(written: &[Interval], by: &[Write]) -> Option<Self> {
        if written.len() > LIMIT || by.len() > LIMIT
            || written.iter().any(|&(a, b)| a >= b)
            || written.windows(2).any(|p| p[0].1 >= p[1].0)
        {
            return None;
        }
        let mut heads = Vec::new();
        let mut next = Vec::new();
        heads.try_reserve_exact(written.len()).ok()?;
        next.try_reserve_exact(by.len()).ok()?;
        heads.resize(written.len(), (END, 0u32));
        next.resize(by.len(), END);
        // Reverse insertion retains the exact original enumeration.
        for (row, &(_, a, b)) in by.iter().enumerate().rev() {
            let slot = written.partition_point(|r| r.1 <= a);
            let &(start, end) = written.get(slot)?;
            if a >= b || a < start || end < b {
                return None;
            }
            next[row] = heads[slot].0;
            heads[slot] = (row as u32, heads[slot].1 + 1);
        }
        Some(Self { heads, next })
    }
}

fn budget(mode: Mode, joined: usize, rows: usize) -> Option<usize> {
    if mode == Mode::Linear || !(8..=LIMIT).contains(&joined) || !(96..=LIMIT).contains(&rows) {
        return None;
    }
    // Charge two probes per binary search level plus a margin for
    // constructing the links. This estimates work, not elapsed time.
    let height = (usize::BITS - joined.leading_zeros()) as usize;
    Some((2 * height + 5) * rows + 2 * joined)
}

pub(super) struct Trial<'a> {
    written: &'a [Interval],
    by: &'a [Write],
    remaining: Option<usize>,
    directory: Option<Directory>,
    #[cfg(feature = "diagnostics")]
    check: bool,
    #[cfg(feature = "diagnostics")]
    stats: Stats,
}

impl<'a> Trial<'a> {
    pub(super) fn new(mode: Option<Mode>, written: &'a [Interval], by: &'a [Write]) -> Option<Self> {
        let mode = mode?;
        if !matches!(mode, Mode::Linear | Mode::Regions | Mode::RegionsGuarded | Mode::RegionsCheck) {
            return None;
        }
        Some(Self {
            written,
            by,
            remaining: budget(mode, written.len(), by.len()),
            directory: None,
            #[cfg(feature = "diagnostics")]
            check: mode == Mode::RegionsCheck,
            #[cfg(feature = "diagnostics")]
            stats: Stats::default(),
        })
    }

    pub(super) fn append(&mut self, s: &mut Summary, mine: usize, from: usize, to: usize) {
        #[cfg(feature = "diagnostics")]
        if self.check {
            // Only the original summary is consumed in compare mode.
            let (writes, title) = (s.writes.len(), s.title_writes.len());
            super::refresh_on_line(s, self.written, self.by, mine, from, to);
            let mut trial = Summary::default();
            self.collect(&mut trial, mine, from, to);
            self.stats.checked += 1;
            if s.writes[writes..] != trial.writes[..] || s.title_writes[title..] != trial.title_writes[..] {
                self.stats.mismatch += 1;
            }
            return;
        }
        self.collect(s, mine, from, to);
    }

    fn collect(&mut self, s: &mut Summary, mine: usize, from: usize, to: usize) {
        if from >= to {
            return;
        }
        let slot = self.written.partition_point(|r| r.1 <= from);
        if self.written.get(slot).is_none_or(|r| r.0 >= to) {
            return;
        }
        let single = self.written.get(slot + 1).is_none_or(|r| r.0 >= to);
        if single && self.remaining == Some(0) {
            self.remaining = None; // A failed build stays on the flat scan.
            self.directory = Directory::build(self.written, self.by);
        }
        if single && let Some(d) = &self.directory {
            let (mut row, count) = d.heads[slot];
            // Do not chase links in a dense interval.
            if count as usize * 4 <= self.by.len() {
                #[cfg(feature = "diagnostics")]
                {
                    self.stats.indexed += 1;
                    self.stats.examined += u64::from(count);
                }
                let start = s.writes.len();
                while row != END {
                    let (owner, a, b) = self.by[row as usize];
                    if owner != mine && a < to && from < b {
                        s.writes.push((owner, a.max(from), b.min(to)));
                    }
                    row = d.next[row as usize];
                }
                if s.writes.len() != start {
                    s.title_writes.push((from, to));
                }
                return;
            }
        }

        #[cfg(feature = "diagnostics")]
        {
            self.stats.flat += 1;
            self.stats.examined += self.by.len() as u64;
        }
        let mut hits = self.by.iter().enumerate()
            .filter(|&(_, &(owner, a, b))| owner != mine && a < to && from < b);
        let Some((first, &(owner, a, b))) = hits.next() else { return };
        if single && let Some(left) = &mut self.remaining {
            // The control scans the entire set again from row zero on
            // a hit. Only credit the part we already inspected.
            *left = left.saturating_sub(first + 1);
        }
        s.title_writes.push((from, to));
        s.writes.push((owner, a.max(from), b.min(to)));
        for (_, &(owner, a, b)) in hits {
            s.writes.push((owner, a.max(from), b.min(to)));
        }
    }

    #[cfg(feature = "diagnostics")]
    pub(super) fn finish(self) {
        use std::sync::atomic::Ordering::Relaxed;
        let s = self.stats;
        if s.mismatch != 0 {
            crate::trial_counts::CUT_MISMATCH.add(s.mismatch);
            super::said("refresh summary mismatch", format_args!("using the original dependencies"));
        }
        for (counter, value) in TOTAL.iter().zip([
            s.checked, s.mismatch, s.flat, s.indexed, s.examined, u64::from(self.directory.is_some()),
        ]) {
            if value != 0 {
                counter.fetch_add(value, Relaxed);
            }
        }
    }
}

#[cfg(feature = "diagnostics")]
#[derive(Default)]
struct Stats {
    checked: u64,
    mismatch: u64,
    flat: u64,
    indexed: u64,
    examined: u64,
}

#[cfg(feature = "diagnostics")]
static TOTAL: [std::sync::atomic::AtomicU64; 6] = [const { std::sync::atomic::AtomicU64::new(0) }; 6];

#[cfg(feature = "diagnostics")]
pub(super) fn report() {
    let [checked, mismatch, flat, indexed, examined, built] =
        TOTAL.each_ref().map(|n| n.load(std::sync::atomic::Ordering::Relaxed));
    if checked + flat + indexed > 0 {
        tracing::info!(checked, mismatch, flat, indexed, examined, built, "refresh summaries since startup");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compare(trial: &mut Trial<'_>, mine: usize, from: usize, to: usize) {
        let make = || Summary {
            reads: vec![(1, 2, 3, 0)],
            writes: vec![(42, 3, 4)],
            title_writes: vec![(22, 23)],
            ..Summary::default()
        };
        let mut base = make();
        super::super::refresh_on_line(&mut base, trial.written, trial.by, mine, from, to);
        let mut got = make();
        trial.append(&mut got, mine, from, to);
        assert_eq!(got.reads, base.reads);
        assert_eq!(got.writes, base.writes, "mine={mine} range={from}..{to}");
        assert_eq!(got.title_writes, base.title_writes);
    }

    fn data(n: usize) -> (Vec<Interval>, Vec<Write>) {
        let w = (0..n).map(|i| (i * 64 + 7, i * 64 + 32)).collect::<Vec<_>>();
        let mut by = Vec::new();
        for owner in 0..4 {
            for &(a, b) in &w {
                by.push((owner, a + owner, b - owner));
            }
        }
        (w, by)
    }

    #[test]
    fn controls_and_small_batches_never_build() {
        let (w, by) = data(64);
        for mode in [None, Some(Mode::Skip), Some(Mode::Guarded), Some(Mode::Check)] {
            assert!(Trial::new(mode, &w, &by).is_none());
        }
        let mut flat = Trial::new(Some(Mode::Linear), &w, &by).unwrap();
        for i in 0..512 {
            let (a, b) = w[i % w.len()];
            compare(&mut flat, i % 5, a, b);
        }
        assert!(flat.directory.is_none());
        assert_eq!(flat.remaining, None);
        assert_eq!(budget(Mode::Regions, 7, 4096), None);
        assert_eq!(budget(Mode::Regions, 96, 95), None);
        assert_eq!(budget(Mode::Regions, LIMIT + 1, 96), None);
        assert_eq!(budget(Mode::Regions, 96, LIMIT + 1), None);
        assert!(budget(Mode::Regions, LIMIT, LIMIT).is_some());
    }

    #[test]
    fn only_a_skipped_second_pass_on_a_single_region_earns_credit() {
        let (w, by) = data(32);
        let mut trial = Trial::new(Some(Mode::Regions), &w, &by).unwrap();
        let initial = trial.remaining.unwrap();
        for _ in 0..256 {
            compare(&mut trial, 9, 0, 7);
            compare(&mut trial, 9, 7, 7);
            compare(&mut trial, 9, 8, 4);
            compare(&mut trial, 9, 0, 128);
            compare(&mut trial, 0, 7, 8);
        }
        assert_eq!(trial.remaining, Some(initial));
        compare(&mut trial, 1, 64 * 12 + 7, 64 * 12 + 32);
        assert_eq!(trial.remaining, Some(initial - 13));
        let (a, b) = w[31];
        for _ in 0..512 {
            if trial.remaining == Some(0) {
                break;
            }
            compare(&mut trial, 9, a, b);
        }
        assert_eq!(trial.remaining, Some(0));
        assert!(trial.directory.is_none());
        compare(&mut trial, 9, a, b);
        assert!(trial.directory.is_some());
    }

    #[test]
    fn linked_rows_preserve_owner_order_clipping_and_readbacks() {
        let (w, by) = data(24);
        let mut trial = Trial::new(Some(Mode::RegionsGuarded), &w, &by).unwrap();
        trial.remaining = Some(0);
        for (slot, &(a, b)) in w.iter().enumerate() {
            for mine in 1..=5 {
                for (from, to) in [
                    (a, b), (a - 2, a), (b, b + 2), (a - 1, a + 1), (b - 1, b + 1),
                    (a + 2, b - 4), (a, a), (b, a), (a, a + 64), (b - 1, a + 65),
                    (a, usize::MAX),
                ] {
                    compare(&mut trial, mine, from, to);
                }
            }
            let d = trial.directory.as_ref().unwrap();
            let (mut row, count) = d.heads[slot];
            assert_eq!(count, 4);
            for owner in 0..4 {
                assert_eq!(row as usize, owner * w.len() + slot);
                row = d.next[row as usize];
            }
            assert_eq!(row, END);
        }
        #[cfg(feature = "diagnostics")]
        assert!(trial.stats.flat != 0 && trial.stats.indexed != 0);
    }

    #[test]
    fn invalid_directory_falls_back_once_without_losing_writes() {
        let (w, mut by) = data(32);
        for bad in [(1, 1, 8), (2, 8, 80), (3, 9, 9), (0, 10000, 11111)] {
            by.push(bad);
            assert!(Directory::build(&w, &by).is_none());
            let mut trial = Trial::new(Some(Mode::Regions), &w, &by).unwrap();
            trial.remaining = Some(0);
            compare(&mut trial, 7, 7, 20);
            compare(&mut trial, 2, 8, 15);
            assert!(trial.directory.is_none());
            assert_eq!(trial.remaining, None);
            by.pop();
        }
        for bad in [[(1, 1), (2, 3)], [(100, 200), (0, 2)], [(7, 32), (32, 80)]] {
            assert!(Directory::build(&bad, &[]).is_none());
        }
    }

    #[test]
    fn dense_regions_use_flat_order_and_sparse_neighbors_still_use_links() {
        let (w, mut by) = data(32);
        for o in 10..210 {
            by.push((o, w[0].0 + 1, w[0].1 - 1));
        }
        let mut trial = Trial::new(Some(Mode::Regions), &w, &by).unwrap();
        trial.remaining = Some(0);
        compare(&mut trial, 51, w[0].0, w[0].1);
        compare(&mut trial, 1, w[1].0, w[1].1);
        assert!(trial.directory.is_some());
        #[cfg(feature = "diagnostics")]
        assert_eq!((trial.stats.flat, trial.stats.indexed), (1, 1));
    }

    #[test]
    fn extreme_addresses_and_unordered_owners_keep_the_exact_output() {
        let (mut w, mut by) = data(27);
        w.push((usize::MAX - 99, usize::MAX));
        by.extend([(77, usize::MAX - 99, usize::MAX), (0, usize::MAX - 20, usize::MAX)]);
        by.reverse();
        let mut trial = Trial::new(Some(Mode::Regions), &w, &by).unwrap();
        trial.remaining = Some(0);
        for mine in [0, 1, 77, usize::MAX] {
            for offset in [0, 1, 20, 99, 101, usize::MAX] {
                compare(&mut trial, mine, usize::MAX - offset, usize::MAX);
            }
            compare(&mut trial, mine, 9, 25);
        }
        assert!(trial.directory.is_some());
    }

    #[cfg(feature = "diagnostics")]
    #[test]
    fn comparison_keeps_original_writes_on_a_corrupted_link() {
        let (w, by) = data(32);
        let mut trial = Trial::new(Some(Mode::RegionsCheck), &w, &by).unwrap();
        trial.remaining = Some(0);
        compare(&mut trial, 5, 7, 32);
        assert_eq!((trial.stats.checked, trial.stats.mismatch), (1, 0));
        trial.directory.as_mut().unwrap().heads[0].0 = END;
        compare(&mut trial, 5, 7, 32);
        assert_eq!((trial.stats.checked, trial.stats.mismatch), (2, 1));
    }
}
