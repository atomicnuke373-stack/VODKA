//! Skip boundaries that cannot close under the existing rules. The
//! submission lock, list order, queue limit and readback decision stay
//! in the parent. No resources are retained between planning calls.

use super::{
    CUT_READ_COPY, CUT_READ_FILL, CUT_READ_HOST, CUT_READ_REFRESH, CUT_READBACK, CUT_RUN, CUT_TITLE_WRITE,
    Cuts, K_FILL, K_HOST, K_REFRESH, MAX_TRIES, MISSED, Prefix, Summary, add, cut_bounds_with,
    meets_other, rest_reason,
};
use super::super::touches;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Skip,
    Guarded,
    Check,
    Linear,
    Regions,
    RegionsGuarded,
    RegionsCheck,
}

impl Mode {
    // Accelerate only the summary. Keep the selected boundary policy.
    fn boundaries(self) -> Self {
        match self {
            Self::Linear | Self::Regions => Self::Skip,
            Self::RegionsGuarded => Self::Guarded,
            Self::RegionsCheck => Self::Check,
            other => other,
        }
    }
}

fn select(raw: Option<&str>, diagnostics: bool, permitted: impl FnOnce() -> bool) -> Option<Mode> {
    let choice = match raw? {
        "skip" => Mode::Skip,
        "guarded" => Mode::Guarded,
        "check" if diagnostics => Mode::Check,
        "linear" => Mode::Linear,
        "regions" => Mode::Regions,
        "regions_guarded" => Mode::RegionsGuarded,
        "regions_check" if diagnostics => Mode::RegionsCheck,
        _ => return None,
    };
    permitted().then_some(choice)
}

pub(super) fn requested() -> Option<Mode> {
    static MODE: std::sync::OnceLock<Option<Mode>> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| select(
        crate::trial_env::var("LARP_SEND_AS_PREPARED_SEARCH").ok().as_deref(),
        cfg!(feature = "diagnostics"),
        || {
            cfg!(target_os = "windows")
                && !crate::vendor::runs_under_wine()
                && std::env::var("LARP_NO_MODS").as_deref() == Ok("1")
                && std::env::var("LARP_RT").as_deref() == Ok("hardware")
                && ["VODKA_TEST_JOINT", "VODKA_TEST_RT_DECODE_PACK", "VODKA_TEST_RT_DECODE_COUNTS"]
                    .iter().all(|key| std::env::var_os(key).is_none())
                && !crate::joint::active()
        },
    ))
}

// A conflict at offset i from the proposed cut remains in the suffix
// for i more boundaries. The prefix can only gain ranges. Ranges of
// different owners are never joined in by_copy. Thus no cut through
// that list can pass, even if the first reason for rejection changes.
fn conflict(prefix: &Prefix, rest: &[Summary]) -> Option<(usize, usize)> {
    if let Some(i) = rest.iter().position(|s| s.title_writes.iter().any(|&(a, b)| touches(&prefix.read, a, b))) {
        return Some((CUT_TITLE_WRITE, i));
    }
    if prefix.written.is_empty() {
        return None;
    }
    for (i, s) in rest.iter().enumerate() {
        for &(copy, a, b, kind) in &s.reads {
            let hit = if kind == K_REFRESH {
                meets_other(prefix, copy, a, b)
            } else {
                touches(&prefix.written, a, b)
            };
            if hit {
                let reason = match kind {
                    K_REFRESH => CUT_READ_REFRESH,
                    K_FILL => CUT_READ_FILL,
                    K_HOST => CUT_READ_HOST,
                    _ => CUT_READ_COPY,
                };
                return Some((reason, i));
            }
        }
    }
    None
}

#[derive(Default)]
struct Work {
    rejected: usize,
    bypassed: usize,
    // Only count rejections within the original four-position window.
    skipped: usize,
    fenced: bool,
    additional: usize,
    short_tail: bool,
    restricted: bool,
}

