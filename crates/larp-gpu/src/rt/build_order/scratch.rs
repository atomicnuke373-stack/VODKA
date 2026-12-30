//! Exact successor queries over the sorted snapshot of one build call.
//! A repeated address shares the boundary, never the remaining allocation
//! size, placement decision or lifetime of the previous lookup.

use super::{Mode, requested};
use crate::rt::{ordered_scratch_addresses, scratch_range};
use std::borrow::Cow;
use std::cmp::Ordering;

const MISSES: u8 = 8;
const MIN_ROWS: usize = 8;

#[derive(Clone, Copy)]
struct Previous {
    start: u64,
    after: usize,
}

pub(in crate::rt) struct Ranges<'a> {
    source: &'a [u64],
    sorted: Cow<'a, [u64]>,
    previous: Option<Previous>,
    remaining: u8,
    check: bool,
    #[cfg(feature = "diagnostics")]
    live: bool,
}

impl<'a> Ranges<'a> {
    pub(in crate::rt) fn new(source: &'a [u64]) -> Self {
        Self::with_mode(source, requested())
    }

    fn with_mode(source: &'a [u64], mode: Option<Mode>) -> Self {
        let trial = source.len() >= MIN_ROWS && matches!(mode, Some(Mode::Scratch | Mode::Combined | Mode::Check));
        Self {
            source,
            sorted: ordered_scratch_addresses(source),
            previous: None,
            remaining: if trial { MISSES } else { 0 },
            check: mode == Some(Mode::Check),
            #[cfg(feature = "diagnostics")]
            live: matches!(mode, Some(Mode::Scratch | Mode::Combined)),
        }
    }

    // start is present at i. One neighbor suffices for the common
    // distinct case. Skip a duplicate run with a bounded binary search.
    fn successor(&self, i: usize, start: u64) -> usize {
        let next = i + 1;
        if self.sorted.get(next) != Some(&start) {
            return next;
        }
        next + 1 + self.sorted[next + 1..].partition_point(|&at| at <= start)
    }

    fn locate(&mut self, index: usize, start: u64) -> usize {
        if let Some(old) = self.previous {
            let direction = start.cmp(&old.start);
            if direction == Ordering::Equal {
                self.remaining = MISSES;
                #[cfg(feature = "diagnostics")]
                if self.live { crate::trial_counts::SPAN_SAME.add(1); }
                return old.after;
            }
            if matches!(&self.sorted, Cow::Owned(_)) {
                if direction == Ordering::Greater && self.sorted.get(old.after) == Some(&start) {
                    self.remaining = MISSES;
                    #[cfg(feature = "diagnostics")]
                    if self.live { crate::trial_counts::SPAN_NEXT.add(1); }
                    return self.successor(old.after, start);
                }
                // The last row below old.after contains old.start. If
                // the preceding row equals start, its strict successor
                // is known even if start occurs multiple times.
                if direction == Ordering::Less && old.after >= 2 && self.sorted[old.after - 2] == start {
                    self.remaining = MISSES;
                    #[cfg(feature = "diagnostics")]
                    if self.live { crate::trial_counts::SPAN_BACK.add(1); }
                    return old.after - 1;
                }
                self.remaining -= 1;
            }
        }
        if matches!(&self.sorted, Cow::Borrowed(_)) {
            // Only the original, already sorted slice has matching indices.
            #[cfg(feature = "diagnostics")]
            if self.live { crate::trial_counts::SPAN_ORDERED.add(1); }
            return self.successor(index, start);
        }
        #[cfg(feature = "diagnostics")]
        if self.live { crate::trial_counts::SPAN_SEARCH.add(1); }
        self.sorted.partition_point(|&at| at <= start)
    }

