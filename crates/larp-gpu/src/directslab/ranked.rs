//! Opt-in direct-slab search. Placement still goes through SlabRanges::take.

use super::{BTreeMap, Hit, PoolKind, Slab, SlabPool, SlabRanges, USABLE};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Off,
    Index,
    Rank,
    Audit,
}

pub(super) fn select(
    value: Option<&str>,
    admitted: bool,
    wide: bool,
    bands: Option<&std::ffi::OsStr>,
    observing: bool,
    timed: bool,
) -> Mode {
    match value {
        Some("1") if admitted => Mode::Index,
        Some("rank") if admitted && wide && bands.is_none() => Mode::Rank,
        Some("rank-audit")
            if admitted
                && wide
                && bands == Some(std::ffi::OsStr::new("observe"))
                && observing
                && !timed =>
        {
            Mode::Audit
        }
        _ => Mode::Off,
    }
}

// Only BTreeMap's ascending IDs justify ignoring equal free space and
// stopping on the first actual fit with exactly len bytes free.
fn pick<'a, T>(
    slabs: &'a mut BTreeMap<u64, T>,
    len: u64,
    ranges: impl Fn(&T) -> &SlabRanges,
    mut note: impl FnMut(Field),
) -> Option<(u64, &'a mut T)> {
    let mut best = None;
    let mut limit = u64::MAX;
    for (&id, slab) in slabs.iter_mut() {
        let r = ranges(slab);
        let tail = USABLE - r.bump;
        let free = tail + r.free.bytes;
        if free < len {
            note(Field::TooSmall);
            continue;
        }
        if free >= limit {
            note(Field::Dominated);
            continue;
        }
        if tail >= len {
            note(Field::TailFit);
        } else if r.free.bytes < len {
            // A short tail cannot be joined to a short reclaimed run.
            note(Field::Split);
            continue;
        } else if r.free.can_fit(len) {
            note(Field::RunFit);
        } else {
            note(Field::RunMiss);
            continue;
        }
        best = Some((id, slab));
        limit = free;
        if free == len {
            note(Field::Exact);
            break;
        }
    }
    best
}

#[inline]
fn compact_pick<'a, T>(
    slabs: &'a mut BTreeMap<u64, T>,
    len: u64,
    ranges: impl Fn(&T) -> &SlabRanges,
) -> Option<(u64, &'a mut T)> {
    // Only regular allocations get the bit test. Preserve the fallback for
    // requests spanning more than 32 bins, including diagnostics.
    let bit = (len <= super::MAX_SLICE).then(|| 1u32 << super::FitIndex::slot(len));
    let bytes = |r: &SlabRanges| {
        let tail = USABLE - r.bump;
        let fits = match (&r.free.index, bit) {
            (Some(index), Some(mask)) => (tail >= len) | (index.mask >= mask),
            _ => tail >= len || r.free.can_fit(len),
        };
        fits.then_some(tail + r.free.bytes)
    };
    if slabs.len() <= 2 {
        // Small pools avoid building a general min iterator. Keep BTreeMap
        // key order for equal capacities and validate every candidate.
        let mut items = slabs.iter_mut();
        let (&a, first) = items.next()?;
        let left = bytes(ranges(first));
        let Some((&b, second)) = items.next() else {
            return left.map(|_| (a, first));
        };
        let right = bytes(ranges(second));
        // Each valid sum fits in USABLE. MAX cannot denote a real slab.
        let (x, y) = (left.unwrap_or(u64::MAX), right.unwrap_or(u64::MAX));
        return if x == u64::MAX && y == u64::MAX {
            None
        } else if x <= y {
            Some((a, first))
        } else {
            Some((b, second))
        };
    }
    slabs
        .iter_mut()
        .filter_map(|(&id, item)| bytes(ranges(item)).map(|space| (space, id, item)))
        .min_by_key(|s| s.0)
        .map(|(_, id, item)| (id, item))
}

