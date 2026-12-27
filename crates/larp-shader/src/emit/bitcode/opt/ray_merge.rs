//! Offline siblings for two short-circuited accumulator updates and 24
//! weighting masks. The caller keeps the original bytes and validates each result.
use super::{Bin, Cast, MdDef, Module, Op, Term, TypeDef, V, for_each_operand, map_operands, pred};
use std::collections::{BTreeMap, BTreeSet};
use crate::emit::{
    self, HostShader, HwStage,
    by_hash::{self, OptProfile},
};
use std::cell::Cell;

const CS: u64 = 0x982f_3ccc_d5c0_4294;
const CONTROL: &str = "237ffe5096574649f6588ac353e1e0e6623f062ddcfc6a7fb061d407b5de6f82";

fn pinned(dx: &[u8]) -> bool {
    dx.len() == 42_456
        && dx.starts_with(b"DXBC")
        && dx[24..28] == 42_456u32.to_le_bytes()
        && blake3::Hasher::new()
            .update(&dx[..4])
            .update(&dx[20..])
            .finalize()
            .to_hex()
            .as_str()
            == CONTROL
}

struct Capture {
    control: blake3::Hash,
    candidate: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::emit) enum Method {
    Merge,
    Masks,
    Both,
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
    static METHOD: Cell<Method> = const { Cell::new(Method::Merge) };
    static PHASE: Cell<Phase> = const { Cell::new(Phase::Idle) };
    static RESULT: Cell<Option<Capture>> = const { Cell::new(None) };
}

fn scoped<T>(f: impl FnOnce() -> T) -> Option<T> {
    if PHASE.get() != Phase::Idle {
        return None;
    }
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            RESULT.set(None);
        }
    }
    RESULT.set(None);
    let _clear = Clear;
    Some(crate::with_translation_setting(&PHASE, Phase::Pending, f))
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
    if old == Phase::Pending {
        RESULT.set(None);
    }
    let ours = old == Phase::Pending && id == CS && stage == HwStage::Cs;
    PHASE.set(if ours { Phase::Emitting } else { Phase::Nested });
    Some(Emission(old))
}

fn qualified() -> bool {
    emit::host_max_wave() == 32
        && by_hash::srv_bias_policy(CS) == Some(OptProfile::NoHoistRemat)
        && !super::mesh_idle::busy()
        && !super::broad::busy()
}

pub(in crate::emit) fn requested(stage: HwStage) -> bool {
    if PHASE.get() != Phase::Emitting {
        return false;
    }
    // A discarded retry cannot authorize a later serialization.
    RESULT.set(None);
    stage == HwStage::Cs
        && !emit::lower::in_lane_pairs()
        && by_hash::current_hash() == CS
        && by_hash::current_opt_profile() == OptProfile::NoHoistRemat
        && emit::lower::srv_bias_context_clean()
        && qualified()
}

pub(in crate::emit) fn finish_form(f: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
    crate::with_translation_setting(&PHASE, Phase::Finishing, f)
}

pub(in crate::emit) fn observe(m: &mut Module, control: &[u8], parts: &[(&[u8; 4], &[u8])]) {
    if PHASE.get() != Phase::Finishing {
        return;
    }
    RESULT.set(None);
    if by_hash::current_hash() == CS
        && !emit::lower::in_lane_pairs()
        && pinned(control)
        && let Some(candidate) = alternate(m, parts)
    {
        RESULT.set(Some(Capture {
            control: blake3::hash(control),
            candidate,
        }));
    }
}

fn selected(control: &[u8]) -> Option<Vec<u8>> {
    let result = RESULT.take()?;
    (result.control == blake3::hash(control)).then_some(result.candidate)
}

pub(in crate::emit) fn candidate(
    container: &[u8],
    original: &HostShader,
    method: Method,
) -> Option<(HostShader, u32)> {
    if PHASE.get() != Phase::Idle
        || by_hash::current_hash() != 0
        || original.stage != HwStage::Cs
        || !pinned(&original.dxil)
        || emit::lower::in_lane_pairs()
        || !emit::supports_mesh_timing()
        || !emit::lower::srv_bias_context_clean()
        || !qualified()
        || emit::key::program_id(container) != CS
        || emit::translation_stage(container).ok()? != HwStage::Cs
    {
        return None;
    }
    let alt = crate::with_translation_setting(&METHOD, method, || {
        emit::with_postfx_strips(Default::default(), || {
            scoped(|| {
                let fresh = emit::translate(container).ok()?;
                let result = selected(&fresh.dxil)?;
                emit::trial_mesh::same_original(original, fresh).then_some(result)
            })?
        })
    })?;
    let mut host = original.clone();
    host.dxil = alt;
    use emit::FourCC;
    let a = emit::Container::parse(&original.dxil).ok()?;
    let b = emit::Container::parse(&host.dxil).ok()?;
    if a.version != b.version
        || a.size != original.dxil.len()
        || b.size != host.dxil.len()
        || a.parts.len() != b.parts.len()
        || a.parts.iter().filter(|p| p.fourcc == FourCC::DXIL).count() != 1
        || a.part(FourCC::DXIL)?.data == b.part(FourCC::DXIL)?.data
        || a.parts
            .iter()
            .zip(&b.parts)
            .any(|(p, q)| p.fourcc != q.fourcc || (p.fourcc != FourCC::DXIL && p.data != q.data))
        || !emit::trial_mesh::same_abi(original, &host)
    {
        return None;
    }
    Some((host, match method { Method::Merge => 2, Method::Masks => 24, Method::Both => 26 }))
}

