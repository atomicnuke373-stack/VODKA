//! CPU bookkeeping for DXR build waits. Track results and scratch
//! independently. Leave the GPU barriers, input order and host cap alone.

pub(super) mod scratch;
pub(super) mod targets;

use super::BuildBatch;
use smallvec::SmallVec;
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Inline,
    Runs,
    Borrow,
    Scratch,
    Combined,
    Check,
}

fn choose(value: Option<&str>, diagnostics: bool) -> Option<Mode> {
    match value? {
        "inline" => Some(Mode::Inline),
        "runs" => Some(Mode::Runs),
        "borrow" => Some(Mode::Borrow),
        "scratch" => Some(Mode::Scratch),
        "combined" => Some(Mode::Combined),
        "check" if diagnostics => Some(Mode::Check),
        _ => None,
    }
}

fn requested() -> Option<Mode> {
    static MODE: OnceLock<Option<Mode>> = OnceLock::new();
    *MODE.get_or_init(|| {
        let raw = super::instance_search::trial_value("LARP_RT_BUILD_ORDER");
        choose(raw.as_deref(), cfg!(feature = "diagnostics"))
    })
}

type Span = (u64, u64);
const SHORT: usize = 4;
const MAX_MOVE: usize = 16;

#[derive(Default)]
struct Lane {
    // Disjoint half-open intervals in start order. This is also end
    // order. The scratch and result intervals of ONE build may overlap,
    // so they must never share an index.
    spans: SmallVec<[Span; SHORT]>,
    late: BTreeMap<u64, u64>,
}

impl Lane {
    fn clear(&mut self) {
        self.spans.clear();
        self.late.clear();
    }

    fn hits(&self, (start, end): Span) -> bool {
        if let Some(last) = self.spans.last()
            && start < last.1 && self.spans[0].0 < end
        {
            let after = self.spans.partition_point(|&(at, _)| at < end);
            if start < self.spans[after - 1].1 {
                return true;
            }
        }
        !self.late.is_empty() && self.late.range(..end).next_back().is_some_and(|(_, &to)| start < to)
    }

    // Call only after checking BOTH lanes for a hazard. Endpoints may
    // touch. Never merge over padding or over a hole in the address space.
    fn add(&mut self, (start, end): Span, runs: bool) {
        if start == u64::MAX {
            // A saturated empty interval is never a predecessor in ..end.
            return;
        }
        if !self.late.is_empty() {
            self.late.insert(start, end);
            return;
        }
        if runs {
            if let Some(last) = self.spans.last_mut()
                && last.1 == start
            {
                last.1 = end;
                return;
            }
            if let Some(first) = self.spans.first_mut()
                && end == first.0
            {
                first.0 = start;
                return;
            }
        }
        let append = self.spans.last().is_none_or(|last| last.0 < start);
        if append && (runs || self.spans.len() < SHORT) {
            self.spans.push((start, end));
        } else if self.spans.len() < SHORT {
            let i = self.spans.partition_point(|&(at, _)| at < start);
            self.spans.insert(i, (start, end));
        } else {
            // Unordered streams get logarithmic insertion. Keep a long
            // prefix frozen so one late row cannot rebuild the entire map.
            if self.spans.len() <= MAX_MOVE {
                self.late.extend(self.spans.drain(..));
            }
            self.late.insert(start, end);
        }
    }
}

#[derive(Default)]
struct Window {
    results: Lane,
    scratch: Lane,
    top: Option<bool>,
    builds: usize,
    max_address: bool,
}

#[derive(Clone, Copy)]
struct Build {
    top: bool,
    result: Span,
    scratch: Span,
}

impl Window {
    fn push(&mut self, limit: u32, runs: bool, build: Build) -> bool {
        let wait = (limit != 0 && self.builds >= limit as usize)
            || self.top.is_some_and(|last| last != build.top)
            || self.results.hits(build.result)
            || self.scratch.hits(build.scratch)
            || self.results.hits(build.scratch)
            || self.scratch.hits(build.result);
        if wait {
            self.results.clear();
            self.scratch.clear();
            self.builds = 0;
            self.max_address = false;
        }
        // The reference uses the number of distinct result keys, including
        // one saturated address if present. Merged runs must not lower it.
        let sentinel = build.result.0 == u64::MAX;
        self.builds += usize::from(!sentinel || !self.max_address);
        self.max_address |= sentinel;
        self.top = Some(build.top);
        self.results.add(build.result, runs);
        self.scratch.add(build.scratch, runs);
        wait
    }
}