pub(super) fn take(slabs: &mut BTreeMap<u64, Slab>, len: u64) -> Option<Hit> {
    let (id, slab) = compact_pick(slabs, len, |s| &s.ranges)?;
    SlabPool::place(id, slab, len)
}

#[derive(Clone, Copy)]
enum Field {
    First,
    Recheck,
    RecheckHit,
    Candidates,
    TooSmall,
    Dominated,
    Split,
    TailFit,
    RunFit,
    RunMiss,
    Exact,
    OldChecks,
    OldMasks,
    Hole,
    Bump,
    Miss,
    Mismatch,
    Empty,
    Single,
    Pair,
    Triple,
    Small,
    Many,
    MissingIndex,
}

const FIELDS: usize = Field::MissingIndex as usize + 1;
type Delta = [u64; FIELDS];
type Counts = [AtomicU64; FIELDS];
static UPLOADED: Counts = [const { AtomicU64::new(0) }; FIELDS];
static TAKEN: Counts = [const { AtomicU64::new(0) }; FIELDS];

fn totals(kind: PoolKind) -> &'static Counts {
    match kind {
        PoolKind::Uploaded => &UPLOADED,
        PoolKind::Taken => &TAKEN,
    }
}

// Audit only. Derive eligibility and first-fit offsets directly from the
// ordered spans, independent of can_fit, the mask and the new early exits.
fn reference<'a>(
    slabs: impl Iterator<Item = (u64, &'a SlabRanges)>,
    len: u64,
    d: &mut Delta,
) -> Option<(u64, u64, bool)> {
    use Field::*;
    slabs
        .filter_map(|(id, r)| {
            d[Candidates as usize] += 1;
            d[MissingIndex as usize] += u64::from(r.free.index.is_none());
            let tail = USABLE - r.bump;
            if tail < len {
                d[OldChecks as usize] += 1;
                d[OldMasks as usize] += u64::from(r.free.bytes >= len && r.free.index.is_some());
            }
            let hole = r
                .free
                .spans
                .iter()
                .find(|&(_, &n)| n >= len)
                .map(|(&at, _)| at);
            if hole.is_none() && tail < len {
                return None;
            }
            Some((
                tail + r.free.bytes,
                id,
                hole.unwrap_or(r.bump),
                hole.is_some(),
            ))
        })
        .min()
        .map(|(_, id, at, zero)| (id, at, zero))
}

#[cold]
pub(super) fn audit(
    slabs: &mut BTreeMap<u64, Slab>,
    len: u64,
    kind: PoolKind,
    recheck: bool,
) -> Option<Hit> {
    use Field::*;
    let mut d = [0; FIELDS];
    d[(if recheck { Recheck } else { First }) as usize] = 1;
    let expected = reference(slabs.iter().map(|(&id, s)| (id, &s.ranges)), len, &mut d);
    let shape = match slabs.len() {
        0 => Empty,
        1 => Single,
        2 => Pair,
        3 => Triple,
        4..=8 => Small,
        _ => Many,
    };
    d[shape as usize] = 1;
    let ranked = pick(slabs, len, |s| &s.ranges, |f| d[f as usize] += 1).map(|(id, _)| id);
    let selected = compact_pick(slabs, len, |s| &s.ranges).map(|(id, _)| id);
    // Only the independent ordered reference determines the audited placement.
    let hit = expected.and_then(|(id, _, _)| SlabPool::place(id, slabs.get_mut(&id)?, len));
    let actual = hit.as_ref().map(|&(id, at, _, _, _, zero)| (id, at, zero));
    d[Mismatch as usize] =
        u64::from(selected != expected.map(|v| v.0) || ranked != selected || actual != expected);
    d[RecheckHit as usize] = u64::from(recheck && hit.is_some());
    let outcome = match actual {
        Some((_, _, true)) => Hole,
        Some((_, _, false)) => Bump,
        None => Miss,
    };
    d[outcome as usize] = 1;
    for (counter, n) in totals(kind).iter().zip(d) {
        if n != 0 {
            counter.fetch_add(n, Relaxed);
        }
    }
    hit
}

