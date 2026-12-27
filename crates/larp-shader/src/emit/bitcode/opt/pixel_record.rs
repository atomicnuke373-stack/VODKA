//! Offline address trial for five pinned PS images. Both live shift fields are retained.
//! Emit the control as usual, only extract an alternative when expressly asked.
//! No runtime or cache integration. Derived from the existing pixel_shift capture scope.
use super::{Bin, Cast, Const, Module, Op, Term, V, pred, successors};
use crate::emit::{self, HostShader, HwStage, MeshExact, RootType, UserData, by_hash};
use std::cell::Cell;

const CAP: u32 = 0x7fff_ffc0;
const OFFSETS: [u32; 9] = [24, 28, 32, 52, 64, 68, 80, 84, 88];
const LAST: u32 = OFFSETS[OFFSETS.len() - 1];
const LIMIT: u32 = (CAP - 12 - LAST) / 100 - 255;

#[derive(Clone, Copy)]
struct Pin {
    id: u64,
    bytes: usize,
    root: u32,
    digest: &'static str,
}

const PINS: [Pin; 6] = [
    Pin {
        id: 0x19ac_d330_dacc_8f32,
        bytes: 78883,
        root: 130,
        digest: "f9b3b120ea52bdffcb8a79e98129f2460195b5119cd585d221a92588fb53772b",
    },
    Pin {
        id: 0x11f0_5e25_425b_af60,
        bytes: 99765,
        root: 132,
        digest: "a0c335b50b8c2364b4eaf6f2010d1c60072a5b81a0d8a0aa58e1e0e52ac4905b",
    },
    Pin {
        id: 0x8866_d7d1_9733_564c,
        bytes: 78091,
        root: 130,
        digest: "b38f00972092ff5913bacba93a8abd6858145946bea53d93b02485c729671595",
    },
    Pin {
        id: 0x166f_b96b_4a45_84e0,
        bytes: 78091,
        root: 130,
        digest: "b38f00972092ff5913bacba93a8abd6858145946bea53d93b02485c729671595",
    },
    Pin {
        id: 0x4b3d_2c8f_7a15_e7a1,
        bytes: 93699,
        root: 131,
        digest: "d01af5522ecdc3ababf3c59a31687a82999c25b38a88676e7883b40ea2666eea",
    },
    Pin {
        id: 0xd202_8210_9da0_cc14,
        bytes: 84783,
        root: 130,
        digest: "025983b5edd07489d0d9345ecac80d0205142ae3b73f911754d696a769ed0746",
    },
];

fn pin(id: u64) -> Option<Pin> {
    PINS.iter().copied().find(|p| p.id == id)
}

fn pinned(dx: &[u8], p: Pin) -> bool {
    dx.len() == p.bytes
        && dx.starts_with(b"DXBC")
        && dx[24..28] == (p.bytes as u32).to_le_bytes()
        && blake3::Hasher::new()
            .update(&dx[..4])
            .update(&dx[20..])
            .finalize()
            .to_hex()
            .as_str()
            == p.digest
}

// User-data indices are not positions in the metadata vector. Some earlier
// positions can be holes. The final two words must be unique in both senses.
fn layout(user: &[UserData]) -> bool {
    let mut used = 0u32;
    for u in user {
        if u.index > 18 || used & (1 << u.index) != 0 {
            return false;
        }
        used |= 1 << u.index;
        let guard = u.root == RootType::Other(emit::USER_ZERO);
        let shifts = u.root == RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS);
        if guard != (u.index == 17)
            || shifts != (u.index == 18)
            || ((guard || shifts) && (u.slot != 0 || u.dword != 0))
        {
            return false;
        }
    }
    used & (3 << 17) == 3 << 17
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
    static TARGET: Cell<u64> = const { Cell::new(0) };
    static RESULT: Cell<Option<Capture>> = const { Cell::new(None) };
}

