//! Plan CPU snapshot ranges under the existing pending lock. The union
//! of ranges in flight is unchanged. Only scratch planning is different.

use super::{CopyRuns, Pending, snapshot_parts};
use std::sync::OnceLock;

type Span = (usize, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Original,
    Inline,
    Bounds,
    Check,
}

fn select(value: &str, no_mods: bool, mixed: bool) -> Mode {
    if !no_mods || mixed {
        return Mode::Original;
    }
    match value {
        "inline" => Mode::Inline,
        "bounds" => Mode::Bounds,
        "check" => Mode::Check,
        _ => Mode::Original,
    }
}

pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let Ok(value) = crate::trial_env::var("LARP_SNAPSHOT_RANGES") else {
            return Mode::Original;
        };
        select(
            &value,
            std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
            std::env::var_os("VODKA_TEST_JOINT").is_some() || crate::joint::active(),
        )
    })
}

/// Include closed declarations as well. They may be promoted in place.
/// Partial retirement can only leave a conservative (wider) interval.
/// The next declaration after full retirement starts fresh.
#[derive(Default)]
pub(super) struct Bounds(Option<Span>);

fn extend((lo, hi): Span, (a, b): Span) -> Span {
    (lo.min(a), hi.max(b))
}

impl Bounds {
    pub(super) fn include(&mut self, span: Span) {
        if let Some(current) = self.0 {
            self.0 = Some(extend(current, span));
        }
    }

    fn outside(&mut self, list: &[Span], (a, b): Span) -> bool {
        let (lo, hi) = *self.0.get_or_insert_with(|| {
            list.iter().copied().fold((usize::MAX, 0), extend)
        });
        b <= lo || a >= hi
    }
}

/// Keep gaps in ascending order. A subtraction can only split one
/// interval or shrink/remove a consecutive run. Preserve zero-length
/// interior cuts because the original can split a copy at that point.
fn subtract(gaps: &mut CopyRuns, (a, b): Span) {
    let mut first = gaps.partition_point(|&(_, end)| end <= a);
    if first == gaps.len() || gaps[first].0 >= b {
        return;
    }
    let mut end = first + 1;
    while end < gaps.len() && gaps[end].0 < b {
        end += 1;
    }
    let from = gaps[first].0;
    let to = gaps[end - 1].1;
    if end == first + 1 && from < a && b < to {
        gaps[first].1 = a;
        gaps.insert(end, (b, to));
        return;
    }
    if from < a {
        gaps[first].1 = a;
        first += 1;
    }
    if b < to {
        end -= 1;
        gaps[end].0 = b;
    }
    if first < end {
        drop(gaps.drain(first..end));
    }
}

fn compact(
    pending: &mut Pending,
    range: Span,
    inside: impl Fn(Span) -> Span,
    bound: bool,
) -> CopyRuns {
    let mut gaps = CopyRuns::new();
    let cut = inside(range);
    if cut.0 >= cut.1 {
        return gaps;
    }
    gaps.push(cut);
    if bound && pending.bounds.outside(&pending.list, range) {
        return gaps;
    }
    for &r in pending.iter() {
        if r.1 <= range.0 || r.0 >= range.1 || r == range || pending.closed(&r) {
            continue;
        }
        subtract(&mut gaps, inside(r));
        if gaps.is_empty() {
            break;
        }
    }
    gaps
}

pub(super) enum Plan {
    Control(Vec<Span>),
    Local(CopyRuns),
}

impl Plan {
    pub(super) fn as_slice(&self) -> &[Span] {
        match self {
            Self::Control(v) => v,
            Self::Local(v) => v,
        }
    }
}