    pub(in crate::rt) fn range(&mut self, index: usize, left: u64) -> u64 {
        let start = self.source[index];
        if self.remaining == 0 {
            #[cfg(feature = "diagnostics")]
            if self.live {
                if self.source.len() < MIN_ROWS {
                    crate::trial_counts::SPAN_SMALL.add(1);
                } else {
                    crate::trial_counts::SPAN_STOP.add(1);
                }
            }
            return scratch_range(&self.sorted, start, left);
        }
        let after = self.locate(index, start);
        self.previous = Some(Previous { start, after });
        let proposed = self.sorted.get(after).map_or(left, |&next| next.saturating_sub(start).min(left));
        if !self.check {
            return proposed;
        }
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::SPAN_CHECK.add(1);
        let original = scratch_range(&self.sorted, start, left);
        if proposed != original || self.sorted.partition_point(|&at| at <= start) != after {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::SPAN_MISMATCH.add(1);
            static FIRST: std::sync::Once = std::sync::Once::new();
            FIRST.call_once(|| tracing::warn!("DXR scratch range mismatch, using the original span"));
        }
        original
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verify(source: &[u64], indices: &[usize]) {
        let expected = |i: usize, left: u64| {
            source.iter().copied().filter(|&x| x > source[i]).min()
                .map_or(left, |x| left.min(x - source[i]))
        };
        for mode in [None, Some(Mode::Scratch), Some(Mode::Combined), Some(Mode::Check)] {
            let mut ranges = Ranges::with_mode(source, mode);
            for (step, &i) in indices.iter().enumerate() {
                let left = [u64::MAX, 0, 31, 256, 4097][step % 5];
                assert_eq!(ranges.range(i, left), expected(i, left), "at {i} step {step} mode {mode:?}");
            }
        }
    }

    #[test]
    fn short_calls_and_unrelated_modes_keep_the_reference() {
        let input = [91, 30, 32, 92, 65, 62, 63, 64];
        for mode in [None, Some(Mode::Runs), Some(Mode::Inline), Some(Mode::Borrow)] {
            let mut ranges = Ranges::with_mode(&input, mode);
            assert_eq!(ranges.range(2, 100), 30);
            assert!(ranges.previous.is_none());
        }
        let mut short = Ranges::with_mode(&input[..7], Some(Mode::Combined));
        assert_eq!(short.range(2, 100), 30);
        assert!(short.previous.is_none());
        let mut full = Ranges::with_mode(&input, Some(Mode::Scratch));
        assert_eq!(full.range(2, 100), 30);
        assert_eq!(full.previous.unwrap().after, 2);
    }

    #[test]
    fn repeated_addresses_never_reuse_the_allocation_bound() {
        for a in [0, 1, u64::MAX - 65] {
            let source = [a, a, a, a, a, a, a + 63, a + 65];
            let mut r = Ranges::with_mode(&source, Some(Mode::Combined));
            assert_eq!(r.range(0, 3), 3);
            assert_eq!(r.range(2, 800), 63);
            assert_eq!(r.range(5, 0), 0);
            assert_eq!(r.range(7, u64::MAX), u64::MAX);
            assert_eq!(r.range(6, 7), 2);
            verify(&source, &[4, 6, 6, 0, 2, 7, 5, 1, 4, 3]);
        }
        let same = [u64::MAX; 4096];
        verify(&same, &[0, 4095, 4060, 7, 8, 123, 4040, 4088, 4094]);
    }

    #[test]
    fn both_neighbors_and_skipped_rows_preserve_strict_successors() {
        let source = [900, 700, 700, 800, 500, 300, 350, 400, 0, 100, 250, 200];
        let mut ranges = Ranges::with_mode(&source, Some(Mode::Scratch));
        assert_eq!(ranges.range(0, 200), 200);
        assert_eq!(ranges.range(3, 200), 100);
        assert_eq!(ranges.remaining, MISSES);
        assert_eq!(ranges.range(1, 200), 100);
        assert_eq!(ranges.range(2, 20), 20);
        assert_eq!(ranges.range(3, 200), 100);
        assert_eq!(ranges.remaining, MISSES);
        assert_eq!(ranges.range(8, 200), 100);
        assert_eq!(ranges.remaining, MISSES - 1);
        verify(&source, &[0, 3, 1, 2, 8, 6, 5, 7, 1, 4, 7, 8, 10, 11, 6, 1]);
    }

    #[test]
    fn repeated_misses_disable_only_the_current_call() {
        let source = [1, 8, 2, 9, 3, 10, 4, 11, 5, 12, 6, 13, 7, 14];
        let mut r = Ranges::with_mode(&source, Some(Mode::Combined));
        for (i, &at) in source.iter().enumerate() {
            assert_eq!(r.range(i, 77), if at == 14 { 77 } else { 1 });
        }
        assert_eq!(r.remaining, 0);
        assert_eq!(r.previous.unwrap().start, source[MISSES as usize]);
        let fresh = Ranges::with_mode(&source, Some(Mode::Combined));
        assert_eq!(fresh.remaining, MISSES);
        assert!(fresh.previous.is_none());
    }

    #[test]
    fn shuffled_and_sparse_calls_match_an_independent_minimum_scan() {
        let mut seed = 960992915u64;
        let mut random = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            seed >> 16
        };
        for n in [8usize, 9, 16, 35, 79, 256] {
            let mut values: Vec<u64> = (0..n).map(|_| (random() % n as u64) << 40).collect();
            values[0] = u64::MAX;
            let indices: Vec<_> = (0..n * 3).map(|_| random() as usize % n).collect();
            verify(&values, &indices);
            values.sort_unstable();
            verify(&values, &indices);
            values.reverse();
            verify(&values, &indices);
        }
    }
}
