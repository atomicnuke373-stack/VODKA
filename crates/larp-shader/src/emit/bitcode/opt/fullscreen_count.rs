//! Two offline arrangements of one already-emitted pixel program.
//! There is no plan decoder, draw selector, cache insert or deployment hook.
//! The normal serializer runs first. Only the explicit offline caller may
//! extract a sibling, and it must prove an independent fresh control match.
use super::{Attr, Bin, Cast, Const, MdDef, Module, Op, Term, V, for_each_operand, pred};
use crate::emit::{self, HostShader, HwStage, MeshExact, by_hash};
use std::cell::Cell;

const PROGRAM: u64 = 0x60aa_3af5_24b8_e3d4;
const PIN: &str = "499504e30fad56284854cc192ad5740c7ded84e01c582ee93fa21e133164e2f0";
const BYTES: usize = 80_238;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trial {
    Balanced,
    Lagged,
}

fn which(id: u32) -> Option<Trial> {
    match id {
        0x4653_4301 => Some(Trial::Balanced),
        0x4653_4302 => Some(Trial::Lagged),
        _ => None,
    }
}

fn pinned(bytes: &[u8]) -> bool {
    bytes.len() == BYTES && bytes.starts_with(b"DXBC")
        && bytes[24..28] == (BYTES as u32).to_le_bytes()
        && blake3::Hasher::new().update(&bytes[..4]).update(&bytes[20..])
            .finalize().to_hex().as_str() == PIN
}

struct Capture {
    control: blake3::Hash,
    candidate: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Pending(Trial),
    Emitting(Trial),
    Finishing(Trial),
    Nested,
}

thread_local! {
    static PHASE: Cell<Phase> = const { Cell::new(Phase::Idle) };
    static RESULT: Cell<Option<Capture>> = const { Cell::new(None) };
}

fn scoped<T>(trial: Trial, f: impl FnOnce() -> T) -> Option<T> {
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
    Some(crate::with_translation_setting(&PHASE, Phase::Pending(trial), f))
}

pub(in crate::emit) struct Emission(Phase);
impl Drop for Emission {
    fn drop(&mut self) {
        PHASE.set(self.0);
    }
}

pub(in crate::emit) fn enter(id: u64, stage: HwStage) -> Option<Emission> {
    let old = PHASE.get();
    let next = match old {
        Phase::Idle => return None,
        Phase::Pending(trial) => {
            RESULT.set(None);
            if id == PROGRAM && stage == HwStage::Ps {
                Phase::Emitting(trial)
            } else {
                Phase::Nested
            }
        }
        _ => Phase::Nested,
    };
    PHASE.set(next);
    Some(Emission(old))
}

fn clean() -> bool {
    emit::supports_mesh_timing() && emit::mesh_exact() == MeshExact::Live
        && !super::mesh_idle::busy() && !super::broad::busy()
}

pub(in crate::emit) fn requested(stage: HwStage) -> bool {
    if !matches!(PHASE.get(), Phase::Emitting(_)) {
        return false;
    }
    // A retry that goes down a different path invalidates the capture.
    RESULT.set(None);
    stage == HwStage::Ps && by_hash::current_hash() == PROGRAM
        && by_hash::srv_bias_policy(PROGRAM) == Some(by_hash::current_opt_profile())
        && emit::lower::pixel_shift_context_clean() && clean()
}

pub(in crate::emit) fn finish_form(f: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
    let Phase::Emitting(trial) = PHASE.get() else { return f() };
    crate::with_translation_setting(&PHASE, Phase::Finishing(trial), f)
}

pub(in crate::emit) fn observe(m: &mut Module, control: &[u8], parts: &[(&[u8; 4], &[u8])]) {
    let Phase::Finishing(trial) = PHASE.get() else { return };
    RESULT.set(None);
    if by_hash::current_hash() == PROGRAM && pinned(control)
        && let Some(bytes) = alternate(m, parts, trial)
    {
        RESULT.set(Some(Capture { control: blake3::hash(control), candidate: bytes }));
    }
}

