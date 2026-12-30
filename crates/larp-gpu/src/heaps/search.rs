//! Per-heap search facts. All operations, including reads, are made
//! under the existing pool lock. No separate ownership or address cache.

use std::{cell::Cell, collections::BTreeMap, sync::OnceLock};

use super::{Kind, MOST};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Mode {
    bound: bool,
    prefix: bool,
    refill: bool,
}

fn select(value: &str, native: bool, clean: bool, mixed: bool) -> Mode {
    if !native || !clean || mixed {
        return Mode::default();
    }
    Mode {
        bound: matches!(value, "bounds" | "search" | "combined"),
        prefix: matches!(value, "prefix" | "search" | "combined"),
        refill: matches!(value, "refill" | "combined"),
    }
}

fn requested() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let Ok(value) = crate::trial_env::var("LARP_BUFFER_HEAP_SEARCH") else { return Mode::default() };
        select(
            &value,
            cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
            std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
            crate::joint::active() || std::env::var_os("VODKA_TEST_JOINT").is_some(),
        )
    })
}

#[derive(Clone, Copy, Debug, Default)]
struct Window {
    // No free span exceeds upper. Every span starting before offset
    // is at most small bytes long. Equality is a possible fit.
    upper: u64,
    offset: u64,
    small: u64,
}

#[derive(Default)]
pub(super) struct Index {
    mode: Mode,
    window: Cell<Window>,
    chunks: u64,
}

impl Index {
    // Creation has at most one free run. Call before locking the pool.
    pub(super) fn made(kind: Kind, available: u64) -> Self {
        Self::new(requested(), kind, available)
    }

    fn new(mut mode: Mode, kind: Kind, available: u64) -> Self {
        mode.refill &= kind == Kind::Upload;
        Self {
            mode,
            window: Cell::new(Window { upper: available, ..Window::default() }),
            chunks: if mode.refill { available / MOST } else { 0 },
        }
    }

    pub(super) fn searching(&self) -> bool {
        self.mode.bound || self.mode.prefix
    }

    // A cut removes a span or moves its start to the right while
    // shortening it. It cannot invalidate either upper bound.
    pub(super) fn cut(&mut self, old: u64, taken: u64, available: u64) {
        if self.mode.refill {
            self.chunks -= old / MOST - (old - taken) / MOST;
        }
        if self.mode.bound {
            let w = self.window.get_mut();
            w.upper = w.upper.min(available);
        }
    }

    pub(super) fn absorbed(&mut self, width: u64) {
        if self.mode.refill {
            self.chunks -= width / MOST;
        }
    }

    // Account once for the entire merged result, starting at the
    // left neighbour when present. Never sum unjoined fragments.
    pub(super) fn returned(&mut self, at: u64, width: u64) {
        if self.mode.refill {
            self.chunks += width / MOST;
        }
        let w = self.window.get_mut();
        if self.mode.bound {
            w.upper = w.upper.max(width);
        }
        if self.mode.prefix && at < w.offset {
            w.small = w.small.max(width);
        }
    }

    pub(super) fn first(&self, free: &BTreeMap<u64, u64>, len: u64) -> Option<(u64, u64)> {
        let answer = self.probe(free, len);
        #[cfg(feature = "diagnostics")]
        {
            let mut visits = 0;
            let reference = free.iter().find_map(|(&at, &n)| {
                visits += 1;
                (n >= len).then_some((at, n))
            });
            crate::trial_counts::BH_LINEAR.add(visits);
            if reference != answer {
                crate::trial_counts::BH_MISMATCH.add(1);
                return reference;
            }
        }
        answer
    }

    fn probe(&self, free: &BTreeMap<u64, u64>, len: u64) -> Option<(u64, u64)> {
        const MIN_SPANS: usize = 6;
        let mut w = self.window.get();
        if self.mode.bound && len > w.upper {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::BH_BOUND.add(1);
            return None;
        }
        let track = self.mode.prefix && free.len() >= MIN_SPANS;
        let seek = track && w.offset != 0 && len > w.small;
        let mut before = if seek { w.small } else { 0 };
        #[cfg(feature = "diagnostics")]
        let mut visits = 0;
        let mut check = |(&at, &n): (&u64, &u64)| {
            #[cfg(feature = "diagnostics")]
            { visits += 1; }
            if n >= len {
                Some((at, n))
            } else {
                before = before.max(n);
                None
            }
        };
        // Both iterators follow address order. An offset never supplies
        // the result directly and need no longer be a key in the tree.
        let result = if seek {
            free.range(w.offset..).find_map(&mut check)
        } else {
            free.iter().find_map(&mut check)
        };
        #[cfg(feature = "diagnostics")]
        {
            crate::trial_counts::BH_PREFIX.add(u64::from(seek));
            crate::trial_counts::BH_VISITS.add(visits);
        }
        if let Some((at, _)) = result {
            if track && before != 0 {
                w.offset = at;
                w.small = before;
                self.window.set(w);
            }
        } else if self.mode.bound {
            // Even when seeking, before includes a conservative bound
            // on the omitted prefix. All remaining nodes were visited.
            w.upper = before;
            self.window.set(w);
        }
        result
    }