// Cumulative per pool. A periodic snapshot may straddle an in-flight query.
pub(super) fn report(frame: u64) {
    use Field::*;
    for kind in [PoolKind::Uploaded, PoolKind::Taken] {
        let counts = totals(kind);
        let n = |f: Field| counts[f as usize].load(Relaxed);
        tracing::info!(
            frame,
            ?kind,
            first = n(First),
            recheck = n(Recheck),
            recheck_hit = n(RecheckHit),
            candidates = n(Candidates),
            too_small = n(TooSmall),
            dominated = n(Dominated),
            split = n(Split),
            tail_fit = n(TailFit),
            run_fit = n(RunFit),
            run_miss = n(RunMiss),
            exact = n(Exact),
            old_checks = n(OldChecks),
            old_masks = n(OldMasks),
            hole = n(Hole),
            bump = n(Bump),
            miss = n(Miss),
            mismatch = n(Mismatch),
            missing_index = n(MissingIndex),
            empty = n(Empty),
            one = n(Single),
            two = n(Pair),
            three = n(Triple),
            four_to_eight = n(Small),
            many = n(Many),
            "direct slab rank audit"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ALIGN, FreeRuns, MAX_SLICE, pick_fullest_slab};
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn rank_and_audit_are_separate_and_keep_the_old_gate() {
        let observe = Some(OsStr::new("observe"));
        let requested = Some(OsStr::new("1"));
        assert_eq!(
            select(Some("1"), true, false, requested, true, true),
            Mode::Index
        );
        assert_eq!(
            select(Some("rank"), true, true, None, false, true),
            Mode::Rank
        );
        assert_eq!(
            select(Some("rank"), true, true, None, false, false),
            Mode::Rank
        );
        assert_eq!(
            select(Some("rank-audit"), true, true, observe, true, false),
            Mode::Audit
        );
        for value in ["1", "rank", "rank-audit"] {
            assert_eq!(
                select(Some(value), false, true, None, true, false),
                Mode::Off
            );
            assert_eq!(
                select(Some(value), false, true, observe, true, false),
                Mode::Off
            );
        }
        for value in [None, Some(""), Some("0"), Some("Rank"), Some("rank ")] {
            assert_eq!(select(value, true, true, None, false, false), Mode::Off);
        }
        assert_eq!(
            select(Some("rank"), true, false, None, false, true),
            Mode::Off
        );
        assert_eq!(
            select(Some("rank"), true, true, observe, true, false),
            Mode::Off
        );
        assert_eq!(
            select(Some("rank-audit"), true, true, None, true, false),
            Mode::Off
        );
        assert_eq!(
            select(Some("rank-audit"), true, true, requested, true, false),
            Mode::Off
        );
        assert_eq!(
            select(Some("rank-audit"), true, true, observe, false, false),
            Mode::Off
        );
        assert_eq!(
            select(Some("rank-audit"), true, true, observe, true, true),
            Mode::Off
        );
        assert_eq!(
            select(Some("rank-audit"), true, false, observe, true, false),
            Mode::Off
        );
    }

    fn slab(tail: u64, holes: &[(u64, u64)]) -> SlabRanges {
        let mut r = SlabRanges {
            bump: USABLE - tail * ALIGN,
            free: FreeRuns::indexed(true),
            live: 1,
            ..Default::default()
        };
        for &(at, len) in holes {
            assert!((at + len) * ALIGN <= r.bump);
            r.free.give(at * ALIGN, len * ALIGN);
        }
        r
    }

    fn identity(r: &SlabRanges) -> &SlabRanges {
        r
    }

    #[test]
    fn two_slab_placements_keep_ascending_order() {
        for limit in [1, 2, 32, 40] {
            for left in [0, 1, 2, 3, 32, 44] {
                for right in [0, 1, 2, 3, 32, 44] {
                    for reverse_index in [false, true] {
                        let mk = || {
                            let mut a = slab(0, &[]);
                            let b = slab(right, &[]);
                            if reverse_index {
                                a.free.index = None;
                            }
                            if left != 0 {
                                a.free.give(2 * ALIGN, left * ALIGN);
                            }
                            BTreeMap::from([(715, b), (17, a)])
                        };
                        let len = limit * ALIGN;
                        let mut reference = mk();
                        let expected = pick_fullest_slab(
                            reference.iter().map(|(&id, x)| (id, x)),
                            len,
                        )
                        .map(|id| {
                            let (at, zero) = reference.get_mut(&id).unwrap().take(len).unwrap();
                            (id, at, zero)
                        });
                        assert_eq!(ranked(&mut mk(), len, &mut [0; FIELDS]), expected);
                    }
                }
            }
        }
    }
    fn all_retries(map: &mut BTreeMap<u64, SlabRanges>, len: u64, old: Option<u64>) {
        let actual = compact_pick(map, len, identity).map(|(id, _)| id);
        assert_eq!(actual, old);
    }

    #[test]
    fn masks_are_unsigned_and_preserve_missing_index_fallback() {
        let mut m = BTreeMap::new();
        for tiles in 1..=40 {
            let mut spec = slab(0, &[(0, tiles)]);
            if tiles % 2 == 0 {
                spec.free.index = None;
            }
            m.insert(127 - tiles, spec);
            for request in 1..=41 {
                let len = request * ALIGN;
                let want = pick_fullest_slab(m.iter().map(|(&id, r)| (id, r)), len);
                all_retries(&mut m, len, want);
                assert_eq!(want, (request <= tiles).then_some(127 - request));
            }
        }
        m.clear();
        all_retries(&mut m, ALIGN, None);
        // All equal totals and sparse ID keys. Full bins have bit 31 set.
        for key in [73, 19, 20, 14] {
            m.insert(key, slab(0, &[(3, 32)]));
        }
        all_retries(&mut m, MAX_SLICE, Some(14));
        all_retries(&mut m, MAX_SLICE + ALIGN, None);
    }

    fn ranked(
        map: &mut BTreeMap<u64, SlabRanges>,
        len: u64,
        counts: &mut Delta,
    ) -> Option<(u64, u64, bool)> {
        let expected = reference(map.iter().map(|(&id, r)| (id, r)), len, counts);
        let previous = pick_fullest_slab(map.iter().map(|(&id, r)| (id, r)), len);
        let rank = pick(map, len, identity, |f| counts[f as usize] += 1);
        assert_eq!(rank.as_ref().map(|(id, _)| *id), previous);
        let choice = compact_pick(map, len, identity);
        assert_eq!(choice.as_ref().map(|(id, _)| *id), previous);
        let actual = choice.map(|(id, r)| {
            let (at, zero) = r.take(len).unwrap();
            (id, at, zero)
        });
        assert_eq!(actual, expected);
        actual
    }

    #[test]
    fn exact_requires_a_contiguous_fit_and_keeps_the_lowest_id() {
        use Field::*;
        // Insert in a different order. 2 looks exact, 3 is fragmented, 4 is
        // too small, 6 cannot improve on 1, 7 wins exactly, and 9 ties.
        let mut m = BTreeMap::from([
            (9, slab(2, &[])),
            (7, slab(0, &[(8, 2)])),
            (6, slab(0, &[(7, 4)])),
            (4, slab(1, &[])),
            (3, slab(0, &[(3, 1), (5, 1)])),
            (2, slab(1, &[(0, 1)])),
            (1, slab(4, &[])),
        ]);
        let mut d = [0; FIELDS];
        assert_eq!(
            ranked(&mut m, 2 * ALIGN, &mut d),
            Some((7, 8 * ALIGN, true))
        );
        for (f, n) in [
            (Candidates, 7),
            (TooSmall, 1),
            (Split, 1),
            (Dominated, 1),
            (TailFit, 1),
            (RunFit, 1),
            (RunMiss, 1),
            (Exact, 1),
            (OldChecks, 5),
            (OldMasks, 3),
            (MissingIndex, 0),
        ] {
            assert_eq!(d[f as usize], n);
        }
        assert_eq!(
            ranked(&mut m, 2 * ALIGN, &mut d),
            Some((9, USABLE - 2 * ALIGN, false))
        );
    }

    #[test]
    fn tail_eligibility_does_not_bypass_an_earlier_hole_or_zeroing() {
        let mut m = BTreeMap::from([(27, slab(32, &[(44, 32), (1, 39)]))]);
        let mut d = [0; FIELDS];
        assert_eq!(ranked(&mut m, MAX_SLICE, &mut d), Some((27, ALIGN, true)));
        assert_eq!(
            ranked(&mut m, MAX_SLICE, &mut d),
            Some((27, 44 * ALIGN, true))
        );
        assert_eq!(
            ranked(&mut m, MAX_SLICE, &mut d),
            Some((27, USABLE - MAX_SLICE, false))
        );
        assert_eq!(ranked(&mut m, MAX_SLICE, &mut d), None);
        assert_eq!(
            ranked(&mut m, 7 * ALIGN, &mut d),
            Some((27, 33 * ALIGN, true))
        );
    }

    #[test]
    fn delayed_reuse_matches_unindexed_placement_over_all_sizes() {
        use std::collections::VecDeque;
        let mut plain = BTreeMap::<u64, SlabRanges>::new();
        let mut candidate = BTreeMap::<u64, SlabRanges>::new();
        let mut live = Vec::<(u64, u64, u64)>::new();
        let mut pending = VecDeque::<(u64, u64, u64)>::new();
        let mut seed = 77u64;
        let mut next = 1;
        let mut d = [0; FIELDS];
        for pass in 0..12_000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            if pass % 37 == 0 {
                while let Some((id, at, len)) = pending.pop_front() {
                    let empty = plain.get_mut(&id).unwrap().reclaim(at, len);
                    assert_eq!(candidate.get_mut(&id).unwrap().reclaim(at, len), empty);
                    if empty {
                        plain.remove(&id);
                        candidate.remove(&id);
                    }
                }
            }
            if !live.is_empty() && (seed >> 56) < 110 {
                let (id, at, len) = live.swap_remove((seed as usize >> 8) % live.len());
                plain.get_mut(&id).unwrap().retire();
                candidate.get_mut(&id).unwrap().retire();
                pending.push_back((id, at, len));
            } else {
                let len = (1 + (seed >> 32) % 32) * ALIGN;
                let stock =
                    pick_fullest_slab(plain.iter().map(|(&id, r)| (id, r)), len).map(|id| {
                        let (at, zero) = plain.get_mut(&id).unwrap().take(len).unwrap();
                        (id, at, zero)
                    });
                assert_eq!(ranked(&mut candidate, len, &mut d), stock);
                if let Some((id, at, _)) = stock {
                    live.push((id, at, len));
                } else {
                    let mut p = SlabRanges::default();
                    let mut c = SlabRanges {
                        free: FreeRuns::indexed(true),
                        ..Default::default()
                    };
                    assert_eq!(p.take(len), Some((0, false)));
                    assert_eq!(c.take(len), Some((0, false)));
                    plain.insert(next, p);
                    candidate.insert(next, c);
                    live.push((next, 0, len));
                    next += 3;
                }
            }
            if pass % 101 == 0 || pass == 11_999 {
                assert_eq!(plain.len(), candidate.len());
                for (id, p) in &plain {
                    let c = &candidate[id];
                    assert_eq!((p.bump, p.live, p.retiring), (c.bump, c.live, c.retiring));
                    assert_eq!(p.free.bytes, c.free.bytes);
                    assert_eq!(p.free.spans, c.free.spans);
                }
            }
        }
        assert!(d[Field::Dominated as usize] > 0);
        assert!(d[Field::RunFit as usize] > 0);
        assert!(d[Field::RunMiss as usize] > 0);
    }
}
