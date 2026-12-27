//! Private compute experiment. Keep the original taps on incomplete waves.
//! Only the pinned ordinary control can produce this uncached sibling. The
//! caller must establish stable SRV contents and no simultaneous writer.
use super::{Attr, Bin, Cast, Const, MdDef, Module, Op, Term, TypeDef, V, for_each_operand, pred};
use crate::emit::{self, HostShader, HwStage, by_hash, shader::flags};
use std::cell::Cell;

const PROGRAM: u64 = 0x776d_835d_a5ff_a646;
const PIN: &str = "f79498d072e942357bb963b65cf5bc374cf70bb7d48377556c613113426e7640";
const OLD_FLAGS: u64 = 1_074_798_608;
const OLD_SFI: u64 = 0x0200_8800;
const THREADS: [u32; 3] = [8, 4, 1];

fn pinned(dx: &[u8]) -> bool {
    dx.len() == 48_612
        && dx.starts_with(b"DXBC")
        && dx[24..28] == 48_612u32.to_le_bytes()
        && blake3::Hasher::new()
            .update(&dx[..4])
            .update(&dx[20..])
            .finalize()
            .to_hex()
            .as_str()
            == PIN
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
    static MADE: Cell<bool> = const { Cell::new(false) };
    static RESULT: Cell<Option<blake3::Hash>> = const { Cell::new(None) };
}

fn scoped<T>(f: impl FnOnce() -> T) -> Option<T> {
    if PHASE.get() != Phase::Idle {
        return None;
    }
    Some(crate::with_translation_setting(
        &PHASE,
        Phase::Pending,
        || crate::with_translation_setting(&RESULT, None, f),
    ))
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
    let ours = old == Phase::Pending && id == PROGRAM && stage == HwStage::Cs;
    PHASE.set(if ours { Phase::Emitting } else { Phase::Nested });
    Some(Emission(old))
}

fn clean() -> bool {
    emit::supports_mesh_timing()
        && emit::host_max_wave() == 32
        && !emit::lower::in_lane_pairs()
        && emit::lower::srv_bias_context_clean()
        && !super::mesh_idle::busy()
        && !super::broad::busy()
}

fn ours() -> bool {
    by_hash::current_hash() == PROGRAM
        && by_hash::srv_bias_policy(PROGRAM) == Some(by_hash::current_opt_profile())
        && clean()
}

pub(in crate::emit) fn requested(stage: HwStage) -> bool {
    if PHASE.get() != Phase::Emitting {
        return false;
    }
    RESULT.set(None);
    stage == HwStage::Cs && ours()
}

pub(in crate::emit) fn finish_form(f: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
    crate::with_translation_setting(&PHASE, Phase::Finishing, || {
        crate::with_translation_setting(&MADE, false, f)
    })
}

pub(in crate::emit) fn apply(m: &mut Module) {
    if PHASE.get() == Phase::Finishing {
        MADE.set(ours() && rewrite(m));
    }
}

fn metadata(candidate: u64, threads: Option<[u32; 3]>, wave: Option<u32>) -> bool {
    threads == Some(THREADS) && wave.is_none() && candidate == (OLD_FLAGS | flags::WAVE_OPS)
}

pub(in crate::emit) fn record(
    flags: u64,
    threads: Option<[u32; 3]>,
    wave: Option<u32>,
    bytes: &[u8],
) {
    if PHASE.get() == Phase::Finishing {
        RESULT.set((MADE.get() && metadata(flags, threads, wave)).then(|| blake3::hash(bytes)));
    }
}

fn selected(bytes: &[u8]) -> bool {
    RESULT
        .take()
        .is_some_and(|expected| expected == blake3::hash(bytes))
}

fn feature_change(old: &[u8], new: &[u8]) -> bool {
    old == OLD_SFI.to_le_bytes() && new == (OLD_SFI | 0x4000).to_le_bytes()
}