fn alternate(m: &mut Module, parts: &[(&[u8; 4], &[u8])]) -> Option<Vec<u8>> {
    let (last, rest) = parts.split_last()?;
    let dx = last.1;
    if last.0 != b"DXIL"
        || dx.len() < 24
        || dx.len() % 4 != 0
        || dx[..4] != 0x50066u32.to_le_bytes()
        || dx[4..8] != u32::try_from(dx.len() / 4).ok()?.to_le_bytes()
        || &dx[8..12] != b"DXIL"
        || dx[12..16] != 0x106u32.to_le_bytes()
        || dx[16..20] != 16u32.to_le_bytes()
        || dx[20..24] != u32::try_from(dx.len() - 24).ok()?.to_le_bytes()
        || m.write().as_slice() != &dx[24..]
        || !rewrite(m, METHOD.get())
    {
        return None;
    }
    let bits = m.write();
    if bits.len() % 4 != 0 || bits.as_slice() == &dx[24..] {
        return None;
    }
    let size = u32::try_from(bits.len()).ok()?;
    let words = size.checked_add(24)? / 4;
    let mut updated = dx[..24].to_vec();
    updated[4..8].copy_from_slice(&words.to_le_bytes());
    updated[20..24].copy_from_slice(&size.to_le_bytes());
    updated.extend_from_slice(&bits);
    let mut changed = rest.to_vec();
    changed.push((b"DXIL", &updated));
    Some(emit::container::build(&changed))
}

fn require(ok: bool) -> Option<()> {
    ok.then_some(())
}

fn f32_const(m: &Module, v: V, expected: f32) -> bool {
    m.f32_value(v).map(f32::to_bits) == Some(expected.to_bits())
}

fn is_float(m: &Module, v: V) -> bool {
    matches!(m.types[m.type_of(v).0 as usize], TypeDef::Float)
}

fn mad(m: &Module, v: V) -> Option<[V; 3]> {
    let &[opcode, x, y, z] = m.call_args(v, "dx.op.tertiary.f32")? else { return None };
    require(m.int_k(opcode) == Some((32, 46)) && [v, x, y, z].iter().all(|&x| is_float(m, x)))?;
    Some([x, y, z])
}

fn incoming(m: &Module, phi: V, blocks: &[usize]) -> Option<Vec<V>> {
    let Op::Phi(arms) = m.op_of(phi)? else { return None };
    require(arms.len() == blocks.len())?;
    blocks.iter().map(|b| {
        let &(v, _) = arms.iter().find(|(_, from)| from == b)?;
        (m.type_of(v) == m.type_of(phi)).then_some(v)
    }).collect()
}

// Only allow this 13-result update. In particular, never hoist a texture
// access, lane operation, shared memory operation, divide, or comparison.
fn update(m: &Module, a: &[V]) -> Option<()> {
    require(a.len() == 28)?;
    let [_, two, one] = mad(m, a[0])?;
    require(f32_const(m, two, 2.0) && f32_const(m, one, 1.0))?;
    for i in [1, 3, 5, 7, 11, 13] {
        let &Op::Cast(Cast::Bitcast, bits) = m.op_of(a[i])? else { return None };
        require(matches!(m.types[m.type_of(bits).0 as usize], TypeDef::Int(32))
            && is_float(m, a[i]) && is_float(m, a[i + 1])
            && matches!(m.op_of(a[i + 1])?, Op::Bin(Bin::Mul | Bin::ExactMul, x, y)
                if *x == a[i] && *y == a[i]))?;
    }
    require(*m.op_of(a[9])? == Op::Bin(Bin::SDiv, one, a[0]) && is_float(m, a[9]))?;
    require(*m.op_of(a[10])? == Op::Cast(Cast::Bitcast, a[9])
        && matches!(m.types[m.type_of(a[10]).0 as usize], TypeDef::Int(32)))?;
    require(matches!(m.op_of(a[15])?, Op::Bin(Bin::Add | Bin::ExactAdd, x, y)
        if *x == a[9] && is_float(m, *y)))?;
    for (&v, (x, y)) in a[16..].iter().zip([
        (9, 1), (9, 3), (9, 5), (2, 9), (4, 9), (6, 9),
        (9, 7), (9, 11), (9, 13), (8, 9), (12, 9), (14, 9),
    ]) {
        let [u, w, _] = mad(m, v)?;
        require((u, w) == (a[x], a[y]))?;
    }
    Some(())
}

