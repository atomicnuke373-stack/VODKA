//! Private comparison for a single paired-wave compute image. Observe
//! the unmodified serialization, then construct a separate validated sibling.
//! Never change normal translation, forced-wave fallbacks or the shader cache.
use super::{Attr, Bin, MdDef, Module, Op, Term, TypeDef, V, for_each_operand, pred};
use crate::emit::{
    self, HostShader, HwStage,
    by_hash::{self, OptProfile},
};
use std::cell::Cell;

const CS: u64 = 0xbe6c_e5d8_49d5_1127;
const CONTROL: &str = "8f81716f6426f34634cfe5c1df5d1bbcd48050289a1d9907d86dc1af6e026bb8";
const NAME: &str = "trial_paired_ladder";
const VOTE: &str = "dx.op.waveAllTrue";
const ORDER: [usize; 26] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 28, 29, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,
];
const TABLE: [u32; 32] = [
    0, 1, 4, 2, 64, 16, 128, 8, 4096, 512, 16384, 32768, 98304, 5, 32769, 98305, 3, 4097, 12, 44,
    10, 1058, 1570, 576, 32832, 33280, 135168, 135184, 262144, 8224, 0, 0,
];

fn pinned(dx: &[u8]) -> bool {
    dx.len() == 348_120
        && dx.starts_with(b"DXBC")
        && dx[24..28] == 348_120u32.to_le_bytes()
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
    crate::paired_shadows()
        && emit::host_max_wave() == 32
        && by_hash::srv_bias_policy(CS) == Some(OptProfile::NoHoistWide)
        && !super::mesh_idle::busy()
        && !super::broad::busy()
}

