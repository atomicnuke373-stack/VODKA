//! Per-command measurements exclusively for ordinary joint-plan compute trials.
//! G05 keeps its own root proof. A bind can never produce a timestamp here.
use super::{Arm, Trial, combined, plan, selection};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[path = "direct_parts.rs"]
pub(crate) mod direct_parts;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opcode {
    Groups,
    Threads,
    Indirect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Skip {
    Threads,
    Indirect,
    Clamped,
    Split,
    Empty,
    Overflow,
}

fn work(op: Opcode, grid: [u32; 3], clamped: bool) -> Result<u32, Skip> {
    match op {
        Opcode::Threads => return Err(Skip::Threads),
        Opcode::Indirect => return Err(Skip::Indirect),
        Opcode::Groups => {}
    }
    if clamped {
        return Err(Skip::Clamped);
    }
    if grid.iter().any(|&n| n > crate::indirect::PART) {
        return Err(Skip::Split);
    }
    if grid.contains(&0) {
        return Err(Skip::Empty);
    }
    grid.into_iter()
        .try_fold(1u32, u32::checked_mul)
        .ok_or(Skip::Overflow)
}

// One immutable plan owns these counters across any repeated PSO creation.
// No telemetry allocation for unplanned, frozen, G05 or mesh programs.
#[derive(Default)]
pub(super) struct Ledger {
    indirect_issued: [AtomicU64; selection::ARMS],
    issued: [AtomicU64; selection::ARMS],
    groups: AtomicU64,
    skipped: [AtomicU64; 6],
    failed: AtomicU64,
}

impl Ledger {
    pub(super) fn report(&self, program: u64) {
        let indirect_issued = self.indirect_issued.each_ref().map(|n| n.load(Relaxed));
        if indirect_issued.iter().any(|&n| n != 0) {
            tracing::info!(program, ?indirect_issued, "indirect dispatches recorded v1");
        }
        let issued = self.issued.each_ref().map(|n| n.load(Relaxed));
        let [threads, indirect, clamped, split, empty, overflow] =
            self.skipped.each_ref().map(|n| n.load(Relaxed));
        let failed = self.failed.load(Relaxed);
        if (threads | indirect | clamped | split | empty | overflow | failed) != 0
            || issued.iter().any(|&n| n != 0)
        {
            // Cumulative recording witnesses only. No queue or timing claim.
            tracing::info!(
                program,
                ?issued,
                groups = self.groups.load(Relaxed),
                threads,
                indirect,
                clamped,
                split,
                empty,
                overflow,
                failed,
                "joint commands: cumulative ordinary compute"
            );
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Pending,
    Excluded(Skip),
    Selected(usize, u32),
    StampFailed,
    Done,
}

// Only this ticket may authorize the ordinary measured PSO on a direct call.
// A failed bind, unsupported state, broken stamp pair or a mismatched commit
// must never silently become an ordinary-looking sample.
pub(crate) struct Attempt<'a> {
    trial: &'a Trial,
    ledger: &'a Ledger,
    op: Opcode,
    state: State,
}

impl Trial {
    #[inline]
    pub(crate) fn attempt(&self, op: Opcode) -> Option<Attempt<'_>> {
        let ledger = self.ledger?;
        Some(Attempt {
            trial: self,
            ledger,
            op,
            state: State::Pending,
        })
    }
}

fn label_matches(name: &str, program: u64, index: usize, candidate: bool) -> bool {
    selection::parse_arm(name).is_some_and(|(hash, arm)| {
        arm == index
            && u64::from_str_radix(hash, 16).ok() == Some(program)
            && selection::draw_candidate(index) == candidate
    })
}

impl<'a> Attempt<'a> {
    pub(crate) fn choose(
        &mut self,
        grid: [u32; 3],
        clamped: bool,
        live: bool,
        host: Option<&crate::pipeline::host::HostPipeline>,
    ) -> Option<(&'a Arm, u32)> {
        let t = self.trial;
        if self.state != State::Pending
            || !live
            || self.op == Opcode::Indirect
            || !t.planned
            || t.late.is_some()
            || t.indirect.is_some()
            || !plan::recording_commands()
            || combined::mode() != combined::Mode::Active
            || !crate::cardzones::times()
        {
            return None;
        }
        if t.indirect_only() {
            // Unexpected direct work cannot enter an indirect-only sample.
            // Drop will reject the measurement and leave the stock bind.
            return None;
        }
        let groups = match direct_parts::guarded_work(t, self.op, grid, clamped, host) {
            Ok(n) => n,
            Err(reason) => {
                self.state = State::Excluded(reason);
                return None;
            }
        };
        let index = t.sequence.next(t.program);
        let arm = t.arms.get(index)?;
        if !label_matches(arm.label, t.program, index, arm.alternative.is_some()) {
            return None;
        }
        self.state = State::Selected(index, groups);
        Some((arm, groups))
    }