struct Site {
    blocks: [usize; 9],
    first: V,
    skip: V,
    test_cast: u32,
    original_bits: V,
    rows: Vec<(V, V, V)>,
}

fn values(ids: &[u32]) -> Vec<V> {
    ids.iter().map(|&i| V::Inst(i)).collect()
}

fn site(m: &Module, head: usize, preds: &[Vec<usize>], live: &[bool], strict: &[bool]) -> Option<Site> {
    let Term::CondBr(first, main, empty) = m.term(head)? else { return None };
    let body = |b: usize| m.blocks[b].body.as_slice();
    if body(main).len() != 28 || !body(empty).is_empty() { return None; }
    let Term::Br(mid) = m.term(main)? else { return None };
    let Term::CondBr(repeated, done, extra) = m.term(mid)? else { return None };
    let Term::CondBr(skip, bypass, other) = m.term(extra)? else { return None };
    let Term::Br(join) = m.term(other)? else { return None };
    let blocks = [head, main, empty, mid, done, extra, bypass, other, join];
    require(blocks.iter().copied().collect::<BTreeSet<_>>().len() == blocks.len()
        && first == repeated && m.term(empty)? == Term::Br(mid)
        && m.term(done)? == Term::Br(join) && m.term(bypass)? == Term::Br(join)
        && [mid, done, bypass].iter().all(|&b| body(b).is_empty())
        && body(other).len() == 27 && body(extra).len() == 5)?;
    let from = |b: usize, parents: &[usize]| preds[b].len() == parents.len()
        && parents.iter().all(|p| preds[b].contains(p));
    require(from(main, &[head]) && from(empty, &[head]) && from(mid, &[main, empty])
        && from(done, &[mid]) && from(extra, &[mid]) && from(bypass, &[extra])
        && from(other, &[extra]) && from(join, &[done, bypass, other]))?;
    let phis = |b: usize| m.blocks[b].phis.iter().copied()
        .filter(|&i| live[i as usize]).map(V::Inst).collect::<Vec<_>>();
    require([main, empty, done, extra, bypass, other].iter().all(|&b| phis(b).is_empty()))?;
    let mid_phis = phis(mid);
    let final_phis = phis(join);
    require(mid_phis.len() == 15 && final_phis.len() == 13)?;

    let h = values(body(head));
    let &[.., threshold, sat, check] = h.as_slice() else { return None };
    let [_, neg_two, one] = mad(m, threshold)?;
    let &[op, input] = m.call_args(sat, "dx.op.unary.f32")? else { return None };
    let &Op::Cmp(pred::OLT, zero, rhs) = m.op_of(first)? else { return None };
    require(first == check && rhs == sat && f32_const(m, zero, 0.0)
        && f32_const(m, neg_two, -2.0) && f32_const(m, one, 1.0)
        && m.int_k(op) == Some((32, 7)) && input == threshold)?;
    let a = values(body(main));
    update(m, &a)?;
    let d = values(body(other));
    let e = values(body(extra));
    let &Op::Cmp(pred::OLT, limit, x) = m.op_of(e[1])? else { return None };
    let &Op::Cmp(pred::OLT, check_limit, y) = m.op_of(e[2])? else { return None };
    let &Op::Bin(Bin::Xor, combined, truth) = m.op_of(e[4])? else { return None };
    require(*m.op_of(e[0])? == Op::Cast(Cast::Bitcast, mid_phis[13])
        && x == e[0] && check_limit == limit && is_float(m, y)
        && *m.op_of(e[3])? == Op::Bin(Bin::And, e[2], e[1])
        && combined == e[3] && m.int_k(truth) == Some((1, 1)) && skip == e[4])?;

    // No local value may escape, including via a loop-carried phi or an
    // unrelated branch. Incoming old values must dominate both paths.
    let local = a.iter().chain(&d).chain(&e).chain(&mid_phis)
        .copied().collect::<BTreeSet<_>>();
    require(!local.contains(&limit) && !local.contains(&y))?;
    let uses_any = |id: u32, set: &BTreeSet<V>| {
        let mut used = false;
        for_each_operand(&m.insts[id as usize].op, |v| used |= set.contains(&v));
        used
    };
    for (b, block) in m.blocks.iter().enumerate() {
        if blocks[1..8].contains(&b) { continue; }
        if block.body.iter().any(|&i| uses_any(i, &local))
            || (b != join && block.phis.iter().any(|&i| live[i as usize] && uses_any(i, &local)))
            || matches!(block.term, Some(Term::CondBr(v, ..)) if local.contains(&v))
        {
            return None;
        }
    }
    require(!m.mds.iter().any(|md| matches!(md, MdDef::Value(_, v) if local.contains(v))))?;
    let mut forbidden = local.clone();
    for &id in body(main) {
        require(!uses_any(id, &forbidden))?;
        if V::Inst(id) != a[10] { forbidden.remove(&V::Inst(id)); }
    }

    // The duplicate update runs only when the repeated predicate is false.
    // Every merge value read there must be its original empty-edge input.
    let mut rename = BTreeMap::new();
    let mut taken = Vec::new();
    for &phi in &mid_phis {
        let old_and_new = incoming(m, phi, &[empty, main])?;
        require(!local.contains(&old_and_new[0]))?;
        rename.insert(phi, old_and_new[0]);
        taken.push(old_and_new[1]);
    }
    require(taken[13] == a[10] && taken[14] == a[2]
        && mad(m, a[0])?[0] == rename[&mid_phis[14]]
        && taken[..13].iter().copied().collect::<BTreeSet<_>>()
            == a[15..].iter().copied().collect::<BTreeSet<_>>())?;
    for (i, &id) in body(other).iter().enumerate() {
        let src = body(main)[if i < 10 { i } else { i + 1 }];
        let inst = &m.insts[id as usize];
        let retained = &m.insts[src as usize];
        let mut op = inst.op.clone();
        let mut legal = true;
        map_operands(&mut op, |v| {
            legal &= !local.contains(&v) || rename.contains_key(&v);
            rename.get(&v).copied().unwrap_or(v)
        });
        require(legal && op == retained.op && inst.ty == retained.ty
            && (!m.fast_fp || !matches!(op, Op::Bin(..)) || strict[id as usize] == strict[src as usize]))?;
        rename.insert(V::Inst(id), V::Inst(src));
    }
    let mut rows = Vec::new();
    for (i, &phi) in final_phis.iter().enumerate() {
        let incoming = incoming(m, phi, &[done, bypass, other])?;
        require(is_float(m, phi) && incoming[0] == mid_phis[i] && incoming[1] == mid_phis[i]
            && d.contains(&incoming[2]) && rename.get(&incoming[2]) == Some(&taken[i]))?;
        rows.push((phi, rename[&mid_phis[i]], taken[i]));
    }
    Some(Site { blocks, first, skip, test_cast: body(extra)[0],
        original_bits: rename[&mid_phis[13]], rows })
}