pub(in crate::emit) fn candidate(
    container: &[u8], original: &HostShader, trial_id: u32,
) -> Option<HostShader> {
    let trial = which(trial_id)?;
    if PHASE.get() != Phase::Idle || by_hash::current_hash() != 0
        || original.stage != HwStage::Ps || !pinned(&original.dxil)
        || emit::key::program_id(container) != PROGRAM
        || emit::translation_stage(container).ok()? != HwStage::Ps
        || !emit::lower::srv_bias_context_clean() || !clean()
    {
        return None;
    }
    by_hash::srv_bias_policy(PROGRAM)?;
    let alt = emit::with_postfx_strips(Default::default(), || {
        scoped(trial, || {
            let fresh = emit::translate(container).ok()?;
            let capture = RESULT.take()?;
            (capture.control == blake3::hash(&fresh.dxil)
                && emit::trial_mesh::same_original(original, fresh))
                .then_some(capture.candidate)
        })?
    })?;
    let mut host = original.clone();
    host.dxil = alt;
    use emit::FourCC;
    let a = emit::Container::parse(&original.dxil).ok()?;
    let b = emit::Container::parse(&host.dxil).ok()?;
    if !emit::trial_mesh::same_abi(original, &host)
        || a.version != b.version || b.size != host.dxil.len()
        || a.parts.len() != b.parts.len()
        || a.parts.iter().filter(|p| p.fourcc == FourCC::DXIL).count() != 1
        || a.part(FourCC::DXIL)?.data == b.part(FourCC::DXIL)?.data
        || a.parts.iter().zip(&b.parts)
            .any(|(p, q)| p.fourcc != q.fourcc || (p.fourcc != FourCC::DXIL && p.data != q.data))
    {
        return None;
    }
    Some(host)
}

// Reuse the control's exact signatures, feature flags, PSV and program header.
// The original DXIL must be reproducible from this exact, still-live Module.
fn alternate(m: &mut Module, parts: &[(&[u8; 4], &[u8])], trial: Trial) -> Option<Vec<u8>> {
    let (last, rest) = parts.split_last()?;
    let dx = last.1;
    if last.0 != b"DXIL" || dx.len() < 24 || dx.len() % 4 != 0
        || dx[..4] != 0x66u32.to_le_bytes()
        || dx[4..8] != u32::try_from(dx.len() / 4).ok()?.to_le_bytes()
        || &dx[8..12] != b"DXIL" || dx[12..16] != 0x106u32.to_le_bytes()
        || dx[16..20] != 16u32.to_le_bytes()
        || dx[20..24] != u32::try_from(dx.len() - 24).ok()?.to_le_bytes()
        || m.write().as_slice() != &dx[24..]
    {
        return None;
    }
    let mut edit = plan(m, trial)?;
    let strict = m.strict_fp_insts();
    edit.swap(m);
    // Restore even in the private translation. The call that supplied the
    // control never observes an altered module or a different output image.
    let bits = (m.strict_fp_insts() == strict).then(|| m.write());
    edit.swap(m);
    let bits = bits?;
    if bits.len() % 4 != 0 || bits.as_slice() == &dx[24..] {
        return None;
    }
    let size = u32::try_from(bits.len()).ok()?;
    let mut updated = dx[..24].to_vec();
    updated[4..8].copy_from_slice(&(size.checked_add(24)? / 4).to_le_bytes());
    updated[20..24].copy_from_slice(&size.to_le_bytes());
    updated.extend_from_slice(&bits);
    let mut changed = rest.to_vec();
    changed.push((b"DXIL", &updated));
    Some(emit::container::build(&changed))
}