// The previous planner spends one attempt per rejected boundary.
// Charge the entire proven span in Skip. Guarded can use saved attempts
// only outside batches with pending close fills, readbacks or GPU writes.
// Every extra cut must pay for a complete independent dependency check.
fn search(
    sums: &[Summary], groups: usize, threshold: u64, total: u64, extend: bool, work: &mut Work,
    mut note: impl FnMut(usize, u64),
) -> Cuts {
    let n = sums.len();
    let mut remaining = groups - 1;
    let mut bounds = Vec::with_capacity(groups + 1);
    bounds.push(0);
    let mut prefix = Prefix::default();
    let mut covered = 0;
    let mut weight = 0;
    let mut next = 1;
    let mut previous = 0;
    let last_run = sums.iter().rposition(|s| s.run).unwrap_or(0);
    let last_write = sums.iter().rposition(|s| !s.title_writes.is_empty()).unwrap_or(0);
    work.restricted = extend && sums.iter().any(|s| s.restricted);
    let limit = total.div_ceil(8).max(threshold.div_ceil(4)).max(1);
    for j in 1..n {
        if remaining == 0 {
            break;
        }
        weight += sums[j - 1].weight;
        if j < next || weight < total >> remaining {
            continue;
        }
        let additional = work.rejected + work.bypassed >= MAX_TRIES;
        if additional && total - weight < limit {
            work.short_tail = true;
            break;
        }
        if additional && weight - previous < limit {
            continue;
        }
        let blocked = if j <= last_run {
            Some((CUT_RUN, last_run - j))
        } else {
            prefix.take(&sums[covered..j], j <= last_write);
            covered = j;
            conflict(&prefix, &sums[j..])
        };
        if let Some((why, distance)) = blocked {
            note(why, 1);
            next = j + distance + 1;
            let left = MAX_TRIES.saturating_sub(work.rejected + work.bypassed + 1);
            work.skipped += distance.min(left);
            work.rejected += 1;
            work.bypassed += distance;
            work.fenced = work.restricted && work.rejected < MAX_TRIES && next < n
                && work.rejected + work.bypassed >= MAX_TRIES;
            if work.rejected >= MAX_TRIES
                || ((!extend || work.restricted) && work.rejected + work.bypassed >= MAX_TRIES)
            {
                break;
            }
            continue;
        }
        if additional {
            let mut check = Prefix::default();
            check.take(&sums[..j], true);
            if let Some(reason) = rest_reason(&check, &sums[j..]) {
                note(reason, 1);
                break;
            }
            work.additional += 1;
        }
        bounds.push(j);
        previous = weight;
        while remaining > 0 && weight >= total >> remaining {
            remaining -= 1;
        }
    }
    note(MISSED, remaining as u64);
    if bounds.len() == 1 {
        return Cuts::Fallback;
    }
    bounds.push(n);
    Cuts::Split(bounds)
}

fn compatible(control: &Cuts, trial: &Cuts, sums: &[Summary], groups: usize) -> bool {
    match (control, trial) {
        (Cuts::Fallback, Cuts::Fallback) => true,
        (Cuts::Split(_) | Cuts::Fallback, Cuts::Split(edges)) => {
            if !(3..=groups + 1).contains(&edges.len()) || edges[0] != 0 || edges.last() != Some(&sums.len())
                || !edges.windows(2).all(|w| w[0] < w[1])
            {
                return false;
            }
            if let Cuts::Split(old) = control
                && !edges.starts_with(&old[..old.len() - 1])
            {
                return false;
            }
            edges[1..edges.len() - 1].iter().all(|&j| {
                let mut prefix = Prefix::default();
                prefix.take(&sums[..j], true);
                rest_reason(&prefix, &sums[j..]).is_none()
            })
        }
        _ => false,
    }
}

// Record only a transition between adjacent groups that both reached
// the queue in order. A planned group may have no host work or be vetoed.
#[cfg(any(test, feature = "diagnostics"))]
fn extra_send(
    groups: usize, additional: usize, previous: Option<(usize, u64)>, group: usize, fence: u64,
) -> Option<bool> {
    let (prior, value) = previous?;
    if group >= groups || additional >= groups || prior.checked_add(1) != Some(group) || fence <= value {
        return None;
    }
    Some(group >= groups - additional)
}

#[cfg(feature = "diagnostics")]
pub(super) fn sent(
    groups: usize, additional: usize, previous: Option<(usize, u64)>, group: usize, fence: u64,
) {
    use crate::trial_counts as c;
    match extra_send(groups, additional, previous, group, fence) {
        Some(true) => c::CUT_SENT_EXTRA.add(1),
        Some(false) => c::CUT_SENT_BASE.add(1),
        None => {}
    }
}

