//! Command-local mesh export trial. Only direct and witnessed single-record
//! indirect draws qualify. Timestamps include both bind calls, never the copy.
use super::{DrawSample, HostList, HostPipeline, Quad, State, This, indirect_pixel::Command};
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use crate::pipeline::host::variant_replay::mesh_exports::Trial;
use std::sync::Arc;
use windows::core::Interface;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Binding {
    title: usize,
    list: u64,
    pso: usize,
    root: usize,
    sent: (u64, u64, u64, u64),
    writes: (u64, u64, u64),
    mask: Option<u64>,
}

impl Binding {
    fn live(s: &State, list: &HostList, trial: &Arc<Trial>) -> Option<Self> {
        let pipeline = crate::pipeline::peek_host_pipeline(s.pipeline as This)?;
        let now = Self {
            title: s.pipeline, list: list.id(), pso: s.host_pipeline, root: s.host_roots[0],
            sent: s.sent.epochs[0],
            writes: (list.indirect_epoch(), list.texture_writes(), list.rt_write_epoch()),
            mask: s.quad_mask,
        };
        (pipeline.mesh && !pipeline.compute && !pipeline.quad_stage && pipeline.samples == 1
            && pipeline.raw.is_none() && pipeline.bind_trace.is_none()
            && pipeline.trial.is_none() && pipeline.draw_trial.is_none() && pipeline.pixel_trial.is_none()
            && pipeline.indirect_pixel.is_none() && pipeline.bias.is_none() && pipeline.padding.is_none()
            && pipeline.pso_unk.is_some() && pipeline.root_unk.is_some()
            && pipeline.mesh_exports.as_ref().is_some_and(|a| Arc::ptr_eq(a, trial))
            && pipeline.pso.as_raw() == trial.base.as_raw()
            && pipeline.root.as_raw() == trial.root.as_raw()
            && !s.quad_hidden && s.quad_mask.is_none_or(|mask| {
                matches!(State::quad_class_of(mask, pipeline), Quad::Whole)
            })
            && !s.pending_replay && !s.dirty_targets && !list.queries().open()
            && !list.twin_watch.watching()
            && s.kept_ptrs.contains(&now.pso) && s.kept_ptrs.contains(&now.root)
            && now.held(s.kept_list, trial.base.as_raw() as usize, trial.root.as_raw() as usize))
            .then_some(now)
    }

    fn held(&self, kept: u64, stock: usize, root: usize) -> bool {
        self.list != 0 && self.title != 0 && self.list == kept && self.list == self.sent.0
            // The approved replacement pixel stage advances the indirect
            // epoch once after the ordinary graphics binding snapshots it.
            && self.sent.1.wrapping_add(1) == self.writes.0 && self.root != 0 && self.pso != 0
            && self.root == root && self.pso == stock
    }

    fn confirms(self, current: Option<Self>, groups: u32, requested: u32) -> bool {
        Some(self) == current && requested == groups && (1..=65535).contains(&groups)
    }
}

pub(super) struct Ticket {
    expected: Binding,
    signature: Option<(u32, u32, usize)>,
    trial: Arc<Trial>,
}

fn isolated(sample: &DrawSample, hidden: bool) -> bool {
    sample.direct != sample.indirect && !hidden && sample.pixel.is_none()
        && sample.indirect_pixel.is_none() && sample.selected.is_none()
        && sample.padding.is_none() && sample.frozen.is_none() && sample.exports.is_none()
}

impl Ticket {
    // Called only after the complete ordinary bind of the real draw. Never
    // select on a held pipeline, an initial lookup or an inactive request.
    pub(super) fn capture(
        s: &State, list: &HostList, p: &HostPipeline, sample: &DrawSample, hidden: bool,
    ) -> Option<Self> {
        let trial = p.mesh_exports.as_ref()?;
        if trial.fixed() && !sample.indirect {
            return None;
        }
        if isolated(sample, hidden) && let Some(expected) = Binding::live(s, list, trial) {
            let signature = if sample.indirect {
                Some((s.last_sig.0, s.last_sig.1, s.last_sig.2.as_ref()?.0.as_raw() as usize))
            } else {
                None
            };
            return Some(Self { expected, signature, trial: trial.clone() });
        }
        trial.declined("mesh exports post-bind mismatch");
        None
    }