fn compare(original: &[u8], candidate: &[u8]) -> Option<()> {
    use emit::FourCC;
    let a = emit::Container::parse(original).ok()?;
    let b = emit::Container::parse(candidate).ok()?;
    if a.version != b.version
        || a.size != original.len()
        || b.size != candidate.len()
        || a.parts.len() != b.parts.len()
        || [FourCC::DXIL, FourCC::SFI0]
            .iter()
            .any(|k| a.parts.iter().filter(|p| p.fourcc == *k).count() != 1)
    {
        return None;
    }
    for (p, q) in a.parts.iter().zip(&b.parts) {
        let (x, y) = (p.data, q.data);
        if p.fourcc != q.fourcc {
            return None;
        }
        let ok = match p.fourcc {
            FourCC::SFI0 => feature_change(x, y),
            FourCC::DXIL => {
                x.len() >= 24
                    && y.len() >= 24
                    && x != y
                    && x[..4] == 0x50066u32.to_le_bytes()
                    && x[..4] == y[..4]
                    && x[8..20] == y[8..20]
                    && [x, y].iter().all(|dx| {
                        dx.len() % 4 == 0
                            && dx[4..8] == ((dx.len() / 4) as u32).to_le_bytes()
                            && dx[20..24] == ((dx.len() - 24) as u32).to_le_bytes()
                    })
            }
            _ => x == y,
        };
        if !ok {
            return None;
        }
    }
    Some(())
}

pub(in crate::emit) fn candidate(
    container: &[u8],
    original: &HostShader,
) -> Option<(HostShader, u32)> {
    if PHASE.get() != Phase::Idle
        || by_hash::current_hash() != 0
        || original.stage != HwStage::Cs
        || !pinned(&original.dxil)
        || emit::key::program_id(container) != PROGRAM
        || emit::translation_stage(container).ok()? != HwStage::Cs
        || !clean()
    {
        return None;
    }
    by_hash::srv_bias_policy(PROGRAM)?;
    emit::with_postfx_strips(Default::default(), || {
        if !emit::trial_mesh::same_original(original, emit::translate(container).ok()?) {
            return None;
        }
        let host = scoped(|| {
            let host = emit::translate(container).ok()?;
            selected(&host.dxil).then_some(host)
        })??;
        if !emit::trial_mesh::same_abi(original, &host) {
            return None;
        }
        compare(&original.dxil, &host.dxil)?;
        Some((host, 1))
    })
}

// Positions count only the instructions of the pinned entry block, from 1.
// The seventh texture read in issue order contributes before the sixth.
const LOADS: [usize; 9] = [91, 94, 99, 101, 103, 115, 105, 117, 119];
const GREEN: [usize; 9] = [93, 98, 100, 102, 104, 116, 114, 118, 122];
const MAXIMA: [usize; 9] = [123, 126, 127, 131, 132, 148, 149, 151, 152];
const ADDRS: [usize; 4] = [92, 95, 96, 97];

fn word(m: &Module, v: V, n: u32) -> bool {
    m.int_k(v) == Some((32, u64::from(n)))
}

fn undef(m: &Module, v: V) -> bool {
    matches!(v, V::Const(i) if matches!(m.consts[i as usize].1, Const::Undef)
        && m.int_bits(m.type_of(v)) == Some(32))
}

fn fixed_srv(m: &Module, handle: V, binding: V) -> Option<()> {
    let &[c, source, V::Const(prop)] = m.call_args(handle, "dx.op.annotateHandle")? else {
        return None;
    };
    let &[op, _, index, uniform] = m.call_args(binding, "dx.op.createHandleFromBinding")? else {
        return None;
    };
    let Const::Aggregate(fields) = &m.consts[prop as usize].1 else {
        return None;
    };
    let &[a, b] = fields.as_slice() else {
        return None;
    };
    (m.singleton_binding(handle)? == (6, 2, 0)
        && source == binding
        && word(m, c, 216)
        && word(m, op, 217)
        && word(m, index, 6)
        && m.int_k(uniform) == Some((1, 0))
        && word(m, V::Const(a), 2)
        && word(m, V::Const(b), 1033))
    .then_some(())
}

fn load_args(m: &Module, value: V, handle: V, x: V, y: V) -> Option<(u32, Vec<V>)> {
    let &Op::Call(f, ref args) = m.op_of(value)? else {
        return None;
    };
    let &[opcode, resource, mip, u, v, a, b, c, d] = m.call_args(value, "dx.op.textureLoad.f32")?
    else {
        return None;
    };
    (word(m, opcode, 66)
        && resource == handle
        && word(m, mip, 0)
        && (u, v) == (x, y)
        && [a, b, c, d].iter().all(|&p| undef(m, p)))
    .then(|| (f, args.clone()))
}

struct Site {
    entry: Vec<u32>,
    load: u32,
    args: Vec<V>,
    maximum: u32,
    code: V,
    zero: V,
    term: Term,
}

fn local(m: &Module, v: V, op: Bin, x: V, k: u32) -> bool {
    matches!(m.op_of(v), Some(Op::Bin(kind, a, b)) if *kind == op && *a == x && word(m, *b, k))
}

