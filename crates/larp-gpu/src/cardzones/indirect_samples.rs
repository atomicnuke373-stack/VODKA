//! Indirect dispatch dimensions are only available after the GPU has finished.
//! Keep every physical part, including empty trailing dispatches. Equal totals
//! can hide different grid shapes or a different number of split commands.
use super::{HostList, Sum};
use crate::dispatch_witness::Shape;
use crate::pipeline::host::variant_replay::{issued, selection::parse_arm};
use std::collections::BTreeMap;

pub(super) fn indirect_label(label: &str) -> bool {
    parse_arm(label)
        .and_then(|(id, _)| u64::from_str_radix(id, 16).ok())
        .is_some_and(issued::witnessed)
}

// One read-back slot corresponds to one recorded command, not one list
// execution. Invalidate before the first landing of a replayed list.
pub(crate) fn invalidate_trial_list(list: &HostList) {
    if let Some(records) = list.zones.marks().draws.as_ref() {
        // Any repeated list writes over the same timestamp slots, even
        // for direct dispatches or ordinary mesh and pixel observations.
        super::miss_draws(replayed_commands(records), "trial list reused timestamp slots");
        for event in &records.entries {
            if let Some(ticket) = &event.witness {
                ticket.invalidate();
            }
        }
    }
}

fn replayed_commands(records: &super::DrawRecords) -> u64 {
    records.entries.len() as u64
}

pub(super) fn direct(grid: [u32;3], groups: u32) -> Option<[u16;3]> {
    let [x,y,z] = grid;
    if groups == 0 || x.checked_mul(y)?.checked_mul(z)? != groups {
        return None;
    }
    Some([x.try_into().ok()?, y.try_into().ok()?, z.try_into().ok()?])
}

pub(super) fn direct_recordable(name: &str, grid: [u32; 3], groups: u32) -> bool {
    direct(grid, groups).is_some()
        || issued::direct_parts::recorded(name, grid, groups).is_some()
}

#[derive(Default)]
pub(super) struct Shapes(BTreeMap<(&'static str, Shape), Sum>);

impl Shapes {
    pub(super) fn add_recorded(&mut self, name: &'static str, grid: [u32; 3], groups: u32, ticks: u64) -> bool {
        if let Some(single) = direct(grid, groups) {
            self.add_direct(name, single, groups, ticks);
        } else if let Some(parts) = issued::direct_parts::recorded(name, grid, groups) {
            self.add(name, parts, ticks);
        } else {
            return false;
        }
        true
    }
    pub(super) fn add(&mut self, name: &'static str, shape: Shape, ticks: u64) {
        let s = self.0.entry((name, shape)).or_default();
        s.stretches += 1;
        s.ticks += ticks;
        s.longest = s.longest.max(ticks);
    }
    pub(super) fn add_direct(&mut self, name: &'static str, grid: [u16;3], groups: u32, ticks: u64) {
        let mut shape: Shape = (groups,Default::default(),1);
        shape.1[0] = grid.map(u32::from);
        self.add(name,shape,ticks);
    }
    pub(super) fn report(&self, queue: usize, hz: u64, frames: f64, direct: bool) {
        let route = if direct {"direct"} else {"dispatch"};
        use std::fmt::Write;
        for (&(name, (groups, parts, count)), sum) in &self.0 {
            let mut dims = String::new();
            for &[x, y, z] in &parts[..count] {
                let _ = write!(&mut dims, " {x},{y},{z}");
            }
            let (ticks, calls, peak) = (sum.ticks, sum.stretches, sum.longest);
            tracing::info!(
                target: "larp_gpu::cardzones",
                "{route} dimensions v1 queue {queue} hz {hz} frames {frames:.0} {name} work {groups} cost {ticks}:{calls}:{peak} parts{dims}"
            );
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    const A: &str = "compute 2dc364df5d3278b8 trial 0";
    #[test]
    fn trial_replay_includes_non_indirect_commands() {
        let mut records = super::super::DrawRecords::default();
        assert_eq!(replayed_commands(&records),0);
        for name in ["compute b04d100000000000 trial 2", "draws: mesh 2dc364df5d3278b8 trial 1"] {
            records.entries.push(super::super::RecordedDraw {
                name, at: 1, groups: 256, witness: None, padding: None, grid: None,
            });
        }
        assert_eq!(replayed_commands(&records),2);
    }
    #[test]
    fn direct_dispatches_preserve_axes_and_refuse_overflow() {
        let mut shapes=Shapes::default();
        for (grid,ticks) in [([32,8,1],24),([256,1,1],16)] {
            shapes.add_direct(A,direct(grid,256).unwrap(),256,ticks);
        }
        assert_eq!(shapes.0.len(),2);
        for (grid,n) in [([0,1,1],0),([5,5,1],20),([65536,1,1],65536),([65535,65535,65535],3)] {
            assert_eq!(direct(grid,n),None);
        }
        assert_eq!(direct([65535,65535,1],65535*65535),Some([65535,65535,1]));
    }
    #[test]
    fn equal_totals_do_not_merge_distinct_work_or_empty_parts() {
        let mut window = Shapes::default();
        let mut shape: Shape = (12, [[0; 3]; 6], 1);
        shape.1[0] = [3, 4, 1];
        window.add(A, shape, 19);
        window.add(A, shape, 5);
        let a = window.0[&(A, shape)];
        assert_eq!((a.stretches, a.ticks, a.longest), (2, 24, 19));
        shape.1[0] = [12, 1, 1];
        window.add(A, shape, 17);
        shape.2 = 2;
        shape.1[1] = [0, 1, 1];
        window.add(A, shape, 14);
        window.add(A, (0, [[0; 3]; 6], 1), 6);
        assert_eq!(window.0.len(), 4);
    }
    #[test]
    fn only_authorized_compute_labels_accept_pending_indirect_counts() {
        assert!(indirect_label(A));
        for invalid in [
            "compute 2dc364df5d3278b8",
            "compute 2dc364df5d3278b8 trial 7",
            "compute 0123456789abcdef trial 0",
            "draws: mesh 2dc364df5d3278b8 trial 1",
        ] {
            assert!(!indirect_label(invalid));
        }
    }
}