    pub(super) fn enter<'a>(
        self, s: &'a mut State, list: &'a HostList, groups: u32, requested: u32,
    ) -> Option<Issue<'a>> {
        let current = Binding::live(s, list, &self.trial);
        if self.signature.is_some() || !self.expected.confirms(current, groups, requested) {
            crate::cardzones::miss_draws(1, "mesh exports changed command or binding");
            return None;
        }
        self.prepare(s, list, groups, None)
            .map(|start| start.enter(&mut s.host_pipeline, list))
    }

    pub(super) fn indirect<'a>(
        self, s: &mut State, list: &'a HostList, cmd: Command, buffer: &ID3D12Resource,
    ) -> Option<Prepared<'a>> {
        if !single(cmd, self.signature, buffer.as_raw() as usize)
            || Some(self.expected) != Binding::live(s, list, &self.trial)
        {
            self.trial.declined("mesh exports changed indirect arguments or binding");
            return None;
        }
        if self.trial.fixed() {
            // This reviewed schedule moves vertex exports to the block that
            // produces them and keeps their guards. Reuse
            // the exact indirect command and avoid any timestamp or readback.
            if !self.trial.can_fix_indirect() {
                self.trial.declined("mesh exports inactive fixed plan");
                return None;
            }
            self.retain(s, list);
            return Some(Prepared { span: None, trial: self.trial, switch: true, indirect: true });
        }
        // The count and the 12-byte mesh arguments come from different
        // places. Exactly one record is issued. X, Y or Z may still be zero.
        let Some(witness) = crate::dispatch_witness::record(
            list, (buffer, cmd.args.1), cmd.original.1, 1, None,
        ) else {
            crate::cardzones::miss_draws(1, "mesh export argument observation unavailable");
            return None;
        };
        self.prepare(s, list, 0, Some(witness))
    }

    fn prepare<'a>(
        self, s: &mut State, list: &'a HostList, groups: u32,
        witness: Option<crate::dispatch_witness::Witness>,
    ) -> Option<Prepared<'a>> {
        let indirect = witness.is_some();
        let Some((name, switch)) = self.trial.pick(crate::frame::current(), indirect) else {
            crate::cardzones::miss_draws(1, "mesh exports mode changed");
            return None;
        };
        // begin_draw_sample reserves the open and restore marks together.
        // Its failure is already recorded. No PSO was changed at that point.
        let span = match witness {
            Some(w) => crate::cardzones::begin_indirect_dispatch(list, name, w),
            None => crate::cardzones::begin_draw_sample(list, name, groups),
        }?;
        if switch {
            self.retain(s, list);
        }
        Some(Prepared { span: Some(span), trial: self.trial, switch, indirect })
    }

    fn retain(&self, s: &mut State, list: &HostList) {
        let next = &self.trial.next;
        let id = next.pso.as_raw() as usize;
        if s.noted_pipelines.insert(id) {
            list.used_pipeline(&self.trial.name);
        }
        s.keep_unk(list, id, Some(&next.unknown));
    }
}

fn single(cmd: Command, signature: Option<(u32, u32, usize)>, resource: usize) -> bool {
    cmd.ordinary() && cmd.maximum == 1 && cmd.counter.is_none()
        && cmd.args.0 == resource && cmd.signature.2 != 0
        && (cmd.signature.0, cmd.signature.1) == cmd.executed
        && Some(cmd.signature) == signature
}

// Retain the alternate before borrowing the cached signature for the
// actual ExecuteIndirect. Only the pipeline slot is mutable at issue.
#[must_use]
pub(super) struct Prepared<'a> {
    span: Option<crate::cardzones::DrawSpan<'a>>,
    trial: Arc<Trial>,
    switch: bool,
    indirect: bool,
}

impl<'a> Prepared<'a> {
    pub(super) fn enter(self, tracked: &'a mut usize, list: &'a HostList) -> Issue<'a> {
        let restore = if self.switch {
            let next = &self.trial.next;
            let id = next.pso.as_raw() as usize;
            // SAFETY: recording on the same open list. The approved sibling
            // uses the live root, ordinary pixel program and graphics state.
            next.first.run(id, || unsafe { list.list.SetPipelineState(&next.pso) });
            *tracked = id;
            Some(Restore { tracked, list, trial: self.trial.clone() })
        } else {
            None
        };
        Issue { restore, span: self.span, trial: self.trial, indirect: self.indirect }
    }
}

fn restore_stock(tracked: &mut usize, base: usize, bind: impl FnOnce()) {
    bind();
    *tracked = base;
}

struct Restore<'a> {
    tracked: &'a mut usize,
    list: &'a HostList,
    trial: Arc<Trial>,
}
impl Drop for Restore<'_> {
    fn drop(&mut self) {
        let base = &self.trial.base;
        let list = self.list;
        // SAFETY: the retained original is still valid and was the actual
        // post-bind PSO on this very list. The root never changed.
        restore_stock(self.tracked, base.as_raw() as usize, || unsafe {
            list.list.SetPipelineState(base);
        });
    }
}

pub(super) struct Issue<'a> {
    // On unwind as on completion, restore stock before closing the span.
    restore: Option<Restore<'a>>,
    indirect: bool,
    span: Option<crate::cardzones::DrawSpan<'a>>,
    trial: Arc<Trial>,
}