impl Site {
    fn apply(self, m: &mut Module) {
        let [head, main, empty, mid, done, extra, bypass, other, join] = self.blocks;
        // C true skips the secondary check exactly as before. C false uses
        // the original bits and the original ordered comparisons. Execute
        // the same arithmetic once only for lanes taking either update.
        m.terminate(head, Term::CondBr(self.first, empty, extra));
        m.insts[self.test_cast as usize].op = Op::Cast(Cast::Bitcast, self.original_bits);
        m.terminate(extra, Term::Br(mid));
        m.blocks[mid].phis.clear();
        let bit = m.int(1);
        let no = m.bool(false);
        let skip = m.phi(mid, bit);
        m.set_phi(skip, vec![(no, empty), (self.skip, extra)]);
        m.terminate(mid, Term::CondBr(skip, bypass, main));
        m.blocks[main].body.remove(10);
        m.terminate(main, Term::Br(join));
        for (phi, old, new) in self.rows {
            m.set_phi(phi, vec![(new, main), (old, bypass)]);
        }
        for retired in [done, other] {
            m.blocks[retired].phis.clear();
            m.blocks[retired].body.clear();
            m.terminate(retired, Term::Ret);
        }
    }
}

// Each decoded weight is selected by four previously computed comparisons.
// A and B are the existing i1 pair. Z(C) & S(A & B) is 0 or 1. Negating
// it gives 0 or all bits set. Z(D) & that mask is 0 or 1. An equal-zero
// test selects the original weight if any input is false, else exactly +1.
// The same result needs only two i1 ANDs and reversed arms after the pair.
struct Mask {
    block: usize,
    retire: [u32; 5],
    inner: u32,
    outer: u32,
    dest: u32,
    c: V,
    pair: V,
    d: V,
    weight: V,
    one: V,
}

