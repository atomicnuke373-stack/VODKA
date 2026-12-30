//! Temporary PSO for one verified, unmodified indirect compute record.
//! No descriptor/root writes, argument copies, or second execution.
use super::{HostList, HostPipeline, State};
use crate::pipeline::host::variant_replay::{Arm, Trial};
use windows::{Win32::Graphics::Direct3D12::ID3D12PipelineState, core::Interface};

#[must_use]
pub(super) struct Prepared<'a> {
    list: &'a HostList,
    base: &'a ID3D12PipelineState,
    trial: &'a Trial,
    arm: &'a Arm,
}

fn valid_pair(tracked: usize, base: usize, next: usize) -> bool {
    base != 0 && tracked == base && next != 0 && next != base
}

// Called after admit_indirect, exact_indirect_input and frozen arm selection.
// Retain the alternative before any physical switch. Also require both
// original objects held on this very command list for the full execution.
pub(super) fn prepare<'a>(
    s: &mut State, list: &'a HostList, p: &'a HostPipeline, trial: &'a Trial, arm: &'a Arm,
) -> Option<Prepared<'a>> {
    let next = arm.alternative.as_deref()?;
    let id = next.pso.as_raw() as usize;
    let root = p.root.as_raw() as usize;
    if !valid_pair(s.host_pipeline, p.pso.as_raw() as usize, id)
        || list.id() == 0 || s.kept_list != list.id() || s.sent.epochs[1].0 != list.id()
        || root == 0 || s.host_roots[1] != root || p.root_unk.is_none()
        || p.pso_unk.as_ref()?.as_raw() == next.unknown.as_raw()
        || !s.held_object(root) || !s.held_object(s.host_pipeline)
        || p.draw_trial.is_some() || p.pixel_trial.is_some() || p.mesh_exports.is_some()
        || p.indirect_pixel.is_some() || p.padding.is_some() || p.decal_route.is_some()
        || !std::ptr::eq(p.trial.as_deref()?, trial) || !trial.owns_writer_arm(arm)
    {
        return None;
    }
    s.retain_variant(list, id, &p.name, &next.unknown);
    if !s.held_object(id) {
        return None;
    }
    trial.writer_marker(false);
    Some(Prepared { list, base: &p.pso, trial, arm })
}

enum Target<'a> {
    Stock(&'a HostList, &'a ID3D12PipelineState),
    #[cfg(test)]
    Mock(usize, &'a dyn Fn()),
}

struct Restore<'a> {
    tracked: &'a mut usize,
    target: Target<'a>,
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        *self.tracked = match self.target {
            Target::Stock(list, base) => {
                // SAFETY: this list retained the stock PSO and root. Neither
                // the dispatch-only signature nor the temporary PSO edits roots.
                unsafe { list.list.SetPipelineState(base) };
                base.as_raw() as usize
            }
            #[cfg(test)]
            Target::Mock(id, bind) => { bind(); id }
        };
    }
}

#[must_use]
pub(super) struct Issue<'a> {
    restore: Restore<'a>,
    trial: &'a Trial,
    arm: &'a Arm,
}

impl<'a> Prepared<'a> {
    pub(super) fn enter(self, tracked: &'a mut usize) -> Option<Issue<'a>> {
        let next = self.arm.alternative.as_deref()?;
        let id = next.pso.as_raw() as usize;
        if !valid_pair(*tracked, self.base.as_raw() as usize, id)
            || !crate::local_performance::combined::approved() || !crate::joint::rendering()
            || !std::ptr::eq(self.trial.select_indirect(false)?, self.arm)
        {
            return None;
        }
        // Arm restoration before the first bind to cover an unwind there too.
        let restore = Restore { tracked, target: Target::Stock(self.list, self.base) };
        // SAFETY: same retained list and exact shared root. The sole operation
        // before restoration is the original single ExecuteIndirect.
        next.first.run(id, || unsafe { self.list.list.SetPipelineState(&next.pso) });
        *restore.tracked = id;
        Some(Issue { restore, trial: self.trial, arm: self.arm })
    }
}

impl Issue<'_> {
    pub(super) fn finish(self) {
        drop(self.restore);
        self.trial.complete_indirect(self.arm, None);
        // Recording proof only. The GPU-written group counts can be zero.
        self.trial.writer_marker(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, panic::{AssertUnwindSafe, catch_unwind}};

    #[test]
    fn local_ray_masks_require_distinct_live_pair_and_restore_on_refusal_or_unwind() {
        assert!(valid_pair(11, 11, 22));
        for (tracked, base, next) in [(0,0,22), (11,11,0), (11,11,11), (33,11,22)] {
            assert!(!valid_pair(tracked, base, next));
        }
        for failure in [None, Some(0), Some(1)] {
            let physical = Cell::new(11);
            let restores = Cell::new(0);
            let mut tracked = 11;
            let bind = || { physical.set(11); restores.set(restores.get() + 1); };
            let result = catch_unwind(AssertUnwindSafe(|| {
                let guard = Restore { tracked: &mut tracked, target: Target::Mock(11, &bind) };
                physical.set(22);
                if failure == Some(0) { panic!("during bind") }
                *guard.tracked = 22;
                if failure == Some(1) { panic!("during command") }
                drop(guard);
            }));
            assert_eq!(result.is_err(), failure.is_some());
            assert_eq!((physical.get(), tracked, restores.get()), (11, 11, 1));
        }
    }
}