impl Issue<'_> {
    pub(super) fn finish(self) {
        let changed = self.restore.is_some();
        drop(self.restore);
        drop(self.span);
        self.trial.issued(changed, self.indirect);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mesh_exports_checks_the_actual_signature_address_and_uncounted_argument() {
        let cmd = Command {
            original: (10, 16), executed: (10, 16), signature: (10, 16, 4),
            expected_args: (21, 12), args: (21, 12), expected_counter: None, counter: None,
            maximum: 1, bytes: 16, plain: true,
        };
        let sig = Some(cmd.signature);
        assert!(single(cmd, sig, 21));
        assert!(!single(cmd, None, 21));
        assert!(!single(cmd, Some((10, 16, 5)), 21));
        assert!(!single(cmd, sig, 23));
        for bad in [
            Command { plain: false, ..cmd },
            Command { maximum: 2, bytes: 32, ..cmd },
            Command { maximum: 0, bytes: 0, ..cmd },
            Command { counter: Some((20, 0)), expected_counter: Some((20, 0)), ..cmd },
            Command { expected_counter: Some((20, 0)), ..cmd },
            Command { args: (21, 16), ..cmd },
            Command { signature: (10, 12, 4), ..cmd },
            Command { signature: (10, 16, 0), ..cmd },
            Command { signature: (9, 16, 4), ..cmd },
            Command { original: (9,16), executed: (9,16), signature: (9,16,4), ..cmd },
            Command { original: (10,8), executed: (10,8), signature: (10,8,4), bytes: 8, ..cmd },
        ] {
            assert!(!single(bad, Some(bad.signature), 21));
        }
    }

    #[test]
    fn mesh_exports_requires_same_title_list_retained_pso_root_epochs_and_real_work() {
        let b = Binding { title: 22, list: 9, pso: 4, root: 7, sent: (9, 2, 3, 4),
            writes: (3, 5, 6), mask: None };
        assert!(b.held(9, 4, 7));
        let wrap = Binding { sent: (9, u64::MAX, 3, 4), writes: (0, 5, 6), ..b };
        assert!(wrap.held(9, 4, 7));
        assert!(wrap.confirms(Some(wrap), 1, 1));
        assert!(!b.held(8, 4, 7));
        assert!(!b.held(9, 5, 7));
        assert!(!b.held(9, 4, 6));
        assert!(!b.confirms(None, 1, 1));
        for bad in [
            Binding { title: 0, ..b }, Binding { list: 8, ..b }, Binding { pso: 0, ..b },
            Binding { root: 5, ..b }, Binding { sent: (8, 2, 3, 4), ..b },
            Binding { writes: (1, 5, 6), ..b },
            Binding { writes: (2, 5, 6), ..b },
            Binding { writes: (4, 5, 6), ..b },
        ] {
            assert!(!bad.held(9, 4, 7));
            assert!(!b.confirms(Some(bad), 1, 1));
        }
        for bad in [Binding { title: 23, ..b }, Binding { mask: Some(0), ..b },
                    Binding { writes: (3, 5, 8), ..b }, Binding { sent: (9, 2, 4, 4), ..b }] {
            assert!(!b.confirms(Some(bad), 1, 1));
        }
        for (n, request) in [(0, 0), (1, 2), (65535, 65536), (65536, 65536)] {
            assert!(!b.confirms(Some(b), n, request));
        }
        assert!(b.confirms(Some(b), 1, 1));
        assert!(b.confirms(Some(b), 65535, 65535));
    }

    #[test]
    fn mesh_exports_never_joins_a_pixel_measurement_or_mixes_paths() {
        let mut s = DrawSample::default();
        assert!(!isolated(&s, false));
        s.direct = true;
        assert!(isolated(&s, false));
        assert!(!isolated(&s, true));
        s.indirect = true;
        assert!(!isolated(&s, false));
        s.direct = false;
        assert!(isolated(&s, false));
        assert!(!isolated(&s, true));
        s.record("another label", 1, 2);
        assert!(!isolated(&s, false));
    }

    #[test]
    fn mesh_exports_restores_physical_and_tracked_pipeline_before_any_next_command() {
        let (mut gpu, mut id) = (7, 7);
        let mut observed = Vec::new();
        for (direct, timed, select) in [(true,true,true), (false,true,true), (true,false,true),
                                       (true,true,false), (true,true,true)] {
            assert_eq!((gpu, id), (7, 7));
            let changed = direct && timed && select;
            if changed {
                gpu = 13;
                id = gpu;
            }
            observed.push((gpu, id));
            if changed {
                restore_stock(&mut id, 7, || gpu = 7);
            }
        }
        assert_eq!((gpu, id), (7, 7));
        assert_eq!(observed, [(13,13), (7,7), (7,7), (7,7), (13,13)]);
    }
}
