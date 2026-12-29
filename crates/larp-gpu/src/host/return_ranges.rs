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
        "check" => Mode::Check,
        _ => Mode::Original,
    }
}

pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let Ok(value) = std::env::var("LARP_SNAPSHOT_RETURN") else {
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
    if !matches!(mode, Mode::Borrow | Mode::Combined | Mode::Check) {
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
        if matches!(mode, Mode::Borrow | Mode::Combined) {
            return Cow::Borrowed(existing);
        }
        if mode == Mode::Check {
            let reference = original();
            if !same(existing, &reference) {
                tracing::error!("snapshot return group mismatch");
            }
            return Cow::Owned(reference);
        }
    }
    Cow::Owned(original())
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

/// The waited path keeps empty ranges. The relay filters them out.
/// Unordered bounds take the sorting path, even in a one-element list.
fn prepare(input: &[Span], path: Path) -> Plan<'_> {
    let relay = path == Path::Relay;
    let mut disjoint = true;
    let mut previous: Option<Span> = None;
    for &(from, to) in input {
        if from > to || previous.is_some_and(|(a, _)| from < a) {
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
    let candidate = prepare(input, path);
    if mode == Mode::Check {
        let reference = match path {
            Path::Waited => crate::shadow::joined(input.to_vec()),
            Path::Relay => {
                let mut out = Vec::new();
                super::join_ranges(&mut out, input.iter().copied());
                out
            }
        };
        if candidate.as_slice() != reference.as_slice() {
            tracing::error!("snapshot return span mismatch on {path:?}");
        }
        return None;
    }
    Some(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_modes_exclude_mixed_runs_and_checks_keep_the_original() {
        for (value, mode) in [
            ("borrow", Mode::Borrow), ("join", Mode::Join), ("combined", Mode::Combined), ("check", Mode::Check),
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
            for mode in [Mode::Join, Mode::Combined] {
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
        // The first flight closes (0,4) again plus a distinct range.
        // Any closed group goes through the regular deduplicating path.
        let release = groups(Mode::Borrow, None, || {
            let mut all = first.to_vec();
            all[0].1.push((7, 9));
            all
        });
        let both = single(Mode::Combined, [first.as_slice(), later.as_slice()].into_iter());
        assert!(both.is_none());
        let comparison = groups(Mode::Combined, both, || first.to_vec());
        assert_eq!(prepare(&comparison[0].1, Path::Relay).as_slice(), &[(0, 7)]);
        assert_eq!(release[0].1, [(0, 4), (4, 7), (7, 9)]);
        let end = groups(Mode::Borrow, Some(&later), || unreachable!());
        let mut holds = std::collections::HashMap::new();
        for batch in [&release, &end] {
            for (owner, ranges) in batch.iter() {
                for &span in ranges {
                    *holds.entry((Arc::as_ptr(owner), span)).or_insert(0usize) += 1;
                }
            }
        }
        for (owner, ranges) in release.iter() {
            for &span in ranges {
                *holds.get_mut(&(Arc::as_ptr(owner), span)).unwrap() -= 1;
            }
        }
        assert_eq!(holds[&(Arc::as_ptr(&a), (0, 4))], 1);
        assert_eq!(holds[&(Arc::as_ptr(&b), (0, 4))], 0);
        assert_eq!(holds.values().sum::<usize>(), 1);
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
            assert_eq!(prepare(&input, Path::Waited).as_slice(), spans.as_slice());
            spans.clear();
            super::super::join_ranges(&mut spans, input);
            assert_eq!(prepare(&input, Path::Relay).as_slice(), spans.as_slice());
        }
    }

    #[test]
    fn sorted_disjoint_nested_reverse_and_empty_have_distinct_storage_rules() {
        let mut ranges: Vec<_> = (0..128).map(|i| (4 * i, 4 * i + 1)).collect();
        for path in [Path::Waited, Path::Relay] {
            assert!(matches!(prepare(&ranges, path), Plan::Borrowed(_)));
        }
        ranges.reverse();
        assert!(matches!(prepare(&ranges, Path::Relay), Plan::Local(ref x) if x.spilled()));
        assert_eq!(prepare(&ranges, Path::Waited).as_slice(), crate::shadow::joined(ranges.clone()).as_slice());
        let nested: Vec<_> = (0..128).map(|i| (i, 256 - i)).collect();
        let merged = prepare(&nested, Path::Relay);
        assert_eq!(merged.as_slice(), &[(0, 256)]);
        assert!(matches!(merged, Plan::Local(ref x) if !x.spilled()));
        let empty = [(0, 0), (1, 2), (3, 3)];
        assert_eq!(prepare(&empty, Path::Waited).as_slice(), &empty);
        assert_eq!(prepare(&empty, Path::Relay).as_slice(), &[(1, 2)]);
        assert!(prepare(&[], Path::Relay).as_slice().is_empty());
    }
}