pub(in crate::emit) fn requested(stage: HwStage) -> bool {
    if PHASE.get() != Phase::Emitting {
        return false;
    }
    // A discarded attempt cannot authorize its replacement. The physical
    // wave is 32. During pairing host_uses_wave32() deliberately reports
    // false for the logical 64-lane program, so check the pair scope.
    RESULT.set(None);
    stage == HwStage::Cs
        && emit::lower::in_lane_pairs()
        && by_hash::current_hash() == CS
        && by_hash::current_opt_profile() == OptProfile::NoHoistWide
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
        && emit::lower::in_lane_pairs()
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
    let alt = emit::with_postfx_strips(Default::default(), || {
        scoped(|| {
            let fresh = emit::translate(container).ok()?;
            let result = selected(&fresh.dxil)?;
            emit::trial_mesh::same_original(original, fresh).then_some(result)
        })?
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
    Some((host, 2))
}

fn alternate(m: &mut Module, parts: &[(&[u8; 4], &[u8])]) -> Option<Vec<u8>> {
    // Emission recomputes strict flags from the final use graph. Even an
    // integer-only rewrite cannot change surviving floating-point flags.
    let strict = m.fast_fp.then(|| m.strict_fp_insts());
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
        || !rewrite(m)
    {
        return None;
    }
    if let Some(before) = strict {
        let after = m.strict_fp_insts();
        if before
            .iter()
            .zip(&after)
            .enumerate()
            .any(|(i, (was, now))| {
                let inst = &m.insts[i];
                was != now
                    && matches!(m.types[inst.ty.0 as usize], TypeDef::Float)
                    && matches!(inst.op, Op::Bin(..))
            })
        {
            return None;
        }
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

#[derive(Clone, Copy)]
struct Input {
    active: V,
    key: V,
    flags: V,
    aux: V,
}

struct Site {
    head: usize,
    keep: usize,
    interior: Vec<usize>,
    join: usize,
    rows: [u32; 4],
    pair: [Input; 2],
    dynamic: bool,
}

fn word(m: &Module, v: V, n: u32) -> bool {
    m.int_k(v) == Some((32, u64::from(n)))
}

fn local(prefix: &[u32], v: V) -> bool {
    matches!(v, V::Inst(i) if prefix.contains(&i))
}

// The two keys in each pair come directly from the same corresponding
// activity bit that gates the ladder. The inactive key may be arbitrary.
fn input(m: &Module, prefix: &[u32], cmp: u32, flags: V, aux: V, dynamic: bool) -> Option<Input> {
    let Op::Cmp(pred::NE, zero, key) = m.insts[cmp as usize].op else {
        return None;
    };
    let Op::Select(active, masked, old) = *m.op_of(key)? else {
        return None;
    };
    let Op::Bin(Bin::And, mask, raw) = *m.op_of(masked)? else {
        return None;
    };
    if !word(m, zero, 0)
        || !word(m, mask, 31)
        || !local(prefix, key)
        || !local(prefix, masked)
        || !matches!(active, V::Inst(_))
        || m.int_bits(m.type_of(active)) != Some(1)
        || [raw, masked, old, key, flags, aux]
            .iter()
            .any(|&v| m.int_bits(m.type_of(v)) != Some(32))
    {
        return None;
    }
    if dynamic {
        let Op::Select(live, clear, prior) = *m.op_of(flags)? else {
            return None;
        };
        if !local(prefix, flags)
            || !local(prefix, aux)
            || !matches!(old, V::Inst(_))
            || !matches!(prior, V::Inst(_))
            || m.int_bits(m.type_of(prior)) != Some(32)
            || live != active
            || !word(m, clear, 0)
        {
            return None;
        }
    } else if !word(m, old, 0) || !word(m, flags, 0) || !word(m, aux, 0) {
        return None;
    }
    Some(Input {
        active,
        key,
        flags,
        aux,
    })
}

// Consume the complete typed instruction stream of every removed segment.
// No opcode, call, branch, lane, constant or intermediate use is a wildcard.
struct Cursor<'a> {
    m: &'a Module,
    rest: &'a [u32],
}

impl Cursor<'_> {
    fn take(&mut self, bits: u32) -> Option<V> {
        let (&i, rest) = self.rest.split_first()?;
        self.rest = rest;
        let v = V::Inst(i);
        (self.m.int_bits(self.m.type_of(v)) == Some(bits)).then_some(v)
    }

    fn exact(&mut self, bits: u32, op: Op) -> Option<V> {
        let v = self.take(bits)?;
        (self.m.op_of(v)? == &op).then_some(v)
    }

    fn cmp(&mut self, cond: u8, n: u32, key: V) -> Option<V> {
        let v = self.take(1)?;
        let Op::Cmp(p, literal, input) = *self.m.op_of(v)? else {
            return None;
        };
        (p == cond && input == key && word(self.m, literal, n)).then_some(v)
    }

    fn literal(&mut self, flag: V, n: u32, prior: V) -> Option<V> {
        let v = self.take(32)?;
        let Op::Select(c, value, prev) = *self.m.op_of(v)? else {
            return None;
        };
        (flag == c && prior == prev && word(self.m, value, n)).then_some(v)
    }

    fn and(&mut self, x: V, y: V) -> Option<V> {
        self.exact(1, Op::Bin(Bin::And, x, y))
    }

    fn inverse(&mut self, x: V) -> Option<V> {
        let v = self.take(1)?;
        let Op::Bin(Bin::Xor, y, one) = *self.m.op_of(v)? else {
            return None;
        };
        (x == y && self.m.int_k(one) == Some((1, 1))).then_some(v)
    }

    fn vote(&mut self, predicate: V, branch: V) -> Option<()> {
        let v = self.take(1)?;
        let &[op, cond] = self.m.call_args(v, VOTE)? else {
            return None;
        };
        (self.rest.is_empty() && v == branch && predicate == cond && word(self.m, op, 114))
            .then_some(())
    }

    fn tail(&mut self, k: [V; 2], p: [V; 2], f: [V; 2], a: [V; 2]) -> Option<[V; 4]> {
        let f24 = [
            self.literal(p[0], 32832, f[0])?,
            self.literal(p[1], 32832, f[1])?,
        ];
        let ne24 = [self.cmp(pred::NE, 24, k[0])?, self.cmp(pred::NE, 24, k[1])?];
        let q = [self.and(ne24[0], p[0])?, self.and(ne24[1], p[1])?];
        let f25 = [
            self.literal(q[0], 33280, f24[0])?,
            self.literal(q[1], 33280, f24[1])?,
        ];
        let ne25 = [self.cmp(pred::NE, 25, k[0])?, self.cmp(pred::NE, 25, k[1])?];
        let eq27 = [self.cmp(pred::EQ, 27, k[0])?, self.cmp(pred::EQ, 27, k[1])?];
        let r = [self.and(ne25[0], q[0])?, self.and(ne25[1], q[1])?];
        let mut v = eq27;
        for h in 0..2 {
            v[h] = self.take(32)?;
            let Op::Select(c, yes, no) = *self.m.op_of(v[h])? else {
                return None;
            };
            if c != eq27[h] || !word(self.m, yes, 135184) || !word(self.m, no, 0) {
                return None;
            }
        }
        let aux = [
            self.exact(32, Op::Select(r[0], v[0], a[0]))?,
            self.exact(32, Op::Select(r[1], v[1], a[1]))?,
        ];
        let ne26 = [self.cmp(pred::NE, 26, k[0])?, self.cmp(pred::NE, 26, k[1])?];
        for h in 0..2 {
            let out = self.take(32)?;
            let Op::Select(c, yes, no) = *self.m.op_of(out)? else {
                return None;
            };
            if c != ne26[h] || yes != v[h] || !word(self.m, no, 135168) {
                return None;
            }
            v[h] = out;
        }
        let flags = [
            self.exact(32, Op::Select(r[0], v[0], f25[0]))?,
            self.exact(32, Op::Select(r[1], v[1], f25[1]))?,
        ];
        self.rest
            .is_empty()
            .then_some([aux[0], aux[1], flags[0], flags[1]])
    }
}

fn vote_declaration(m: &Module) -> bool {
    let mut matches = m.funcs.iter().filter(|f| f.name == VOTE);
    let Some(f) = matches.next() else {
        return false;
    };
    let TypeDef::Func(ret, params) = &m.types[f.ty.0 as usize] else {
        return false;
    };
    matches.next().is_none()
        && !f.body
        && f.attr == Some(Attr::NoUnwind)
        && m.int_bits(*ret) == Some(1)
        && params.len() == 2
        && m.int_bits(params[0]) == Some(32)
        && m.int_bits(params[1]) == Some(1)
}

fn incoming(m: &Module, row: u32, edge: usize) -> Option<V> {
    let inst = &m.insts[row as usize];
    let Op::Phi(ref arms) = inst.op else {
        return None;
    };
    if arms.len() != ORDER.len() + 1 || m.int_bits(inst.ty) != Some(32) {
        return None;
    }
    let mut from = arms.iter().filter(|(_, b)| *b == edge);
    let &(v, _) = from.next()?;
    (from.next().is_none() && m.type_of(v) == inst.ty).then_some(v)
}

fn outputs(m: &Module, rows: [u32; 4], edge: usize) -> Option<[V; 4]> {
    Some([
        incoming(m, rows[0], edge)?,
        incoming(m, rows[1], edge)?,
        incoming(m, rows[2], edge)?,
        incoming(m, rows[3], edge)?,
    ])
}

fn inspect(m: &Module, head: usize, preds: &[Vec<usize>], dynamic: bool) -> Option<Site> {
    let entry = &m.blocks[head];
    let keep = entry.body.len().checked_sub(8)?;
    let Term::CondBr(_, first, _) = entry.term? else {
        return None;
    };
    let Term::Br(join) = m.term(first)? else {
        return None;
    };
    let rows: [u32; 4] = m.blocks[join].phis.as_slice().try_into().ok()?;
    let init = outputs(m, rows, first)?;
    let (prefix, zero_test) = entry.body.split_at(keep);
    let pair = [
        input(m, prefix, zero_test[0], init[2], init[0], dynamic)?,
        input(m, prefix, zero_test[1], init[3], init[1], dynamic)?,
    ];
    if pair[0].key == pair[1].key
        || pair[0].active == pair[1].active
        || head == 0
        || head == join
        || join == 0
        || !entry.phis.is_empty()
        || preds[head].len() != 1
    {
        return None;
    }
    let keys = pair.map(|v| v.key);
    let mut pending = pair.map(|v| v.active);
    let mut flags = pair.map(|v| v.flags);
    let aux = pair.map(|v| v.aux);
    let mut block = head;
    let mut interior = Vec::with_capacity(52);
    let mut edges = Vec::with_capacity(27);
    for &k in &ORDER {
        let test = &m.blocks[block];
        let Term::CondBr(cond, hit, next) = test.term? else {
            return None;
        };
        let edge = &m.blocks[hit];
        if hit == next
            || [hit, next].iter().any(|&v| {
                v == 0
                    || v == head
                    || v == join
                    || interior.contains(&v)
                    || preds[v].as_slice() != [block]
                    || !m.blocks[v].phis.is_empty()
            })
            || !edge.body.is_empty()
            || edge.term != Some(Term::Br(join))
        {
            return None;
        }
        let mut read = Cursor {
            m,
            rest: if k == 0 { zero_test } else { &test.body },
        };
        if k != 0 {
            flags = [
                read.literal(pending[0], TABLE[k], flags[0])?,
                read.literal(pending[1], TABLE[k], flags[1])?,
            ];
        }
        let lo = read.cmp(pred::NE, k as u32, keys[0])?;
        let hi = read.cmp(pred::NE, k as u32, keys[1])?;
        pending[0] = read.and(lo, pending[0])?;
        let done0 = read.inverse(pending[0])?;
        pending[1] = read.and(hi, pending[1])?;
        let done1 = read.inverse(pending[1])?;
        let both = read.and(done0, done1)?;
        read.vote(both, cond)?;
        if outputs(m, rows, hit)? != [aux[0], aux[1], flags[0], flags[1]] {
            return None;
        }
        interior.extend([hit, next]);
        edges.push(hit);
        block = next;
    }
    edges.push(block);
    edges.sort_unstable();
    let mut actual = preds[join].clone();
    actual.sort_unstable();
    if edges != actual || m.term(block)? != Term::Br(join) {
        return None;
    }
    let mut tail = Cursor {
        m,
        rest: &m.blocks[block].body,
    };
    if tail.tail(keys, pending, flags, aux)? != outputs(m, rows, block)? {
        return None;
    }
    Some(Site {
        head,
        keep,
        interior,
        join,
        rows,
        pair,
        dynamic,
    })
}

// All values escaping the removed blocks must be one of the four checked
// PHI rows per site. Include metadata and out-of-region branch conditions.
fn closed(m: &Module, sites: &[Site]) -> bool {
    let mut dead = vec![false; m.insts.len()];
    let mut replaced = vec![false; m.insts.len()];
    let mut claimed = vec![false; m.blocks.len()];
    let mut removed_terms = vec![false; m.blocks.len()];
    for site in sites {
        for b in [site.head, site.join]
            .into_iter()
            .chain(site.interior.iter().copied())
        {
            if std::mem::replace(&mut claimed[b], true) {
                return false;
            }
        }
        for &i in &site.rows {
            if std::mem::replace(&mut replaced[i as usize], true) {
                return false;
            }
        }
        for b in std::iter::once(site.head).chain(site.interior.iter().copied()) {
            removed_terms[b] = true;
            let start = if b == site.head { site.keep } else { 0 };
            for &i in &m.blocks[b].body[start..] {
                if std::mem::replace(&mut dead[i as usize], true) {
                    return false;
                }
            }
        }
    }
    let gone = |v| matches!(v, V::Inst(i) if dead[i as usize]);
    if m.mds
        .iter()
        .any(|md| matches!(md, MdDef::Value(_, v) if gone(*v)))
    {
        return false;
    }
    let mut seen = vec![false; m.insts.len()];
    for (idx, block) in m.blocks.iter().enumerate() {
        if !removed_terms[idx] && matches!(block.term, Some(Term::CondBr(v, ..)) if gone(v)) {
            return false;
        }
        for &i in block.phis.iter().chain(&block.body) {
            let index = i as usize;
            if std::mem::replace(&mut seen[index], true) {
                return false;
            }
            if !dead[index] && !replaced[index] {
                let mut invalid = false;
                for_each_operand(&m.insts[index].op, |v| invalid |= gone(v));
                if invalid {
                    return false;
                }
            }
        }
    }
    sites.iter().flat_map(|site| site.pair).all(|v| {
        [v.active, v.key, v.flags, v.aux]
            .into_iter()
            .all(|x| !gone(x))
    })
}

fn plans(m: &Module) -> Option<Vec<Site>> {
    if m.blocks.is_empty()
        || m.pixel_stage
        || m.idle_mesh_program != 0
        || m.globals.iter().any(|g| g.name == NAME)
        || m.funcs.iter().any(|f| f.name == NAME)
        || !vote_declaration(m)
    {
        return None;
    }
    let (order, preds) = m.reachable_graph();
    let mut sites = Vec::new();
    for head in order {
        let Some(Term::CondBr(v, ..)) = m.term(head) else {
            continue;
        };
        if m.call_args(v, VOTE).is_none() {
            continue;
        }
        if let Some(site) = inspect(m, head, &preds, !sites.is_empty()) {
            sites.push(site);
        }
    }
    (sites.len() == 2 && closed(m, &sites)).then_some(sites)
}

fn result(m: &mut Module, block: usize, table: V, input: Input, dynamic: bool) -> (V, V) {
    let zero = m.i32(0);
    // In the first ladder the input is already select(active, raw & 31, 0).
    // The second may carry an unrelated register. Do not use that register
    // as an address, nor expose an inactive, potentially undefined key.
    let safe = if dynamic {
        m.select(block, input.active, input.key, zero)
    } else {
        input.key
    };
    let mask = m.i32(31);
    let index = m.bin(block, Bin::And, safe, mask);
    let ptr = m.element(block, table, index);
    let value = m.load(block, ptr);
    let k27 = m.i32(27);
    let is27 = m.cmp(block, pred::EQ, index, k27);
    let marker = m.i32(135184);
    let bits = m.select(block, is27, marker, zero);
    if !dynamic {
        return (bits, value);
    }
    // Exactly {26,27,30,31} reach the overwrite. The auxiliary word is
    // cleared on 26, 30 and 31 even when its incoming value was nonzero.
    let k26 = m.i32(26);
    let subset = m.bin(block, Bin::And, index, k26);
    let overwrite = m.cmp(block, pred::EQ, subset, k26);
    let aux = m.select(block, overwrite, bits, input.aux);
    let flags = m.select(block, input.active, value, input.flags);
    (aux, flags)
}

fn rewrite(m: &mut Module) -> bool {
    // Analyze both ladders and all use edges before creating any constant.
    let Some(sites) = plans(m) else { return false };
    let ty = m.int(32);
    let array = m.array(32, ty);
    let fields = TABLE.map(|v| m.i32(v));
    let init = m.aggregate(array, &fields);
    let table = m.constant_global(NAME, init);
    for site in sites {
        let head = site.head;
        m.blocks[head].body.truncate(site.keep);
        let (aux0, flags0) = result(m, head, table, site.pair[0], site.dynamic);
        let (aux1, flags1) = result(m, head, table, site.pair[1], site.dynamic);
        m.terminate(head, Term::Br(site.join));
        for (row, v) in site.rows.into_iter().zip([aux0, aux1, flags0, flags1]) {
            m.set_phi(V::Inst(row), vec![(v, head)]);
        }
        for b in site.interior {
            m.blocks[b].body.clear();
            m.terminate(b, Term::Ret);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::super::Const;
    use super::*;

    // The original paths, independently spelled in the order the votes run.
    const SOURCE: [(u32, u32); 26] = [
        (0, 0),
        (1, 1),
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

    struct Shape {
        head: usize,
        join: usize,
        tail: usize,
        tests: Vec<usize>,
        rows: [V; 4],
        raw: [V; 2],
        live: [V; 2],
        prior: [V; 2],
        aux: [V; 2],
        after: V,
    }

    fn fixture() -> (Module, Vec<Shape>) {
        let mut m = Module::default();
        let bit = m.int(1);
        let ty = m.int(32);
        let decl = m.func_ty(bit, vec![ty, bit]);
        let vote = m.function(VOTE, decl, Some(Attr::NoUnwind), false);
        let op = m.i32(114);
        let one = m.bool(true);
        let z = m.i32(0);
        let guard = m.i32(31);
        let mut before = m.new_block();
        let mut shapes = Vec::new();
        for dynamic in [false, true] {
            let head = m.new_block();
            let mut tests = vec![head];
            tests.extend((1..26).map(|_| m.new_block()));
            let hits = SOURCE.map(|_| m.new_block());
            let tail = m.new_block();
            let join = m.new_block();
            let live = [0, 1].map(|_| m.cmp(before, pred::NE, z, guard));
            let stale = live.map(|_| {
                if dynamic {
                    m.bin(before, Bin::Add, z, z)
                } else {
                    z
                }
            });
            m.terminate(before, Term::Br(head));
            let raw = live.map(|_| m.bin(head, Bin::Add, z, z));
            let prior = live.map(|_| m.bin(head, Bin::Add, z, z));
            let aux = live.map(|_| {
                if dynamic {
                    m.bin(head, Bin::Add, z, z)
                } else {
                    z
                }
            });
            let masked = raw.map(|v| m.bin(head, Bin::And, guard, v));
            let keys = [0, 1].map(|h| m.select(head, live[h], masked[h], stale[h]));
            let mut value = [0, 1].map(|h| {
                if dynamic {
                    m.select(head, live[h], z, prior[h])
                } else {
                    z
                }
            });
            let mut pending = live;
            let mut incoming: [Vec<(V, usize)>; 4] = std::array::from_fn(|_| Vec::new());
            for (i, &(k, data)) in SOURCE.iter().enumerate() {
                let b = tests[i];
                let k = m.i32(k);
                let data = m.i32(data);
                if i != 0 {
                    value = [0, 1].map(|h| m.select(b, pending[h], data, value[h]));
                }
                let ne = keys.map(|key| m.cmp(b, pred::NE, k, key));
                let done = [0, 1].map(|h| {
                    pending[h] = m.bin(b, Bin::And, ne[h], pending[h]);
                    m.bin(b, Bin::Xor, pending[h], one)
                });
                let both = m.bin(b, Bin::And, done[0], done[1]);
                let exit = m.call(b, vote, vec![op, both]);
                m.terminate(
                    b,
                    Term::CondBr(exit, hits[i], tests.get(i + 1).copied().unwrap_or(tail)),
                );
                m.terminate(hits[i], Term::Br(join));
                for h in 0..2 {
                    incoming[h].push((aux[h], hits[i]));
                    incoming[h + 2].push((value[h], hits[i]));
                }
            }

            let (k24, k25, k26, k27) = (m.i32(24), m.i32(25), m.i32(26), m.i32(27));
            let (a, b, c, d) = (m.i32(32832), m.i32(33280), m.i32(135168), m.i32(135184));
            let f24 = [0, 1].map(|h| m.select(tail, pending[h], a, value[h]));
            let ne24 = keys.map(|key| m.cmp(tail, pred::NE, k24, key));
            let q = [0, 1].map(|h| m.bin(tail, Bin::And, ne24[h], pending[h]));
            let f25 = [0, 1].map(|h| m.select(tail, q[h], b, f24[h]));
            let ne25 = keys.map(|key| m.cmp(tail, pred::NE, k25, key));
            let eq27 = keys.map(|key| m.cmp(tail, pred::EQ, k27, key));
            let r = [0, 1].map(|h| m.bin(tail, Bin::And, ne25[h], q[h]));
            let bits = eq27.map(|v| m.select(tail, v, d, z));
            let extra = [0, 1].map(|h| m.select(tail, r[h], bits[h], aux[h]));
            let ne26 = keys.map(|key| m.cmp(tail, pred::NE, k26, key));
            let last = [0, 1].map(|h| m.select(tail, ne26[h], bits[h], c));
            let result = [0, 1].map(|h| m.select(tail, r[h], last[h], f25[h]));
            m.terminate(tail, Term::Br(join));
            for h in 0..2 {
                incoming[h].push((extra[h], tail));
                incoming[h + 2].push((result[h], tail));
            }
            let rows = incoming.map(|arms| {
                let row = m.phi(join, ty);
                m.set_phi(row, arms);
                row
            });
            let a = m.bin(join, Bin::Xor, rows[0], rows[2]);
            let b = m.bin(join, Bin::Xor, rows[1], rows[3]);
            let same = m.cmp(join, pred::EQ, a, b);
            let after = m.call(join, vote, vec![op, same]);
            shapes.push(Shape {
                head,
                join,
                tail,
                tests,
                rows,
                raw,
                live,
                prior,
                aux,
                after,
            });
            before = join;
        }
        m.terminate(before, Term::Ret);
        (m, shapes)
    }

    // Evaluate the actual rewritten instructions, PHI edge and global.
    // A use of an inactive raw input, stale key or masked prior panics.
    fn eval(m: &Module, s: &Shape, v: V, h: usize, k: u32, active: bool, old: [u32; 2]) -> u32 {
        if let Some((_, n)) = m.int_k(v) {
            return n as u32;
        }
        if v == s.live[h] {
            return u32::from(active);
        }
        if v == s.raw[h] {
            assert!(active);
            return k;
        }
        if v == s.aux[h] {
            assert!(!active || !matches!(k & 31, 26 | 27 | 30 | 31));
            return old[0];
        }
        if v == s.prior[h] {
            assert!(!active);
            return old[1];
        }
        let e = |x| eval(m, s, x, h, k, active, old);
        match m.op_of(v).unwrap() {
            Op::Bin(Bin::And, a, b) => e(*a) & e(*b),
            Op::Cmp(pred::EQ, a, b) => u32::from(e(*a) == e(*b)),
            Op::Select(c, a, b) => e(if e(*c) == 1 { *a } else { *b }),
            Op::Phi(arms) => {
                assert_eq!(arms.len(), 1);
                assert_eq!(arms[0].1, s.head);
                e(arms[0].0)
            }
            Op::Load(ptr) => {
                let Op::Gep(_, V::Global(g), index) = m.op_of(*ptr).unwrap() else {
                    panic!()
                };
                assert_eq!(index.len(), 2);
                assert_eq!(e(index[0]), 0);
                let i = e(index[1]);
                assert_eq!(i, if active { k & 31 } else { 0 });
                let global = &m.globals[*g as usize];
                assert_eq!(global.name, NAME);
                assert_eq!(global.space, 0);
                assert!(!global.private);
                let Const::Aggregate(words) = &m.consts[global.init.unwrap() as usize].1 else {
                    panic!()
                };
                assert_eq!(words.len(), 32);
                e(V::Const(words[i as usize]))
            }
            other => panic!("unapproved computation {other:?}"),
        }
    }

    fn stock(k: u32, active: bool, old: [u32; 2]) -> [u32; 2] {
        if !active {
            return old;
        }
        let id = k & 31;
        for (key, v) in SOURCE {
            if id == key {
                return [old[0], v];
            }
        }
        match id {
            24 => [old[0], 32832],
            25 => [old[0], 33280],
            26 => [0, 135168],
            27 => [135184, 135184],
            30 | 31 => [0, 0],
            _ => unreachable!(),
        }
    }

    #[test]
    fn paired_ladder_both_sites_match_all_inputs_keep_next_wave_operation() {
        let (mut m, shapes) = fixture();
        let after: Vec<_> = shapes
            .iter()
            .map(|s| m.op_of(s.after).unwrap().clone())
            .collect();
        assert!(rewrite(&mut m));
        assert_eq!(m.globals.len(), 1);
        let (order, preds) = m.reachable_graph();
        assert_eq!(order.len(), 5);
        for (site, s) in shapes.iter().enumerate() {
            assert_eq!(m.term(s.head), Some(Term::Br(s.join)));
            assert_eq!(preds[s.join], [s.head]);
            assert_eq!(m.op_of(s.after), Some(&after[site]));
            for h in 0..2 {
                let mut loads = m.blocks[s.head]
                    .body
                    .iter()
                    .filter(|&&i| matches!(m.insts[i as usize].op, Op::Load(_)));
                let load = V::Inst(*loads.nth(h).unwrap());
                for k in (0u32..64).chain([u32::MAX, 0x8000_001b, 0x7fff_fffa]) {
                    for active in [false, true] {
                        for old in [[0, 0], [0xffff_ffff, 0x7fc0_0001], [0x8000_0000, 7]] {
                            let e = |v| eval(&m, s, v, h, k, active, old);
                            let prior = if site == 0 { [0, 0] } else { old };
                            assert_eq!([e(s.rows[h]), e(s.rows[h + 2])], stock(k, active, prior));
                            // Check the load itself even when its result is unselected.
                            assert_eq!(e(load), stock(if active { k } else { 0 }, true, [0, 0])[1]);
                        }
                    }
                }
            }
        }
        assert!(!rewrite(&mut m));
    }

    fn rejected(mutate: impl FnOnce(&mut Module, &Shape)) {
        let (mut m, shapes) = fixture();
        mutate(&mut m, &shapes[1]);
        let globals = m.globals.len();
        let before = m.insts.len();
        let constants = m.consts.len();
        let saved: Vec<_> = m.blocks.iter().map(|b| (b.term, b.body.clone())).collect();
        assert!(!rewrite(&mut m));
        assert_eq!(m.globals.len(), globals);
        assert_eq!(m.insts.len(), before);
        assert_eq!(m.consts.len(), constants);
        assert_eq!(
            saved,
            m.blocks
                .iter()
                .map(|b| (b.term, b.body.clone()))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn paired_ladder_rejects_drift_or_unknown_effects_without_partial_work() {
        for i in 1..26 {
            rejected(|m, s| {
                let at = m.blocks[s.tests[i]].body[0];
                let wrong = m.i32(0x1234_5678);
                let Op::Select(_, ref mut value, _) = m.insts[at as usize].op else {
                    panic!()
                };
                *value = wrong;
            });
        }
        rejected(|m, s| {
            let wrong = m.i32(63);
            let i = m.blocks[s.head]
                .body
                .iter()
                .copied()
                .find(
                    |&i| matches!(m.insts[i as usize].op, Op::Bin(Bin::And, _, v) if v == s.raw[0]),
                )
                .unwrap();
            m.insts[i as usize].op = Op::Bin(Bin::And, wrong, s.raw[0]);
        });
        rejected(|m, s| {
            let wrong = m.i32(1);
            let i = m.blocks[s.head]
                .body
                .iter()
                .copied()
                .find(|&i| matches!(m.insts[i as usize].op, Op::Select(_, _, v) if v == s.prior[1]))
                .unwrap();
            m.insts[i as usize].op = Op::Select(s.live[1], wrong, s.prior[1]);
        });
        rejected(|m, s| {
            let i = m.blocks[s.tests[4]].body[4];
            m.insts[i as usize].op = Op::Bin(Bin::Or, s.live[0], s.live[1]);
        });
        rejected(|m, s| {
            let i = m.blocks[s.tests[3]].body[9];
            let bad = m.i32(115);
            let Op::Call(_, ref mut args) = m.insts[i as usize].op else {
                panic!()
            };
            args[0] = bad;
        });
        rejected(|m, s| {
            let i = m.blocks[s.tail].body[16];
            let Op::Select(_, _, ref mut old) = m.insts[i as usize].op else {
                panic!()
            };
            *old = s.aux[1];
        });
        rejected(|m, s| {
            let V::Inst(i) = s.rows[0] else { panic!() };
            let Op::Phi(ref mut arms) = m.insts[i as usize].op else {
                panic!()
            };
            arms[22].0 = s.aux[1];
        });
        rejected(|m, s| {
            let V::Inst(i) = s.rows[2] else { panic!() };
            let Op::Phi(ref mut arms) = m.insts[i as usize].op else {
                panic!()
            };
            arms[3] = arms[2];
        });
        rejected(|m, s| {
            let v = V::Inst(m.blocks[s.tests[8]].body[0]);
            m.bin(s.join, Bin::Add, v, v);
        });
        rejected(|m, s| {
            let v = V::Inst(m.blocks[s.tail].body[19]);
            m.md_value(v);
        });
        rejected(|m, s| {
            let Term::CondBr(c, hit, _) = m.term(s.tests[1]).unwrap() else {
                panic!()
            };
            m.terminate(s.tests[1], Term::CondBr(c, hit, s.tests[3]));
        });
        for which in 0..3 {
            rejected(|m, s| {
                let Term::CondBr(_, hit, _) = m.term(s.tests[4]).unwrap() else {
                    panic!()
                };
                let target = [s.tests[5], hit, s.tail][which];
                let ty = m.int(32);
                let ptr = m.global("extra_effect", ty, 3);
                m.store(target, ptr, s.raw[0]);
            });
        }
        rejected(|m, _| m.funcs[0].attr = Some(Attr::ReadNone));
        rejected(|m, _| m.pixel_stage = true);
        rejected(|m, _| m.idle_mesh_program = 1);
    }

    #[test]
    fn paired_ladder_retry_nested_scope_unknown_image_and_unwind() {
        let capture = || {
            RESULT.set(Some(Capture {
                control: blake3::hash(b"control"),
                candidate: vec![1],
            }))
        };
        assert!(!pinned(b"DXBC"));
        assert!(!pinned(&vec![0; 348_120]));
        scoped(|| {
            assert!(scoped(|| ()).is_none());
            let _outer = enter(CS, HwStage::Cs);
            assert_eq!(PHASE.get(), Phase::Emitting);
            {
                let _inner = enter(CS, HwStage::Cs);
                assert_eq!(PHASE.get(), Phase::Nested);
                assert!(!requested(HwStage::Cs));
            }
            capture();
            assert!(selected(b"wrong").is_none());
            capture();
            assert!(!requested(HwStage::Ps));
            assert!(selected(b"control").is_none());
            capture();
            assert_eq!(selected(b"control"), Some(vec![1]));
            assert!(selected(b"control").is_none());
        })
        .unwrap();
        assert!(
            std::panic::catch_unwind(|| scoped(|| {
                let _outer = enter(CS, HwStage::Cs);
                finish_form(|| {
                    capture();
                    std::panic::panic_any(41u32);
                })
            }))
            .is_err()
        );
        assert_eq!(PHASE.get(), Phase::Idle);
        assert!(selected(b"control").is_none());
    }
}
