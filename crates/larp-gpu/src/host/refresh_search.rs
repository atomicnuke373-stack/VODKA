//! Retain the first foreign range found for a refresh. Once the
//! existing owner prefix is live, a single overlapping owner permits
//! an exact search in the original rows. Do not reorder any writes.

use super::CopyOwners;
use std::sync::OnceLock;

type Row = (usize, usize, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Resume,
    Owner,
    Check,
}

fn choose(raw: Option<&str>, diagnostics: bool, allowed: impl FnOnce() -> bool) -> Option<Mode> {
    let mode = match raw? {
        "resume" => Mode::Resume,
        "owner" => Mode::Owner,
        "check" if diagnostics => Mode::Check,
        _ => return None,
    };
    allowed().then_some(mode)
}

fn selected() -> Option<Mode> {
    static MODE: OnceLock<Option<Mode>> = OnceLock::new();
    *MODE.get_or_init(|| choose(
        crate::trial_env::var("LARP_CARD_REFRESH_SEARCH").ok().as_deref(),
        cfg!(feature = "diagnostics"),
        || {
            cfg!(target_os = "windows") && !crate::vendor::runs_under_wine()
                && std::env::var("LARP_RT").as_deref() == Ok("hardware")
                && std::env::var("LARP_NO_MODS").as_deref() == Ok("1")
                && ["VODKA_TEST_JOINT", "VODKA_TEST_RT_DECODE_PACK", "VODKA_TEST_RT_DECODE_COUNTS"]
                    .iter().all(|k| std::env::var_os(k).is_none())
                && !crate::joint::active()
        },
    ))
}

// join_copy_ranges groups owners in ascending order and joins
// touching ranges. Validate before relying on either ordering.
fn ordered(rows: &[Row]) -> bool {
    let mut previous = None;
    for &(owner, start, end) in rows {
        if start >= end || previous.is_some_and(|(o, b)| o > owner || (o == owner && b >= start)) {
            return false;
        }
        previous = Some((owner, end));
    }
    true
}

// The prefix supplies an owner, not a unique row. A query can cover
// several disjoint writes by that owner. Keep the entire matching run.
fn window(rows: &[Row], owner: usize, from: usize, to: usize) -> Option<&[Row]> {
    let at = rows.partition_point(|&(o, _, b)| o < owner || (o == owner && b <= from));
    let rest = &rows[at..];
    let hit = |&(o, a, _): &Row| o == owner && a < to;
    if !rest.first().is_some_and(hit) {
        return None;
    }
    if !rest.get(1).is_some_and(hit) {
        return Some(&rest[..1]);
    }
    let n = rest[2..].partition_point(hit);
    Some(&rest[..2 + n])
}

pub(super) struct Plan<'a> {
    origins: CopyOwners<'a>,
    mode: Option<Mode>,
    ordered: Option<bool>,
    #[cfg(feature = "diagnostics")]
    stats: Stats,
}

impl<'a> Plan<'a> {
    pub(super) fn new(rows: &'a [Row], steps: usize) -> Self {
        Self::with_mode(rows, steps, selected())
    }

    fn with_mode(rows: &'a [Row], steps: usize, mode: Option<Mode>) -> Self {
        Self {
            origins: CopyOwners::new(rows, steps),
            mode,
            ordered: None,
            #[cfg(feature = "diagnostics")]
            stats: Stats::default(),
        }
    }

    #[inline]
    pub(super) fn one(&mut self, from: usize, to: usize) -> Option<usize> {
        self.origins.one(from, to)
    }

    #[inline]
    pub(super) fn other(&mut self, copy: usize, from: usize, to: usize) -> bool {
        self.origins.other(copy, from, to)
    }

