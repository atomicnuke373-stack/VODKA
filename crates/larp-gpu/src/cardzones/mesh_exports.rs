//! Independent per-workload check for the one approved mesh triple.
//! Assemble while the same queue lock covers the normal draw report.
use super::{Mark, QueueWindow, RecordedDraw, Sum, miss_draws};
use std::collections::BTreeMap;

const LIMIT: usize = 4096;
const CHUNK: usize = 16;

#[derive(Default)]
pub(super) struct Window(BTreeMap<(usize, u64), Sum>);

impl Window {
    fn add(&mut self, arm: usize, x: u16, ticks: u64) -> bool {
        x != 0 && self.insert(arm, u64::from(x), ticks)
    }

    // Store all axes including empty commands. A product or the maximum
    // command count alone cannot prove that the two arms did equal work.
    fn add_grid(&mut self, arm: usize, shape: crate::dispatch_witness::Shape, ticks: u64) -> bool {
        let (groups, grid, count) = shape;
        let [x, y, z] = grid[0];
        if count != 1 || [x, y, z].iter().any(|&v| v > u32::from(u16::MAX))
            || x.checked_mul(y).and_then(|n| n.checked_mul(z)) != Some(groups)
        {
            return false;
        }
        let key = u64::from(x) | u64::from(y) << 16 | u64::from(z) << 32;
        self.insert(arm, key, ticks)
    }

    fn insert(&mut self, arm: usize, x: u64, ticks: u64) -> bool {
        if arm >= 7 || ticks == 0
            || self.0.len() == LIMIT && !self.0.contains_key(&(arm, x))
        {
            return false;
        }
        let s = self.0.entry((arm, x)).or_default();
        let (Some(next), Some(n)) = (s.ticks.checked_add(ticks), s.stretches.checked_add(1)) else {
            return false;
        };
        s.ticks = next;
        s.stretches = n;
        s.longest = s.longest.max(ticks);
        true
    }

    pub(super) fn report(&self, queue: usize, hz: u64, frames: u64, indirect: bool) {
        use std::fmt::Write;
        if queue != 0 || hz == 0 || frames == 0 || self.0.is_empty() {
            miss_draws(1, "mesh exports invalid queue, clock or frames");
            return;
        }
        let field = if indirect { "indirect-grid" } else { "groups" };
        let count = self.0.len().div_ceil(CHUNK);
        let mut entries = self.0.iter();
        let mut row = String::new();
        for part in 1..=count {
            row.clear();
            for (&(arm, x), sum) in entries.by_ref().take(CHUNK) {
                let _ = write!(row, " {arm}:{x}:{}:{}:{}", sum.ticks, sum.stretches, sum.longest);
            }
            tracing::info!(
                target: "larp_gpu::cardzones",
                "mesh-exports-v1 {field} queue {queue} hz {hz} frames {frames} part {part}/{count}{row}"
            );
        }
    }
}

