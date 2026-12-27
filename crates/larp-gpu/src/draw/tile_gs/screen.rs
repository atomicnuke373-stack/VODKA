//! G53. Keep the parent list's completion, replay and reset semantics.
//! A counted indirect command can execute zero records.
use super::{Command, HostList, HostPipeline, RectMode, SCREEN_LIMIT, State, add};
use windows::core::Interface;

const EPOCH: u8 = 16;
const REPLAY: u8 = 32;
const NOT_HELD: u8 = 64;
const OPAQUE: u8 = 128;

type Epochs = (u64,u64,u64,u64);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Snapshot {
    slot: u8,
    sent: Epochs,
    actual: Epochs,
    uses: u64,
    noted: bool,
    deny: u8,
}

impl Snapshot {
    pub(super) fn capture(s: &State, list: &HostList, p: &HostPipeline) -> Self {
        let key = list.uses_key();
        let depth = if s.depth == 0 { 0 } else { s.depth_state };
        let pso = p.pso.as_raw() as usize;
        let root = p.root.as_raw() as usize;
        // keep_unk inserts the id even if the COM cast failed. Require both.
        let held = key.0 != 0 && s.kept_list == key.0 && s.host_pipeline == pso
            && s.host_roots[0] == root && pso != 0 && root != 0
            && p.pso_unk.is_some() && p.root_unk.is_some()
            && s.kept_ptrs.contains(&pso) && s.kept_ptrs.contains(&root)
            && s.noted_pipelines.contains(&pso);
        let clean = !s.pending_replay && !s.dirty_targets && s.inherited == 0
            && s.topology_set && s.host_topology == Some(4)
            && s.targets_set && s.targets.iter().any(|&t| t != 0)
            && s.sent.visited & (s.sent.dirty[0] | !s.sent.valid[0]) == 0;
        Self {
            slot: p.tile_gs.1,
            sent: s.sent.epochs[0],
            actual: (key.0,list.indirect_epoch(),list.texture_writes(),list.rt_write_epoch()),
            uses: key.1,
            noted: s.targets_noted == Some((key,depth)),
            deny: u8::from(!held) * NOT_HELD | u8::from(!clean) * REPLAY,
        }
    }

    fn valid_transition(self, post: Self, advance: bool, uses: u64, writes: u64) -> bool {
        // The builder stores exactly any(stage.stores || stage.replaced) in
        // p.indirect.writes_buffers. Graphics bind advances that epoch once.
        let (id, indirect, textures, rt) = self.sent;
        let Some(expected) = indirect.checked_add(u64::from(advance)) else { return false };
        if id == 0 || self.slot == 0 || self.slot != post.slot || self.sent != post.sent
            || self.actual != (id,expected,textures,rt) || !post.noted
            || post.actual != (id,expected,post.actual.2,rt)
        {
            return false;
        }
        // Only targets_used runs between snapshots. HostList::uses records
        // one class transition per changed use and at most one texture write
        // for each such transition. An already-noted target set does nothing.
        let Some(changed) = post.uses.checked_sub(self.uses) else { return false };
        let Some(written) = post.actual.2.checked_sub(textures) else { return false };
        changed <= uses && written <= changed && written <= writes && (!self.noted || changed == 0)
    }
}

#[derive(Clone, Copy, Default)]
struct Row {
    // Draw, indexed, indirect draw, indirect indexed.
    guest: [u32; 4],
    physical: [u32; 4],
    expanded: u32,
    counted: u32,
    failed: u32,
    deny: u8,
    capacity: u64,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Summary {
    // Only the recording owns a pending ticket. Never merge it into totals.
    pending: Option<(Snapshot,u8)>,
    rows: [Row; SCREEN_LIMIT],
    mask: u16,
    missing: u64,
    overflow: bool,
}

pub(super) struct Receipt {
    pub(super) physical_indexed: bool,
    pub(super) expanded: bool,
    pub(super) checked: bool,
}

impl Receipt {
    pub(super) fn direct(source: (u32,u32,Option<i32>), physical: (u32,u32,Option<i32>),
                         original: bool, expanded: bool) -> Self {
        let (count,first,base) = source;
        let (n,from,actual_base) = physical;
        let checked = original != expanded && count % 3 == 0
            && first.checked_add(count).is_some() && from.checked_add(n).is_some()
            && if expanded {
            first % 3 == 0 && count.checked_mul(2) == Some(n) && first.checked_mul(2) == Some(from)
                && actual_base.is_none() && base.is_none_or(|b| b == 0)
        } else {
            source == physical
        };
        Self { physical_indexed: actual_base.is_some(), expanded, checked }
    }
}

fn add32(dst: &mut u32, n: u32, overflow: &mut bool) {
    *dst = dst.checked_add(n).unwrap_or_else(|| {
        *overflow = true;
        u32::MAX
    });
}

impl Summary {
    pub(super) fn prepare(&mut self, pre: Snapshot, post: Snapshot, advance: bool, uses: u64, writes: u64) {
        let valid = self.pending.is_none() && pre.valid_transition(post, advance, uses, writes);
        self.pending = Some((post, pre.deny | post.deny | u8::from(!valid) * EPOCH));
    }

