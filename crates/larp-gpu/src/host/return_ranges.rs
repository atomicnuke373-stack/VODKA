//! Borrow declarations, never the GPU bytes. Keep comparison and release
//! separate: one comparison may cover many flights, but each hold ends
//! only with the particular flight that acquired it.

use smallvec::SmallVec;
use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

type Span = (usize, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Original,
    Borrow,
    Join,
    Combined,
    Stream,
    Check,
}

fn select(value: &str, no_mods: bool, mixed: bool) -> Mode {
    if !no_mods || mixed {
        return Mode::Original;
    }
    match value {
        "borrow" => Mode::Borrow,
        "join" => Mode::Join,
        "combined" => Mode::Combined,
        "stream" => Mode::Stream,
        "check" => Mode::Check,
        _ => Mode::Original,
    }
}

pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let Ok(value) = crate::trial_env::var("LARP_SNAPSHOT_RETURN") else {
            return Mode::Original;
        };
        select(
            &value,
            std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
            std::env::var_os("VODKA_TEST_JOINT").is_some() || crate::joint::active(),
        )
    })
}

type Group<T> = (Arc<T>, Vec<Span>);

/// One flight's groups already have unique owners, in first declaration
/// order (declared_writes). Never infer uniqueness across two flights.
pub(super) fn single<'a, T: 'a>(
    mode: Mode,
    batches: impl Iterator<Item = &'a [T]>,
) -> Option<&'a [T]> {
    if !matches!(mode, Mode::Borrow | Mode::Combined | Mode::Stream | Mode::Check) {
        return None;
    }
    let mut nonempty = batches.filter(|batch| !batch.is_empty());
    let first = nonempty.next().unwrap_or(&[]);
    nonempty.next().is_none().then_some(first)
}

fn same<T>(left: &[Group<T>], right: &[Group<T>]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|((l, a), (r, b))| Arc::ptr_eq(l, r) && a == b)
}

pub(super) fn groups<'a, T>(
    mode: Mode,
    existing: Option<&'a [Group<T>]>,
    original: impl FnOnce() -> Vec<Group<T>>,
) -> Cow<'a, [Group<T>]> {
    if let Some(existing) = existing {
        if matches!(mode, Mode::Borrow | Mode::Combined | Mode::Stream) {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::RETURN_BORROW.add(existing.len() as u64);
            return Cow::Borrowed(existing);
        }
        if mode == Mode::Check {
            let reference = original();
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::RETURN_CHECK.add(1);
            if !same(existing, &reference) {
                #[cfg(feature = "diagnostics")]
                crate::trial_counts::RETURN_MISMATCH.add(1);
                tracing::error!("snapshot return group mismatch");
            }
            return Cow::Owned(reference);
        }
    }
    let rebuilt = original();
    #[cfg(feature = "diagnostics")]
    if matches!(mode, Mode::Borrow | Mode::Combined | Mode::Stream) {
        crate::trial_counts::RETURN_REBUILD.add(rebuilt.len() as u64);
    }
    Cow::Owned(rebuilt)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Path {
    Waited,
    Relay,
}

type Local = SmallVec<[Span; 8]>;

pub(super) enum Plan<'a> {
    Borrowed(&'a [Span]),
    Local(Local),
}

impl Plan<'_> {
    pub(super) fn as_slice(&self) -> &[Span] {
        match self {
            Self::Borrowed(slice) => slice,
            Self::Local(list) => list.as_slice(),
        }
    }
}

/// For out-of-order views the input can be long while the union fits in
/// one or two spans. Keep sorted, strictly separated islands. A new span
/// may connect several islands. Never widen across a gap or spill here.
/// Abandon early on a fifth distinct island without any overlap.
fn stream(input: &[Span], relay: bool) -> Option<Local> {
    let mut out = Local::new();
    let mut joined = false;
    for &(from, to) in input {
        if from > to {
            return None;
        }
        if relay && from == to {
            continue;
        }
        let mut at = 0;
        while at < out.len() && out[at].1 < from {
            at += 1;
        }
        if at == out.len() || to < out[at].0 {
            if out.len() == 8 || (!joined && out.len() >= 4) {
                return None;
            }
            out.insert(at, (from, to));
            continue;
        }
        joined = true;
        let mut merged = (out[at].0.min(from), out[at].1.max(to));
        let mut next = at + 1;
        while next < out.len() && out[next].0 <= merged.1 {
            merged.1 = merged.1.max(out[next].1);
            next += 1;
        }
        out[at] = merged;
        if next > at + 1 {
            let kept = out.len() - (next - at - 1);
            out.copy_within(next.., at + 1);
            out.truncate(kept);
        }
    }
    Some(out)
}