    // Return a slice from the snapshot, never a borrow of the prefix.
    // Callers can keep asking about each piece, including after refusal.
    pub(super) fn refresh_rows(&mut self, mine: usize, from: usize, to: usize) -> Option<&'a [Row]> {
        let rows = self.origins.ranges;
        let Some(mode) = self.mode else {
            return self.other(mine, from, to).then_some(rows);
        };
        let flat = self.origins.left != 0;
        let checking = mode == Mode::Check;
        // Compare mode consumes exactly one normal lookup. Its result
        // always goes to the planner, even if the proposal disagrees.
        let original = checking.then(|| self.other(mine, from, to).then_some(rows));
        let proposed = if flat {
            if !checking {
                self.origins.left -= 1;
            }
            let first = rows.iter().position(|&(o, a, b)| o != mine && a < to && from < b);
            #[cfg(feature = "diagnostics")]
            if let Some(i) = first {
                self.stats.resumed += 1;
                self.stats.avoided += i as u64;
            }
            first.map(|i| &rows[i..])
        } else if mode == Mode::Resume {
            self.other(mine, from, to).then_some(rows)
        } else {
            self.indexed(mine, from, to)
        };
        if let Some(control) = original {
            #[cfg(feature = "diagnostics")]
            {
                self.stats.checked += 1;
                if !same(control, proposed, mine, from, to) {
                    self.stats.mismatch += 1;
                }
            }
            return control;
        }
        proposed
    }

    fn indexed(&mut self, mine: usize, from: usize, to: usize) -> Option<&'a [Row]> {
        let p = self.origins.before(to)?;
        if p.end <= from || (p.owner == mine && p.second <= from) {
            return None;
        }
        let rows = self.origins.ranges;
        // Several owners can supply different pieces. Readbacks (owner
        // zero) reject early in the caller. Neither needs new searches.
        if p.owner == 0 || p.second > from || from >= to
            || !*self.ordered.get_or_insert_with(|| ordered(rows))
        {
            return Some(rows);
        }
        let Some(slice) = window(rows, p.owner, from, to) else {
            return Some(rows);
        };
        #[cfg(feature = "diagnostics")]
        {
            self.stats.narrowed += 1;
            self.stats.selected += slice.len() as u64;
        }
        Some(slice)
    }

    #[cfg(feature = "diagnostics")]
    pub(super) fn finish(&self) {
        use crate::trial_counts as c;
        if self.mode.is_none() {
            return;
        }
        let s = &self.stats;
        if self.mode == Some(Mode::Check) {
            c::REFRESH_CHECK.add(s.checked);
            c::REFRESH_MISMATCH.add(s.mismatch);
            c::REFRESH_TRY_RESUME.add(s.resumed);
            c::REFRESH_TRY_NARROW.add(s.narrowed);
            c::REFRESH_TRY_AVOID.add(s.avoided);
            c::REFRESH_TRY_ROWS.add(s.selected);
        } else {
            c::REFRESH_RESUMED.add(s.resumed);
            c::REFRESH_NARROWED.add(s.narrowed);
            c::REFRESH_AVOIDED.add(s.avoided);
            c::REFRESH_ROWS.add(s.selected);
        }
        if s.mismatch != 0 {
            tracing::error!(mismatch = s.mismatch, "card refresh search mismatch");
        }
        for (counter, value) in TOTAL.iter().zip([
            s.checked, s.mismatch, s.resumed, s.avoided, s.narrowed, s.selected,
        ]) {
            if value != 0 {
                counter.fetch_add(value, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
}

#[cfg(any(test, feature = "diagnostics"))]
fn same(a: Option<&[Row]>, b: Option<&[Row]>, mine: usize, from: usize, to: usize) -> bool {
    let hit = |&&(o, start, end): &&Row| o != mine && start < to && from < end;
    a.is_some() == b.is_some() &&
        a.unwrap_or_default().iter().filter(hit).eq(b.unwrap_or_default().iter().filter(hit))
}

#[cfg(feature = "diagnostics")]
#[derive(Default)]
struct Stats {
    checked: u64,
    mismatch: u64,
    resumed: u64,
    avoided: u64,
    narrowed: u64,
    selected: u64,
}

#[cfg(feature = "diagnostics")]
static TOTAL: [std::sync::atomic::AtomicU64; 6] = [const { std::sync::atomic::AtomicU64::new(0) }; 6];

#[cfg(feature = "diagnostics")]
pub(super) fn report() {
    let [checked, mismatch, resumed, avoided, narrowed, selected_rows] =
        TOTAL.each_ref().map(|v| v.load(std::sync::atomic::Ordering::Relaxed));
    if checked != 0 || resumed != 0 || narrowed != 0 {
        tracing::info!(checked, mismatch, resumed, avoided, narrowed, selected_rows, "card refresh searches since startup");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_search_requires_an_independent_trial_and_checks_require_diagnostics() {
        for raw in [None, Some(""), Some("1"), Some("Owner"), Some("resume ")] {
            assert_eq!(choose(raw, true, || panic!("control")), None);
        }
        assert_eq!(choose(Some("check"), false, || panic!("unsupported")), None);
        for (raw, mode) in [("resume", Mode::Resume), ("owner", Mode::Owner), ("check", Mode::Check)] {
            assert_eq!(choose(Some(raw), true, || false), None);
            assert_eq!(choose(Some(raw), true, || true), Some(mode));
        }
    }

    #[test]
    fn cold_query_resumes_at_the_first_foreign_row_and_charges_one_lookup() {
        let rows = [(0, 91, 93), (3, 0, 12), (5, 7, 12), (6, 9, 16)];
        for mode in [None, Some(Mode::Resume), Some(Mode::Owner), Some(Mode::Check)] {
            let mut plan = Plan::with_mode(&rows, 256, mode);
            let suffix = plan.refresh_rows(3, 8, 10);
            let first = if matches!(mode, Some(Mode::Resume | Mode::Owner)) { 2 } else { 0 };
            assert_eq!(suffix, Some(&rows[first..]));
            assert_eq!(plan.origins.left, usize::MAX - 1);
            assert!(plan.refresh_rows(3, 0, 7).is_none());
            assert_eq!(plan.origins.left, usize::MAX - 2);
            assert_eq!(plan.one(91, 92), Some(0));
            assert!(plan.other(6, 7, 10));
            assert!(plan.origins.prefix.is_empty());
        }
    }

    #[test]
    fn partition_keeps_disjoint_pieces_excludes_touching_edges_and_preserves_high_bits() {
        let max = usize::MAX;
        let rows = [(1, 2, 9), (5, 2, 5), (5, 8, 10), (5, 14, 18), (5, 21, 25),
            (7, 0, 3), (7, max - 7, max), (max, max - 1, max)];
        assert!(ordered(&rows));
        assert_eq!(window(&rows, 5, 5, 21), Some(&rows[2..4]));
        assert_eq!(window(&rows, 5, 4, 22), Some(&rows[1..5]));
        assert_eq!(window(&rows, 7, max - 4, max), Some(&rows[6..7]));
        assert_eq!(window(&rows, max, max - 1, max), Some(&rows[7..]));
        assert_eq!(window(&rows, 5, 10, 14), None);
        assert_eq!(window(&rows, 5, 25, max), None);
        assert_eq!(window(&rows, 6, 1, 3), None);
    }

    fn indexed<'a>(rows: &'a [Row], mode: Mode) -> Plan<'a> {
        let mut plan = Plan::with_mode(rows, 512, Some(mode));
        for _ in 0..32 {
            assert!(!plan.other(1, 0, 1));
        }
        assert_eq!(plan.origins.left, 0);
        plan
    }

    #[test]
    fn only_a_single_nonzero_owner_can_narrow_the_snapshot() {
        let mut rows = vec![(0, 20, 30), (3, 100, 200), (4, 120, 140), (4, 210, 220)];
        rows.extend((1..=200).map(|j| (9, 1000 + 20 * j, 1007 + 20 * j)));
        let mut plan = indexed(&rows, Mode::Owner);
        assert_eq!(plan.refresh_rows(9, 21, 30), Some(rows.as_slice()));
        assert_eq!(plan.refresh_rows(3, 119, 145), Some(rows.as_slice()));
        assert!(plan.ordered.is_none());
        assert_eq!(plan.refresh_rows(3, 140, 200), None);
        assert_eq!(plan.refresh_rows(3, 200, 212), Some(&rows[3..4]));
        assert_eq!(plan.ordered, Some(true));
        let hits = plan.refresh_rows(4, 1027, 1101).unwrap();
        assert_eq!(hits, &rows[5..9]);
        assert!(plan.other(4, 1027, 1101));
        assert!(!plan.other(9, 1027, 1101));
        assert_eq!(hits, &rows[5..9]);
        for mode in [Mode::Resume, Mode::Check] {
            assert_eq!(indexed(&rows, mode).refresh_rows(3, 200, 212), Some(rows.as_slice()));
        }
    }

    #[test]
    fn noncanonical_input_and_a_new_snapshot_cannot_reuse_a_partition() {
        for rows in [
            [(1, 0, 7), (1, 7, 9)], [(1, 0, 7), (1, 1, 4)],
            [(1, 0, 7), (1, 9, 9)], [(4, 4, 5), (3, 3, 5)],
        ] {
            assert!(!ordered(&rows));
        }
        let mut rows: Vec<_> = (0..256).map(|i| (5, i * 10 + 2, i * 10 + 7)).collect();
        assert_eq!(indexed(&rows, Mode::Owner).refresh_rows(4, 26, 27), Some(&rows[2..3]));
        rows.swap(0, 1);
        let mut bad = indexed(&rows, Mode::Owner);
        assert_eq!(bad.refresh_rows(4, 26, 27), Some(rows.as_slice()));
        assert_eq!(bad.ordered, Some(false));
        rows.swap(0, 1);
        rows.swap(2, 120);
        let mut displaced = indexed(&rows, Mode::Owner);
        let selected = displaced.refresh_rows(4, 2, 70).unwrap();
        assert_eq!(selected, rows.as_slice());
        assert_eq!(selected.iter().filter(|&&(_, a, b)| a < 70 && 2 < b).count(), 7);
    }

    #[test]
    fn comparison_requires_the_same_membership_order_and_presence() {
        let rows = [(2, 6, 12), (4, 4, 8), (3, 2, 6)];
        let reversed = [rows[1], rows[0]];
        let a = Some(rows.as_slice());
        assert!(same(a, Some(&rows[..2]), 7, 6, 8));
        assert!(!same(a, Some(&rows[..1]), 7, 6, 8));
        assert!(!same(a, Some(&reversed), 7, 6, 8));
        assert!(!same(Some(&[]), None, 7, 6, 8));
        assert!(same(Some(&rows[1..]), a, 2, 6, 8));
    }

    #[test]
    fn mixed_planning_matches_pieces_and_first_failure_through_prefix_activation() {
        let mut seed = 0xb7c3_8d0d_57adu64;
        let mut rand = |limit: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 32) as usize % limit
        };
        for n in [0, 1, 63, 128, 257, 1024] {
            let mut rows = Vec::new();
            super::super::join_copy_ranges(&mut rows, (0..n).map(|_| {
                let a = rand(16000);
                (rand(36), a, a + 1 + rand(24))
            }));
            let mut reference = CopyOwners::new(&rows, 512);
            let mut a = Plan::with_mode(&rows, 512, Some(Mode::Owner));
            let mut b = Plan::with_mode(&rows, 512, Some(Mode::Check));
            for _ in 0..1024 {
                let mine = 1 + rand(36);
                let from = rand(17000);
                let to = from + rand(80);
                let expected = reference.other(mine, from, to).then_some(rows.as_slice());
                let proposed = a.refresh_rows(mine, from, to);
                assert!(same(expected, proposed, mine, from, to));
                assert_eq!(b.refresh_rows(mine, from, to), expected);
                for &(o, start, end) in proposed.unwrap_or_default() {
                    if o == mine || start >= to || end <= from {
                        continue;
                    }
                    if o == 0 {
                        break;
                    }
                    let (lo, hi) = (start.max(from), end.min(to));
                    let conflict = reference.other(o, lo, hi);
                    assert_eq!(a.other(o, lo, hi), conflict);
                    assert_eq!(b.other(o, lo, hi), conflict);
                    if conflict {
                        break;
                    }
                }
                assert_eq!(reference.left, a.origins.left);
                assert_eq!(reference.left, b.origins.left);
                assert_eq!(reference.prefix.len(), a.origins.prefix.len());
                assert_eq!(reference.prefix.len(), b.origins.prefix.len());
            }
            #[cfg(feature = "diagnostics")]
            {
                assert_eq!(b.stats.checked, 1024);
                assert_eq!(b.stats.mismatch, 0);
            }
        }
    }
}