pub(super) struct Order {
    reference: BuildBatch,
    trial: Option<(Mode, Window)>,
}

impl Order {
    pub(super) fn new(reference: BuildBatch) -> Self {
        Self::with_mode(reference, requested())
    }

    fn with_mode(reference: BuildBatch, mode: Option<Mode>) -> Self {
        let mode = mode.filter(|m| !matches!(*m, Mode::Borrow | Mode::Scratch));
        Self { reference, trial: mode.map(|mode| (mode, Window::default())) }
    }

    pub(super) fn push(&mut self, top: bool, dest: u64, result_size: u64, scratch: u64, scratch_size: u64) -> bool {
        let Some((mode, window)) = &mut self.trial else {
            return self.reference.push(top, dest, result_size, scratch, scratch_size);
        };
        let build = Build {
            top,
            result: (dest, dest.saturating_add(result_size.max(1))),
            scratch: (scratch, scratch.saturating_add(scratch_size.max(1))),
        };
        let proposal = window.push(self.reference.max_concurrent_builds, *mode != Mode::Inline, build);
        if *mode != Mode::Check {
            #[cfg(feature = "diagnostics")]
            {
                use crate::trial_counts as c;
                if *mode == Mode::Inline { c::ORDER_INLINE.add(1) } else { c::ORDER_RUNS.add(1) }
                c::ORDER_BARRIERS.add(u64::from(proposal));
                c::ORDER_TREES.add(u64::from(!window.results.late.is_empty() || !window.scratch.late.is_empty()));
            }
            return proposal;
        }
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::ORDER_CHECK.add(1);
        let original = self.reference.push(top, dest, result_size, scratch, scratch_size);
        if original != proposal {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::ORDER_MISMATCH.add(1);
            static FIRST: std::sync::Once = std::sync::Once::new();
            FIRST.call_once(|| tracing::warn!("DXR build order mismatch, using the original waits"));
        }
        original
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Row = (bool, u64, u64, u64, u64);

    fn compare(limit: u32, serial: bool, rows: &[Row]) -> Vec<bool> {
        let mut reference = BuildBatch::configured(limit, serial);
        let mut arms = [None, Some(Mode::Inline), Some(Mode::Runs), Some(Mode::Borrow), Some(Mode::Combined), Some(Mode::Check)]
            .map(|mode| Order::with_mode(BuildBatch::configured(limit, serial), mode));
        let mut waits = Vec::new();
        for (i, &(t, at, size, s, need)) in rows.iter().enumerate() {
            let expected = reference.push(t, at, size, s, need);
            for arm in &mut arms {
                assert_eq!(arm.push(t, at, size, s, need), expected, "row {i}, limit {limit}");
                if let Some((_, w)) = &arm.trial {
                    assert_eq!(w.builds, reference.results.len(), "distinct results at {i}");
                    assert_eq!(w.top, reference.top);
                }
            }
            waits.push(expected);
        }
        waits
    }

    #[test]
    fn check_requires_diagnostics_and_all_choices_are_literal() {
        for raw in [None, Some(""), Some("1"), Some("Runs"), Some("inline ")] {
            assert_eq!(choose(raw, true), None);
        }
        assert_eq!(choose(Some("check"), false), None);
        assert_eq!(choose(Some("check"), true), Some(Mode::Check));
        assert_eq!(choose(Some("inline"), false), Some(Mode::Inline));
        assert_eq!(choose(Some("runs"), false), Some(Mode::Runs));
        assert_eq!(choose(Some("borrow"), false), Some(Mode::Borrow));
        assert_eq!(choose(Some("scratch"), false), Some(Mode::Scratch));
        assert!(Order::with_mode(BuildBatch::default(), Some(Mode::Scratch)).trial.is_none());
        assert_eq!(choose(Some("combined"), false), Some(Mode::Combined));
        assert!(Order::with_mode(BuildBatch::default(), Some(Mode::Borrow)).trial.is_none());
    }

    #[test]
    fn short_batches_never_allocate_and_adjacent_runs_keep_the_host_cap() {
        let rows: Vec<Row> = (0..200).map(|i| (false, i * 64, 64, 50000 - i * 32, 32)).collect();
        for limit in [0, 1, 2, 4, 32, 100, u32::MAX] {
            let waits = compare(limit, false, &rows);
            for (i, &wait) in waits.iter().enumerate() {
                assert_eq!(wait, i > 0 && limit > 0 && i.is_multiple_of(limit as usize));
            }
        }
        let serial = compare(4, true, &rows);
        assert!(!serial[0] && serial[1..].iter().all(|w| *w));
        for mode in [Mode::Inline, Mode::Runs] {
            let limit = if mode == Mode::Runs { 0 } else { 4 };
            let mut arm = Order::with_mode(BuildBatch::configured(limit, false), Some(mode));
            for &(t, a, n, s, z) in &rows {
                arm.push(t, a, n, s, z);
            }
            let (_, w) = arm.trial.unwrap();
            for lane in [&w.results, &w.scratch] {
                assert!(!lane.spans.spilled() && lane.late.is_empty());
                assert_eq!(lane.spans.len(), if mode == Mode::Runs { 1 } else { 4 });
            }
        }
    }

    #[test]
    fn same_build_aliases_and_cross_lane_conflicts_preserve_every_wait() {
        let rows = [
            (false, 10, 4, 11, 4), // overlap within this build
            (false, 15, 1, 8, 2),  // both touch
            (false, 14, 1, 99, 3), // previous scratch
            (false, 60, 2, 13, 2), // previous result
            (true, 90, 9, 700, 2), // level change
            (true, 98, 0, 900, 0), // result, zero means at least one byte
            (true, 43, 0, 900, 0), // scratch
        ];
        assert_eq!(compare(0, false, &rows), [false, false, true, true, true, true, true]);
    }

    #[test]
    fn late_addresses_use_both_the_frozen_prefix_and_the_tree() {
        for n in [SHORT, MAX_MOVE, MAX_MOVE + 1, 4096] {
            let mut lane = Lane::default();
            for i in 0..n as u64 {
                lane.add((i * 8, i * 8 + 2), true);
            }
            lane.add((4, 6), true);
            assert_eq!(lane.spans.len(), if n > MAX_MOVE { n } else { 0 });
            assert_eq!(lane.late.len(), if n > MAX_MOVE { 1 } else { n + 1 });
            assert!(lane.hits((1, 2)));
            assert!(lane.hits((3, 5)));
            assert!(!lane.hits((2, 4)));
            assert!(!lane.hits((6, 8)));
            lane.clear();
            assert!(!lane.hits((0, u64::MAX)));
        }
    }

    #[test]
    fn comparison_mode_always_obeys_the_reference_even_on_disagreement() {
        let mut arm = Order::with_mode(BuildBatch::default(), Some(Mode::Check));
        assert!(!arm.push(false, 4, 2, 10, 2));
        arm.trial.as_mut().unwrap().1.results.clear();
        assert!(arm.push(false, 5, 2, 120, 1));
        arm.trial.as_mut().unwrap().1.top = Some(true);
        assert!(!arm.push(false, 22, 2, 240, 1));
    }

    #[test]
    fn saturated_starts_and_duplicate_keys_follow_the_map_limit() {
        let max = u64::MAX;
        let rows = [
            (false, max, 0, max, 9),
            (false, max, 20, max, 0),
            (false, max - 2, 12, 10, 1),
            (false, 4, 3, 15, 1),
            (false, 9, 1, max - 1, 1),
            (false, max, 1, max, 1),
            (false, 9, max, 1, max),
        ];
        assert_eq!(compare(2, false, &rows), [false, false, false, true, false, true, false]);
        assert_eq!(compare(0, false, &rows), [false, false, false, false, true, false, true]);
    }

    #[test]
    fn disordered_padded_and_reused_ranges_match_the_reference_across_resets() {
        let mut seed = 0xb1b7d3a2965a7201u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            seed >> 16
        };
        for limit in [0, 1, 4, 5, 16, 65] {
            for n in [3, 8, 17, 63, 127, 512] {
                let mut rows = Vec::new();
                for i in 0..n {
                    let dest = if i % 23 == 22 { next() % i } else { i };
                    let scratch = if i % 47 == 46 { next() % i } else { (i * 19) % n + n };
                    rows.push((i % 79 == 78, dest * 64, next() % 65, scratch * 64, next() % 65));
                }
                compare(limit, false, &rows);
            }
        }
    }
}