// Locations within the exact 149-instruction body, named after the retained
// 60aa reference. Module instruction IDs are unrelated to disassembly IDs.
const FIRST: usize = 1938;
const END: usize = 2087;
const WIDTH: usize = END - FIRST;
const TAPS: usize = 12;
const SHIFT: [(usize, i32, usize); TAPS] = [
    (1938, -1, 0), (1939, -1, 1), (1940, 1, 0), (1941, 1, 1),
    (1942, -2, 0), (1943, -2, 1), (1944, 2, 1), (1945, -4, 0),
    (1946, 4, 0), (1947, -4, 1), (1948, 4, 1), (1968, 2, 0),
];
// Zero denotes the unmodified coordinate in the corresponding axis.
const XY: [(usize, usize); TAPS] = [
    (1938, 1939), (1940, 1939), (1938, 1941), (1940, 1941),
    (1942, 0), (1968, 0), (0, 1943), (0, 1944),
    (1945, 0), (1946, 0), (0, 1947), (0, 1948),
];
const DEPTH: [usize; TAPS] = [1951, 1953, 1957, 1961, 1965, 1970, 1974, 1978, 1982, 1986, 1990, 1994];
const VALUE: [usize; TAPS] = [1955, 1959, 1963, 1967, 1972, 1976, 1980, 1984, 1988, 1992, 1996, 1998];
const SUB: [usize; TAPS] = [1999, 2003, 2008, 2015, 2022, 2030, 2037, 2044, 2051, 2058, 2065, 2066];
const LT: [usize; TAPS] = [2002, 2006, 2012, 2019, 2025, 2034, 2041, 2048, 2055, 2062, 2070, 2074];
const MAD: [usize; TAPS] = [2000, 2010, 2017, 2027, 2032, 2039, 2046, 2053, 2060, 2068, 2076, 2080];
const NUM: [usize; TAPS] = [2007, 2014, 2021, 2029, 2036, 2043, 2050, 2057, 2064, 2072, 2078, 2082];
const COUNT: [usize; TAPS] = [2004, 2013, 2020, 2026, 2031, 2038, 2045, 2052, 2059, 2067, 2075, 2079];
const ADD: [usize; TAPS - 1] = [2009, 2016, 2023, 2028, 2035, 2042, 2049, 2056, 2063, 2071, 2077];

fn float(m: &Module, v: V, bits: u32) -> bool {
    m.f32_value(v).map(f32::to_bits) == Some(bits)
}

fn u32_k(m: &Module, v: V, n: u32) -> bool {
    m.int_k(v) == Some((32, u64::from(n)))
}

fn intrinsic<'a>(m: &'a Module, v: V, name: &str, op: u32, attr: Attr) -> Option<&'a [V]> {
    let Op::Call(f, _) = m.op_of(v)? else { return None };
    let (code, args) = m.call_args(v, name)?.split_first()?;
    (u32_k(m, *code, op) && m.funcs[*f as usize].attr == Some(attr)).then_some(args)
}

fn load(m: &Module, v: V, reg: u64, x: V, y: V) -> Option<V> {
    let [h, mip, u, w, tail @ ..] =
        intrinsic(m, v, "dx.op.textureLoad.f32", 66, Attr::ReadOnly)?
    else { return None };
    let [code, _, V::Const(properties)] = m.call_args(*h, "dx.op.annotateHandle")?
    else { return None };
    let Const::Aggregate(words) = &m.consts[*properties as usize].1 else { return None };
    (u32_k(m, *code, 216) && words.len() == 2
        && u32_k(m, V::Const(words[0]), 2) && u32_k(m, V::Const(words[1]), 1033)
        && m.singleton_binding(*h) == Some((reg, 2, 0))
        && u32_k(m, *mip, 0) && (*u, *w) == (x, y)
        && tail.len() == 4
        && tail.iter().all(|&t| {
            matches!(t, V::Const(i) if matches!(m.consts[i as usize].1, Const::Undef))
                && m.int_bits(m.type_of(t)) == Some(32)
        })).then_some(*h)
}