    pub(super) fn consume(&mut self, now: Snapshot) -> u8 {
        let Some((stamp, deny)) = self.pending.take() else { return EPOCH | now.deny };
        deny | now.deny | u8::from(now != stamp) * EPOCH
    }

    pub(super) fn missed(&mut self) {
        self.pending = None;
        add(&mut self.missing, 1, &mut self.overflow);
    }

    pub(super) fn issue(&mut self, slot: u8, cmd: Command, route: Receipt, mode: RectMode,
                        rectangle: bool, binding_deny: u8) {
        let Some(i) = usize::from(slot).checked_sub(1).filter(|&i| i < SCREEN_LIMIT) else {
            self.overflow = true;
            return;
        };
        self.mask |= 1 << i;
        let r = &mut self.rows[i];
        let (base, indexed, empty) = match cmd {
            Command::Direct { indexed, count, instances } => (0, indexed, count < 3 || instances == 0),
            Command::Indirect { indexed, max, counted } => {
                add(&mut r.capacity, u64::from(max), &mut self.overflow);
                add32(&mut r.counted, u32::from(counted), &mut self.overflow);
                (2, indexed, max == 0)
            }
        };
        let expected = if route.expanded { RectMode::ExpandTriangles } else { RectMode::GeometryShader };
        // No index or argument bytes are read. Even an apparently clean base
        // of zero cannot prove the expanded index stream was sequential.
        let deny = binding_deny | u8::from(indexed || base == 2) * OPAQUE
            | (u8::from(!rectangle || expected != mode) << 1)
            | (u8::from(!route.checked || route.physical_indexed != (indexed && !route.expanded)) << 2)
            | (u8::from(empty) << 3);
        r.deny |= deny;
        add32(&mut r.failed, u32::from(deny != 0), &mut self.overflow);
        add32(&mut r.expanded, u32::from(route.expanded), &mut self.overflow);
        add32(&mut r.guest[base + usize::from(indexed)], 1, &mut self.overflow);
        add32(&mut r.physical[base + usize::from(route.physical_indexed)], 1, &mut self.overflow);
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.overflow |= other.overflow;
        add(&mut self.missing, other.missing, &mut self.overflow);
        self.mask |= other.mask;
        let mut mask = other.mask;
        while mask != 0 {
            let i = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let (a, b) = (&mut self.rows[i], &other.rows[i]);
            for (dst, n) in a.guest.iter_mut().zip(b.guest).chain(a.physical.iter_mut().zip(b.physical)) {
                add32(dst, n, &mut self.overflow);
            }
            add32(&mut a.expanded, b.expanded, &mut self.overflow);
            add32(&mut a.counted, b.counted, &mut self.overflow);
            add32(&mut a.failed, b.failed, &mut self.overflow);
            add(&mut a.capacity, b.capacity, &mut self.overflow);
            a.deny |= b.deny;
        }
    }

