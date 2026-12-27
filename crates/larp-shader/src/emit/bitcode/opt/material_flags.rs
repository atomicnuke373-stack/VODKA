//! Offline, compiler-trials only. Shorten an integer-only material-flag
//! ladder in the final ordinary compute translation. Keep its surrounding
//! guards, inactive VGPR values, uncommon tail and all non-table live-outs.
use super::{Bin, Module, Op, Term, V, pred};
use crate::emit::{
    self, HostShader, HwStage,
    by_hash::{self, OptProfile},
};
use std::cell::Cell;

const TABLE: [u32; 32] = [
    0, 1, 4, 2, 64, 16, 128, 8, 4096, 512, 16384, 32768, 98304, 5, 32769, 98305, 3, 4097, 12, 44,
    10, 1058, 1570, 576, 32832, 33280, 135168, 135184, 262144, 8224, 0, 0,
];
const NAME: &str = "trial_material_flags";

// (number of join PHIs in each ladder in RPO, number of exterior predecessors).
// Paired logical waves with WaveAllTrue exits are deliberately not admitted.
fn expected(program: u64) -> Option<(&'static [usize], usize)> {
    match program {
        0x5cf0_0dc3_9042_edaf | 0x2cc4_c197_ee29_e291 => Some((&[1], 2)),
        0x7168_dd78_1ca7_efb9 | 0x0a5e_cfee_6b79_e13b => Some((&[2], 2)),
        0xbad0_1f53_f532_48e5 => Some((&[2, 1, 1, 1], 1)),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct Request {
    program: u64,
    policy: OptProfile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Pending,
    Emitting,
    Finishing,
    Nested,
}

thread_local! {
    static PHASE: Cell<Phase> = const { Cell::new(Phase::Idle) };
    static REQUEST: Cell<Option<Request>> = const { Cell::new(None) };
    static SITES: Cell<Option<u32>> = const { Cell::new(None) };
    static RESULT: Cell<Option<([u8; 32], u32)>> = const { Cell::new(None) };
}

fn scoped<T>(req: Request, f: impl FnOnce() -> T) -> Option<T> {
    if PHASE.get() != Phase::Idle {
        return None;
    }
    Some(crate::with_translation_setting(&REQUEST, Some(req), || {
        crate::with_translation_setting(&PHASE, Phase::Pending, || {
            crate::with_translation_setting(&RESULT, None, f)
        })
    }))
}

pub(in crate::emit) struct Emission(Phase);
impl Drop for Emission {
    fn drop(&mut self) {
        PHASE.set(self.0);
    }
}

pub(in crate::emit) fn enter(id: u64, stage: HwStage) -> Option<Emission> {
    let old = PHASE.get();
    if old == Phase::Idle {
        return None;
    }
    let ours = old == Phase::Pending
        && stage == HwStage::Cs
        && REQUEST.get().is_some_and(|r| r.program == id);
    PHASE.set(if ours { Phase::Emitting } else { Phase::Nested });
    Some(Emission(old))
}

fn clean() -> bool {
    emit::supports_mesh_timing()
        && emit::lower::srv_bias_context_clean()
        && !super::mesh_idle::busy()
}

fn active() -> Option<Request> {
    let req = REQUEST.get()?;
    (by_hash::current_hash() == req.program
        && by_hash::current_opt_profile() == req.policy
        && by_hash::srv_bias_policy(req.program) == Some(req.policy)
        && clean())
    .then_some(req)
}

pub(in crate::emit) fn requested(stage: HwStage) -> bool {
    if PHASE.get() != Phase::Emitting || stage != HwStage::Cs {
        return false;
    }
    // A discarded retry can never certify a subsequent ordinary form.
    RESULT.set(None);
    active().is_some()
}

pub(in crate::emit) fn finish_form(f: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
    crate::with_translation_setting(&PHASE, Phase::Finishing, || {
        crate::with_translation_setting(&SITES, None, || {
            let bytes = f();
            RESULT.set(SITES.get().map(|n| (*blake3::hash(&bytes).as_bytes(), n)));
            bytes
        })
    })
}

fn verified(bytes: &[u8]) -> Option<u32> {
    let (digest, n) = RESULT.get()?;
    (n != 0 && digest == *blake3::hash(bytes).as_bytes()).then_some(n)
}

pub(in crate::emit) fn apply(m: &mut Module) {
    if PHASE.get() != Phase::Finishing || m.pixel_stage || m.idle_mesh_program != 0 {
        return;
    }
    if let Some(req) = active() {
        SITES.set(rewrite(m, req.program));
    }
}

pub(in crate::emit) fn candidate(
    container: &[u8],
    original: &HostShader,
) -> Option<(HostShader, u32)> {
    if PHASE.get() != Phase::Idle
        || by_hash::current_hash() != 0
        || original.stage != HwStage::Cs
        || !clean()
    {
        return None;
    }
    let program = emit::key::program_id(container);
    let (joins, _) = expected(program)?;
    if emit::translation_stage(container).ok()? != HwStage::Cs {
        return None;
    }
    let req = Request {
        program,
        policy: by_hash::srv_bias_policy(program)?,
    };
    emit::with_postfx_strips(Default::default(), || {
        if !emit::trial_mesh::same_original(original, emit::translate(container).ok()?) {
            return None;
        }
        let (host, sites) = scoped(req, || {
            let host = emit::translate(container).ok()?;
            let sites = verified(&host.dxil)?;
            Some((host, sites))
        })??;
        if sites as usize != joins.len() || !emit::trial_mesh::same_abi(original, &host) {
            return None;
        }
        let a = emit::Container::parse(&original.dxil).ok()?;
        let b = emit::Container::parse(&host.dxil).ok()?;
        use emit::FourCC;
        if a.version != b.version
            || b.size != host.dxil.len()
            || a.parts.len() != b.parts.len()
            || a.parts.iter().filter(|p| p.fourcc == FourCC::DXIL).count() != 1
            || a.part(FourCC::DXIL)?.data == b.part(FourCC::DXIL)?.data
            || a.parts.iter().zip(&b.parts).any(|(p, q)| {
                p.fourcc != q.fourcc
                    || (!matches!(p.fourcc, FourCC::DXIL | FourCC::HASH) && p.data != q.data)
            })
        {
            return None;
        }
        Some((host, sites))
    })
}

// Keep cases 0/1 in their original guarded blocks. Real translations may
// leave an earlier register, rather than 0, in their first incoming edge.
// Cases 24..27, 30, 31 and any out-of-range value still reach the old tail.
const KEYS: [usize; 24] = [
    2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 28, 29, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,
];

struct Ladder {
    key: V,
    tests: [usize; 24],
    exits: [usize; 24],
    tail: usize,
    join: usize,
    flags: u32,
}

fn comparison(m: &Module, b: usize, value: usize) -> Option<(V, u32, usize, usize)> {
    let Term::CondBr(V::Inst(c), next, exit) = m.term(b)? else {
        return None;
    };
    let Op::Cmp(pred::NE, a, z) = m.insts[c as usize].op else {
        return None;
    };
    for (k, key) in [(a, z), (z, a)] {
        if m.int_k(k) == Some((32, value as u64))
            && matches!(key, V::Inst(_))
            && m.int_bits(m.type_of(key)) == Some(32)
        {
            return Some((key, c, next, exit));
        }
    }
    None
}

// The fallthrough remains intact. Still require an ordinary, local
// integer tail with the four observed IDs, no wave operation or effect.
fn plain_tail(m: &Module, b: usize, key: V) -> bool {
    let mut found = [false; 4];
    for &i in &m.blocks[b].body {
        let inst = &m.insts[i as usize];
        match inst.op {
            Op::Cmp(pred::EQ | pred::NE, a, z) => {
                let k = if a == key {
                    z
                } else if z == key {
                    a
                } else {
                    return false;
                };
                let Some((32, value @ 24..=27)) = m.int_k(k) else {
                    return false;
                };
                if std::mem::replace(&mut found[value as usize - 24], true) {
                    return false;
                }
            }
            Op::Select(..) if m.int_bits(inst.ty) == Some(32) => {}
            Op::Bin(Bin::And, ..) if m.int_bits(inst.ty) == Some(1) => {}
            _ => return false,
        }
    }
    found == [true; 4]
}

fn inspect(
    m: &Module,
    first: usize,
    preds: &[Vec<usize>],
    uses: &[u32],
    phi_count: usize,
    outside: usize,
) -> Option<Ladder> {
    let (key, _, _, _) = comparison(m, first, KEYS[0])?;
    let mut tests = [0; 24];
    let mut exits = [0; 24];
    let mut common = None;
    let mut b = first;
    for (i, &k) in KEYS.iter().enumerate() {
        let (id, c, next, exit) = comparison(m, b, k)?;
        let test = &m.blocks[b];
        let hit = &m.blocks[exit];
        // Exclude side entries, back edges, PHIs, loads, stores, calls,
        // additional work and even pure comparisons used after the ladder.
        if id != key
            || next == exit
            || b == 0
            || next == 0
            || exit == 0
            || preds[b].len() != 1
            || preds[exit].as_slice() != [b]
            || preds[next].as_slice() != [b]
            || !test.phis.is_empty()
            || test.body.as_slice() != [c]
            || uses[c as usize] != 1
            || !hit.phis.is_empty()
            || !hit.body.is_empty()
        {
            return None;
        }
        let Term::Br(target) = hit.term? else {
            return None;
        };
        if common.is_some_and(|j| j != target) {
            return None;
        }
        common = Some(target);
        tests[i] = b;
        exits[i] = exit;
        b = next;
    }
    let join = common?;
    let tail = b;
    if !m.blocks[tail].phis.is_empty()
        || m.term(tail) != Some(Term::Br(join))
        || !plain_tail(m, tail, key)
        || preds[join].len() != KEYS.len() + 1 + outside
        || m.blocks[join].phis.len() != phi_count
        || join == 0
    {
        return None;
    }
    // Exterior edges, including the guarded first cases, remain in place.
    // The tail may compute another live register. Never synthesize it.
    let mut incoming = preds[join].clone();
    incoming.sort_unstable();
    if incoming.windows(2).any(|w| w[0] == w[1]) {
        return None;
    }
    let mut flags = None;
    for &p in &m.blocks[join].phis {
        let inst = &m.insts[p as usize];
        let Op::Phi(ref arms) = inst.op else {
            return None;
        };
        let mut from: Vec<_> = arms.iter().map(|&(_, edge)| edge).collect();
        from.sort_unstable();
        if from != incoming || m.int_bits(inst.ty) != Some(32) {
            return None;
        }
        let mut table = true;
        let mut same = true;
        let mut prior = None;
        for (&exit, &k) in exits.iter().zip(&KEYS) {
            let &(v, _) = arms.iter().find(|&&(_, e)| e == exit)?;
            if !(matches!(v, V::Inst(_)) || m.int_k(v).is_some()) || m.type_of(v) != inst.ty {
                return None;
            }
            table &= m.int_k(v) == Some((32, u64::from(TABLE[k])));
            same &= prior.is_none_or(|old| old == v);
            prior = Some(v);
        }
        if table {
            if flags.replace(p).is_some() {
                return None;
            }
        } else if !same {
            return None;
        }
    }
    Some(Ladder {
        key,
        tests,
        exits,
        tail,
        join,
        flags: flags?,
    })
}

fn plans(m: &Module, program: u64) -> Option<Vec<Ladder>> {
    let (join_phis, outside) = expected(program)?;
    if m.blocks.is_empty()
        || m.globals.iter().any(|g| g.name == NAME)
        || m.funcs.iter().any(|f| f.name == NAME)
    {
        return None;
    }
    let (order, preds) = m.reachable_graph();
    let uses = m.instruction_uses();
    let mut seen = vec![false; m.blocks.len()];
    let mut out = Vec::new();
    for b in order {
        let Some((key, _, next, _)) = comparison(m, b, 2) else {
            continue;
        };
        if !comparison(m, next, 3).is_some_and(|(other, ..)| key == other) {
            continue;
        }
        let plan = inspect(m, b, &preds, &uses, *join_phis.get(out.len())?, outside)?;
        for i in plan
            .tests
            .into_iter()
            .chain(plan.exits)
            .chain([plan.tail, plan.join])
        {
            if std::mem::replace(&mut seen[i], true) {
                return None;
            }
        }
        out.push(plan);
    }
    (out.len() == join_phis.len()).then_some(out)
}

pub(super) fn rewrite(m: &mut Module, program: u64) -> Option<u32> {
    // All-or-nothing. Do not create even a dead constant on a failed proof.
    let plans = plans(m, program)?;
    let count = plans.len() as u32;
    let ty = m.int(32);
    let array = m.array(32, ty);
    let fields = TABLE.map(|v| m.i32(v));
    let init = m.aggregate(array, &fields);
    let table = m.constant_global(NAME, init);
    for plan in plans {
        let b = plan.tests[0];
        let exit = plan.exits[0];
        m.blocks[b].body.clear();
        // Unsigned wrapping intervals [2,24) and [28,30) are exactly
        // KEYS. Preserve out-of-range values even on inactive lane paths.
        let two = m.i32(2);
        let twenty_two = m.i32(22);
        let twenty_eight = m.i32(28);
        let lo = m.bin(b, Bin::Sub, plan.key, two);
        let hi = m.bin(b, Bin::Sub, plan.key, twenty_eight);
        let in_lo = m.cmp(b, pred::IULT, lo, twenty_two);
        let in_hi = m.cmp(b, pred::IULT, hi, two);
        let hit = m.bin(b, Bin::Or, in_lo, in_hi);
        m.terminate(b, Term::CondBr(hit, exit, plan.tail));

        // No descriptor or guest memory access. Bound the index even
        // if the host driver chooses to speculate or flatten this load.
        let mask = m.i32(31);
        let index = m.bin(exit, Bin::And, plan.key, mask);
        let ptr = m.element(exit, table, index);
        let value = m.load(exit, ptr);
        for &p in &m.blocks[plan.join].phis {
            let Op::Phi(arms) = &mut m.insts[p as usize].op else {
                unreachable!()
            };
            arms.retain(|&(_, edge)| !plan.exits[1..].contains(&edge));
            if p == plan.flags {
                for (v, edge) in arms {
                    if *edge == exit {
                        *v = value;
                    }
                }
            }
        }
    }
    Some(count)
}

#[cfg(test)]
mod tests {
    use super::super::Const;
    use super::*;

    const SINGLE: u64 = 0x5cf0_0dc3_9042_edaf;
    const EXTRA: u64 = 0x7168_dd78_1ca7_efb9;
    const FOUR: u64 = 0xbad0_1f53_f532_48e5;
    const PRIOR: u32 = 0x7fc1_2345;

    // Independent, in the actual order of the translated integer ladder.
    const PATH: [(u32, u32); 24] = [
        (2, 4),
        (3, 2),
        (4, 64),
        (5, 16),
        (6, 128),
        (7, 8),
        (8, 4096),
        (9, 512),
        (10, 16384),
        (11, 32768),
        (12, 98304),
        (28, 262144),
        (29, 8224),
        (13, 5),
        (14, 32769),
        (15, 98305),
        (16, 3),
        (17, 4097),
        (18, 12),
        (19, 44),
        (20, 10),
        (21, 1058),
        (22, 1570),
        (23, 576),
    ];

    struct Site {
        start: usize,
        id: V,
        live: V,
        tests: Vec<usize>,
        exits: Vec<usize>,
        tail: usize,
        join: usize,
        flags: V,
        extra: Option<V>,
    }

    fn fixture(program: u64) -> (Module, Vec<Site>) {
        let mut m = Module::default();
        let (phis, n) = expected(program).unwrap();
        let mut start = m.new_block();
        let mut sites = Vec::new();
        let ty = m.int(32);
        let (z, one, prior) = (m.i32(0), m.i32(1), m.i32(PRIOR));
        for &count in phis {
            let id = m.bin(start, Bin::Add, z, z);
            let live = m.cmp(start, pred::NE, z, one);
            let first = m.new_block();
            let second = (n == 2).then(|| (m.new_block(), m.new_block()));
            let tests: Vec<_> = PATH.iter().map(|_| m.new_block()).collect();
            let exits: Vec<_> = PATH.iter().map(|_| m.new_block()).collect();
            let tail = m.new_block();
            let join = m.new_block();
            let yes = m.bool(true);
            let skip = m.bin(start, Bin::Xor, yes, live);
            let cap = if n == 1 { one } else { z };
            let low = m.cmp(start, pred::IULE, id, cap);
            let skip = m.bin(start, Bin::Or, skip, low);
            let kept = m.select(start, live, id, prior);
            let next = second.map_or(tests[0], |pair| pair.0);
            m.terminate(start, Term::CondBr(skip, first, next));
            m.terminate(first, Term::Br(join));
            let mut hits = vec![(kept, first)];
            let mut extra_hits = vec![(prior, first)];
            if let Some((cmp, arm)) = second {
                let check = m.cmp(cmp, pred::NE, one, id);
                m.terminate(cmp, Term::CondBr(check, tests[0], arm));
                m.terminate(arm, Term::Br(join));
                hits.push((one, arm));
                extra_hits.push((prior, arm));
            }
            for (i, &(k, v)) in PATH.iter().enumerate() {
                let (k, v) = (m.i32(k), m.i32(v));
                let c = if i % 2 == 0 {
                    m.cmp(tests[i], pred::NE, k, id)
                } else {
                    m.cmp(tests[i], pred::NE, id, k)
                };
                let next = tests.get(i + 1).copied().unwrap_or(tail);
                m.terminate(tests[i], Term::CondBr(c, next, exits[i]));
                m.terminate(exits[i], Term::Br(join));
                hits.push((v, exits[i]));
                extra_hits.push((prior, exits[i]));
            }
            let mut flags = z;
            let mut bits = z;
            for (k, v) in [(24, 32832), (25, 33280), (26, 135168), (27, 135184)] {
                let (idx, value) = (m.i32(k), m.i32(v));
                let equal = m.cmp(tail, pred::EQ, idx, id);
                flags = m.select(tail, equal, value, flags);
                if k == 27 {
                    bits = m.select(tail, equal, value, bits);
                } else if k <= 25 {
                    bits = m.select(tail, equal, prior, bits);
                }
            }
            m.terminate(tail, Term::Br(join));
            hits.push((flags, tail));
            extra_hits.push((bits, tail));
            let extra = (count == 2).then(|| {
                let p = m.phi(join, ty);
                m.set_phi(p, extra_hits);
                p
            });
            let flags = m.phi(join, ty);
            m.set_phi(flags, hits);
            sites.push(Site {
                start,
                id,
                live,
                tests,
                exits,
                tail,
                join,
                flags,
                extra,
            });
            start = join;
        }
        m.terminate(start, Term::Ret);
        (m, sites)
    }

    // Execute the original and rewritten integer CFG, reading the actual
    // constant global and the exact incoming value of every surviving PHI.
    fn run(m: &Module, s: &Site, id: u32, live: bool) -> (u32, Option<u32>) {
        fn eval(m: &Module, s: &Site, v: V, id: u32, live: bool, edge: usize) -> u32 {
            if v == s.id {
                return id;
            }
            if v == s.live {
                return u32::from(live);
            }
            if let Some((_, k)) = m.int_k(v) {
                return k as u32;
            }
            let V::Inst(i) = v else { panic!() };
            let e = |x| eval(m, s, x, id, live, edge);
            match &m.insts[i as usize].op {
                Op::Cmp(pred::EQ, a, b) => u32::from(e(*a) == e(*b)),
                Op::Cmp(pred::NE, a, b) => u32::from(e(*a) != e(*b)),
                Op::Cmp(pred::IULT, a, b) => u32::from(e(*a) < e(*b)),
                Op::Cmp(pred::IULE, a, b) => u32::from(e(*a) <= e(*b)),
                Op::Bin(Bin::And, a, b) => e(*a) & e(*b),
                Op::Bin(Bin::Or, a, b) => e(*a) | e(*b),
                Op::Bin(Bin::Xor, a, b) => e(*a) ^ e(*b),
                Op::Bin(Bin::Sub, a, b) => e(*a).wrapping_sub(e(*b)),
                Op::Select(c, a, b) => e(if e(*c) != 0 { *a } else { *b }),
                Op::Phi(arms) => {
                    assert_eq!(arms.iter().filter(|&&(_, b)| b == edge).count(), 1);
                    e(arms.iter().find(|&&(_, b)| b == edge).unwrap().0)
                }
                Op::Load(V::Inst(p)) => {
                    let Op::Gep(_, V::Global(g), indices) = &m.insts[*p as usize].op else {
                        panic!()
                    };
                    assert_eq!(indices.len(), 2);
                    assert_eq!(e(indices[0]), 0);
                    let i = e(indices[1]) as usize;
                    let global = &m.globals[*g as usize];
                    assert_eq!(global.space, 0);
                    assert!(!global.private);
                    let Const::Aggregate(words) = &m.consts[global.init.unwrap() as usize].1 else {
                        panic!()
                    };
                    assert_eq!(words.len(), 32);
                    e(V::Const(words[i]))
                }
                op => panic!("unexpected operation {op:?}"),
            }
        }
        let mut b = s.start;
        for _ in 0..64 {
            let next = match m.term(b).unwrap() {
                Term::Br(t) => t,
                Term::CondBr(c, t, f) => {
                    if eval(m, s, c, id, live, b) != 0 {
                        t
                    } else {
                        f
                    }
                }
                Term::Ret => panic!("early return"),
            };
            if next == s.join {
                let value = |v| eval(m, s, v, id, live, b);
                return (value(s.flags), s.extra.map(value));
            }
            b = next;
        }
        panic!("unbounded ladder")
    }

    #[test]
    fn material_flags_preserves_all_live_outs_and_inactive_values() {
        for program in [
            SINGLE,
            EXTRA,
            FOUR,
            0x0a5e_cfee_6b79_e13b,
            0x2cc4_c197_ee29_e291,
        ] {
            let (mut m, sites) = fixture(program);
            let cases: Vec<_> = (0..64u32)
                .chain([0x7fff_ffff, 0x8000_0000, 0x8000_0002, 0xffff_ffff])
                .flat_map(|id| [(id, false), (id, true)])
                .collect();
            let original: Vec<Vec<_>> = sites
                .iter()
                .map(|s| {
                    cases
                        .iter()
                        .map(|&(id, active)| run(&m, s, id, active))
                        .collect()
                })
                .collect();
            let (_, before) = m.reachable_graph();
            assert_eq!(rewrite(&mut m, program), Some(sites.len() as u32));
            assert_eq!(m.globals.len(), 1);
            let (order, after) = m.reachable_graph();
            for (s, wanted) in sites.iter().zip(original) {
                assert_eq!(after[s.join].len() + 23, before[s.join].len());
                assert!(order.contains(&s.tail));
                assert_eq!(after[s.tail].as_slice(), [s.tests[0]]);
                for b in s.tests[1..].iter().chain(&s.exits[1..]) {
                    assert!(!order.contains(b));
                }
                for (&(id, active), value) in cases.iter().zip(wanted) {
                    assert_eq!(run(&m, s, id, active), value, "id {id} active {active}");
                    if !active {
                        assert_eq!(value.0, PRIOR);
                    }
                }
            }
            assert_eq!(rewrite(&mut m, program), None);
        }
    }

    fn changed_arm(m: &mut Module, p: V, edge: usize) {
        let wrong = m.i32(0xdead_beef);
        let V::Inst(i) = p else { panic!() };
        let Op::Phi(arms) = &mut m.insts[i as usize].op else {
            panic!()
        };
        arms.iter_mut().find(|arm| arm.1 == edge).unwrap().0 = wrong;
    }

    #[test]
    fn material_flags_rejects_every_single_changed_mapping_and_partial_rosters() {
        for i in 0..PATH.len() {
            let (mut m, sites) = fixture(FOUR);
            let last = &sites[3];
            changed_arm(&mut m, last.flags, last.exits[i]);
            let before = (m.inst_count(), m.reachable_graph());
            assert_eq!(rewrite(&mut m, FOUR), None);
            assert!(m.globals.is_empty());
            assert_eq!((m.inst_count(), m.reachable_graph()), before);
        }
        let (mut m, _) = fixture(EXTRA);
        for key in [
            FOUR,
            SINGLE,
            0,
            0xbe6c_e5d8_49d5_1127,
            0x922e_1d0e_e1e1_9a85,
        ] {
            assert_eq!(rewrite(&mut m, key), None);
        }
    }

    #[test]
    fn material_flags_rejects_stores_external_uses_side_entries_and_nonuniform_auxiliary() {
        for mode in 0..11 {
            let (mut m, sites) = fixture(EXTRA);
            let s = &sites[0];
            let (b, exit) = (s.tests[9], s.exits[9]);
            let Term::CondBr(c, t, f) = m.term(b).unwrap() else {
                panic!()
            };
            let z = m.i32(0);
            match mode {
                0 => changed_arm(&mut m, s.extra.unwrap(), exit),
                1 | 2 | 10 => {
                    let ty = m.int(32);
                    let g = m.global("sentinel", ty, 3);
                    let target = if mode == 1 {
                        b
                    } else if mode == 2 {
                        exit
                    } else {
                        s.tail
                    };
                    m.store(target, g, z);
                }
                3 => {
                    m.select(s.tail, c, z, s.id);
                }
                4 => m.terminate(b, Term::CondBr(c, f, t)),
                5 => m.terminate(s.exits[4], Term::Br(t)),
                6 => {
                    let V::Inst(i) = c else { panic!() };
                    m.insts[i as usize].op = Op::Cmp(pred::EQ, s.id, z);
                }
                7 => {
                    let V::Inst(i) = s.flags else { panic!() };
                    let Op::Phi(arms) = &mut m.insts[i as usize].op else {
                        panic!()
                    };
                    let duplicate = arms[0].1;
                    arms[1].1 = duplicate;
                }
                8 => {
                    let ty = m.int(32);
                    m.global(NAME, ty, 3);
                }
                9 => {
                    let ty = m.int(32);
                    let p = m.phi(s.tail, ty);
                    m.set_phi(p, vec![(z, *s.tests.last().unwrap())]);
                }
                _ => unreachable!(),
            }
            let before = (m.inst_count(), m.globals.len(), m.reachable_graph());
            assert_eq!(rewrite(&mut m, EXTRA), None);
            assert_eq!(
                (m.inst_count(), m.globals.len(), m.reachable_graph()),
                before
            );
        }
    }

    #[test]
    fn material_flags_trial_scope_excludes_nested_retry_and_unwind_leaks() {
        let req = Request {
            program: SINGLE,
            policy: OptProfile::Auto,
        };
        assert_eq!(PHASE.get(), Phase::Idle);
        let caught = std::panic::catch_unwind(|| {
            scoped(req, || {
                let _own = enter(SINGLE, HwStage::Cs).unwrap();
                assert_eq!(PHASE.get(), Phase::Emitting);
                {
                    let _nested = enter(SINGLE, HwStage::Cs).unwrap();
                    assert_eq!(PHASE.get(), Phase::Nested);
                    assert!(scoped(req, || ()).is_none());
                }
                assert_eq!(PHASE.get(), Phase::Emitting);
                finish_form(|| {
                    SITES.set(Some(1));
                    vec![1, 2]
                });
                assert_eq!(verified(&[1, 2]), Some(1));
                assert_eq!(verified(&[1, 3]), None);
                finish_form(|| vec![1, 2]);
                assert_eq!(verified(&[1, 2]), None);
                panic!("unwind");
            });
        });
        assert!(caught.is_err());
        assert_eq!(PHASE.get(), Phase::Idle);
        assert!(REQUEST.get().is_none());
        assert!(RESULT.get().is_none());
        assert!(SITES.get().is_none());
    }
}
