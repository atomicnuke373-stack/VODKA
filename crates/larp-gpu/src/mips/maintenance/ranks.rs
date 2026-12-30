//! Build a rank table once per sparse snapshot, before taking the handle
//! lock. It borrows only heap IDs, never textures, allocations or revisions.

use std::cell::Cell;
use std::sync::OnceLock;

const END: u8 = u8::MAX;
const LIMIT: usize = 64;
const FIRST: usize = 8;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Mode {
    buckets: bool,
    recent: bool,
}

fn select(value: Option<&str>, allowed: impl FnOnce() -> bool) -> Mode {
    let (buckets, recent) = match value {
        Some("buckets") => (true, false),
        Some("recent") => (false, true),
        Some("combined") => (true, true),
        _ => return Mode::default(),
    };
    if allowed() { Mode { buckets, recent } } else { Mode::default() }
}

fn bucket(id: u64) -> usize {
    ((id ^ (id >> 29)).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 57) as usize
}

#[derive(PartialEq, Eq, Debug)]
enum Route {
    Linear,
    Indexed,
    Repeated,
}

#[cfg(any(test, feature = "diagnostics"))]
#[derive(Clone, Copy, Default)]
struct Work {
    indexed: u64,
    repeated: u64,
    linear: u64,
    checked: u64,
    probes: u64,
    original: u64,
    mismatch: u64,
}

pub(super) struct Ranks<'a> {
    ids: &'a [u64],
    mode: Mode,
    head: [u8; 128],
    next: [u8; LIMIT],
    last: Cell<Option<(u64, Option<usize>)>>,
    #[cfg(any(test, feature = "diagnostics"))]
    work: Cell<Work>,
}

impl<'a> Ranks<'a> {
    pub(super) fn new(ids: &'a [u64]) -> Self {
        static MODE: OnceLock<Mode> = OnceLock::new();
        let mode = *MODE.get_or_init(|| select(crate::trial_env::var("LARP_COMPACT_LOOKUP").ok().as_deref(), || {
            cfg!(target_os = "windows") && !crate::vendor::runs_under_wine()
                && std::env::var("LARP_NO_MODS").as_deref() == Ok("1")
                && std::env::var("LARP_RT").as_deref() == Ok("hardware")
                && std::env::var_os("VODKA_TEST_JOINT").is_none()
                && !crate::joint::active()
        }));
        Self::build(ids, mode)
    }

    fn build(ids: &'a [u64], mode: Mode) -> Self {
        let mut ranks = Self {
            ids,
            mode: if (FIRST..=LIMIT).contains(&ids.len()) { mode } else { Mode::default() },
            head: [END; 128],
            next: [END; LIMIT],
            last: Cell::new(None),
            #[cfg(any(test, feature = "diagnostics"))]
            work: Cell::default(),
        };
        if ranks.mode.buckets {
            // Walk each chain in original sparse order. The first matching
            // rank selects both the relocation priority and its revision.
            for (at, &id) in ids.iter().enumerate().rev() {
                let b = bucket(id);
                ranks.next[at] = ranks.head[b];
                ranks.head[b] = at as u8;
            }
        }
        ranks
    }

    #[inline]
    fn linear(&self, id: u64) -> Option<usize> {
        self.ids.iter().position(|&key| key == id)
    }

    #[inline]
    fn find(&self, id: u64) -> (Option<usize>, Route, usize) {
        if self.mode.recent {
            if let Some((old, rank)) = self.last.get() {
                if old == id {
                    return (rank, Route::Repeated, 0);
                }
            }
        }
        if !self.mode.buckets {
            let rank = self.linear(id);
            return (rank, Route::Linear, rank.map_or(self.ids.len(), |at| at + 1));
        }
        let mut pos = self.head[bucket(id)];
        let mut probes = 0;
        while pos != END {
            probes += 1;
            let at = usize::from(pos);
            if self.ids[at] == id {
                return (Some(at), Route::Indexed, probes);
            }
            pos = self.next[at];
        }
        (None, Route::Indexed, probes)
    }

    #[inline]
    pub(super) fn rank(&self, id: u64) -> Option<usize> {
        let (rank, route, probes) = self.find(id);
        if self.mode.recent && route != Route::Repeated {
            self.last.set(Some((id, rank)));
        }
        #[cfg(any(test, feature = "diagnostics"))]
        {
            self.check(id, rank, route, probes)
        }
        #[cfg(not(any(test, feature = "diagnostics")))]
        {
            let _ = probes;
            rank
        }
    }

    #[cfg(any(test, feature = "diagnostics"))]
    fn check(&self, id: u64, found: Option<usize>, route: Route, probes: usize) -> Option<usize> {
        let mut w = self.work.get();
        match route {
            Route::Linear => w.linear += 1,
            Route::Indexed => w.indexed += 1,
            Route::Repeated => w.repeated += 1,
        }
        let expected = if route == Route::Linear {
            found
        } else {
            w.checked += 1;
            self.linear(id)
        };
        w.mismatch += u64::from(found != expected);
        w.probes += probes as u64;
        w.original += expected.map_or(self.ids.len(), |at| at + 1) as u64;
        self.work.set(w);
        expected
    }
}