pub(super) fn plan(
    pending: &mut Pending,
    range: Span,
    inside: impl Fn(Span) -> Span + Copy,
    mode: Mode,
) -> Plan {
    match mode {
        Mode::Original => Plan::Control(snapshot_parts(pending, range, inside)),
        Mode::Inline | Mode::Bounds => {
            let local = compact(pending, range, inside, mode == Mode::Bounds);
            #[cfg(feature = "diagnostics")]
            if local.spilled() {
                crate::trial_counts::SNAP_SPILL.add(1);
            } else {
                crate::trial_counts::SNAP_LOCAL.add(1);
            }
            Plan::Local(local)
        }
        Mode::Check => {
            let ordinary = snapshot_parts(pending, range, inside);
            let local = compact(pending, range, inside, true);
            let expected = ordinary.iter().copied().filter(|&(a, b)| a < b);
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::SNAP_CHECK.add(1);
            if !expected.eq(local.iter().copied()) {
                #[cfg(feature = "diagnostics")]
                crate::trial_counts::SNAP_MISMATCH.add(1);
                tracing::error!("CPU snapshot gap mismatch, original ranges retained");
            }
            Plan::Control(ordinary)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shadow::Flights;

    fn clip((a, b): Span) -> Span {
        (a.clamp(4, 68) - 4, b.clamp(4, 68) - 4)
    }

    fn verify(pending: &mut Pending, q: Span) -> Vec<Span> {
        let expected = snapshot_parts(pending, q, clip)
            .into_iter()
            .filter(|&(a, b)| a < b)
            .collect::<Vec<_>>();
        for mode in [Mode::Inline, Mode::Bounds] {
            let actual = plan(pending, q, clip, mode);
            assert_eq!(actual.as_slice(), expected.as_slice(), "{mode:?} {q:?}");
        }
        // Check bytes independently of the subtraction algorithm.
        let (a, b) = clip(q);
        let mut uncovered = [false; 64];
        uncovered[a..b].fill(true);
        for &r in pending.iter() {
            if r != q && !pending.closed(&r) {
                let (lo, hi) = clip(r);
                uncovered[lo..hi].fill(false);
            }
        }
        let mut last = 0;
        for &(lo, hi) in &expected {
            assert!(last <= lo && lo < hi);
            assert!(uncovered[lo..hi].iter().all(|&v| v));
            uncovered[lo..hi].fill(false);
            last = hi;
        }
        assert_eq!(uncovered, [false; 64]);
        expected
    }

    #[test]
    fn snapshot_modes_are_explicit_and_exclude_mixed_runs() {
        for (name, mode) in [
            ("inline", Mode::Inline),
            ("bounds", Mode::Bounds),
            ("check", Mode::Check),
            ("", Mode::Original),
            ("1", Mode::Original),
            ("bounds ", Mode::Original),
        ] {
            assert_eq!(select(name, true, false), mode);
            assert_eq!(select(name, false, false), Mode::Original);
            assert_eq!(select(name, true, true), Mode::Original);
        }
        let mut pending = Pending::default();
        pending.push((5, 12));
        for mode in [Mode::Check, Mode::Original] {
            let result = plan(&mut pending, (0, 72), clip, mode);
            assert!(matches!(&result, Plan::Control(_)));
            assert_eq!(result.as_slice(), &[(0, 1), (8, 64)]);
        }
    }

    #[test]
    fn every_pair_of_cuts_agrees_with_the_original_and_an_independent_bitmap() {
        let points = [0, 4, 7, 11, 15, 30, 31, 68, 91];
        let mut intervals = Vec::new();
        for (i, &a) in points.iter().enumerate() {
            for &b in &points[i..] {
                intervals.push((a, b));
            }
        }
        for &first in &intervals {
            for &second in &intervals {
                let mut pending = Pending::default();
                pending.push(first);
                pending.push(second);
                for &q in &intervals {
                    verify(&mut pending, q);
                }
            }
        }
    }

    #[test]
    fn promotion_reuses_the_original_declaration_position_and_excludes_itself() {
        let mut pending = Pending::default();
        let closed = (8, 60);
        assert_eq!(verify(&mut pending, (4, 5)), [(0, 1)]);
        pending.push((4, 5));
        pending.push(closed);
        pending.closed.insert(closed);
        assert_eq!(verify(&mut pending, (32, 36)), [(28, 32)]);
        pending.push((32, 36));
        assert!(pending.closed.remove(&closed));
        assert_eq!(verify(&mut pending, closed), [(4, 28), (32, 56)]);
        pending.push(closed);
        assert_eq!(&pending[..], &[(4, 5), closed, (32, 36)]);
        assert!(verify(&mut pending, (48, 56)).is_empty());
    }

    #[test]
    fn nested_touching_and_empty_cuts_spill_then_coalesce_without_losing_parts() {
        let mut pending = Pending::default();
        for i in (0..12).rev() {
            pending.push((6 + 4 * i, 7 + 4 * i));
        }
        let first = compact(&mut pending, (4, 68), clip, true);
        assert!(first.spilled());
        assert_eq!(first.len(), 13);
        assert_eq!(first.as_slice(), verify(&mut pending, (4, 68)).as_slice());
        pending.push((5, 52));
        pending.push((52, 55));
        pending.push((60, 60));
        assert_eq!(verify(&mut pending, (4, 68)), [(0, 1), (51, 56), (56, 64)]);
        pending.retain(|_| false);
        assert!(pending.bounds.0.is_none());
        assert_eq!(verify(&mut pending, (5, 70)), [(1, 64)]);
    }

    #[test]
    fn retirement_redeclaration_and_repeated_flights_keep_every_snapshot_byte() {
        let mut pending = Pending::default();
        let mut flights = Flights::default();
        let mut live = std::collections::VecDeque::new();
        let mut seed = 0xba6d_5348_8855_8211u64;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 32) as usize % n
        };
        for number in 0..800u64 {
            let mut list = Vec::new();
            for _ in 0..12 {
                let a = next(20) * 4;
                let q = (a, a + next(8) * 2);
                flights.declare(q, number);
                if !list.contains(&q) {
                    list.push(q);
                }
                if next(5) == 0 {
                    if !pending.contains(&q) {
                        pending.push(q);
                        pending.closed.insert(q);
                    }
                } else if !pending.contains(&q) || pending.closed.remove(&q) {
                    verify(&mut pending, q);
                    pending.push(q);
                }
                assert!(pending.contains(&q));
            }
            live.push_back(list);
            if live.len() > 3 {
                let free = flights.done(&live.pop_front().unwrap());
                pending.retain(|r| !free.contains(r));
            }
        }
        for list in live {
            let free = flights.done(&list);
            pending.retain(|r| !free.contains(r));
        }
        assert!(pending.is_empty() && pending.bounds.0.is_none());
        assert!(flights.0.is_empty() && pending.closed.is_empty());
    }
}