fn proof(m: &Module) -> Option<Site> {
    let head = m.blocks.first()?;
    if m.pixel_stage
        || m.idle_mesh_program != 0
        || !head.phis.is_empty()
        || head.body.len() != 252
        || m.usage().wave_ops
        || m.funcs.iter().any(|f| f.name.starts_with("dx.op.wave"))
    {
        return None;
    }
    let at = |n: usize| V::Inst(head.body[n - 1]);
    let op = |n: usize| &m.insts[head.body[n - 1] as usize].op;
    let term = head.term?;
    let Term::CondBr(branch, yes, no) = term else {
        return None;
    };
    let (order, preds) = m.reachable_graph();
    if yes == no
        || branch != at(162)
        || !preds[0].is_empty()
        || order.first() != Some(&0)
        || [yes, no]
            .into_iter()
            .any(|b| !m.blocks[b].phis.is_empty() || preds[b] != [0])
    {
        return None;
    }
    for (n, index) in [(7, 0), (8, 1)] {
        let &[opcode, component] = m.call_args(at(n), "dx.op.threadIdInGroup.i32")? else {
            return None;
        };
        if !word(m, opcode, 95) || !word(m, component, index) {
            return None;
        }
    }
    let &[ubfe, width, offset, packed] = m.call_args(at(67), "dx.op.tertiary.i32")? else {
        return None;
    };
    if op(65) != &Op::Cast(Cast::Bitcast, at(64))
        || !local(m, at(66), Bin::Shl, at(65), 3)
        || !word(m, ubfe, 52)
        || !word(m, width, 8)
        || !word(m, offset, 8)
        || packed != at(65)
        || !local(m, at(68), Bin::And, at(66), 2040)
        || !local(m, at(69), Bin::Shl, at(67), 2)
        || op(70) != &Op::Bin(Bin::Add, at(69), at(8))
        || op(71) != &Op::Bin(Bin::Add, at(68), at(7))
    {
        return None;
    }
    fixed_srv(m, at(74), at(73))?;
    let (load, args) = load_args(m, at(75), at(74), at(71), at(70))?;
    if op(76) != &Op::Extract(at(75), 0) || op(77) != &Op::Extract(at(75), 1) {
        return None;
    }
    for (n, coord, div, scale) in [(79, 71, 85, 87), (81, 70, 86, 89)] {
        let &[opcode, multiplier, arg] = m.call_args(at(n), "dx.op.binaryWithTwoOuts.i32")? else {
            return None;
        };
        if !word(m, opcode, 42)
            || !word(m, multiplier, 0xaaaa_aaab)
            || arg != at(coord)
            || op(n + 1) != &Op::Extract(at(n), 0)
            || !local(m, at(div), Bin::LShr, at(n + 1), 1)
            || !local(m, at(scale), Bin::Shl, at(div), 1)
            || op(scale + 1) != &Op::Bin(Bin::Add, at(scale), at(div))
        {
            return None;
        }
    }
    for (n, base, k) in [(92, 88, 1), (95, 88, 2), (96, 90, 1), (97, 90, 2)] {
        if !matches!(*op(n), Op::Bin(Bin::Add, v, t) if t == at(base) && word(m, v, k)) {
            return None;
        }
    }
    let Op::Call(maximum, _) = *op(123) else {
        return None;
    };
    let &[code, zero, _] = m.call_args(at(123), "dx.op.binary.f32")? else {
        return None;
    };
    if !word(m, code, 35)
        || !matches!(zero, V::Const(i)
        if matches!(m.consts[i as usize].1, Const::Float(0)))
    {
        return None;
    }
    let mut previous = zero;
    for n in 0..9 {
        let x = at([88, 92, 95][n % 3]);
        let y = at([90, 96, 97][n / 3]);
        let (f, actual) = load_args(m, at(LOADS[n]), at(74), x, y)?;
        if f != load
            || actual[..3] != args[..3]
            || actual[5..] != args[5..]
            || op(GREEN[n]) != &Op::Extract(at(LOADS[n]), 1)
            || op(MAXIMA[n]) != &Op::Call(maximum, vec![code, previous, at(GREEN[n])])
        {
            return None;
        }
        previous = at(MAXIMA[n]);
    }
    if op(157) != &Op::Cmp(pred::OEQ, at(77), at(152)) || !closed(m, &head.body) {
        return None;
    }
    Some(Site {
        entry: head.body.clone(),
        load,
        args,
        maximum,
        code,
        zero,
        term,
    })
}