// Inputs proven by the pinned ordinary image and checked again here.
// Read-only and single-block, explicit mip zero, no derivative, wave,
// discard, helper transition, status channel, phi or write in this body.
fn matches_control(m: &Module, b: usize, uses: &[u32]) -> Option<(V, V)> {
    let block = &m.blocks[b];
    let ids = &block.body;
    if ids.len() != WIDTH || !block.phis.is_empty()
        || !matches!(block.term, Some(Term::Br(to)) if to != b)
    {
        return None;
    }
    let id = |n: usize| ids[n - FIRST];
    let v = |n| V::Inst(id(n));
    let op = |n| &m.insts[id(n) as usize].op;
    let nuses = |n| uses[id(n) as usize];
    let outside = |a| matches!(a, V::Inst(i) if !ids.contains(&i));
    let (&Op::Bin(Bin::Add, _, x), &Op::Bin(Bin::Add, _, y)) = (op(1938), op(1939))
    else { return None };
    if x == y || !outside(x) || !outside(y) {
        return None;
    }
    for (at, delta, axis) in SHIFT {
        let &Op::Bin(Bin::Add, k, base) = op(at) else { return None };
        if !u32_k(m, k, delta as u32) || base != [x, y][axis]
            || m.int_bits(m.type_of(base)) != Some(32)
        {
            return None;
        }
    }
    let &Op::Bin(Bin::Mul | Bin::ExactMul, ratio, centre_depth) = op(1949)
    else { return None };
    let &Op::Select(_, _, centre_squared) = op(NUM[0]) else { return None };
    let &Op::Select(_, two, one) = op(COUNT[0]) else { return None };
    let &Op::Select(_, zero, _) = op(2085) else { return None };
    if !outside(centre_depth) || !outside(centre_squared)
        || !float(m, ratio, 0x3b34_3958)
        || !float(m, two, 2.0f32.to_bits()) || !float(m, one, 1.0f32.to_bits())
        || !float(m, zero, 0) || nuses(1949) != TAPS as u32
    {
        return None;
    }
    let (mut sum, mut count) = (centre_squared, one);
    let mut textures = [None; 2];
    for i in 0..TAPS {
        let (u, w) = XY[i];
        let u = if u == 0 { x } else { v(u) };
        let w = if w == 0 { y } else { v(w) };
        for (j, at) in [DEPTH[i], VALUE[i]].into_iter().enumerate() {
            let h = load(m, v(at - 1), 14 + j as u64, u, w)?;
            if textures[j].replace(h).is_some_and(|prior| prior != h)
                || *op(at) != Op::Extract(v(at - 1), 0) || nuses(at - 1) != 1
                || nuses(at) != [1, 2][j]
            {
                return None;
            }
        }
        let (cmp, mad, sel, weight) = (LT[i], MAD[i], NUM[i], COUNT[i]);
        if *op(SUB[i]) != Op::Bin(Bin::Sub, v(DEPTH[i]), centre_depth)
            || intrinsic(m, v(cmp - 1), "dx.op.unary.f32", 6, Attr::ReadNone)? != [v(SUB[i])]
            || *op(cmp) != Op::Cmp(pred::OLT, v(cmp - 1), v(1949))
            || nuses(cmp) != 2 || nuses(SUB[i]) != 1 || nuses(cmp - 1) != 1
            || intrinsic(m, v(mad), "dx.op.tertiary.f32", 46, Attr::ReadNone)?
                != [v(VALUE[i]), v(VALUE[i]), sum]
            || *op(sel) != Op::Select(v(cmp), v(mad), sum)
            || nuses(mad) != 1 || nuses(sel) != 2
        {
            return None;
        }
        let accept = if i == 0 {
            two
        } else {
            let add = ADD[i - 1];
            if *op(add) != Op::Bin(Bin::Add, one, count)
                || nuses(add) != 1 || m.ty_f32 != Some(m.type_of(v(add)))
            {
                return None;
            }
            v(add)
        };
        if *op(weight) != Op::Select(v(cmp), accept, count)
            || nuses(weight) != (if i + 1 == TAPS { 1 } else { 2 })
            || m.ty_f32 != Some(m.type_of(v(weight)))
        {
            return None;
        }
        sum = v(sel);
        count = v(weight);
    }
    if *op(2081) != Op::Bin(Bin::SDiv, one, count)
        || !matches!(*op(2083), Op::Bin(Bin::Mul | Bin::ExactMul, a, r) if a == sum && r == v(2081))
        || *op(2084) != Op::Cmp(pred::OEQ, sum, zero)
        || *op(2085) != Op::Select(v(2084), zero, v(2083))
        || *op(2086) != Op::Cast(Cast::Bitcast, v(2085))
    {
        return None;
    }
    Some((one, zero))
}