// The caller owns this table outside all handle guards, even on a busy
// submission or a failed lock upgrade. Publish once after those guards drop.
#[cfg(feature = "diagnostics")]
impl Drop for Ranks<'_> {
    fn drop(&mut self) {
        let w = self.work.get();
        use crate::trial_counts as c;
        c::CR_MISMATCH.add(w.mismatch);
        c::CR_INDEXED.add(w.indexed);
        c::CR_REPEATED.add(w.repeated);
        c::CR_LINEAR.add(w.linear);
        c::CR_CHECKED.add(w.checked);
        c::CR_PROBES.add(w.probes);
        c::CR_ORIGINAL.add(w.original);
    }
}

#[cfg(test)]
pub(super) fn combined(ids: &[u64]) -> Ranks<'_> {
    Ranks::build(ids, Mode { buckets: true, recent: true })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_are_exact_and_require_native_isolation() {
        for bad in [None, Some(""), Some("0"), Some("1"), Some("Combined"), Some("combined ")] {
            assert_eq!(select(bad, || panic!("irrelevant")), Mode::default());
        }
        for (value, buckets, recent) in [
            ("buckets", true, false), ("recent", false, true), ("combined", true, true),
        ] {
            assert_eq!(select(Some(value), || false), Mode::default());
            assert_eq!(select(Some(value), || true), Mode { buckets, recent });
        }
    }

    #[test]
    fn short_and_oversized_inputs_preserve_unbounded_positions() {
        for n in [0, 1, FIRST - 1, LIMIT + 1, 256, 513] {
            let ids: Vec<u64> = (0..n as u64).collect();
            let ranks = combined(&ids);
            for &id in &[0, n as u64, (n as u64).wrapping_sub(1), u64::MAX] {
                for _ in 0..2 {
                    assert_eq!(ranks.rank(id), ids.iter().position(|&x| id == x));
                }
            }
            let w = ranks.work.get();
            assert_eq!((w.linear, w.indexed, w.repeated, w.checked, w.mismatch), (8, 0, 0, 0, 0));
            assert_eq!(w.probes, w.original);
        }
    }

    #[test]
    fn full_collision_chain_keeps_first_rank_and_terminates_on_miss() {
        let mut stream = (0..100_000u64).filter(|&x| bucket(x) == bucket(0));
        let mut ids: Vec<u64> = stream.by_ref().take(LIMIT).collect();
        assert_eq!(ids.len(), LIMIT);
        let absent = stream.next().unwrap();
        ids[LIMIT - 2] = ids[1];
        let ranks = combined(&ids);
        for (id, expected) in [(0, Some(0)), (ids[1], Some(1)), (ids[LIMIT - 1], Some(LIMIT - 1)), (absent, None)] {
            assert_eq!(ranks.find(id), (expected, Route::Indexed, expected.map_or(LIMIT, |at| at + 1)));
            assert_eq!(ranks.rank(id), expected);
            assert_eq!(ranks.find(id), (expected, Route::Repeated, 0));
            assert_eq!(ranks.rank(id), expected);
        }
        let w = ranks.work.get();
        assert_eq!((w.indexed, w.repeated, w.checked, w.mismatch), (4, 4, 8, 0));
        assert_eq!(w.probes * 2, w.original);
    }

    #[test]
    fn ordered_and_repeated_queries_match_the_linear_oracle_in_every_arm() {
        for n in FIRST..=LIMIT {
            let mut ids: Vec<_> = (0..n as u64).map(|p| (p % 41) << 16).collect();
            ids[n / 2] = u64::MAX;
            for value in [None, Some("buckets"), Some("recent"), Some("combined")] {
                let mode = select(value, || true);
                let ranks = Ranks::build(&ids, mode);
                for id in ids.iter().copied().chain((0..80u64).map(|i| (i << 16) | (i & 1))) {
                    for _ in 0..2 {
                        assert_eq!(ranks.rank(id), ids.iter().position(|&x| x == id));
                    }
                }
                let w = ranks.work.get();
                assert_eq!(w.mismatch, 0);
                assert_eq!(w.checked, w.indexed + w.repeated);
                assert_eq!(w.checked + w.linear, 2 * (n as u64 + 80));
                assert_eq!(w.indexed != 0, mode.buckets);
                assert_eq!(w.repeated != 0, mode.recent);
                assert!(w.probes <= w.original);
            }
        }
    }

    #[test]
    fn a_new_scan_forgets_both_a_previous_rank_and_a_previous_miss() {
        let a = combined(&[8, 7, 6, 5, 4, 3, 2, 1]);
        let b = combined(&[1, 2, 3, 4, 5, 6, 7, 9]);
        assert_eq!(a.rank(7), Some(1));
        assert_eq!(b.rank(7), Some(6));
        assert_eq!(a.rank(9), None);
        assert_eq!(a.rank(9), None);
        assert_eq!(b.rank(9), Some(7));
        assert_eq!((a.work.get().mismatch, b.work.get().mismatch), (0, 0));
    }

    #[test]
    fn a_bad_index_or_hint_is_counted_and_never_drives_diagnostic_placement() {
        let mut ranks = combined(&[1, 2, 3, 4, 5, 6, 7, 8]);
        ranks.head[bucket(8)] = END;
        assert_eq!(ranks.rank(8), Some(7));
        assert_eq!(ranks.rank(8), Some(7));
        ranks.last.set(Some((42, Some(0))));
        assert_eq!(ranks.rank(42), None);
        let w = ranks.work.get();
        assert_eq!((w.checked, w.mismatch), (3, 3));
    }
}