fn moved(n: usize) -> bool {
    LOADS.contains(&n) || GREEN.contains(&n) || MAXIMA.contains(&n) || ADDRS.contains(&n)
}

// No value other than the final maximum may escape the slow arm. Reject
// extra uses, malformed ownership and an unresolved edge to any late value.
fn closed(m: &Module, entry: &[u32]) -> bool {
    let mut deleted = vec![false; m.insts.len()];
    let mut ready = vec![false; m.insts.len()];
    for (i, &id) in entry.iter().enumerate() {
        if moved(i + 1) {
            let mut ok = true;
            for_each_operand(&m.insts[id as usize].op, |v| {
                if let V::Inst(n) = v {
                    ok &= ready[n as usize];
                }
            });
            if !ok {
                return false;
            }
            deleted[id as usize] = true;
        }
        ready[id as usize] = i < 90 || moved(i + 1);
    }
    let internal = |v| matches!(v, V::Inst(i) if deleted[i as usize]);
    if m.mds
        .iter()
        .any(|v| matches!(v, MdDef::Value(_, value) if internal(*value)))
    {
        return false;
    }
    let mut seen = vec![false; m.insts.len()];
    for block in &m.blocks {
        if matches!(block.term, Some(Term::CondBr(v, ..)) if internal(v)) {
            return false;
        }
        for &i in block.phis.iter().chain(&block.body) {
            let j = i as usize;
            if std::mem::replace(&mut seen[j], true) {
                return false;
            }
            if deleted[j] || i == entry[156] {
                continue;
            }
            let mut bad = false;
            for_each_operand(&m.insts[j].op, |v| bad |= internal(v));
            if bad {
                return false;
            }
        }
    }
    true
}

// An active set of lanes 0..31 could be the low half of a physical wave64.
// Test physical width independently of both the host policy and lane votes.
// The one-hot OR, low-lane vote and uniform tile check are still required.
fn gate(m: &mut Module, x: V, y: V, tile: V) -> (V, V) {
    let bit = m.int(1);
    let ty = m.int(32);
    let one = m.i32(1);
    let three = m.i32(3);
    let width = m.i32(32);
    let full = m.i32(u32::MAX);
    let or_code = m.i8(1);
    let count = m.emit_dx_op(0, "waveGetLaneCount", Attr::ReadOnly, ty, 112, &[]);
    let physical = m.cmp(0, pred::EQ, count, width);
    let lane = m.emit_dx_op(0, "waveGetLaneIndex", Attr::ReadOnly, ty, 111, &[]);
    let eligible = m.cmp(0, pred::IULT, lane, width);
    let low = m.emit_dx_op(0, "waveAllTrue", Attr::NoUnwind, bit, 114, &[eligible]);
    let row = m.bin(0, Bin::Shl, y, three);
    let position = m.bin(0, Bin::Or, row, x);
    // ThreadIdInGroup is bounded by the unchanged [8,4,1] declaration.
    let source = m.bin(0, Bin::Shl, one, position);
    let covered = m.emit_dx_op(
        0,
        "waveActiveBit.i32",
        Attr::NoUnwind,
        ty,
        120,
        &[source, or_code],
    );
    let complete = m.cmp(0, pred::EQ, covered, full);
    let same = m.emit_dx_op(
        0,
        "waveActiveAllEqual.i32",
        Attr::NoUnwind,
        bit,
        115,
        &[tile],
    );
    let mask = m.bin(0, Bin::And, low, complete);
    let tile_ok = m.bin(0, Bin::And, mask, same);
    (m.bin(0, Bin::And, physical, tile_ok), lane)
}

fn clamp(m: &mut Module, b: usize, x: V, maximum: V) -> V {
    let limit = m.cmp(b, pred::IUGT, x, maximum);
    m.select(b, limit, maximum, x)
}

struct Layout {
    start: V,
    row: V,
    from: [V; 3],
}