/// The waited path keeps empty ranges. The relay filters them out.
/// Unordered bounds take the sorting path, even in a one-element list.
fn prepare(input: &[Span], path: Path, try_stream: bool) -> Plan<'_> {
    let relay = path == Path::Relay;
    let mut disjoint = true;
    let mut previous: Option<Span> = None;
    for &(from, to) in input {
        if from > to || previous.is_some_and(|(a, _)| from < a) {
            if try_stream && input.len() > 8 {
                if let Some(local) = stream(input, relay) {
                    return Plan::Local(local);
                }
            }
            let mut local = Local::from_slice(input);
            if relay {
                local.retain(|r| r.0 < r.1);
            }
            local.sort_unstable();
            let mut kept = 0usize;
            for i in 0..local.len() {
                let span = local[i];
                if kept > 0 && span.0 <= local[kept - 1].1 {
                    local[kept - 1].1 = local[kept - 1].1.max(span.1);
                } else {
                    local[kept] = span;
                    kept += 1;
                }
            }
            local.truncate(kept);
            return Plan::Local(local);
        }
        if (relay && from == to) || previous.is_some_and(|(_, b)| from <= b) {
            disjoint = false;
        }
        previous = Some((from, to));
    }
    if disjoint {
        return Plan::Borrowed(input);
    }

    // Starts are monotone. Keep only merged output for nested views.
    let mut local = Local::new();
    for &(from, to) in input {
        if relay && from == to {
            continue;
        }
        match local.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => local.push((from, to)),
        }
    }
    Plan::Local(local)
}