fn id_of(v: V) -> Option<u32> {
    match v { V::Inst(i) => Some(i), _ => None }
}

fn formed(m: &Module, v: V, bits: u64) -> Option<V> {
    let &Op::Select(c, yes, no) = m.op_of(v)? else { return None };
    require(m.int_k(yes) == Some((32, bits)) && m.int_k(no) == Some((32, 0))
        && matches!(m.types[m.type_of(c).0 as usize], TypeDef::Int(1)))?;
    Some(c)
}

fn mask(m: &Module, block: usize, dest: u32) -> Option<Mask> {
    let &Op::Select(test, weight, one) = m.op_of(V::Inst(dest))? else { return None };
    if !is_float(m, weight) || !f32_const(m, one, 1.0) { return None; }
    let &Op::Cmp(pred::EQ, zero, outer) = m.op_of(test)? else { return None };
    let &Op::Bin(Bin::And, zd, neg) = m.op_of(outer)? else { return None };
    let &Op::Bin(Bin::Sub, zero2, inner) = m.op_of(neg)? else { return None };
    let &Op::Bin(Bin::And, zc, sx) = m.op_of(inner)? else { return None };
    require(m.int_k(zero) == Some((32, 0)) && m.int_k(zero2) == Some((32, 0)))?;
    let d = formed(m, zd, 1)?;
    let c = formed(m, zc, 1)?;
    let pair = formed(m, sx, u32::MAX as u64)?;
    let &Op::Bin(Bin::And, a, b) = m.op_of(pair)? else { return None };
    let &Op::Cmp(pred::OEQ, plus_zero, actual) = m.op_of(a)? else { return None };
    require(f32_const(m, plus_zero, 0.0) && actual == weight)?;
    for v in [b, c, d] {
        let &Op::Cmp(pred::OGT, threshold, sample) = m.op_of(v)? else { return None };
        require(f32_const(m, threshold, 0.05) && is_float(m, sample))?;
    }
    Some(Mask {
        block,
        retire: [id_of(zd)?, id_of(zc)?, id_of(sx)?, id_of(neg)?, id_of(test)?],
        inner: id_of(inner)?, outer: id_of(outer)?, dest,
        c, pair, d, weight, one,
    })
}

fn masks(m: &Module, rpo: &[usize], live: &[bool]) -> Option<Vec<Mask>> {
    let mut uses = vec![0usize; m.insts.len()];
    let mut owner = vec![usize::MAX; m.insts.len()];
    let mut mark = |v: V| {
        if let V::Inst(i) = v { uses[i as usize] += 1; }
    };
    let mut found = Vec::new();
    for &b in rpo {
        let block = &m.blocks[b];
        for &id in block.phis.iter().filter(|&&id| live[id as usize]).chain(&block.body) {
            owner[id as usize] = b;
            for_each_operand(&m.insts[id as usize].op, &mut mark);
        }
        if let Some(Term::CondBr(c, ..)) = block.term { mark(c); }
        for &i in &block.body {
            if let Some(row) = mask(m, b, i) { found.push(row); }
        }
    }
    for md in &m.mds {
        if let MdDef::Value(_, v) = md { mark(*v); }
    }
    let mut seen = BTreeSet::new();
    let mut groups = BTreeMap::<usize, usize>::new();
    for row in &found {
        *groups.entry(row.block).or_default() += 1;
        for &v in row.retire.iter().chain([&row.inner, &row.outer]) {
            require(uses[v as usize] == 1 && owner[v as usize] == row.block && seen.insert(v))?;
        }
        require(seen.insert(row.dest))?;
    }
    require(groups.len() == 6 && groups.values().all(|&size| size == 4) && found.len() == 24)?;
    Some(found)
}

impl Mask {
    fn apply(self, m: &mut Module) {
        let bit = m.int(1);
        m.insts[self.inner as usize].ty = bit;
        m.insts[self.inner as usize].op = Op::Bin(Bin::And, self.c, self.pair);
        m.insts[self.outer as usize].ty = bit;
        m.insts[self.outer as usize].op = Op::Bin(Bin::And, self.d, V::Inst(self.inner));
        m.insts[self.dest as usize].op = Op::Select(V::Inst(self.outer), self.one, self.weight);
        m.blocks[self.block].body.retain(|id| !self.retire.contains(id));
    }
}