fn layout(m: &mut Module, b: usize, lane: V, origin: [V; 2], cell: [V; 2]) -> Layout {
    let (one, two, three, seven) = (m.i32(1), m.i32(2), m.i32(3), m.i32(7));
    let (eight, sixteen) = (m.i32(8), m.i32(16));
    let min_x = m.bin(b, Bin::UDiv, origin[0], three);
    let min_y = m.bin(b, Bin::UDiv, origin[1], three);
    let right = m.bin(b, Bin::Add, origin[0], seven);
    let max_x = m.bin(b, Bin::UDiv, right, three);
    let slot = m.bin(b, Bin::And, lane, seven);
    let column = m.bin(b, Bin::And, lane, three);
    let row_bit = m.bin(b, Bin::LShr, slot, two);
    let row_bit = m.bin(b, Bin::And, row_bit, one);
    let cx = m.bin(b, Bin::Add, min_x, column);
    // Unused lanes must never access a texel outside the old footprint.
    let cx = clamp(m, b, cx, max_x);
    let cy = m.bin(b, Bin::Add, min_y, row_bit);
    let role = m.bin(b, Bin::LShr, lane, three);
    let role = clamp(m, b, role, two);
    let start = m.bin(b, Bin::Mul, cx, three);
    let base = m.bin(b, Bin::Mul, cy, three);
    let row = m.bin(b, Bin::Add, base, role);
    let dx = m.bin(b, Bin::Sub, cell[0], min_x);
    let dy = m.bin(b, Bin::Sub, cell[1], min_y);
    let dy = m.bin(b, Bin::Shl, dy, two);
    let owner = m.bin(b, Bin::Add, dx, dy);
    let middle = m.bin(b, Bin::Add, slot, eight);
    let final_row = m.bin(b, Bin::Add, owner, sixteen);
    Layout {
        start,
        row,
        from: [slot, middle, final_row],
    }
}

fn replay(m: &mut Module, b: usize, site: &Site, lane: V) -> V {
    let at = |n: usize| V::Inst(site.entry[n - 1]);
    let loc = layout(m, b, lane, [at(68), at(69)], [at(85), at(86)]);
    let integer = m.int(32);
    let float = m.type_of(site.zero);
    let taps = [0, 1, 2].map(|offset| {
        let mut args = site.args.clone();
        let delta = m.i32(offset);
        args[3] = if offset == 0 {
            loc.start
        } else {
            m.bin(b, Bin::Add, loc.start, delta)
        };
        args[4] = loc.row;
        let texel = m.call(b, V::Func(site.load), args);
        m.extract(b, texel, 1)
    });
    // Pass 0 consumes only the prefix in role 0. Pass 1 consumes the
    // prefix extended by role 1. Pass 2 consumes the full role-2 chain.
    // Bit-preserving shuffles avoid introducing arithmetic on a prefix.
    let mut acc = site.zero;
    for source in loc.from {
        for tap in taps {
            acc = m.call(b, V::Func(site.maximum), vec![site.code, acc, tap]);
        }
        let bits = m.cast(b, Cast::Bitcast, acc, integer);
        let prior = m.emit_dx_op(
            b,
            "waveReadLaneAt.i32",
            Attr::NoUnwind,
            integer,
            117,
            &[bits, source],
        );
        acc = m.cast(b, Cast::Bitcast, prior, float);
    }
    acc
}

fn split(m: &mut Module, s: &Site) {
    let fast = m.new_block();
    let slow = m.new_block();
    let join = m.new_block();
    let at = |n: usize| V::Inst(s.entry[n - 1]);
    m.blocks[0].body.truncate(90);
    for (i, &id) in s.entry.iter().enumerate().skip(90) {
        m.blocks[if moved(i + 1) { slow } else { join }]
            .body
            .push(id);
    }
    let (use_rows, lane) = gate(m, at(7), at(8), at(65));
    m.terminate(0, Term::CondBr(use_rows, fast, slow));
    let selected = replay(m, fast, s, lane);
    m.terminate(fast, Term::Br(join));
    m.terminate(slow, Term::Br(join));
    let ty = m.type_of(s.zero);
    let result = m.phi(join, ty);
    m.set_phi(result, vec![(selected, fast), (at(152), slow)]);
    m.insts[s.entry[156] as usize].op = Op::Cmp(pred::OEQ, at(77), result);
    m.terminate(join, s.term);
}