    pub(super) fn report(&self, frame: u64) {
        for (i, row) in self.rows.iter().enumerate() {
            if self.mask & (1 << i) == 0 { continue; }
            let slot = i + 1;
            let [a,b,c,d] = row.guest;
            let [e,f,g,h] = row.physical;
            let (x, n, cap, bad, mask) = (row.expanded, row.counted, row.capacity, row.failed, row.deny);
            tracing::info!("screen26-row {frame} {slot} {a} {b} {c} {d} {e} {f} {g} {h} {x} {n} {cap} {bad} {mask}");
        }
        tracing::info!("screen26-end2 {frame} {} {} {}", self.mask, self.missing, u8::from(self.overflow));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::Counts;

    #[test]
    fn screen26_replay_reset_and_route_separation() {
        let mut list = Counts::default();
        let indexed = Command::Direct { indexed: true, count: 3, instances: 1 };
        list.screen.issue(1, indexed, Receipt::direct((3,0,Some(0)),(6,0,None),false,true),
                          RectMode::ExpandTriangles,true,0);
        list.screen.issue(16, Command::Indirect { indexed:true,max:700,counted:true },
                          Receipt { physical_indexed:true, expanded:false, checked:true },
                          RectMode::GeometryShader,true,0);
        let mut all = Counts::default();
        all.merge(list);
        all.merge(list);
        list = Counts::default();
        all.merge(list);
        assert_eq!(all.routes,[0;4]);
        let a = all.screen.rows[0];
        let b = all.screen.rows[15];
        assert_eq!(all.screen.mask, 0x8001);
        assert_eq!((a.guest,a.physical,a.expanded,a.failed),([0,2,0,0],[2,0,0,0],2,2));
        assert_eq!((b.physical,b.capacity,b.counted,b.failed),([0,0,0,2],1400,2,2));
        assert_eq!((a.deny,b.deny),(OPAQUE,OPAQUE));
    }

    #[test]
    fn screen26_zero_and_one_epoch_steps_and_bounded_target_writes() {
        let a = Snapshot { slot:1, sent:(3,9,10,11), actual:(3,10,10,11),
                           noted:false, uses:4, deny:0 };
        let b = Snapshot { actual:(3,10,11,11), noted:true, uses:5, ..a };
        assert!(a.valid_transition(b,true,1,1));
        assert!(!a.valid_transition(b,false,1,1));
        assert!(!a.valid_transition(b,true,1,0));
        assert!(!a.valid_transition(b,true,0,1));
        assert!(!(Snapshot { noted:true, ..a }).valid_transition(b,true,1,1));
        let c = Snapshot { actual:a.sent, noted:true,..a };
        assert!(c.valid_transition(c,false,0,0));
        assert!(!c.valid_transition(c,true,0,0));
        for actual in [(4,10,11,11),(3,11,11,11),(3,10,12,11),(3,10,11,12),(3,10,9,11)] {
            assert!(!a.valid_transition(Snapshot{actual,..b},true,1,1));
        }
        let wrap = Snapshot {sent:(3,u64::MAX,10,11),actual:(3,0,10,11),..c};
        assert!(!wrap.valid_transition(wrap,true,0,0));
    }

    #[test]
    fn screen26_post_prepare_single_use_staleness_and_dirty_holds() {
        let a = Snapshot {slot:1,sent:(5,9,10,11),actual:(5,9,10,11),noted:true,uses:4,deny:0};
        let mut t = Summary::default();
        t.prepare(a,a,false,0,0);
        assert_eq!(t.consume(a),0);
        assert_eq!(t.consume(a),EPOCH);
        for bad in [Snapshot{slot:2,..a},Snapshot{uses:5,..a},Snapshot{noted:false,..a},
                    Snapshot{actual:(5,9,11,11),..a},Snapshot{actual:(5,9,10,12),..a},
                    Snapshot{actual:(5,10,10,11),..a},Snapshot{sent:(5,10,10,11),..a}] {
            t.prepare(a,a,false,0,0);
            assert_eq!(t.consume(bad),EPOCH);
        }
        for deny in [REPLAY,NOT_HELD] {
            let stale = Snapshot {deny,..a};
            t.prepare(stale,a,false,0,0);
            assert_eq!(t.consume(a),deny);
        }
        t.prepare(a,a,false,0,0);
        t.prepare(a,a,false,0,0);
        assert_eq!(t.consume(a),EPOCH);
        t.prepare(a,a,false,0,0);
        t.missed();
        assert_eq!(t.consume(a),EPOCH);
        let mut all = Summary::default();
        t.prepare(a,a,false,0,0);
        all.merge(t);
        assert_eq!(all.consume(a),EPOCH);
    }

    #[test]
    fn screen26_count_start_and_base_must_correspond() {
        let ok = |n,at,base,count,from| Receipt::direct((n,at,base),(count,from,None),false,true).checked;
        assert!(ok(3,3,None,6,6));
        assert!(!ok(3,1,None,6,0));
        assert!(!ok(3,3,None,6,0));
        assert!(!ok(3,3,None,3,6));
        assert!(!ok(3,3,Some(1),6,6));
        assert!(!ok(3,3,Some(-1),6,6));
        assert!(!ok(3,2_147_483_649,None,6,u32::MAX));
        assert!(!ok(3,2_147_483_646,None,6,4_294_967_292));
        assert!(!Receipt::direct((3,0,Some(1)),(3,0,Some(2)),true,false).checked);
        assert!(!Receipt::direct((3,0,None),(3,1,None),true,false).checked);
        let mut a = Summary::default();
        a.issue(1,Command::Direct{indexed:false,count:6,instances:1},
                Receipt::direct((3,3,None),(6,6,None),false,true), RectMode::ExpandTriangles,true,0);
        assert_eq!((a.rows[0].failed,a.rows[0].deny),(0,0));
    }

    #[test]
    fn screen26_rejects_truncated_wrong_route_stale_empty_overflow() {
        let ok = |n,count| Receipt::direct((n,0,None),(count,0,None),false,true).checked;
        assert!(ok(3,6));
        assert!(!ok(4,6));
        assert!(!ok(3,3));
        assert!(!ok(u32::MAX,u32::MAX));
        let mut a = Summary::default();
        let issue = |a: &mut Summary| a.issue(
            1, Command::Indirect { indexed:true,max:0,counted:false },
            Receipt { physical_indexed:true, expanded:true, checked:true },
            RectMode::GeometryShader,true,1);
        issue(&mut a);
        assert_eq!((a.rows[0].deny,a.rows[0].failed),(15 | OPAQUE,1));
        a.rows[0].failed = u32::MAX;
        issue(&mut a);
        assert!(a.overflow);
    }
}