fn rewrite(m: &mut Module, method: Method) -> bool {
    if m.blocks.is_empty() { return false; }
    let before = m.usage();
    let strict = m.strict_fp_insts();
    let live = m.live();
    let (rpo, preds) = m.reachable_graph();
    let mut sites: Vec<Site> = Vec::new();
    if method != Method::Masks {
        sites = rpo.iter().filter_map(|&b| site(m, b, &preds, &live, &strict)).collect();
        let [first, second] = sites.as_slice() else { return false };
        if first.blocks.iter().any(|b| second.blocks.contains(b)) { return false; }
    }
    if method != Method::Merge {
        let Some(rows) = masks(m, &rpo, &live) else { return false };
        if rows.iter().any(|r| sites.iter().any(|s| s.blocks.contains(&r.block))) { return false; }
        for row in rows { row.apply(m); }
    }
    let retired_blocks = sites.len() * 2;
    for found in sites { found.apply(m); }
    // This module belongs to the uncached sibling only. Even a late
    // rejection discards it and leaves the original serialization intact.
    let (remaining, _) = m.reachable_graph();
    let after = m.strict_fp_insts();
    remaining.len() + retired_blocks == rpo.len() && before == m.usage()
        && (!m.fast_fp || remaining.iter().all(|&b| m.blocks[b].body.iter().all(|&i| {
            let inst = &m.insts[i as usize];
            !matches!(inst.op, Op::Bin(..)) || !is_float(m, V::Inst(i))
                || strict[i as usize] == after[i as usize]
        })))
}


#[cfg(test)]
mod tests {
    use super::*;

    fn weight(m: &mut Module, b: usize, raw: u32) -> (V, V) {
        let value = m.f32(raw);
        let zero = m.f32(0);
        let one = m.f32(1f32.to_bits());
        let threshold = m.f32(0.05f32.to_bits());
        let a = m.cmp(b, pred::OEQ, zero, value);
        let x = m.cmp(b, pred::OGT, threshold, one);
        let y = m.cmp(b, pred::OGT, threshold, zero);
        let z = m.cmp(b, pred::OGT, threshold, value);
        let pair = m.bin(b, Bin::And, a, x);
        let word = m.i32(u32::MAX);
        let off = m.i32(0);
        let on = m.i32(1);
        let mask = m.select(b, pair, word, off);
        let c = m.select(b, y, on, off);
        let d = m.select(b, z, on, off);
        let low = m.bin(b, Bin::And, c, mask);
        let neg = m.bin(b, Bin::Sub, off, low);
        let all = m.bin(b, Bin::And, d, neg);
        let test = m.cmp(b, pred::EQ, off, all);
        (m.select(b, test, value, one), all)
    }

    fn mask_fixture() -> (Module, Vec<(V, V)>) {
        let mut m = Module::default();
        m.fast_fp = true;
        let mut out = Vec::new();
        for i in 0..6 {
            let b = m.new_block();
            if i > 0 { m.terminate(b - 1, Term::Br(b)); }
            for raw in [0, 0x8000_0000, 1, 0x7fc0_0001] {
                out.push(weight(&mut m, b, raw));
            }
            m.terminate(b, Term::Ret);
        }
        (m, out)
    }

    #[test]
    fn ray_masks_retain_bits_and_reject_external_consumers() {
        let (mut m, out) = mask_fixture();
        let before: usize = m.blocks.iter().map(|b| b.body.len()).sum();
        assert!(rewrite(&mut m, Method::Masks));
        let after: usize = m.blocks.iter().map(|b| b.body.len()).sum();
        assert_eq!(before - after, 120);
        for (i, &(dest, all)) in out.iter().enumerate() {
            let &Op::Select(c, yes, no) = m.op_of(dest).unwrap() else { panic!() };
            assert_eq!(all, c);
            assert!(f32_const(&m, yes, 1.0));
            assert_eq!(m.f32_value(no).unwrap().to_bits(), [0, 0x8000_0000, 1, 0x7fc0_0001][i % 4]);
            assert!(matches!(m.op_of(c), Some(Op::Bin(Bin::And, ..))));
            assert!(matches!(m.types[m.type_of(c).0 as usize], TypeDef::Int(1)));
        }
        let (mut m, out) = mask_fixture();
        let prior = m.op_of(out[0].0).unwrap().clone();
        let _ = m.bin(5, Bin::Or, out[23].1, out[23].1);
        assert!(!rewrite(&mut m, Method::Masks));
        assert_eq!(m.op_of(out[0].0), Some(&prior));
        let (mut m, out) = mask_fixture();
        let c = id_of(out[23].1).unwrap();
        let Op::Bin(op, ..) = &mut m.insts[c as usize].op else { panic!() };
        *op = Bin::Or;
        assert!(!rewrite(&mut m, Method::Masks));
    }