// Preserve the original fdiv endpoint at %2079 by exchanging the old
// final increment and select slots. All intermediate sums are exact integers
// in [0, 13]. Even leaves that refer to an unordered compare are ordinary
// i1 values. The numerator, comparison rules and zero guard never change.
const LEAF: [usize; TAPS] = [2004, 2013, 2020, 2026, 2031, 2038, 2045, 2052, 2059, 2067, 2075, 2077];
const TREE: [(usize, usize, usize); 11] = [
    (2009, 2004, 2013), (2016, 2020, 2026), (2023, 2009, 2016),
    (2028, 2031, 2038), (2035, 2045, 2052), (2042, 2028, 2035),
    (2049, 2023, 2042), (2056, 2059, 2067), (2063, 2075, 2077),
    (2071, 2056, 2063), (2079, 2049, 2071),
];

struct Edit {
    block: usize,
    order: Vec<u32>,
    changes: Vec<(u32, Op)>,
}

impl Edit {
    fn swap(&mut self, m: &mut Module) {
        std::mem::swap(&mut self.order, &mut m.blocks[self.block].body);
        for (id, op) in &mut self.changes {
            std::mem::swap(op, &mut m.insts[*id as usize].op);
        }
    }

    // Require a permutation of this block, complete original instruction
    // ownership and dominance for every new same-block data dependency.
    fn safe(&self, m: &Module) -> bool {
        let original = &m.blocks[self.block].body;
        if self.order.len() != WIDTH || self.changes.len() != 22 {
            return false;
        }
        let mut place = vec![usize::MAX; m.insts.len()];
        for (at, &i) in self.order.iter().enumerate() {
            if std::mem::replace(&mut place[i as usize], at) != usize::MAX {
                return false;
            }
        }
        if original.iter().any(|&i| place[i as usize] == usize::MAX)
            || m.mds.iter().any(|md| matches!(md, MdDef::Value(_, V::Inst(i))
                if place[*i as usize] != usize::MAX))
        {
            return false;
        }
        for (b, block) in m.blocks.iter().enumerate() {
            if b != self.block
                && block.phis.iter().chain(&block.body).any(|&i| place[i as usize] != usize::MAX)
            {
                return false;
            }
        }
        for (at, &i) in self.order.iter().enumerate() {
            let op = self.changes.iter().find(|e| e.0 == i)
                .map_or(&m.insts[i as usize].op, |e| &e.1);
            let mut forward = false;
            for_each_operand(op, |a| {
                if let V::Inst(n) = a {
                    let pos = place[n as usize];
                    forward |= pos != usize::MAX && pos >= at;
                }
            });
            if forward {
                return false;
            }
        }
        true
    }
}