#[cfg(feature = "diagnostics")]
fn observed(mode: Mode, work: &Work) {
    use crate::trial_counts as c;
    if mode == Mode::Check {
        c::CUT_CHECK.add(1);
        return;
    }
    c::CUT_VISITED.add(1);
    c::CUT_SKIPPED.add(work.skipped as u64);
    c::CUT_REJECTED.add(work.rejected as u64);
    c::CUT_SELECTED.add(work.additional as u64);
    c::CUT_TAIL.add(u64::from(work.short_tail));
    c::CUT_RESTRICTED.add(u64::from(work.fenced));
}

#[cfg(test)]
fn plan(
    requested: Option<Mode>, sums: &[Summary], groups: usize, threshold: u64, will_copy: impl FnOnce() -> bool,
) -> Cuts {
    planned(requested, sums, groups, threshold, will_copy).0
}

pub(super) fn planned(
    requested: Option<Mode>, sums: &[Summary], groups: usize, threshold: u64, will_copy: impl FnOnce() -> bool,
) -> (Cuts, usize) {
    let Some(mode) = requested.map(Mode::boundaries) else {
        return (cut_bounds_with(sums, groups, threshold, will_copy), 0);
    };
    let total = sums.iter().map(|s| s.weight).sum();
    if total < threshold {
        add(super::SMALL, 1);
        return (Cuts::Fallback, 0);
    }
    let mut work = Work::default();
    let cuts = if mode == Mode::Check {
        // Use the original decision and count it once. A comparison
        // never consumes the readback or sends additional groups.
        let original = cut_bounds_with(sums, groups, threshold, || false);
        let skip = search(sums, groups, threshold, total, false, &mut Work::default(), |_, _| {});
        let guarded = search(sums, groups, threshold, total, true, &mut work, |_, _| {});
        if original != skip || !compatible(&original, &guarded, sums, groups) {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::CUT_MISMATCH.add(1);
            super::said("submission boundary mismatch", format_args!("using the original groups"));
        }
        original
    } else {
        search(sums, groups, threshold, total, mode == Mode::Guarded, &mut work, add)
    };
    #[cfg(feature = "diagnostics")]
    observed(mode, &work);
    if matches!(cuts, Cuts::Split(_)) && will_copy() {
        add(CUT_READBACK, 1);
        #[cfg(feature = "diagnostics")]
        if mode != Mode::Check {
            crate::trial_counts::CUT_VETO.add(1);
        }
        (Cuts::Whole, 0)
    } else {
        let extra = if mode == Mode::Guarded { work.additional } else { 0 };
        (cuts, extra)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::sendprep::K_COPY;

    #[test]
    fn adjacent_sends_must_advance_the_fence_and_cross_a_real_boundary() {
        let before = Some((0, 5));
        for (groups, extra, previous, current, fence) in [
            (2, 1, None, 0, 7), (2, 1, before, 1, 5), (2, 1, before, 0, 6),
            (3, 2, before, 2, 6), (1, 0, before, 1, 9), (3, 3, before, 1, 9),
            (3, 2, Some((usize::MAX, 5)), 0, 6),
        ] {
            assert_eq!(extra_send(groups, extra, previous, current, fence), None);
        }
        for groups in 2..=3 {
            for extra in 0..groups {
                let mut counted = 0;
                for g in 1..groups {
                    let added = extra_send(groups, extra, Some((g - 1, 2)), g, 5);
                    assert_eq!(added, Some(g >= groups - extra));
                    counted += usize::from(added.unwrap());
                }
                assert_eq!(counted, extra);
            }
        }
    }

    #[test]
    fn the_veto_and_check_never_publish_extra_groups() {
        let mut s = group(24);
        s[10].run = true;
        let (_, skip) = proposed(&s, 3, false);
        assert_eq!(skip.skipped, 3);
        for mode in [None, Some(Mode::Skip), Some(Mode::Check)] {
            assert_eq!(planned(mode, &s, 3, 256, || unreachable!()), (Cuts::Fallback, 0));
        }
        assert_eq!(planned(Some(Mode::Guarded), &s, 3, 256, || true), (Cuts::Whole, 0));
        assert_eq!(planned(Some(Mode::Guarded), &s, 3, 256, || false), (Cuts::Split(vec![0, 11, 14, 24]), 2));
        s[18].restricted = true;
        let (_, guarded) = proposed(&s, 3, true);
        assert!(guarded.fenced);
        assert_eq!(planned(Some(Mode::Guarded), &s, 3, 256, || unreachable!()), (Cuts::Fallback, 0));
    }

    fn group(n: usize) -> Vec<Summary> {
        (0..n).map(|_| Summary { weight: 64, ..Summary::default() }).collect()
    }

    fn proposed(s: &[Summary], parts: usize, extend: bool) -> (Cuts, Work) {
        let mut work = Work::default();
        let total = s.iter().map(|x| x.weight).sum();
        let result = search(s, parts, 256, total, extend, &mut work, |_, _| {});
        (result, work)
    }

    #[test]
    fn search_modes_need_eligible_builds_and_exact_values() {
        for raw in [None, Some(""), Some("0"), Some("yes"), Some("Skip"), Some("guarded "), Some("check")] {
            assert_eq!(select(raw, false, || unreachable!()), None);
        }
        for (raw, mode) in [("skip", Mode::Skip), ("guarded", Mode::Guarded), ("check", Mode::Check)] {
            assert_eq!(select(Some(raw), true, || true), Some(mode));
            assert_eq!(select(Some(raw), true, || false), None);
        }
    }

    #[test]
    fn summary_lookup_preserves_the_selected_boundary_policy() {
        let mut s = group(24);
        s[10].run = true;
        for (raw, mode, base) in [
            ("linear", Mode::Linear, Mode::Skip),
            ("regions", Mode::Regions, Mode::Skip),
            ("regions_guarded", Mode::RegionsGuarded, Mode::Guarded),
            ("regions_check", Mode::RegionsCheck, Mode::Check),
        ] {
            assert_eq!(select(Some(raw), true, || false), None);
            assert_eq!(select(Some(raw), true, || true), Some(mode));
            assert_eq!(select(Some(raw), false, || true), (base != Mode::Check).then_some(mode));
            assert_eq!(mode.boundaries(), base);
            for veto in [false, true] {
                assert_eq!(planned(Some(mode), &s, 3, 256, || veto), planned(Some(base), &s, 3, 256, || veto));
            }
        }
        for bad in ["Regions", "regions ", "region", "REGIONS_GUARDED", "regions_check"] {
            assert_eq!(select(Some(bad), false, || unreachable!()), None);
        }
    }

    #[test]
    fn distant_sync_spends_one_search_and_preserves_the_four_boundary_limit() {
        let mut s = group(24);
        s[10].run = true;
        let (original, skip) = proposed(&s, 3, false);
        assert_eq!(original, Cuts::Fallback);
        assert_eq!((skip.rejected, skip.bypassed), (1, 4));
        let (guarded, work) = proposed(&s, 3, true);
        assert_eq!(guarded, Cuts::Split(vec![0, 11, 14, 24]));
        assert_eq!((work.rejected, work.additional), (1, 2));
        assert!(compatible(&original, &guarded, &s, 3));
        s[10].run = false;
        s[8].run = true;
        let (cuts, skip) = proposed(&s, 3, false);
        assert_eq!(cuts, Cuts::Split(vec![0, 9, 12, 24]));
        assert_eq!((skip.rejected, skip.bypassed), (1, 2));
    }

    #[test]
    fn a_new_write_inside_the_skipped_span_blocks_the_next_cut() {
        let mut s = group(24);
        s[0].writes.push((1, 5, 9));
        s[10].reads.push((0, 8, 10, K_FILL));
        s[7].writes.push((2, 16, 21));
        s[13].reads.push((1, 19, 27, K_REFRESH));
        s[12].reads.push((0, 45, 75, K_COPY));
        s[18].title_writes.push((74, 89));
        let (cuts, work) = proposed(&s, 3, true);
        assert_eq!(work.rejected, 3);
        assert_eq!(cuts, Cuts::Split(vec![0, 19, 24]));
        assert!(!compatible(&Cuts::Fallback, &Cuts::Split(vec![0, 14, 24]), &s, 3));
        s[19].writes.push((0, 129, 151));
        s[19].reads.push((0, 128, 180, K_HOST));
        s[19].title_writes.push((70, 90));
        // Do not spend a fifth try if a fourth dependency intervenes.
        assert_eq!(proposed(&s, 3, true).0, Cuts::Fallback);
    }

    #[test]
    fn refresh_excludes_only_its_own_copy_and_observes_half_open_intervals() {
        let mut s = group(24);
        s[0].writes.extend([(73, 10, 15), (73, 15, 33), (9, 33, 36)]);
        s[10].reads.push((73, 10, 33, K_REFRESH));
        assert_eq!(proposed(&s, 3, false).0, Cuts::Split(vec![0, 6, 12, 24]));
        s[0].writes.push((0, 32, 34));
        assert_eq!(proposed(&s, 3, false).0, Cuts::Fallback);
        s[0].writes.pop();
        s[10].reads.push((0, 32, 34, K_HOST));
        assert_eq!(proposed(&s, 3, false).0, Cuts::Fallback);
    }

    #[test]
    fn short_tails_and_untracked_sources_keep_the_original_boundary_set() {
        for j in [0, 6, 15, 23] {
            let mut s = group(24);
            s[14].run = true;
            s[j].restricted = true;
            let (decision, work) = proposed(&s, 3, true);
            assert!(work.restricted);
            assert_eq!(decision, Cuts::Fallback);
        }
        let mut s = group(24);
        s[21].run = true;
        let (decision, work) = proposed(&s, 3, true);
        assert!(work.short_tail);
        assert_eq!(decision, Cuts::Fallback);
        s[21].run = false;
        s[20].run = true;
        assert_eq!(proposed(&s, 3, true).0, Cuts::Split(vec![0, 21, 24]));
    }

    #[test]
    fn readback_is_queried_once_after_the_selected_plan_and_can_veto_every_split() {
        let mut s = group(24);
        for mode in [None, Some(Mode::Skip), Some(Mode::Guarded), Some(Mode::Check)] {
            let mut calls = 0;
            assert_eq!(plan(mode, &s, 3, 256, || { calls += 1; true }), Cuts::Whole);
            assert_eq!(calls, 1);
            assert_eq!(plan(mode, &s, 3, 2000, || unreachable!()), Cuts::Fallback);
        }
        s[14].run = true;
        for mode in [None, Some(Mode::Skip), Some(Mode::Check)] {
            assert_eq!(plan(mode, &s, 3, 256, || unreachable!()), Cuts::Fallback);
        }
        assert_eq!(plan(Some(Mode::Guarded), &s, 3, 256, || true), Cuts::Whole);
    }

    #[test]
    fn mixed_dependencies_keep_the_control_and_every_added_boundary_is_closed() {
        let mut seed = 0x5070_0016u32;
        let mut next = |limit: u32| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as usize % limit as usize
        };
        let mut added = 0;
        let mut saved = 0;
        for _ in 0..2500 {
            let mut lists = group(next(29) + 4);
            for list in &mut lists {
                list.weight += next(120) as u64;
                list.run = next(23) == 0;
                list.restricted = next(64) == 0;
                let at = next(100);
                let to = at + next(14);
                let owner = next(4);
                match next(9) {
                    0 => list.writes.push((owner, at, to)),
                    1 => list.title_writes.push((at, to)),
                    2 => list.reads.push((owner + 1, at, to, K_REFRESH)),
                    3 => list.reads.push((0, at, to, K_FILL)),
                    4 => list.reads.push((0, at, to, K_HOST)),
                    5 => list.reads.push((0, at, to, K_COPY)),
                    _ => {}
                }
            }
            for parts in [2, 3] {
                let control = cut_bounds_with(&lists, parts, 256, || false);
                let (skip, work) = proposed(&lists, parts, false);
                assert_eq!(skip, control);
                saved += work.bypassed;
                let (trial, work) = proposed(&lists, parts, true);
                assert!(compatible(&control, &trial, &lists, parts));
                assert!(work.rejected <= MAX_TRIES);
                if work.restricted {
                    assert_eq!(trial, control);
                }
                added += work.additional;
            }
        }
        assert!(added > 0 && saved > 0);
    }
}