    pub(crate) fn indirect(mut self) {
        if self.op == Opcode::Indirect && self.state == State::Pending {
            self.ledger.skipped[Skip::Indirect as usize].fetch_add(1, Relaxed);
            self.state = State::Done;
        }
    }

    pub(crate) fn stamp_failed(&mut self) {
        if matches!(self.state, State::Selected(..)) {
            self.state = State::StampFailed;
        }
    }

    pub(crate) fn dispatched(mut self, command: Option<(&Arm, u32)>) {
        match (self.state, command) {
            (State::Excluded(reason), None) => {
                self.ledger.skipped[reason as usize].fetch_add(1, Relaxed);
            }
            (State::Selected(i, n), Some((arm, groups)))
                if self.op == Opcode::Groups
                    && n == groups
                    && self.trial.arms.get(i).is_some_and(|a| std::ptr::eq(a, arm)) =>
            {
                self.trial.bound_compute(arm);
                self.ledger.issued[i].fetch_add(1, Relaxed);
                self.ledger.groups.fetch_add(u64::from(n), Relaxed);
            }
            (State::StampFailed, None) => {
                // The sole failure after selection is begin_draw_sample,
                // which already reports exactly one lost timestamp pair.
                self.ledger.failed.fetch_add(1, Relaxed);
            }
            _ => return, // Drop rejects missing, foreign or mistagged commands.
        }
        self.state = State::Done;
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if self.state != State::Done {
            self.ledger.failed.fetch_add(1, Relaxed);
            crate::cardzones::miss_draws(1, "ordinary trial bind or issuance failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ARMS, BindSequence};
    use super::*;

    #[test]
    fn joint_actual_only_one_nonzero_unmodified_direct_grid_has_work() {
        use Opcode::*;
        let m = crate::indirect::PART;
        assert_eq!(work(Groups, [3, 5, 7], false), Ok(105));
        assert_eq!(work(Groups, [m, m, 1], false), Ok(m * m));
        assert_eq!(work(Groups, [m, m, 2], false), Err(Skip::Overflow));
        assert_eq!(work(Groups, [1, 2, 0], false), Err(Skip::Empty));
        assert_eq!(work(Groups, [m + 1, 1, 1], false), Err(Skip::Split));
        assert_eq!(work(Groups, [m, 1, 1], true), Err(Skip::Clamped));
        assert_eq!(work(Threads, [3, 5, 7], false), Err(Skip::Threads));
        assert_eq!(work(Indirect, [3, 5, 7], false), Err(Skip::Indirect));
    }

    #[test]
    fn joint_actual_rejects_foreign_opcode_program_or_arm() {
        let key = 0x87df99711607dd60;
        let a = "compute 87df99711607dd60 trial 2";
        assert!(label_matches(a, key, 2, true));
        assert!(!label_matches(a, key ^ 1, 2, true));
        assert!(!label_matches(a, key, 3, true));
        assert!(!label_matches(a, key, 2, false));
        assert!(!label_matches("compute 87df99711607dd60", key, 0, false));
        assert!(!label_matches(
            "draws: mesh 87df99711607dd60 trial 2",
            key,
            2,
            true
        ));
        assert!(!label_matches(
            "dispatch indirect 87df99711607dd60 trial 2",
            key,
            2,
            true
        ));
    }

    #[test]
    fn joint_actual_prebind_and_indirect_cannot_select_or_advance() {
        let ledger: &'static Ledger = Box::leak(Box::new(Ledger::default()));
        let t = Trial {
            sequence: BindSequence::default(),
            planned: true,
            direct_groups_only: false,
            ledger: Some(ledger),
            late: None,
            announced: std::sync::atomic::AtomicBool::new(false),
            program: 0x87df99711607dd60,
            arms: std::array::from_fn(|_| Arm {
                label: "",
                alternative: None,
            }),
            indirect: None,
        };
        assert!(t.arm(false).is_none());
        assert!(t.arm(true).is_none());
        assert!(t.draw_arm_at(1, true).is_none());
        let mut attempt = t.attempt(Opcode::Indirect).unwrap();
        assert!(attempt.choose([2, 3, 1], false, true, None).is_none());
        attempt.indirect();
        assert_eq!(ledger.skipped[Skip::Indirect as usize].load(Relaxed), 1);
        assert_eq!(t.sequence.0.load(Relaxed), 0);
        assert_eq!(ledger.failed.load(Relaxed), 0);
        assert_eq!(ledger.issued.each_ref().map(|n| n.load(Relaxed)), [0; ARMS]);
        assert!(!t.announced.load(Relaxed));
        let mut failed = t.attempt(Opcode::Groups).unwrap();
        failed.state = State::Selected(2, 6);
        failed.stamp_failed();
        failed.dispatched(None);
        assert_eq!(ledger.failed.load(Relaxed), 1);
        assert_eq!(ledger.groups.load(Relaxed), 0);
        assert!(!t.announced.load(Relaxed));
    }
}

// A command with an argument buffer has no direct grid. Compare only
// programs with an audited, reproducible indirect route. In particular,
// never promote an aligned-load trial without its separate root proof.
#[path = "shadowroute.rs"]
mod shadowroute;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DispatchSource {
    Gather,
    Writer,
    Unread,
    Cpu,
    FixedParts,
}
fn source_of(id: u64) -> Option<DispatchSource> {
    use DispatchSource::*;
    Some(match id {
        0x2dc3_64df_5d32_78b8 | 0x940c_2635_dc13_12f4 => Gather,
        0x87df_9971_1607_dd60 | 0xc7fe_ccae_4e01_e454 => Writer,
        0x7168_dd78_1ca7_efb9 | 0xa47d_0bb7_c7e1_e8ca => Unread,
        _ => return shadowroute::source(id),
    })
}
#[derive(Clone, Copy)]
pub(crate) struct IndirectRoute {
    pub(crate) live: bool,
    pub(crate) base: Option<(u32, u32)>,
    pub(crate) parts: Option<(u32, u32)>,
    pub(crate) n: u32,
    pub(crate) original: bool,
    pub(crate) scratch: bool,
    pub(crate) bounded: Option<crate::indirect::Bound>,
}
impl IndirectRoute {
    fn permits(self, program: u64) -> bool {
        use crate::indirect::Bound;
        if !self.live || self.n == 0 || self.n > crate::indirect::SPLIT {
            return false;
        }
        let single = self.n == 1 && self.parts.is_none() && self.original && !self.scratch;
        if shadowroute::source(program).is_some()
            && self.base.is_some_and(|(p, w)| p >= 64 || w >= 64)
        {
            return false;
        }
        match source_of(program) {
            Some(DispatchSource::Gather) => {
                self.bounded.is_none()
                    && matches!(self.base,Some((p,6)) if p < 64)
                    && if self.n == 1 { single } else {
                        self.parts == self.base && self.scratch && !self.original
                    }
            }
            Some(DispatchSource::Writer) => single && self.bounded == Some(Bound::Writer),
            Some(DispatchSource::Unread) => single && self.bounded == Some(Bound::Unread),
            Some(DispatchSource::Cpu) => single && self.bounded == Some(Bound::Cpu),
            Some(DispatchSource::FixedParts) => {
                self.bounded.is_none() && self.n == crate::indirect::SPLIT
                    && self.base.is_some() && self.parts == self.base
                    && self.scratch && !self.original
            }
            None => false,
        }
    }
}
impl Trial {
    pub(crate) fn direct_after_bind(
        &self, grid:[u32;3], threads:bool, clamped:bool, live:impl FnOnce() -> bool,
        host: &crate::pipeline::host::HostPipeline,
    ) -> Option<(&Arm,u32,bool)> {
        if !self.direct_groups_only || self.indirect_only() || !self.planned || threads
            || self.ledger.is_some() || self.late.is_some() || self.indirect.is_some()
            || !live() || plan::measuring() || !crate::joint::rendering() || combined::mode()!=combined::Mode::Active
        {
            return None;
        }
        let groups=direct_parts::guarded_work(self,Opcode::Groups,grid,clamped,Some(host)).ok()?;
        let arm=self.arms.get(2)?;
        arm.alternative.as_ref()?;
        label_matches(arm.label,self.program,2,true).then_some((arm,groups,false))
    }
    pub(super) fn indirect_only(&self) -> bool {
        self.planned && self.late.is_none() && self.indirect.is_none()
            && source_of(self.program).is_some()
    }
    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    pub(crate) fn owns_writer_arm(&self, arm: &Arm) -> bool {
        self.fixed_writer() && self.ledger.is_none() && self.indirect_only()
            && std::ptr::eq(&self.arms[2], arm)
    }
    pub(crate) fn admit_indirect(&self, route: IndirectRoute, attempt: Option<&Attempt<'_>>) -> Option<bool> {
        #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
        if self.fixed_writer() && (attempt.is_some() || self.ledger.is_some() || plan::measuring()) {
            return None;
        }
        if !self.indirect_only() || !witnessed(self.program) || !route.permits(self.program)
            || !crate::joint::rendering() || combined::mode() != combined::Mode::Active
        {
            return None;
        }
        match (plan::measuring(), self.ledger, attempt) {
            (false, None, None) => Some(false),
            (true, Some(l), Some(a)) if std::ptr::eq(a.trial, self) && std::ptr::eq(l,a.ledger)
                && a.state == State::Pending && a.op == Opcode::Indirect
                && crate::cardzones::times() && plan::recording_commands() => Some(true),
            _ => None,
        }
    }
    // Select once, after the exact argument copy was successfully recorded.
    // The one ticket covers all physical parts and the group base restore.
    pub(crate) fn select_indirect(&self, measured: bool) -> Option<&Arm> {
        #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
        if measured && self.fixed_writer() {
            return None;
        }
        if !self.indirect_only() || !witnessed(self.program)
            || measured != plan::measuring() || measured != self.ledger.is_some() {
            return None;
        }
        let index = if measured { self.sequence.next(self.program) } else { 2 };
        let arm = self.arms.get(index)?;
        label_matches(arm.label, self.program, index, arm.alternative.is_some()).then_some(arm)
    }
    pub(crate) fn complete_indirect(&self, arm: &Arm, attempt: Option<&mut Attempt<'_>>) {
        let Some(i) = self.arms.iter().position(|a| std::ptr::eq(a,arm)) else {
            crate::cardzones::miss_draws(1,"foreign indirect trial command");
            return;
        };
        match (attempt,self.ledger) {
            (Some(a),Some(l)) if std::ptr::eq(a.trial,self) && std::ptr::eq(a.ledger,l)
                && a.state == State::Pending && a.op==Opcode::Indirect => {
                l.indirect_issued[i].fetch_add(1, Relaxed);
                a.state = State::Done;
            }
            (None,None) if i == 2 && !plan::measuring() => (),
            _ => {
                crate::cardzones::miss_draws(1,"indirect issuance without ticket");
                return;
            }
        }
        self.bound_compute(arm);
    }
}

#[cfg(test)]
mod indirect_tests {
    use super::*;
    use crate::indirect::Bound;
    const GI:u64=0x2dc3_64df_5d32_78b8;
    const ROUTE:IndirectRoute=IndirectRoute {
        live:true,base:Some((1,6)),parts:Some((1,6)),n:2,original:false,scratch:true,bounded:None,
    };
    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    #[test]
    fn local_guard_sat_excludes_prebind_measured_and_foreign_writer_arms() {
        use super::super::BindSequence;
        let make = |program| Trial {
            sequence: BindSequence::default(), ledger: None, planned: true,
            direct_groups_only: false, late: None,
            announced: std::sync::atomic::AtomicBool::new(false), program, indirect: None,
            arms: std::array::from_fn(|_| Arm { label: "", alternative: None }),
        };
        let original = IndirectRoute {
            parts: None, n: 1, original: true, scratch: false, bounded: Some(Bound::Writer), ..ROUTE
        };
        for program in [plan::GATHER_0, plan::GATHER_19] {
            let mut t = make(program);
            let foreign = make(program);
            assert!(t.fixed_writer() && t.indirect_only() && !t.direct_groups_only);
            assert!(t.arm(false).is_none() && t.arm(true).is_none());
            assert!(t.owns_writer_arm(&t.arms[2]));
            assert!(!t.owns_writer_arm(&t.arms[3]));
            assert!(!t.owns_writer_arm(&foreign.arms[2]));
            assert!(t.select_indirect(false).is_none(), "missing candidate");
            t.ledger = Some(Box::leak(Box::new(Ledger::default())));
            assert!(!t.owns_writer_arm(&t.arms[2]));
            let attempt = t.attempt(Opcode::Indirect).unwrap();
            assert!(t.admit_indirect(original, Some(&attempt)).is_none());
            assert!(t.select_indirect(true).is_none());
            attempt.indirect();
            assert_eq!(t.sequence.0.load(Relaxed), 0);
            assert!(!t.announced.load(Relaxed));
        }
        assert!(!make(GI).fixed_writer());
    }
    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    #[test]
    fn local_ray_masks_never_prebind_rotate_or_accept_an_unrelated_arm() {
        use super::super::{ARMS, BindSequence};
        let t = Trial {
            sequence: BindSequence::default(), ledger: None, planned: true,
            direct_groups_only: false, late: None,
            announced: std::sync::atomic::AtomicBool::new(false),
            program: plan::RAY_MASKS, indirect: None,
            arms: std::array::from_fn(|_| Arm { label: "", alternative: None }),
        };
        assert!(t.fixed_writer() && t.indirect_only());
        assert!(t.arm(false).is_none() && t.arm(true).is_none());
        assert!(t.attempt(Opcode::Indirect).is_none());
        assert!(t.select_indirect(true).is_none() && t.select_indirect(false).is_none());
        assert_eq!(t.sequence.0.load(Relaxed), 0);
        assert!(!t.announced.load(Relaxed));
        let name = "compute 982f3cccd5c04294 trial 2";
        for arm in 0..ARMS {
            assert_eq!(label_matches(name, t.program, arm, true), arm == 2);
        }
        assert!(!label_matches(name, t.program ^ 1, 2, true));
        assert!(!label_matches(name, t.program, 2, false));
    }
    #[test]
    fn gather_requires_the_actual_group_base_and_full_scratch_route() {
        for id in [GI,0x940c_2635_dc13_12f4] {
            assert!(ROUTE.permits(id));
            for bad in [
                IndirectRoute{live:false,..ROUTE},
                IndirectRoute{n:0,..ROUTE}, IndirectRoute{n:1,..ROUTE},
                IndirectRoute{n:crate::indirect::SPLIT+1,..ROUTE},
                IndirectRoute{base:None,..ROUTE},IndirectRoute{parts:None,..ROUTE},
                IndirectRoute{parts:Some((0,6)),..ROUTE},
                IndirectRoute{parts:Some((1,5)),base:Some((1,5)),..ROUTE},
                IndirectRoute{parts:Some((64,6)),base:Some((64,6)),..ROUTE},
                IndirectRoute{scratch:false,..ROUTE},IndirectRoute{original:true,..ROUTE},
                IndirectRoute{bounded:Some(Bound::Unread),..ROUTE},
            ] { assert!(!bad.permits(id)); }
            let single=IndirectRoute{parts:None,n:1,scratch:false,original:true,..ROUTE};
            assert!(single.permits(id));
            assert!(!IndirectRoute{n:2,..single}.permits(id));
        }
    }
    #[test]
    fn writer_and_unread_require_original_singletons() {
        for (key,reason) in [
            (0x87df_9971_1607_dd60u64,Bound::Writer),(0xc7fe_ccae_4e01_e454,Bound::Writer),
            (0x7168_dd78_1ca7_efb9,Bound::Unread),(0xa47d_0bb7_c7e1_e8ca,Bound::Unread),
        ]{
            let route=IndirectRoute{parts:None,n:1,original:true,scratch:false,bounded:Some(reason),..ROUTE};
            assert!(route.permits(key));
            assert!(!route.permits(GI));
            assert!(!route.permits(1));
            assert!(!IndirectRoute{n:2,..route}.permits(key));
            assert!(!IndirectRoute{parts:ROUTE.parts,..route}.permits(key));
            assert!(!IndirectRoute{original:false,..route}.permits(key));
            assert!(!IndirectRoute{scratch:true,..route}.permits(key));
            assert!(!IndirectRoute{bounded:None,..route}.permits(key));
        }
    }
}

pub(crate) fn witnessed(program:u64) -> bool {
    // A reserved ID stays unavailable to the generic prebind path even if
    // another method targets it. Only a reviewed plan row may receive a
    // timing label or a late, frozen indirect selection.
    if shadowroute::source(program).is_some() {
        shadowroute::allowed(program)
    } else {
        source_of(program).is_some()
    }
}