    pub(super) fn room(&self, free: &BTreeMap<u64, u64>, wanted: u64) -> Option<u64> {
        if !self.mode.refill {
            return None;
        }
        let count = self.chunks.min(wanted);
        #[cfg(feature = "diagnostics")]
        {
            let mut visits = 0;
            let mut reference = 0;
            for &width in free.values() {
                visits += 1;
                reference += width / MOST;
                if reference >= wanted { break; }
            }
            crate::trial_counts::BH_REFILL.add(1);
            crate::trial_counts::BH_REFILL_LINEAR.add(visits);
            if count != reference.min(wanted) {
                crate::trial_counts::BH_MISMATCH.add(1);
                return Some(reference.min(wanted));
            }
        }
        #[cfg(not(feature = "diagnostics"))]
        let _ = free;
        Some(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Heap, fullest_fit};

    const ALL: Mode = Mode { bound: true, prefix: true, refill: true };

    fn start(size: u64, mode: Mode) -> Heap<()> {
        Heap {
            heap: (), size, free: BTreeMap::from([(0, size)]), free_bytes: size,
            empty_since: Some(0), index: Index::new(mode, Kind::Upload, size),
        }
    }

    fn check(h: &Heap<()>) {
        let w = h.index.window.get();
        assert_eq!(h.free_bytes, h.free.values().sum::<u64>());
        if h.index.mode.bound {
            assert!(h.free.values().all(|&n| n <= w.upper));
        }
        if h.index.mode.prefix {
            assert!(h.free.range(..w.offset).all(|(_, &n)| n <= w.small));
        }
        if h.index.mode.refill {
            let count = h.free.values().map(|&n| n / MOST).sum::<u64>();
            assert_eq!(h.index.chunks, count);
            for wanted in [1, 2] {
                assert_eq!(h.index.room(&h.free, wanted), Some(wanted.min(count)));
            }
        }
    }

    #[test]
    fn exact_options_only_and_upload_refill_is_isolated() {
        let choose = |s| select(s, true, true, false);
        assert_eq!(choose("combined"), ALL);
        assert_eq!(choose("search"), Mode { refill: false, ..ALL });
        assert_eq!(choose("prefix"), Mode { prefix: true, ..Mode::default() });
        assert_eq!(choose("bounds"), Mode { bound: true, ..Mode::default() });
        assert_eq!(choose("refill"), Mode { refill: true, ..Mode::default() });
        for s in ["", "0", "on", "COMBINED", " search", "prefix "] {
            assert_eq!(choose(s), Mode::default());
        }
        for (native, clean, mixed) in [(false, true, false), (true, false, false), (true, true, true)] {
            assert_eq!(select("combined", native, clean, mixed), Mode::default());
        }
        for kind in [Kind::Card, Kind::ReadBack, Kind::Shared, Kind::CardTilesFixed, Kind::CardGeometryTiles] {
            let index = Index::new(ALL, kind, MOST);
            assert!(index.searching());
            assert_eq!(index.room(&BTreeMap::from([(0, MOST)]), 2), None);
        }
    }

    #[test]
    fn a_two_sided_join_before_the_cursor_can_become_the_first_exact_fit() {
        let mut h = start(64, ALL);
        h.cut(0, 64, 64);
        for at in [0, 2, 4, 6, 8, 10] { h.give_back(at, 1); }
        h.give_back(32, 8);
        assert_eq!(h.index.probe(&h.free, 3), Some((32, 8)));
        assert_eq!(h.index.window.get().offset, 32);
        assert_eq!(h.index.probe(&h.free, 1), Some((0, 1)));
        h.cut(32, 8, 6);
        assert_eq!(h.index.probe(&h.free, 3), None);
        assert_eq!(h.index.window.get().upper, 2);
        h.give_back(1, 1);
        check(&h);
        assert_eq!(h.index.probe(&h.free, 3), Some((0, 3)));
        assert_eq!(h.first_fit(3), Some((0, 3)));
        assert_eq!(h.index.probe(&h.free, 4), None);
        h.give_back(3, 1);
        assert_eq!(h.index.probe(&h.free, 5), Some((0, 5)));
        check(&h);
    }

    #[test]
    fn exact_bounds_recheck_an_earlier_fit_and_a_miss_keeps_the_skipped_maximum() {
        let mut h = start(64, ALL);
        h.cut(0, 64, 64);
        h.give_back(0, 4);
        for at in [6, 9, 12, 15, 18] { h.give_back(at, 1); }
        h.give_back(30, 8);
        assert_eq!(h.index.probe(&h.free, 8), Some((30, 8)));
        assert_eq!(h.index.probe(&h.free, 4), Some((0, 4)));
        h.give_back(29, 1);
        check(&h);
        assert_eq!(h.index.probe(&h.free, 9), Some((29, 9)));
        h.cut(29, 9, 8);
        assert_eq!(h.index.probe(&h.free, 6), None);
        assert_eq!(h.index.window.get().upper, 4);
        assert_eq!(h.index.probe(&h.free, 4), Some((0, 4)));
        check(&h);
    }

    #[test]
    fn count_complete_refill_pieces_only_and_recover_both_neighbours() {
        let mut h = start(4 * MOST, ALL);
        let half = MOST / 2;
        h.cut(0, 4 * MOST, 4 * MOST);
        h.give_back(0, MOST + half);
        h.give_back(2 * MOST, MOST + half);
        check(&h);
        assert_eq!(h.index.chunks, 2);
        h.give_back(MOST + half, half);
        check(&h);
        assert_eq!(h.index.chunks, 3);
        h.give_back(3 * MOST + half, half);
        check(&h);
        assert_eq!(h.index.chunks, 4);
        h.cut(0, 4 * MOST, 1);
        check(&h);
        assert_eq!(h.index.chunks, 3);
        h.cut(1, 4 * MOST - 1, 3 * MOST);
        check(&h);
        assert_eq!(h.index.chunks, 0);
    }

    #[test]
    fn every_small_free_map_preserves_first_fit_through_cuts_and_returns() {
        const U: u64 = MOST / 4;
        const N: u64 = 13;
        for mask in 0..(1u32 << N) {
            let mut h = start(N * U, ALL);
            h.cut(0, N * U, N * U);
            for j in (0..N).rev() {
                if mask & (1 << j) != 0 { h.give_back(j * U, U); }
            }
            check(&h);
            for step in 0..N {
                let len = (1 + step * 5 % N) * U;
                let wanted = h.free.iter().find_map(|(&at, &n)| (n >= len).then_some((at, n)));
                assert_eq!(h.index.probe(&h.free, len), wanted);
                assert_eq!(h.first_fit(len), wanted);
                if let Some((at, n)) = wanted {
                    h.cut(at, n, len);
                    check(&h);
                    h.give_back(at, len);
                    check(&h);
                }
            }
        }
    }

    #[test]
    fn changing_fragmentation_preserves_the_fullest_slot_and_offset_for_every_mode() {
        let size = MOST * 4;
        for name in ["bounds", "prefix", "search", "refill", "combined"] {
            let mode = select(name, true, true, false);
            let mut heaps = [Some(start(size, mode)), None, Some(start(size, mode)), Some(start(size, mode))];
            let mut live = Vec::<(usize, u64, u64)>::new();
            let mut seed = 109u32;
            for _ in 0..5000 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let len = (1 + u64::from(seed >> 24)) * (64 << 10);
                let mut best = None;
                let mut room = u64::MAX;
                for (i, h) in heaps.iter().enumerate() {
                    let Some(h) = h else { continue };
                    let expected = h.free.iter().find_map(|(&at, &n)| (n >= len).then_some((at, n)));
                    if h.index.searching() {
                        assert_eq!(h.index.probe(&h.free, len), expected);
                    }
                    if h.free_bytes < room && let Some((at, n)) = expected {
                        room = h.free_bytes;
                        best = Some((i, at, n));
                    }
                }
                assert_eq!(fullest_fit(&heaps, len), best);
                if let Some((i, at, n)) = best
                    && (live.is_empty() || seed % 7 < 4)
                {
                    heaps[i].as_mut().unwrap().cut(at, n, len);
                    live.push((i, at, len));
                } else if !live.is_empty() {
                    let (i, at, n) = live.swap_remove(seed as usize % live.len());
                    heaps[i].as_mut().unwrap().give_back(at, n);
                }
                for h in heaps.iter().flatten() { check(h); }
            }
            for (i, at, n) in live { heaps[i].as_mut().unwrap().give_back(at, n); }
            for h in heaps.iter().flatten() {
                check(h);
                assert_eq!(h.first_fit(size), Some((0, size)));
            }
        }
    }
}