pub(super) fn land(
    window: &mut QueueWindow, marks: &[Mark], records: &[RecordedDraw], t: &[u64],
    arm: impl Fn(&str) -> Option<(usize, bool)>,
) -> bool {
    let mut events = records.iter().filter(|r| arm(r.name).is_some());
    for (i, mark) in marks.iter().enumerate() {
        let Some((index, indirect)) = arm(mark.name.as_ref()) else { continue };
        let Some(r) = events.next() else { return false };
        if r.at != i || r.grid.is_some() || r.witness.is_some() != indirect || r.padding.is_some()
            || !r.valid(marks, t) || t[i] == 0 || t[i + 1] == t[i]
        {
            return false;
        }
        let ticks = t[i + 1] - t[i];
        let rows = window.draws.get_or_insert_with(Default::default);
        if let Some(ticket) = &r.witness {
            if r.groups != 0 { return false; }
            // SAFETY: sum receives a retained recording after this list's
            // successful fence. Replay invalidates the lease before landing.
            let Some(shape) = (unsafe { ticket.groups() }) else { return false };
            if !rows.indirect_exports.get_or_insert_with(Default::default).add_grid(index, shape, ticks) {
                return false;
            }
            let item = rows.by_name.entry(r.name).or_default();
            item.0 += 1;
            item.1 += u64::from(shape.0);
        } else {
            let Ok(groups) = u16::try_from(r.groups) else { return false };
            if !rows.exports.get_or_insert_with(Default::default).add(index, groups, ticks) {
                return false;
            }
        }
    }
    events.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;

    #[test]
    fn mesh_exports_matches_each_exact_index_and_preserves_other_draw_records() {
        let mark = |name| Mark { scope: None, name: Cow::Borrowed(name) };
        let marks = [mark("stock"), mark("x"), mark("stock"), mark("pixel"),
                     mark("stock"), mark("x"), mark("stock")];
        let ticks = [10, 100, 112, 115, 125, 200, 220, 230];
        let cmd = |at, name, groups| RecordedDraw {
            at, name, groups, grid: None, witness: None, padding: None,
        };
        let run = |r: &[RecordedDraw], t: &[u64]| {
            let mut w = QueueWindow::default();
            let ok = land(&mut w, &marks, r, t, |s| (s == "x").then_some((2, false)));
            (ok, w)
        };
        let records = [cmd(1, "x", 3), cmd(3, "pixel", 2), cmd(5, "x", 65535)];
        let mut wrong = QueueWindow::default();
        assert!(!land(&mut wrong, &marks, &records, &ticks, |s| (s == "x").then_some((2, true))));
        let (ok, window) = run(&records, &ticks);
        assert!(ok);
        let h = window.draws.unwrap().exports.unwrap();
        assert_eq!(h.0.len(), 2);
        assert_eq!(h.0[&(2,3)].ticks, 12);
        assert_eq!(h.0[&(2,65535)].ticks, 20);
        for bad in [
            [cmd(1,"x",3),cmd(1,"x",3)],
            [cmd(5,"x",3),cmd(1,"x",3)],
            [cmd(1,"x",0),cmd(5,"x",1)],
            [cmd(1,"x",65536),cmd(5,"x",3)],
            [cmd(1,"x",3),cmd(5,"pixel",1)],
        ] {
            assert!(!run(&bad, &ticks).0);
        }
        assert!(!run(&records, &ticks[..6]).0);
        for bad_tick in [0, 99, 100] {
            let mut invalid = ticks;
            invalid[2] = bad_tick;
            assert!(!run(&records, &invalid).0);
        }
        let mut wrong = records;
        wrong[0].grid = Some([3, 1, 1]);
        assert!(!run(&wrong, &ticks).0);
    }

    #[test]
    fn mesh_exports_preserves_indirect_axes_empty_records_and_one_record_limit() {
        let mut w = Window::default();
        let mut grid = [[0; 3]; crate::indirect::SPLIT as usize];
        assert!(w.add_grid(0, (0, grid, 1), 1));
        for xyz in [[2, 4, 1], [8, 1, 1], [4, 1, 2]] {
            grid[0] = xyz;
            assert!(w.add_grid(0, (8, grid, 1), 10));
        }
        assert_eq!(w.0.len(), 4);
        assert!(!w.add_grid(0, (8, grid, 2), 10));
        assert!(!w.add_grid(0, (7, grid, 1), 10));
        assert!(!w.add_grid(0, (8, grid, 0), 10));
        grid[0] = [0, 65_536, 1];
        assert!(!w.add_grid(0, (0, grid, 1), 10));
        grid[0] = [65_535; 3];
        assert!(!w.add_grid(0, (2, grid, 1), 10));
    }

    #[test]
    fn mesh_exports_does_not_merge_equal_total_work_or_discard_shape_overflow() {
        let mut w = Window::default();
        assert!(w.add(0, 2, 10));
        assert!(w.add(0, 4, 11));
        assert!(w.add(1, 3, 6));
        assert!(w.add(1, 3, 7));
        assert_eq!(w.0.len(), 3);
        assert_eq!(w.0[&(1,3)].longest, 7);
        assert_eq!(w.0[&(1,3)].stretches, 2);
        assert!(!w.add(7, 4, 1));
        assert!(!w.add(1, 4, 0));
        for x in 1..=(LIMIT-3) {
            assert!(w.add(2, x as u16, 1));
        }
        assert!(w.add(2, 1, 1));
        assert!(!w.add(2, u16::MAX, 1));
    }
}