fn rewrite(m: &mut Module) -> bool {
    let Some(site) = proof(m) else { return false };
    let mut expected = m.usage();
    expected.wave_ops = true;
    let strict = m.fast_fp.then(|| m.strict_fp_insts());
    split(m, &site);
    // This is an offline, uncached second translation only. Any failure
    // rejects the entire second container. The primary remains untouched.
    if m.usage() != expected {
        return false;
    }
    if let Some(before) = strict {
        let after = m.strict_fp_insts();
        if before.iter().enumerate().any(|(i, &old)| {
            let inst = &m.insts[i];
            old != after[i]
                && matches!(m.types[inst.ty.0 as usize], TypeDef::Float)
                && matches!(inst.op, Op::Bin(..))
        }) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(m: &Module, pos: usize) -> V {
        V::Inst(m.blocks[0].body[pos - 1])
    }

    fn pad(m: &mut Module, next: usize) {
        let zero = m.i32(0);
        while m.blocks[0].body.len() + 1 < next {
            m.bin(0, Bin::Add, zero, zero);
        }
        assert_eq!(m.blocks[0].body.len() + 1, next);
    }

    fn fixture() -> Module {
        let mut m = Module::default();
        let e = m.new_block();
        let ty = m.int(32);
        let i8t = m.int(8);
        let f = m.float();
        let fields = m.named_struct("dx.types.ResBind", vec![ty, ty, ty, i8t]);
        let props_ty = m.named_struct("dx.types.ResourceProperties", vec![ty, ty]);
        let pair = m.named_struct("dx.types.twoi32", vec![ty, ty]);
        let handle_ty = m.named_struct("dx.types.Handle", vec![ty]);
        let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f, f, f, f, ty]);
        let (z, one, two, three) = (m.i32(0), m.i32(1), m.i32(2), m.i32(3));
        let (six, eight, mask) = (m.i32(6), m.i32(8), m.i32(2040));
        let mul = m.i32(0xaaaa_aaab);
        let u = m.undef(ty);
        let nz = m.bool(false);
        let f0 = m.f32(0);
        let class = m.i8(0);
        let format = m.i32(1033);
        let register = m.aggregate(fields, &[six, six, two, class]);
        let props = m.aggregate(props_ty, &[two, format]);
        pad(&mut m, 7);
        let x = m.emit_dx_op(e, "threadIdInGroup.i32", Attr::ReadNone, ty, 95, &[z]);
        let y = m.emit_dx_op(e, "threadIdInGroup.i32", Attr::ReadNone, ty, 95, &[one]);
        pad(&mut m, 64);
        let packed = m.bin(e, Bin::Add, f0, f0);
        let tile = m.cast(e, Cast::Bitcast, packed, ty);
        let sx = m.bin(e, Bin::Shl, tile, three);
        let sy = m.emit_dx_op(
            e,
            "tertiary.i32",
            Attr::ReadNone,
            ty,
            52,
            &[eight, eight, tile],
        );
        let bx = m.bin(e, Bin::And, sx, mask);
        let by = m.bin(e, Bin::Shl, sy, two);
        let cy = m.bin(e, Bin::Add, by, y);
        let cx = m.bin(e, Bin::Add, bx, x);
        pad(&mut m, 73);
        let bind = m.emit_dx_op(
            e,
            "createHandleFromBinding",
            Attr::ReadNone,
            handle_ty,
            217,
            &[register, six, nz],
        );
        let handle = m.emit_dx_op(
            e,
            "annotateHandle",
            Attr::ReadNone,
            handle_ty,
            216,
            &[bind, props],
        );
        let texture = |m: &mut Module, x, y| {
            m.emit_dx_op(
                e,
                "textureLoad.f32",
                Attr::ReadOnly,
                res_ty,
                66,
                &[handle, z, x, y, u, u, u, u],
            )
        };
        let center = texture(&mut m, cx, cy);
        m.extract(e, center, 0);
        let ref_value = m.extract(e, center, 1);
        pad(&mut m, 79);
        let [mx, my] = [cx, cy].map(|v| {
            let wide = m.emit_dx_op(
                e,
                "binaryWithTwoOuts.i32",
                Attr::ReadNone,
                pair,
                42,
                &[mul, v],
            );
            m.extract(e, wide, 0)
        });
        pad(&mut m, 85);
        let dx = m.bin(e, Bin::LShr, mx, one);
        let dy = m.bin(e, Bin::LShr, my, one);
        let tx = m.bin(e, Bin::Shl, dx, one);
        let xx = m.bin(e, Bin::Add, tx, dx);
        let ty2 = m.bin(e, Bin::Shl, dy, one);
        let yy = m.bin(e, Bin::Add, ty2, dy);
        let x0 = texture(&mut m, xx, yy);
        let xp = m.bin(e, Bin::Add, one, xx);
        let a = m.extract(e, x0, 1);
        let x1 = texture(&mut m, xp, yy);
        let xq = m.bin(e, Bin::Add, two, xx);
        let yp = m.bin(e, Bin::Add, one, yy);
        let yq = m.bin(e, Bin::Add, two, yy);
        let b = m.extract(e, x1, 1);
        let green = |m: &mut Module, x, y| {
            let v = texture(m, x, y);
            m.extract(0, v, 1)
        };
        let c = green(&mut m, xq, yy);
        let d = green(&mut m, xx, yp);
        let mid = green(&mut m, xp, yp);
        let tap = texture(&mut m, xx, yq);
        pad(&mut m, 114);
        let g = m.extract(e, tap, 1);
        let right = green(&mut m, xq, yp);
        let h = green(&mut m, xp, yq);
        let tap = texture(&mut m, xq, yq);
        pad(&mut m, 122);
        let last = m.extract(e, tap, 1);
        let mut acc = f0;
        for (n, v) in [123, 126, 127, 131, 132, 148, 149, 151, 152]
            .into_iter()
            .zip([a, b, c, d, mid, right, g, h, last])
        {
            pad(&mut m, n);
            acc = m.emit_dx_op(0, "binary.f32", Attr::ReadNone, f, 35, &[acc, v]);
        }
        pad(&mut m, 157);
        let hit = m.cmp(e, pred::OEQ, ref_value, acc);
        pad(&mut m, 162);
        let branch = m.bin(e, Bin::And, hit, hit);
        pad(&mut m, 253);
        let yes = m.new_block();
        let no = m.new_block();
        m.terminate(e, Term::CondBr(branch, yes, no));
        m.terminate(yes, Term::Ret);
        m.terminate(no, Term::Ret);
        m
    }

    fn calls(m: &Module, b: usize, name: &str) -> usize {
        m.blocks[b]
            .body
            .iter()
            .filter(|&&i| m.call_args(V::Inst(i), name).is_some())
            .count()
    }

    #[test]
    fn cell_rows_exact_slow_path_and_guarded_three_read_arm() {
        let mut m = fixture();
        let before = m.blocks[0].body.clone();
        let term = m.term(0);
        let ops: Vec<_> = before
            .iter()
            .map(|&n| m.insts[n as usize].op.clone())
            .collect();
        assert!(!m.usage().wave_ops);
        assert!(rewrite(&mut m));
        assert!(m.usage().wave_ops);
        let Term::CondBr(permit, fast, slow) = m.term(0).unwrap() else {
            panic!()
        };
        let Term::Br(join) = m.term(fast).unwrap() else {
            panic!()
        };
        assert_eq!(m.term(slow), Some(Term::Br(join)));
        assert_eq!(m.term(join), term);
        for name in [
            "waveGetLaneCount",
            "waveGetLaneIndex",
            "waveAllTrue",
            "waveActiveBit.i32",
            "waveActiveAllEqual.i32",
        ] {
            assert_eq!(calls(&m, 0, &format!("dx.op.{name}")), 1);
        }
        // A declaration alone does not close the half-active wave64 case.
        // Trace the width equality and all three votes from the actual branch.
        let &Op::Bin(Bin::And, physical, tile_ok) = m.op_of(permit).unwrap() else {
            panic!()
        };
        let &Op::Cmp(pred::EQ, count, width) = m.op_of(physical).unwrap() else {
            panic!()
        };
        let &[code] = m.call_args(count, "dx.op.waveGetLaneCount").unwrap() else {
            panic!()
        };
        assert!(word(&m, code, 112) && word(&m, width, 32));
        let &Op::Bin(Bin::And, mask, same) = m.op_of(tile_ok).unwrap() else {
            panic!()
        };
        let &Op::Bin(Bin::And, low, complete) = m.op_of(mask).unwrap() else {
            panic!()
        };
        let &Op::Cmp(pred::EQ, covered, full) = m.op_of(complete).unwrap() else {
            panic!()
        };
        assert!(word(&m, full, u32::MAX));
        assert!(m.call_args(covered, "dx.op.waveActiveBit.i32").is_some());
        assert!(m.call_args(low, "dx.op.waveAllTrue").is_some());
        assert!(m.call_args(same, "dx.op.waveActiveAllEqual.i32").is_some());
        assert_eq!(calls(&m, 0, "dx.op.textureLoad.f32"), 1);
        assert_eq!(calls(&m, slow, "dx.op.textureLoad.f32"), 9);
        assert_eq!(calls(&m, fast, "dx.op.textureLoad.f32"), 3);
        assert_eq!(calls(&m, fast, "dx.op.waveReadLaneAt.i32"), 3);
        assert_eq!(calls(&m, slow, "dx.op.binary.f32"), 9);
        assert_eq!(calls(&m, fast, "dx.op.binary.f32"), 9);
        assert_eq!(m.blocks[slow].body.len(), 31);
        for (i, &n) in before.iter().enumerate() {
            let b = if i < 90 {
                0
            } else if moved(i + 1) {
                slow
            } else {
                join
            };
            assert!(m.blocks[b].body.contains(&n));
            if i != 156 {
                assert_eq!(m.insts[n as usize].op, ops[i]);
            }
        }
        let [id] = m.blocks[join].phis[..] else {
            panic!()
        };
        assert_eq!(
            m.insts[before[156] as usize].op,
            Op::Cmp(pred::OEQ, V::Inst(before[76]), V::Inst(id))
        );
        let Op::Phi(ref arms) = m.insts[id as usize].op else {
            panic!()
        };
        assert_eq!(arms.len(), 2);
        assert_eq!(arms[1], (V::Inst(before[151]), slow));
        assert_eq!(arms[0].1, fast);
        assert!(!rewrite(&mut m));
    }

    fn reject(change: impl FnOnce(&mut Module)) {
        let mut m = fixture();
        change(&mut m);
        let old = (m.blocks.len(), m.insts.len(), m.consts.len(), m.funcs.len());
        assert!(!rewrite(&mut m));
        assert_eq!(
            (m.blocks.len(), m.insts.len(), m.consts.len(), m.funcs.len()),
            old
        );
    }

    #[test]
    fn cell_rows_rejects_wrong_entry_ids_addresses_order_or_escaping_operands() {
        for n in [
            7, 8, 65, 66, 67, 68, 69, 70, 71, 73, 74, 75, 76, 77, 79, 80, 81, 82, 85, 86, 87, 88,
            89, 90, 157,
        ]
        .into_iter()
        .chain(LOADS)
        .chain(GREEN)
        .chain(MAXIMA)
        .chain(ADDRS)
        {
            reject(|m| {
                let i = m.blocks[0].body[n - 1];
                m.insts[i as usize].op = Op::Bin(Bin::Add, at(m, 1), at(m, 1));
            });
        }
        reject(|m| {
            let v = at(m, 114);
            let i = m.blocks[0].body[147];
            let Op::Call(_, ref mut args) = m.insts[i as usize].op else {
                panic!()
            };
            args[2] = v;
        });
        reject(|m| {
            let v = at(m, 94);
            m.extract(1, v, 2);
        });
        reject(|m| {
            m.md_value(at(m, 152));
        });
        reject(|m| {
            let i = m.blocks[0].body[90];
            let offset = m.i32(1);
            let Op::Call(_, ref mut args) = m.insts[i as usize].op else {
                panic!()
            };
            args[6] = offset;
        });
        reject(|m| {
            let i = m.blocks[0].body[72];
            let yes = m.bool(true);
            let Op::Call(_, ref mut args) = m.insts[i as usize].op else {
                panic!()
            };
            args[3] = yes;
        });
        reject(|m| {
            let t = m.int(32);
            m.phi(1, t);
        });
        reject(|m| m.pixel_stage = true);
    }

    #[test]
    fn cell_rows_flags_scope_and_retries_are_strict() {
        let new = OLD_FLAGS | flags::WAVE_OPS;
        assert!(metadata(new, Some(THREADS), None));
        for (bits, dims, wave) in [
            (OLD_FLAGS, THREADS, None),
            (new ^ 1, THREADS, None),
            (new, [32, 1, 1], None),
            (new, [8, 3, 1], None),
            (new, THREADS, Some(32)),
            (new, THREADS, Some(64)),
        ] {
            assert!(!metadata(bits, Some(dims), wave));
        }
        assert!(feature_change(
            &OLD_SFI.to_le_bytes(),
            &(OLD_SFI | 0x4000).to_le_bytes()
        ));
        assert!(!feature_change(
            &OLD_SFI.to_le_bytes(),
            &(OLD_SFI | 0x4001).to_le_bytes()
        ));
        scoped(|| {
            let _outer = enter(PROGRAM, HwStage::Cs);
            assert_eq!(PHASE.get(), Phase::Emitting);
            assert!(scoped(|| ()).is_none());
            {
                let _nested = enter(PROGRAM, HwStage::Cs);
                assert_eq!(PHASE.get(), Phase::Nested);
                assert!(!requested(HwStage::Cs));
            }
            finish_form(|| {
                MADE.set(true);
                record(new, Some(THREADS), None, b"choice");
                Vec::new()
            });
            assert!(!requested(HwStage::Ps));
            assert!(!selected(b"choice"));
        })
        .unwrap();
        assert_eq!(PHASE.get(), Phase::Idle);
        assert!(!selected(b"choice"));
    }
}