    fn arithmetic(m: &mut Module, b: usize, mad: V, seed: V, old: &[V], first: bool)
        -> (Vec<V>, Option<V>, V)
    {
        let f = m.float();
        let i = m.int(32);
        let code = m.i32(46);
        let one = m.f32(1f32.to_bits());
        let two = m.f32(2f32.to_bits());
        let denom = m.call(b, mad, vec![code, seed, two, one]);
        let mut inputs = Vec::new();
        let mut reciprocal = None;
        let mut bits = None;
        for k in 0..6 {
            if k == 4 {
                let inv = m.bin(b, Bin::SDiv, one, denom);
                reciprocal = Some(inv);
                if first { bits = Some(m.cast(b, Cast::Bitcast, inv, i)); }
            }
            let raw = m.i32(0x3f00_0000 + k);
            let value = m.cast(b, Cast::Bitcast, raw, f);
            let square = m.bin(b, Bin::Mul, value, value);
            inputs.push((value, square));
        }
        let q = reciprocal.unwrap();
        let mut out = vec![m.bin(b, Bin::Add, q, old[0])];
        for chunk in inputs.chunks_exact(3) {
            for &(v, _) in chunk {
                out.push(m.call(b, mad, vec![code, q, v, old[out.len()]]));
            }
            for &(_, v) in chunk {
                out.push(m.call(b, mad, vec![code, v, q, old[out.len()]]));
            }
        }
        (out, bits, inputs[0].1)
    }

    fn fixture_site(m: &mut Module, constant: bool) -> [usize; 9] {
        let blocks = std::array::from_fn(|_| m.new_block());
        let [head, a, e, mid, done, extra, bypass, d, join] = blocks;
        let f = m.float();
        let i = m.int(32);
        let tri_ty = m.func_ty(f, vec![i, f, f, f]);
        let unary_ty = m.func_ty(f, vec![i, f]);
        let mad = m.function("dx.op.tertiary.f32", tri_ty, None, false);
        let sat = m.function("dx.op.unary.f32", unary_ty, None, false);
        let zero = m.f32(0);
        let one = m.f32(1f32.to_bits());
        let neg_two = m.f32((-2f32).to_bits());
        let code = m.i32(46);
        let saturate = m.i32(7);
        let raw = m.i32(1);
        let yes = m.bool(true);
        let old: Vec<_> = (0..13).map(|x| m.f32(x)).collect();
        // The captured seed is itself an FMad. A literal 1.0 lets the
        // strict-FP analysis prove finiteness on just the first edge.
        let initial = if constant { one } else {
            m.call(head, mad, vec![code, one, one, zero])
        };
        let value = m.call(head, mad, vec![code, one, neg_two, one]);
        let limited = m.call(head, sat, vec![saturate, value]);
        let first = m.cmp(head, pred::OLT, zero, limited);
        m.terminate(head, Term::CondBr(first, a, e));
        let (new, bits, square) = arithmetic(m, a, mad, initial, &old, true);
        m.terminate(e, Term::Br(mid));
        m.terminate(a, Term::Br(mid));
        let mut rows = Vec::new();
        for (&v, &w) in old.iter().zip(&new) {
            let phi = m.phi(mid, f);
            m.set_phi(phi, vec![(v, e), (w, a)]);
            rows.push(phi);
        }
        let source = m.phi(mid, i);
        m.set_phi(source, vec![(raw, e), (bits.unwrap(), a)]);
        let seed = m.phi(mid, f);
        m.set_phi(seed, vec![(initial, e), (square, a)]);
        m.terminate(mid, Term::CondBr(first, done, extra));
        m.terminate(done, Term::Br(join));
        let from_bits = m.cast(extra, Cast::Bitcast, source, f);
        let p = m.cmp(extra, pred::OLT, one, from_bits);
        let q = m.cmp(extra, pred::OLT, one, zero);
        let both = m.bin(extra, Bin::And, q, p);
        let skip = m.bin(extra, Bin::Xor, both, yes);
        m.terminate(extra, Term::CondBr(skip, bypass, d));
        m.terminate(bypass, Term::Br(join));
        let (alt, _, _) = arithmetic(m, d, mad, seed, &rows, false);
        m.terminate(d, Term::Br(join));
        for (&x, &y) in rows.iter().zip(&alt) {
            let phi = m.phi(join, f);
            m.set_phi(phi, vec![(x, done), (x, bypass), (y, d)]);
            m.cast(join, Cast::Bitcast, phi, i);
        }
        m.terminate(join, Term::Ret);
        blocks
    }

    fn two_sites() -> (Module, [usize; 9], [usize; 9]) {
        let mut m = Module::default();
        m.fast_fp = true;
        let first = fixture_site(&mut m, false);
        let second = fixture_site(&mut m, false);
        m.terminate(first[8], Term::Br(second[0]));
        (m, first, second)
    }