fn scoped<T>(id: u64, f: impl FnOnce() -> T) -> Option<T> {
    if PHASE.get() != Phase::Idle || TARGET.get() != 0 || pin(id).is_none() {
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
    Some(crate::with_translation_setting(&TARGET, id, || {
        crate::with_translation_setting(&PHASE, Phase::Pending, f)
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
    if old == Phase::Pending {
        RESULT.set(None);
    }
    let ours = old == Phase::Pending && id == TARGET.get() && stage == HwStage::Ps;
    PHASE.set(if ours { Phase::Emitting } else { Phase::Nested });
    Some(Emission(old))
}

fn clean() -> bool {
    emit::supports_mesh_timing()
        && emit::mesh_exact() == MeshExact::Live
        && !super::mesh_idle::busy()
        && !super::broad::busy()
}

pub(in crate::emit) fn requested(stage: HwStage, user: &[UserData]) -> bool {
    if PHASE.get() != Phase::Emitting {
        return false;
    }
    // Even a retry that takes a fallback path invalidates a previous capture.
    RESULT.set(None);
    let id = TARGET.get();
    stage == HwStage::Ps
        && layout(user)
        && by_hash::current_hash() == id
        && by_hash::srv_bias_policy(id) == Some(by_hash::current_opt_profile())
        && emit::lower::pixel_shift_context_clean()
        && clean()
}

pub(in crate::emit) fn finish_form(f: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
    crate::with_translation_setting(&PHASE, Phase::Finishing, f)
}

pub(in crate::emit) fn observe(m: &mut Module, control: &[u8], parts: &[(&[u8; 4], &[u8])]) {
    if PHASE.get() != Phase::Finishing {
        return;
    }
    RESULT.set(None);
    if let Some(p) = pin(TARGET.get())
        && by_hash::current_hash() == p.id
        && pinned(control, p)
        && let Some(candidate) = alternate(m, parts, p.root)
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

pub(in crate::emit) fn candidate(container: &[u8], original: &HostShader) -> Option<HostShader> {
    let id = emit::key::program_id(container);
    let p = pin(id)?;
    if PHASE.get() != Phase::Idle
        || TARGET.get() != 0
        || by_hash::current_hash() != 0
        || original.stage != HwStage::Ps
        || !pinned(&original.dxil, p)
        || !layout(&original.user_data)
        || original.user_data_dwords() != 20
        || !original.root_srvs.contains(&(p.root as u8))
        || !emit::lower::srv_bias_context_clean()
        || !clean()
        || emit::translation_stage(container).ok()? != HwStage::Ps
    {
        return None;
    }
    by_hash::srv_bias_policy(id)?;
    let alt = emit::with_postfx_strips(Default::default(), || {
        scoped(id, || {
            let fresh = emit::translate(container).ok()?;
            let alt = selected(&fresh.dxil)?;
            emit::trial_mesh::same_original(original, fresh).then_some(alt)
        })?
    })?;
    let mut host = original.clone();
    host.dxil = alt;
    use emit::FourCC;
    let a = emit::Container::parse(&original.dxil).ok()?;
    let b = emit::Container::parse(&host.dxil).ok()?;
    if !emit::trial_mesh::same_abi(original, &host)
        || a.version != b.version
        || b.size != host.dxil.len()
        || a.parts.len() != b.parts.len()
        || a.parts.iter().filter(|p| p.fourcc == FourCC::DXIL).count() != 1
        || a.part(FourCC::DXIL)?.data == b.part(FourCC::DXIL)?.data
        || a.parts
            .iter()
            .zip(&b.parts)
            .any(|(p, q)| p.fourcc != q.fourcc || (p.fourcc != FourCC::DXIL && p.data != q.data))
    {
        return None;
    }
    Some(host)
}

// The control is already serialized. Reuse its exact signatures, PSV, HASH,
// feature flags and DXIL program header. Only the bitcode and sizes change.
fn alternate(m: &mut Module, parts: &[(&[u8; 4], &[u8])], root: u32) -> Option<Vec<u8>> {
    let (last, rest) = parts.split_last()?;
    let dx = last.1;
    if last.0 != b"DXIL"
        || dx.len() < 24
        || dx.len() % 4 != 0
        || dx[..4] != 0x66u32.to_le_bytes()
        || dx[4..8] != u32::try_from(dx.len() / 4).ok()?.to_le_bytes()
        || &dx[8..12] != b"DXIL"
        || dx[12..16] != 0x106u32.to_le_bytes()
        || dx[16..20] != 16u32.to_le_bytes()
        || dx[20..24] != u32::try_from(dx.len() - 24).ok()?.to_le_bytes()
        || !rewrite(m, root)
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

// Match the actual protected b0 load. Neither this read nor the guard word is changed.
// The two separate live masks below must originate at this exact SSA value.
fn source(m: &Module, value: V, uses: &[u32]) -> Option<V> {
    let Op::Extract(row @ V::Inst(r), 2) = *m.op_of(value)? else {
        return None;
    };
    let [op, h, index] = m.call_args(row, "dx.op.cbufferLoadLegacy.i32")? else {
        return None;
    };
    let V::Inst(i) = *index else { return None };
    let Op::Bin(Bin::Add, four, guard) = *m.op_of(*index)? else {
        return None;
    };
    let Op::Extract(guard_row, 1) = *m.op_of(guard)? else {
        return None;
    };
    let [load, cbv, base] = m.call_args(guard_row, "dx.op.cbufferLoadLegacy.i32")? else {
        return None;
    };
    let [anno, bound, V::Const(props)] = m.call_args(*h, "dx.op.annotateHandle")? else {
        return None;
    };
    let Const::Aggregate(words) = &m.consts[*props as usize].1 else {
        return None;
    };
    let [create, _, zero, _] = m.call_args(*bound, "dx.op.createHandleFromBinding")? else {
        return None;
    };
    (uses[r as usize] == 1
        && uses[i as usize] == 1
        && m.int_bits(m.type_of(value)) == Some(32)
        && m.int_bits(m.type_of(guard)) == Some(32)
        && m.int_bits(m.type_of(*index)) == Some(32)
        && m.int_k(*op) == Some((32, 59))
        && m.int_k(*load) == Some((32, 59))
        && m.int_k(four) == Some((32, 4))
        && m.int_k(*base) == Some((32, 4))
        && h == cbv
        && m.singleton_binding(*h) == Some((0, u64::from(emit::USER_DATA_SPACE), 2))
        && m.int_k(*anno) == Some((32, 216))
        && words.len() == 2
        && m.int_k(V::Const(words[0])) == Some((32, 13))
        && m.int_k(V::Const(words[1])) == Some((32, 80))
        && m.int_k(*create) == Some((32, 217))
        && m.int_k(*zero) == Some((32, 0)))
    .then_some(*zero)
}

fn word32(m: &Module, v: V, n: u32) -> bool {
    m.int_k(v) == Some((32, u64::from(n)))
}

fn undef32(m: &Module, v: V) -> bool {
    matches!(v, V::Const(i) if matches!(m.consts[i as usize].1, Const::Undef))
        && m.int_bits(m.type_of(v)) == Some(32)
}

// Only a singleton non-divergent raw SRV. No additional lanes or extracted status.
fn scalar(m: &Module, load: V, reg: u32, space: u32) -> Option<(V, V)> {
    let V::Inst(i) = load else { return None };
    m.raw_srv_load(i)?;
    let [opcode, h, at, undef, mask, alignment] = m.call_args(load, "dx.op.rawBufferLoad.f32")?
    else {
        return None;
    };
    let [anno, handle, V::Const(props)] = m.call_args(*h, "dx.op.annotateHandle")? else {
        return None;
    };
    let Const::Aggregate(words) = &m.consts[*props as usize].1 else {
        return None;
    };
    let [op, _, index, _] = m.call_args(*handle, "dx.op.createHandleFromBinding")? else {
        return None;
    };
    (word32(m, *opcode, 139)
        && word32(m, *anno, 216)
        && words.len() == 2
        && word32(m, V::Const(words[1]), 0)
        && word32(m, *op, 217)
        && word32(m, *index, reg)
        && m.singleton_binding(*h) == Some((u64::from(reg), u64::from(space), 0))
        && undef32(m, *undef)
        && m.int_k(*mask) == Some((8, 1))
        && word32(m, *alignment, 4)
        && m.int_bits(m.type_of(*at)) == Some(32))
    .then_some((*h, *at))
}

fn bin(m: &Module, value: V, kind: Bin) -> Option<(V, V)> {
    let Op::Bin(op, a, b) = *m.op_of(value)? else {
        return None;
    };
    (op == kind && m.int_bits(m.type_of(value)) == Some(32)).then_some((a, b))
}

// Walk both operands, not just a stride constant. The branch uses the existing
// read from the fixed root SRV, never the interpolant, a heap lookup or a phi.
fn index_source(m: &Module, base: V, shift_word: V, root: u32, uses: &[u32]) -> Option<V> {
    let (index, stride) = bin(m, base, Bin::Mul)?;
    let (u, lane) = bin(m, index, Bin::Add)?;
    let (mask, input) = bin(m, lane, Bin::And)?;
    let [load, reg, row, col, element] = m.call_args(input, "dx.op.loadInput.i32")? else {
        return None;
    };
    let Op::Cast(Cast::Bitcast, component) = *m.op_of(u)? else {
        return None;
    };
    let Op::Extract(raw @ V::Inst(i), 0) = *m.op_of(component)? else {
        return None;
    };
    let (_, at) = scalar(m, raw, root, 1)?;
    let (off, shift) = bin(m, at, Bin::Add)?;
    let (field, byte_mask) = bin(m, shift, Bin::And)?;
    let (word, bits) = bin(m, field, Bin::LShr)?;
    (matches!(root, 130..=132)
        && word32(m, stride, 100)
        && word32(m, mask, 255)
        && word32(m, *load, 4)
        && word32(m, *reg, 3)
        && word32(m, *row, 0)
        && m.int_k(*col) == Some((8, 0))
        && undef32(m, *element)
        && uses[i as usize] == 1
        && m.int_bits(m.type_of(u)) == Some(32)
        && word32(m, off, 1024)
        && word32(m, byte_mask, 12)
        && word == shift_word
        && word32(m, bits, 2 * (root - 129)))
    .then_some(u)
}

const PREFIX: usize = 3 + 6 * OFFSETS.len();
struct Plan {
    block: usize,
    parent: usize,
    cond: V,
    other: usize,
    u: V,
    base: V,
    shift: V,
}

// A single non-loop false edge. The old block retains its identity, all its
// successors, and every memory operation. No existing phi edge needs rewriting.
fn acyclic(m: &Module, b: usize) -> bool {
    let mut seen = vec![false; m.blocks.len()];
    let mut stack = successors(m.blocks[b].term).to_vec();
    while let Some(at) = stack.pop() {
        if at == b {
            return false;
        }
        if !seen[at] {
            seen[at] = true;
            stack.extend_from_slice(&successors(m.blocks[at].term));
        }
    }
    true
}

fn match_prefix(
    m: &Module,
    root: u32,
    b: usize,
    preds: &[usize],
    uses: &[u32],
    defs: &[usize],
    idom: &[usize],
) -> Option<Plan> {
    let [parent] = preds else { return None };
    let Some(Term::CondBr(cond, other, edge)) = m.blocks[*parent].term else {
        return None;
    };
    if b == 0 || edge != b || other == b || !m.blocks[b].phis.is_empty() {
        return None;
    }
    let ids = m.blocks[b].body.get(..PREFIX)?;
    let v = |i: usize| V::Inst(ids[i]);
    let n = |i: usize| uses[ids[i] as usize];
    let (base, _) = bin(m, v(0), Bin::Add)?;
    let (word, bits) = bin(m, v(1), Bin::LShr)?;
    let (field, mask) = bin(m, v(2), Bin::And)?;
    let (cap, shift) = bin(m, v(3), Bin::Sub)?;
    if !word32(m, bits, 22)
        || field != v(1)
        || !word32(m, mask, 12)
        || !word32(m, cap, CAP)
        || shift != v(2)
        || n(1) != 1
        || n(2) != 10
        || n(3) != 9
    {
        return None;
    }
    source(m, word, uses)?;
    let u = index_source(m, base, word, root, uses)?;
    for required in [u, base, word] {
        let V::Inst(i) = required else { return None };
        let d = defs[i as usize];
        if d == usize::MAX || !Module::dominates(idom, d, *parent) {
            return None;
        }
    }
    let mut view = None;
    for (j, k) in OFFSETS.iter().copied().enumerate() {
        let arg = if j == 0 { 0 } else { 3 + 6 * j };
        let min = 4 + 6 * j;
        let (x, delta) = bin(m, v(arg), Bin::Add)?;
        let [op, off, bound] = m.call_args(v(min), "dx.op.binary.i32")? else {
            return None;
        };
        let (lo, s) = bin(m, v(min + 1), Bin::Add)?;
        let (h, addr) = scalar(m, v(min + 2), 3, 2)?;
        if x != base
            || !word32(m, delta, k)
            || !word32(m, *op, 40)
            || *off != v(arg)
            || *bound != v(3)
            || lo != v(min)
            || s != shift
            || view.replace(h).is_some_and(|last| h != last)
            || addr != v(min + 1)
            || m.op_of(v(min + 3))? != &Op::Extract(v(min + 2), 0)
            || m.op_of(v(min + 4))? != &Op::Cast(Cast::Bitcast, v(min + 3))
            || m.int_bits(m.type_of(v(min + 4))) != Some(32)
            || [arg, min, min + 1, min + 2, min + 3]
                .iter()
                .any(|&i| n(i) != 1)
        {
            return None;
        }
    }
    acyclic(m, b).then_some(Plan {
        block: b,
        parent: *parent,
        cond,
        other,
        u,
        base,
        shift,
    })
}

fn plan(m: &Module, root: u32) -> Option<Plan> {
    if !m.pixel_stage
        || m.idle_mesh_program != 0
        || m.blocks.is_empty()
        || m.blocks.len() > 8192
        || m.insts.len() > 262_144
    {
        return None;
    }
    let uses = m.instruction_uses();
    let (order, preds, idom) = m.analyze();
    let mut defs = vec![usize::MAX; m.insts.len()];
    for &b in &order {
        for &i in m.blocks[b].phis.iter().chain(&m.blocks[b].body) {
            if std::mem::replace(&mut defs[i as usize], b) != usize::MAX {
                return None;
            }
        }
    }
    let mut found = None;
    for b in order {
        if let Some(hit) = match_prefix(m, root, b, &preds[b], &uses, &defs, &idom)
            && found.replace(hit).is_some()
        {
            return None;
        }
    }
    found
}

// U <= LIMIT => (U + (input & 255))*100 + k + s <= CAP.
// All intermediate additions and the product fit u32, even for k=88 and
// s=12. Otherwise retain every original wrapping add and clamp verbatim.
fn rewrite(m: &mut Module, root: u32) -> bool {
    let Some(Plan {
        block,
        parent,
        cond,
        other,
        u,
        base,
        shift,
    }) = plan(m, root)
    else {
        return false;
    };
    let (guard, fast, slow) = (m.new_block(), m.new_block(), m.new_block());
    let prefix: Vec<u32> = m.blocks[block].body.drain(..PREFIX).collect();
    m.terminate(parent, Term::CondBr(cond, other, guard));
    m.blocks[guard].body.extend_from_slice(&prefix[1..3]);
    let limit = m.i32(LIMIT);
    let ok = m.cmp(guard, pred::IULE, u, limit);
    m.terminate(guard, Term::CondBr(ok, fast, slow));
    let first = m.bin(fast, Bin::Add, base, shift);
    m.blocks[slow].body.push(prefix[3]);
    let mut reads = Vec::with_capacity(27);
    let ty = m.type_of(base);
    for (j, k) in OFFSETS.iter().copied().enumerate() {
        let arg = if j == 0 { 0 } else { 3 + 6 * j };
        let min = 4 + 6 * j;
        let delta = m.i32(k);
        let direct = m.bin(fast, Bin::Add, first, delta);
        let fallback = V::Inst(prefix[min + 1]);
        m.blocks[slow]
            .body
            .extend([prefix[arg], prefix[min], prefix[min + 1]]);
        let addr = m.phi(block, ty);
        m.set_phi(addr, vec![(direct, fast), (fallback, slow)]);
        let Op::Call(_, args) = &mut m.insts[prefix[min + 2] as usize].op else {
            unreachable!("matched raw SRV call")
        };
        args[2] = addr;
        reads.extend_from_slice(&prefix[min + 2..=min + 4]);
    }
    m.terminate(fast, Term::Br(block));
    m.terminate(slow, Term::Br(block));
    m.blocks[block].body.splice(..0, reads);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::bitcode::Attr;
    use crate::emit::shader::Shader;

    fn fixture(root: u32, bad: &str) -> (Module, usize, V) {
        let mut s = Shader::new(bad != "compute");
        let b = s.entry;
        let exit = s.m.new_block();
        let row = s.m.new_block();
        let user = s.user_data_handle();
        let handle = s.m.call_args(user, "dx.op.annotateHandle").unwrap()[1];
        let cb = s.annotate(b, handle, 13, if bad == "cb-size" { 64 } else { 80 });
        let seed = s.root_srv_handle(root as u8);
        let table = if bad == "table-space" {
            s.root_srv_handle(3)
        } else {
            s.table_srv_handle(3, (11, 0))
        };
        let t = s.t.i32;
        let (zero, four) = (s.m.i32(0), s.m.i32(4));
        let undef = s.m.undef(t);
        let (one, col) = (s.m.i8(1), s.m.i8(0));
        let reg = s.m.i32(3);
        let input = s.op(
            b,
            "loadInput.i32",
            Attr::ReadNone,
            t,
            4,
            &[reg, zero, col, undef],
        );
        let c = s.op(
            b,
            "cbufferLoadLegacy.i32",
            Attr::ReadOnly,
            s.t.cbuf_ret,
            59,
            &[cb, four],
        );
        let guard = s.m.extract(b, c, 1);
        let index = s.m.bin(b, Bin::Add, four, guard);
        let ix = if bad == "unprotected" { four } else { index };
        let c = s.op(
            b,
            "cbufferLoadLegacy.i32",
            Attr::ReadOnly,
            s.t.cbuf_ret,
            59,
            &[cb, ix],
        );
        let word = s.m.extract(b, c, if bad == "cb-component" { 3 } else { 2 });
        let low_mask = s.m.i32(12);
        let bits = s.m.i32(if bad == "root-field" {
            10
        } else {
            2 * (root - 129)
        });
        let a = s.m.bin(b, Bin::LShr, word, bits);
        let a = s.m.bin(b, Bin::And, a, low_mask);
        let k = s.m.i32(1024);
        let addr = s.m.bin(b, Bin::Add, k, a);
        let addr = if bad == "varying-index" { input } else { addr };
        // This fixture is post-optimization, so use the plain DX call builder.
        let raw = s.m.emit_dx_op(
            b,
            "rawBufferLoad.f32",
            Attr::ReadOnly,
            s.t.res_ret,
            139,
            &[seed, addr, undef, one, four],
        );
        let c = s.m.extract(b, raw, 0);
        let u = s.m.cast(b, Cast::Bitcast, c, t);
        let bits = s.m.i32(if bad == "lane-mask" { 511 } else { 255 });
        let lane = s.m.bin(b, Bin::And, bits, input);
        let idx = s.m.bin(
            b,
            Bin::Add,
            if bad == "varying-guard" { input } else { u },
            lane,
        );
        let k = s.m.i32(if bad == "stride" { 84 } else { 100 });
        let base = s.m.bin(b, Bin::Mul, idx, k);
        let cond = s.m.cmp(b, pred::NE, input, zero);
        s.m.terminate(
            b,
            if bad == "true-edge" {
                Term::CondBr(cond, row, exit)
            } else {
                Term::CondBr(cond, exit, row)
            },
        );
        let bits = s.m.i32(if bad == "table-field" { 20 } else { 22 });
        let mask = s.m.i32(if bad == "mask" { 28 } else { 12 });
        let cap = s.m.i32(if bad == "cap" { CAP + 4 } else { CAP });
        let mut shift = zero;
        let mut bound = zero;
        let mut first = zero;
        for (j, mut k) in OFFSETS.iter().copied().enumerate() {
            if j == 3 && bad == "delta" {
                k += 4;
            }
            let k = s.m.i32(k);
            let off = s.m.bin(row, Bin::Add, base, k);
            if j == 0 {
                let value = if bad == "different-source" {
                    input
                } else {
                    word
                };
                let field = s.m.bin(row, Bin::LShr, value, bits);
                shift = s.m.bin(row, Bin::And, field, mask);
                bound = s.m.bin(row, Bin::Sub, cap, shift);
            }
            let clamp = if j == 4 && bad == "opcode" { 39 } else { 40 };
            let min =
                s.m.emit_dx_op(row, "binary.i32", Attr::ReadNone, t, clamp, &[off, bound]);
            let s2 = if j == 5 && bad == "last-shift" {
                guard
            } else {
                shift
            };
            let address = s.m.bin(row, Bin::Add, min, s2);
            let mask = if j == 8 && bad == "wide" {
                s.m.i8(3)
            } else {
                one
            };
            let align = if j == 7 && bad == "alignment" {
                s.m.i32(8)
            } else {
                four
            };
            let field = if j == 6 && bad == "element" {
                zero
            } else {
                undef
            };
            let view = if j == 1 && bad == "wrong-resource" {
                seed
            } else {
                table
            };
            let raw = s.m.emit_dx_op(
                row,
                "rawBufferLoad.f32",
                Attr::ReadOnly,
                s.t.res_ret,
                139,
                &[view, address, field, mask, align],
            );
            let x = s.m.extract(row, raw, 0);
            s.m.cast(row, Cast::Bitcast, x, t);
            if j == 0 {
                first = raw;
            }
            if j == 3 && bad == "cross-wave" {
                s.m.emit_dx_op(row, "waveReadLaneFirst.i32", Attr::ReadNone, t, 118, &[u]);
            }
        }
        if bad == "status" {
            s.m.extract(row, first, 4);
        }
        if bad == "escape" {
            s.m.bin(row, Bin::Add, bound, input);
        }
        if bad == "phi" {
            let phi = s.m.phi(row, t);
            s.m.set_phi(phi, vec![(guard, b)]);
        }
        s.m.terminate(
            row,
            if bad == "loop" {
                Term::Br(b)
            } else {
                Term::Br(exit)
            },
        );
        s.m.terminate(
            exit,
            if bad == "second-pred" {
                Term::Br(row)
            } else {
                Term::Ret
            },
        );
        (s.m, row, u)
    }

    #[test]
    fn pixel_record_accepts_three_known_root_slots_and_preserves_reads() {
        for root in 130..=132 {
            let (mut m, block, u) = fixture(root, "");
            let original = m.blocks[block].body.clone();
            let ops: Vec<_> = m.insts.iter().map(|i| i.op.clone()).collect();
            let old_term = m.blocks[block].term;
            let e = m.blocks.len();
            assert!(rewrite(&mut m, root));
            assert_eq!(m.blocks.len(), e + 3);
            let (guard, fast, slow) = (e, e + 1, e + 2);
            let Some(Term::CondBr(ok, a, b)) = m.term(guard) else {
                panic!()
            };
            assert_eq!((a, b), (fast, slow));
            let Some(Op::Cmp(pred::IULE, cond, limit)) = m.op_of(ok) else {
                panic!()
            };
            assert_eq!(*cond, u);
            assert_eq!(m.int_k(*limit), Some((32, 21_474_579)));
            assert_eq!(&m.blocks[guard].body[..2], &original[1..3]);
            assert_eq!(m.blocks[guard].body.len(), 3);
            assert_eq!(m.blocks[fast].body.len(), 10);
            assert_eq!(m.blocks[slow].body.len(), 28);
            assert_eq!(m.blocks[slow].body[0], original[3]);
            assert_eq!(m.term(fast), Some(Term::Br(block)));
            assert_eq!(m.term(slow), Some(Term::Br(block)));
            assert_eq!(m.term(block), old_term);
            assert_eq!(m.blocks[block].body.len(), 27);
            assert_eq!(m.blocks[block].phis.len(), 9);
            let first = V::Inst(m.blocks[fast].body[0]);
            let Op::Bin(Bin::Add, base, _) = ops[original[0] as usize] else {
                panic!()
            };
            assert_eq!(bin(&m, first, Bin::Add), Some((base, V::Inst(original[2]))));
            for (j, k) in OFFSETS.iter().enumerate() {
                let min = 4 + 6 * j;
                let arg = if j == 0 { 0 } else { min - 1 };
                let old = [original[arg], original[min], original[min + 1]];
                assert_eq!(&m.blocks[slow].body[1 + 3 * j..4 + 3 * j], &old);
                for i in old {
                    assert_eq!(m.insts[i as usize].op, ops[i as usize]);
                }
                assert_eq!(
                    &m.blocks[block].body[3 * j..3 * j + 3],
                    &original[min + 2..min + 5]
                );
                let new = V::Inst(m.blocks[fast].body[j + 1]);
                let (aa, kk) = bin(&m, new, Bin::Add).unwrap();
                assert_eq!(aa, first);
                assert!(word32(&m, kk, *k));
                let phi = V::Inst(m.blocks[block].phis[j]);
                assert_eq!(
                    m.op_of(phi),
                    Some(&Op::Phi(vec![(new, fast), (V::Inst(old[2]), slow),]))
                );
                let raw = original[min + 2] as usize;
                let mut expected = ops[raw].clone();
                let Op::Call(_, args) = &mut expected else {
                    panic!()
                };
                args[2] = phi;
                assert_eq!(m.insts[raw].op, expected);
            }
            assert!(!rewrite(&mut m, root));
            assert!(!m.write().is_empty());
        }
    }

    #[test]
    fn pixel_record_rejects_partial_matches_without_edits() {
        for defect in [
            "compute",
            "cb-size",
            "unprotected",
            "cb-component",
            "root-field",
            "varying-index",
            "lane-mask",
            "varying-guard",
            "stride",
            "true-edge",
            "table-space",
            "table-field",
            "mask",
            "cap",
            "delta",
            "different-source",
            "opcode",
            "last-shift",
            "wide",
            "alignment",
            "element",
            "wrong-resource",
            "cross-wave",
            "status",
            "escape",
            "phi",
            "loop",
            "second-pred",
            "wrong-pin",
        ] {
            let (mut m, _, _) = fixture(130, defect);
            let before = format!("{:?}\n{:?}", m.blocks, m.insts);
            let root = if defect == "wrong-pin" { 132 } else { 130 };
            assert!(!rewrite(&mut m, root), "{defect}");
            assert_eq!(before, format!("{:?}\n{:?}", m.blocks, m.insts), "{defect}");
        }
    }

    #[test]
    fn pixel_record_scope_and_duplicate_images_are_separate() {
        let a = PINS[2];
        let b = PINS[3];
        assert_ne!(a.id, b.id);
        assert_eq!(a.digest, b.digest);
        assert!(enter(a.id, HwStage::Ps).is_none());
        assert_eq!(scoped(0x2af1_5279_e972_b948, || ()), None);
        scoped(a.id, || {
            assert!(scoped(b.id, || ()).is_none());
            {
                let _other = enter(b.id, HwStage::Ps).unwrap();
                assert_eq!(PHASE.get(), Phase::Nested);
            }
            {
                let _wrong = enter(a.id, HwStage::Ms).unwrap();
                assert_eq!(PHASE.get(), Phase::Nested);
            }
            let _ours = enter(a.id, HwStage::Ps).unwrap();
            assert_eq!(PHASE.get(), Phase::Emitting);
            let _nested = enter(a.id, HwStage::Ps).unwrap();
            assert_eq!(PHASE.get(), Phase::Nested);
        })
        .unwrap();
        assert_eq!(TARGET.get(), 0);
        assert_eq!(PHASE.get(), Phase::Idle);
    }
}