fn plan(m: &Module, trial: Trial) -> Option<Edit> {
    if !m.pixel_stage || m.idle_mesh_program != 0
        || m.blocks.is_empty() || m.blocks.len() > 8192 || m.insts.len() > 262_144
    {
        return None;
    }
    let uses = m.instruction_uses();
    let mut matches = (0..m.blocks.len()).filter_map(|b| {
        matches_control(m, b, &uses).map(|(one, zero)| (b, one, zero))
    });
    let (b, one, zero) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let body = &m.blocks[b].body;
    let id = |n: usize| body[n - FIRST];
    let v = |n| V::Inst(id(n));
    let mut changes = Vec::with_capacity(22);
    let mut numbers = Vec::with_capacity(WIDTH);
    let mut next = 0;
    for n in FIRST..END {
        if ADD.contains(&n) {
            continue;
        }
        if let Some(i) = COUNT.iter().position(|&at| at == n) {
            if i != 0 {
                changes.push((id(LEAF[i]), Op::Select(v(LT[i]), one, zero)));
            }
            numbers.push(LEAF[i]);
            while let Some(&(out, left, right)) = TREE.get(next) {
                if numbers.last() != Some(&right) {
                    break;
                }
                changes.push((id(out), Op::Bin(Bin::Add, v(left), v(right))));
                numbers.push(out);
                next += 1;
            }
        } else {
            numbers.push(n);
        }
    }
    if next != TREE.len() || numbers.len() != WIDTH {
        return None;
    }
    if trial == Trial::Lagged {
        // Four complete value reads before starting tap zero, then one
        // further completed pair per numerator step. A depth read may be
        // one ahead, as in the original interleaving. Keep both streams
        // stable, including the delayed +2 X coordinate and every extract.
        let mut scheduled = Vec::with_capacity(WIDTH);
        let (mut read, mut math) = (0, SUB[0] - FIRST);
        for (i, &end) in NUM.iter().enumerate() {
            let through = VALUE[(i + 3).min(TAPS - 1)] + 1 - FIRST;
            scheduled.extend_from_slice(numbers.get(read..through)?);
            read = through;
            loop {
                let n = *numbers.get(math)?;
                scheduled.push(n);
                math += 1;
                if n == end {
                    break;
                }
            }
        }
        if read != SUB[0] - FIRST {
            return None;
        }
        scheduled.extend_from_slice(numbers.get(math..)?);
        numbers = scheduled;
    }
    let edit = Edit { block: b, order: numbers.into_iter().map(id).collect(), changes };
    edit.safe(m).then_some(edit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::shader::Shader;

    fn ix(v: V) -> u32 {
        let V::Inst(i) = v else { panic!("expected an instruction") };
        i
    }

    // Build the two-resource data flow from scratch in dependency order.
    // Linearize it like the retained ordinary block only after construction.
    fn fixture() -> (Module, usize) {
        let mut s = Shader::new(true);
        let (entry, b, exit) = (s.entry, s.m.new_block(), s.m.new_block());
        let z = s.m.i32(0);
        let one = s.m.i32(1);
        let x = s.m.bin(entry, Bin::Add, one, z);
        let y = s.m.bin(entry, Bin::Add, one, one);
        let d = s.m.cast(entry, Cast::UiToFp, x, s.t.f32);
        let c = s.m.cast(entry, Cast::UiToFp, y, s.t.f32);
        let centre = s.m.bin(entry, Bin::Mul, c, c);
        let textures = [s.table_srv_handle(14, (2, 1033)), s.table_srv_handle(15, (2, 1033))];
        let gate = s.m.cmp(entry, pred::NE, x, y);
        s.m.terminate(entry, Term::CondBr(gate, b, exit));
        let mut row = [z; WIDTH];
        for (at, delta, axis) in SHIFT {
            let k = s.m.i32(delta as u32);
            row[at - FIRST] = s.m.bin(b, Bin::Add, k, [x, y][axis]);
        }
        let threshold = s.m.f32(0x3b34_3958);
        let bound = s.m.bin(b, Bin::Mul, threshold, d);
        row[1949 - FIRST] = bound;
        let undef = s.m.undef(s.t.i32);
        let f0 = s.m.f32(0);
        let f1 = s.m.f32(1.0f32.to_bits());
        let f2 = s.m.f32(2.0f32.to_bits());
        let (mut count, mut sum) = (f1, centre);
        for i in 0..TAPS {
            let (a, w) = XY[i];
            let u = if a == 0 { x } else { row[a - FIRST] };
            let v = if w == 0 { y } else { row[w - FIRST] };
            for (at, handle) in [DEPTH[i], VALUE[i]].into_iter().zip(textures) {
                let raw = s.m.emit_dx_op(b, "textureLoad.f32", Attr::ReadOnly, s.t.res_ret, 66,
                    &[handle, z, u, v, undef, undef, undef, undef]);
                row[at - 1 - FIRST] = raw;
                row[at - FIRST] = s.m.extract(b, raw, 0);
            }
            let delta = s.m.bin(b, Bin::Sub, row[DEPTH[i] - FIRST], d);
            let abs = s.m.emit_dx_op(b, "unary.f32", Attr::ReadNone, s.t.f32, 6, &[delta]);
            let pred = s.m.cmp(b, pred::OLT, abs, bound);
            let value = row[VALUE[i] - FIRST];
            let mad = s.m.emit_dx_op(b, "tertiary.f32", Attr::ReadNone, s.t.f32, 46,
                &[value, value, sum]);
            sum = s.m.select(b, pred, mad, sum);
            let increment = if i == 0 { f2 } else {
                let add = s.m.bin(b, Bin::Add, f1, count);
                row[ADD[i - 1] - FIRST] = add;
                add
            };
            count = s.m.select(b, pred, increment, count);
            for (n, a) in [
                (SUB[i], delta), (LT[i] - 1, abs), (LT[i], pred), (MAD[i], mad),
                (NUM[i], sum), (COUNT[i], count),
            ] {
                row[n - FIRST] = a;
            }
        }
        let rcp = s.m.bin(b, Bin::SDiv, f1, count);
        let product = s.m.bin(b, Bin::Mul, sum, rcp);
        let check = s.m.cmp(b, pred::OEQ, sum, f0);
        let output = s.m.select(b, check, f0, product);
        let bits = s.m.cast(b, Cast::Bitcast, output, s.t.i32);
        for (n, a) in [(2081, rcp), (2083, product), (2084, check), (2085, output), (2086, bits)] {
            row[n - FIRST] = a;
        }
        assert_eq!(s.m.blocks[b].body.len(), WIDTH);
        s.m.blocks[b].body = row.into_iter().map(ix).collect();
        s.m.terminate(b, Term::Br(exit));
        s.m.terminate(exit, Term::Ret);
        (s.m, b)
    }

    fn count(m: &Module, input: V, tests: &[V], mask: u32) -> f32 {
        if let Some(c) = m.f32_value(input) {
            return c;
        }
        match *m.op_of(input).unwrap() {
            Op::Select(p, yes, no) => {
                let bit = tests.iter().position(|&v| v == p).unwrap();
                count(m, if mask & (1 << bit) != 0 { yes } else { no }, tests, mask)
            }
            Op::Bin(Bin::Add, a, b) => count(m, a, tests, mask) + count(m, b, tests, mask),
            _ => panic!("not in the approved count tree"),
        }
    }

    #[test]
    fn fullscreen_count_masks_and_unchanged_numerator() {
        for trial in [Trial::Balanced, Trial::Lagged] {
            let (mut m, b) = fixture();
            let old = m.blocks[b].body.clone();
            let v = |at: usize| V::Inst(old[at - FIRST]);
            let predicates = LT.map(v);
            let ops = old.iter().map(|&n| m.insts[n as usize].op.clone()).collect::<Vec<_>>();
            let strict = m.strict_fp_insts();
            let mut edit = plan(&m, trial).expect("approved fixture");
            for mask in 0..4096u32 {
                assert_eq!(count(&m, v(2079), &predicates, mask), (1 + mask.count_ones()) as f32);
            }
            edit.swap(&mut m);
            assert_eq!(strict, m.strict_fp_insts());
            for mask in 0..4096u32 {
                assert_eq!(count(&m, v(2079), &predicates, mask), (1 + mask.count_ones()) as f32);
            }
            let kept = |i: usize| !COUNT.contains(&i) && !ADD.contains(&i);
            let mut before = Vec::new();
            for n in FIRST..END {
                if kept(n) {
                    before.push(old[n - FIRST]);
                    assert_eq!(m.op_of(v(n)), Some(&ops[n - FIRST]));
                }
            }
            let after = m.blocks[b].body.iter().copied()
                .filter(|n| before.contains(n)).collect::<Vec<_>>();
            if trial == Trial::Balanced {
                assert_eq!(after, before);
            } else {
                let split = SUB[0] - FIRST;
                let left = after.iter().copied().filter(|n| before[..split].contains(n));
                let right = after.iter().copied().filter(|n| before[split..].contains(n));
                assert!(left.eq(before[..split].iter().copied()));
                assert!(right.eq(before[split..].iter().copied()));
                assert_eq!(after[VALUE[3] + 1 - FIRST], ix(v(SUB[0])));
            }
            assert!(plan(&m, trial).is_none());
            edit.swap(&mut m);
            assert_eq!(m.blocks[b].body, old);
            for (i, a) in old.iter().zip(&ops) {
                assert_eq!(&m.insts[*i as usize].op, a);
            }
        }
    }

    #[test]
    fn fullscreen_count_rejects_changed_taps_or_escaping_values() {
        for case in ["alias", "mip", "coordinate", "field", "immediate", "count", "negative-zero",
            "leak", "shared-predicate", "lt", "mad", "weight", "extra", "stage", "edge", "phi"]
        {
            let (mut m, b) = fixture();
            let original = m.blocks[b].body.clone();
            let id = |n: usize| original[n - FIRST] as usize;
            let v = |n| V::Inst(id(n) as u32);
            let exit = b + 1;
            let one = m.i32(1);
            let f = m.f32(1.0f32.to_bits());
            let nz = m.f32(0x8000_0000);
            match case {
                "mip" | "coordinate" | "immediate" | "alias" => {
                    let handle = m.call_args(v(1954), "dx.op.textureLoad.f32").unwrap()[1];
                    let Op::Call(_, args) = &mut m.insts[id(1950)].op else { unreachable!() };
                    match case {
                        "mip" => args[2] = one,
                        "coordinate" => args[3] = v(1940),
                        "immediate" => args[6] = one,
                        _ => args[1] = handle,
                    }
                }
                "field" => m.insts[id(1951)].op = Op::Extract(v(1950), 1),
                "count" => m.insts[id(2009)].op = Op::Bin(Bin::Add, f, f),
                "negative-zero" => m.insts[id(2085)].op = Op::Select(v(2084), nz, v(2083)),
                "leak" => { m.bin(exit, Bin::Add, v(2013), f); }
                "shared-predicate" => { m.select(exit, v(2002), f, f); }
                "lt" => m.insts[id(2002)].op = Op::Cmp(pred::OLE, v(2001), v(1949)),
                "mad" => {
                    let Op::Call(_, a) = &mut m.insts[id(2010)].op else { unreachable!() };
                    a[2] = v(1955);
                }
                "weight" => m.insts[id(2079)].op = Op::Select(v(2074), v(2075), v(2077)),
                "extra" => { m.bin(b, Bin::Add, f, f); }
                "stage" => m.pixel_stage = false,
                "edge" => m.terminate(b, Term::Br(b)),
                "phi" => { let ty = m.type_of(f); m.phi(b, ty); }
                _ => unreachable!(),
            }
            let before = m.blocks[b].body.clone();
            for trial in [Trial::Balanced, Trial::Lagged] {
                assert!(plan(&m, trial).is_none(), "{case}");
                assert_eq!(m.blocks[b].body, before);
            }
        }
    }

    #[test]
    fn fullscreen_count_only_exact_private_ids() {
        assert_eq!(which(0x4653_4301), Some(Trial::Balanced));
        assert_eq!(which(0x4653_4302), Some(Trial::Lagged));
        for key in [0, 1, 2, 15, 0x4653_4300, 0x4653_4303, u32::MAX] {
            assert_eq!(which(key), None);
        }
        assert_eq!(PHASE.get(), Phase::Idle);
        scoped(Trial::Balanced, || {
            let prior = PHASE.get();
            assert!(scoped(Trial::Lagged, || panic!("nested")).is_none());
            {
                let _other = enter(0x1cd9_bc63_4417_a981, HwStage::Ps);
                assert_eq!(PHASE.get(), Phase::Nested);
            }
            assert_eq!(PHASE.get(), prior);
            let _main = enter(PROGRAM, HwStage::Ps);
            assert_eq!(PHASE.get(), Phase::Emitting(Trial::Balanced));
            finish_form(|| { assert_eq!(PHASE.get(), Phase::Finishing(Trial::Balanced)); vec![] });
        }).unwrap();
        assert_eq!(PHASE.get(), Phase::Idle);
        assert!(!pinned(&[0; 28]));
    }
}