    #[test]
    fn ray_merge_rejects_mixed_strict_fp_before_rewriting_the_other_site() {
        let mut m = Module::default();
        m.fast_fp = true;
        let a = fixture_site(&mut m, false);
        let b = fixture_site(&mut m, true);
        m.terminate(a[8], Term::Br(b[0]));
        let strict = m.strict_fp_insts();
        assert_ne!(strict[m.blocks[b[1]].body[15] as usize],
                   strict[m.blocks[b[7]].body[14] as usize]);
        let before = m.term(a[0]);
        assert!(!rewrite(&mut m, Method::Merge));
        assert_eq!(before, m.term(a[0]));
    }

    #[test]
    fn ray_merge_preserves_both_guards_and_keeps_one_update_per_site() {
        let (mut m, a, b) = two_sites();
        assert!(rewrite(&mut m, Method::Merge));
        let rpo = m.reachable_graph().0;
        assert_eq!(rpo.len(), 14);
        for [head, main, empty, mid, done, extra, bypass, other, join] in [a, b] {
            assert!(!rpo.contains(&other) && !rpo.contains(&done));
            assert!(matches!(m.term(head), Some(Term::CondBr(_, e, x)) if e == empty && x == extra));
            assert_eq!(m.term(extra), Some(Term::Br(mid)));
            assert_eq!(m.blocks[main].body.len(), 27);
            assert_eq!(m.blocks[mid].phis.len(), 1);
            assert_eq!(m.blocks[join].phis.len(), 13);
            let skip = V::Inst(m.blocks[mid].phis[0]);
            assert_eq!(m.term(mid), Some(Term::CondBr(skip, bypass, main)));
            let bools = incoming(&m, skip, &[empty, extra]).unwrap();
            assert_eq!(m.int_k(bools[0]), Some((1, 0)));
            assert_eq!(bools[1], V::Inst(m.blocks[extra].body[4]));
            for &id in &m.blocks[join].phis {
                assert_eq!(incoming(&m, V::Inst(id), &[main, bypass]).unwrap().len(), 2);
            }
        }
    }

    #[test]
    fn ray_merge_rejects_data_guard_and_ownership_drift_before_either_site_changes() {
        for kind in 0..5 {
            let (mut m, first, second) = two_sites();
            let [_, a, _, mid, _, _, _, d, join] = second;
            let before = m.term(first[0]);
            match kind {
                0 => {
                    let id = m.blocks[d].body[3];
                    let wrong = m.i32(0);
                    m.insts[id as usize].op = Op::Cast(Cast::Bitcast, wrong);
                }
                1 => {
                    let Term::CondBr(_, t, f) = m.term(mid).unwrap() else { panic!() };
                    let wrong = m.bool(true);
                    m.terminate(mid, Term::CondBr(wrong, t, f));
                }
                2 => {
                    let value = V::Inst(m.blocks[mid].phis[1]);
                    let i = m.int(32);
                    m.cast(join, Cast::Bitcast, value, i);
                }
                3 => {
                    let id = m.blocks[join].phis[0];
                    let wrong = V::Inst(m.blocks[d].body[19]);
                    let Op::Phi(arms) = &mut m.insts[id as usize].op else { panic!() };
                    arms[2].0 = wrong;
                }
                _ => {
                    let zero = m.i32(0);
                    let i = m.int(32);
                    let ptr = m.global("sink", i, 3);
                    m.store(a, ptr, zero);
                }
            }
            assert!(!rewrite(&mut m, Method::Merge));
            assert_eq!(m.term(first[0]), before);
        }
    }

    #[test]
    fn ray_methods_are_isolated() {
        assert!(!pinned(&[]));
        assert!(!pinned(&vec![0; 42_456]));
        assert!(scoped(|| {
            let _outer = enter(CS, HwStage::Cs);
            assert_eq!(PHASE.get(), Phase::Emitting);
            assert!(scoped(|| ()).is_none());
            {
                let _inner = enter(CS, HwStage::Cs);
                assert_eq!(PHASE.get(), Phase::Nested);
            }
            RESULT.set(Some(Capture { control: blake3::hash(b"control"), candidate: vec![1] }));
            assert!(selected(b"wrong").is_none());
            assert!(selected(b"control").is_none());
        }).is_some());
        assert_eq!(PHASE.get(), Phase::Idle);
        let (mut m, a, _) = two_sites();
        let original = m.term(a[0]);
        assert!(!rewrite(&mut m, Method::Both));
        assert_eq!(m.term(a[0]), original);
        let (mut m, _) = mask_fixture();
        assert!(!rewrite(&mut m, Method::Both));
    }
}