pub(super) fn plan(input: &[Span], path: Path, mode: Mode) -> Option<Plan<'_>> {
    if matches!(mode, Mode::Original | Mode::Borrow) {
        return None;
    }
    let candidate = prepare(input, path, matches!(mode, Mode::Stream | Mode::Check));
    if mode == Mode::Check {
        let reference = match path {
            Path::Waited => crate::shadow::joined(input.to_vec()),
            Path::Relay => {
                let mut out = Vec::new();
                super::join_ranges(&mut out, input.iter().copied());
                out
            }
        };
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::RETURN_CHECK.add(1);
        if candidate.as_slice() != reference.as_slice() || prepare(input, path, false).as_slice() != reference.as_slice() {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::RETURN_MISMATCH.add(1);
            tracing::error!("snapshot return span mismatch on {path:?}");
        }
        return None;
    }
    #[cfg(feature = "diagnostics")]
    if !input.is_empty() {
        use crate::trial_counts as c;
        match &candidate {
            Plan::Borrowed(_) => c::RETURN_VIEW.add(1),
            Plan::Local(list) if list.spilled() => c::RETURN_SPILL.add(1),
            Plan::Local(_) => c::RETURN_JOIN.add(1),
        }
    }
    Some(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_modes_exclude_mixed_runs_and_checks_keep_the_original() {
        for (value, mode) in [
            ("borrow", Mode::Borrow), ("join", Mode::Join), ("combined", Mode::Combined),
            ("stream", Mode::Stream), ("check", Mode::Check),
        ] {
            assert_eq!(select(value, true, false), mode);
            assert_eq!(select(value, false, false), Mode::Original);
            assert_eq!(select(value, true, true), Mode::Original);
        }
        assert_eq!(select("on", true, false), Mode::Original);
        let input = [(4, 6), (1, 4)];
        for path in [Path::Waited, Path::Relay] {
            for mode in [Mode::Original, Mode::Borrow, Mode::Check] {
                assert!(plan(&input, path, mode).is_none());
            }
            for mode in [Mode::Join, Mode::Combined, Mode::Stream] {
                assert_eq!(plan(&input, path, mode).unwrap().as_slice(), &[(1, 6)]);
            }
        }
    }

    #[test]
    fn single_borrows_only_one_nonempty_flight_and_retains_owner_identity() {
        let a = Arc::new(7);
        let b = Arc::new(7);
        let group = [(a.clone(), vec![(1, 2)]), (b.clone(), vec![(1, 2)])];
        let list = group.as_slice();
        assert!(!same(&list[..1], &list[1..]));
        let batches: [&[Group<i32>]; 3] = [&[], list, &[]];
        assert!(single(Mode::Join, batches.into_iter()).is_none());
        assert!(single(Mode::Borrow, [list, list].into_iter()).is_none());
        assert!(single(Mode::Combined, [&list[..0], &[]].into_iter()).unwrap().is_empty());
        let one = single(Mode::Combined, batches.into_iter());
        let direct = groups(Mode::Combined, one, || panic!("unexpected clone"));
        assert!(std::ptr::eq(list, direct.as_ref()));
        assert_eq!(Arc::strong_count(&a), 2);
        let checked = groups(Mode::Check, one, || list.to_vec());
        assert!(!std::ptr::eq(list, checked.as_ref()));
        assert!(same(&direct, &checked));
        assert_eq!(Arc::strong_count(&a), 3);
        drop(checked);
        assert_eq!(Arc::strong_count(&a), 2);
    }

    #[test]
    fn two_owners_and_closed_ranges_keep_other_flights_held() {
        let a = Arc::new(4);
        let b = Arc::new(4);
        let first: [Group<i32>; 2] = [(a.clone(), vec![(0, 4), (4, 7)]), (b.clone(), vec![(0, 4)])];
        let later: [Group<i32>; 1] = [(a.clone(), vec![(0, 4)])];
        let c = Arc::new(4);
        let closed = [
            (a.clone(), vec![(0, 4), (7, 9)], b.clone()),
            (a.clone(), vec![(7, 9)], b.clone()),
            (c.clone(), vec![(3, 8)], a.clone()),
        ];
        let mut duplicates = Vec::new();
        let release = groups(Mode::Stream, closed.is_empty().then_some(first.as_slice()), || {
            super::super::release_declarations(&first, &closed, |range| duplicates.push(*range))
        });
        assert_eq!(duplicates, [(0, 4), (7, 9)]);
        let batches = [first.as_slice(), later.as_slice()];
        let both = single(Mode::Stream, batches.into_iter());
        assert!(both.is_none());
        let comparison = groups(Mode::Stream, both, || super::super::relay_declarations(batches));
        assert!(same(&comparison, &first));
        assert_eq!(prepare(&comparison[0].1, Path::Relay, true).as_slice(), &[(0, 7)]);
        assert_eq!(release[0].1, [(0, 4), (4, 7), (7, 9)]);
        assert_eq!(release.len(), 3);
        assert!(Arc::ptr_eq(&release[2].0, &c));
        assert_eq!(crate::shadow::test_retirements(&[(1, &closed[2].1)], &[&release[2].1]), [vec![(3, 8)]]);
        let end = groups(Mode::Stream, Some(&later), || unreachable!());
        let freed = crate::shadow::test_retirements(
            &[(1, &first[0].1), (1, &closed[0].1), (1, &closed[1].1), (2, &later[0].1)],
            &[&release[0].1, &end[0].1],
        );
        assert_eq!(freed, [vec![(4, 7), (7, 9)], vec![(0, 4)]]);
        assert_eq!(crate::shadow::test_retirements(&[(1, &first[1].1)], &[&release[1].1]), [vec![(0, 4)]]);
    }

    #[test]
    fn every_short_list_matches_both_original_span_algorithms() {
        let cases: Vec<_> = (0..4).flat_map(|a| (0..4).map(move |b| (a, b))).collect();
        for mut index in 0..cases.len().pow(4) {
            let input: [Span; 4] = std::array::from_fn(|_| {
                let span = cases[index % cases.len()];
                index /= cases.len();
                span
            });
            let mut waited = input;
            waited.sort_unstable();
            let mut spans: Vec<Span> = Vec::new();
            for (from, to) in waited {
                match spans.last_mut() {
                    Some(last) if from <= last.1 => last.1 = last.1.max(to),
                    _ => spans.push((from, to)),
                }
            }
            assert_eq!(prepare(&input, Path::Waited, false).as_slice(), spans.as_slice());
            spans.clear();
            super::super::join_ranges(&mut spans, input);
            assert_eq!(prepare(&input, Path::Relay, false).as_slice(), spans.as_slice());
        }
    }

    #[test]
    fn sorted_disjoint_nested_reverse_and_empty_have_distinct_storage_rules() {
        let mut ranges: Vec<_> = (0..128).map(|i| (4 * i, 4 * i + 1)).collect();
        for path in [Path::Waited, Path::Relay] {
            assert!(matches!(prepare(&ranges, path, false), Plan::Borrowed(_)));
        }
        ranges.reverse();
        assert!(matches!(prepare(&ranges, Path::Relay, false), Plan::Local(ref x) if x.spilled()));
        assert_eq!(prepare(&ranges, Path::Waited, false).as_slice(), crate::shadow::joined(ranges.clone()).as_slice());
        let nested: Vec<_> = (0..128).map(|i| (i, 256 - i)).collect();
        let merged = prepare(&nested, Path::Relay, false);
        assert_eq!(merged.as_slice(), &[(0, 256)]);
        assert!(matches!(merged, Plan::Local(ref x) if !x.spilled()));
        let empty = [(0, 0), (1, 2), (3, 3)];
        assert_eq!(prepare(&empty, Path::Waited, false).as_slice(), &empty);
        assert_eq!(prepare(&empty, Path::Relay, false).as_slice(), &[(1, 2)]);
        assert!(prepare(&[], Path::Relay, false).as_slice().is_empty());
    }

    #[test]
    fn bridge_several_spans_and_fall_back_on_fragmentation() {
        let bridge = [(6, 7), (3, 5), (0, 1), (9, 11), (1, 9), (12, 12), (23, 28), (8, 10), (5, 7)];
        for path in [Path::Waited, Path::Relay] {
            let streamed = plan(&bridge, path, Mode::Stream).unwrap();
            let reference = plan(&bridge, path, Mode::Combined).unwrap();
            assert_eq!(streamed.as_slice(), reference.as_slice());
            assert!(matches!(streamed, Plan::Local(ref s) if !s.spilled()));
            assert!(matches!(reference, Plan::Local(ref s) if s.spilled()));
            assert!(plan(&bridge, path, Mode::Check).is_none());
        }
        let disjoint: Vec<_> = (0..5).rev().map(|n| (3 * n, 3 * n + 2)).collect();
        assert!(stream(&disjoint, false).is_none());
        let mut nine = vec![(0, 1), (1, 2)];
        nine.extend((1..9).map(|n| (n * 3, n * 3 + 1)));
        assert!(stream(&nine, false).is_none());
        nine.reverse();
        assert_eq!(prepare(&nine, Path::Waited, true).as_slice(), crate::shadow::joined(nine.clone()).as_slice());
        assert!(stream(&[(7, 4)], true).is_none());
    }

    #[test]
    fn streaming_matches_reference_on_shuffled_views_and_keeps_the_original_list() {
        let mut seed = 73u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as usize
        };
        for i in 0..2048 {
            let mut input = Vec::new();
            for _ in 0..9 + next() % 103 {
                let from = next() % 256;
                input.push((from, from + next() % (1 + i % 200)));
            }
            let old = input.clone();
            for path in [Path::Waited, Path::Relay] {
                let actual = plan(&input, path, Mode::Stream).unwrap();
                let expected = match path {
                    Path::Waited => crate::shadow::joined(old.clone()),
                    Path::Relay => {
                        let mut spans = Vec::new();
                        super::super::join_ranges(&mut spans, old.iter().copied());
                        spans
                    }
                };
                assert_eq!(actual.as_slice(), expected.as_slice());
                assert_eq!(input, old);
            }
        }
    }
}
