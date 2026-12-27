//! Private offline study. Keep the exact control, selectively retile only
//! its group-shared memory addresses, and never publish either trial image.
//! No dispatch, lane, memory-ordering, barrier, resource or ABI change.
use super::{Bin, MdDef, Module, Op, Term, TypeDef, V, for_each_operand, pred};
use crate::emit::{
    self, HostShader, HwStage,
    by_hash::{self, OptProfile},
};
use std::{cell::Cell, collections::BTreeMap};

const CS: u64 = 0xdf11_dcd0_12cd_7382;
const CONTROL: &str = "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb";
const SITES: usize = 61;

fn pinned(dx: &[u8]) -> bool {
    (32..=131_072).contains(&dx.len())
        && dx.starts_with(b"DXBC")
        && dx[24..28] == (dx.len() as u32).to_le_bytes()
        && blake3::Hasher::new()
            .update(&dx[..4])
            .update(&dx[20..])
            .finalize()
            .to_hex()
            .as_str()
            == CONTROL
}

fn qualified() -> bool {
    emit::supports_mesh_timing()
        && emit::host_max_wave() == 32
        && !emit::lower::in_lane_pairs()
        && by_hash::srv_bias_policy(CS) == Some(OptProfile::BalancedSinkRematWide)
        && !super::mesh_idle::busy()
        && !super::broad::busy()
}

fn clean_form() -> bool {
    qualified()
        && by_hash::current_opt_profile() == OptProfile::BalancedSinkRematWide
        && emit::lower::pixel_shift_context_clean()
}

pub(in crate::emit) fn requested(stage: HwStage) -> bool {
    if PHASE.get() != Phase::Emitting {
        return false;
    }
    // No stale sibling survives a retry, including a discarded promoted form.
    RESULT.set(None);
    stage == HwStage::Cs && by_hash::current_hash() == CS && clean_form()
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

pub(in crate::emit) fn finish_form(f: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
    crate::with_translation_setting(&PHASE, Phase::Finishing, f)
}

pub(in crate::emit) fn observe(m: &mut Module, control: &[u8], parts: &[(&[u8; 4], &[u8])]) {
    if PHASE.get() != Phase::Finishing {
        return;
    }
    RESULT.set(None);
    if by_hash::current_hash() == CS
        && clean_form()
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
        || container.len() != 7228
        || blake3::hash(container).to_hex().as_str()
            != "df11dcd012cd7382bfa63f42824e72741495b0934aca4c1b88ee86068962785a"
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
    Some((host, SITES as u32))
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
        || m.write().as_slice() != &dx[24..]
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

// All names below are from the one pinned control listing. Empty latches folded
// by Module::write cannot contribute a value. Ignore block labels when numbering
// the actual value stream, including only reachable instructions and live phis.
struct Numbers {
    slots: Vec<(V, usize)>,
}
impl Numbers {
    fn new(m: &Module) -> Option<Self> {
        if m.blocks.is_empty() || m.pixel_stage || !m.whole_quad.is_empty() {
            return None;
        }
        let order = m.reachable_graph().0;
        let live = m.live();
        let mut slots = Vec::new();
        for b in order {
            let block = &m.blocks[b];
            for &i in block.phis.iter().filter(|&&i| live[i as usize]).chain(&block.body) {
                if !m.is_void(m.insts[i as usize].ty) {
                    slots.push((V::Inst(i), b));
                }
            }
        }
        (slots.len() == 1939).then_some(Self { slots })
    }

    fn slot(&self, n: usize) -> Option<(V, usize)> {
        const LABELS: [usize; 9] = [35, 36, 41, 120, 161, 236, 239, 240, 241];
        if !(1..=556).contains(&n) || LABELS.contains(&n) {
            return None;
        }
        let skipped = LABELS.partition_point(|&i| i < n);
        self.slots.get(n - 1 - skipped).copied()
    }

    fn v(&self, n: usize) -> Option<V> {
        Some(self.slot(n)?.0)
    }

    fn b(&self, n: usize) -> Option<usize> {
        Some(self.slot(n)?.1)
    }
}

fn integer(m: &Module, x: V, val: u32) -> bool {
    m.int_k(x) == Some((32, u64::from(val)))
}

// Explicitly recognize the logical 8x8 coordinates used by this program, and
// the two trips of the 100-entry producer. We change neither trip nor its masks.
fn coordinates(m: &Module, names: &Numbers) -> Option<()> {
    let v = |n| names.v(n);
    let b = |n| names.b(n);
    let op = |n| m.op_of(v(n)?);
    let k = |a, val| integer(m, a, val);
    let [flat] = m.call_args(v(1)?, "dx.op.flattenedThreadIdInGroup.i32")? else { return None };
    let [first, src] = m.call_args(v(2)?, "dx.op.waveReadLaneFirst.i32")? else { return None };
    let [lane] = m.call_args(v(3)?, "dx.op.waveGetLaneIndex")? else { return None };
    let [ubfe, w, shift, arg] = m.call_args(v(28)?, "dx.op.tertiary.i32")? else { return None };
    let [mul, magic, idx] = m.call_args(v(44)?, "dx.op.binaryWithTwoOuts.i32")? else { return None };
    let &Op::Bin(Bin::And, base, high) = op(26)? else { return None };
    let &Op::Bin(Bin::And, lo, mask) = op(30)? else { return None };
    let &Op::Cmp(pred::SGT, edge, start) = op(32)? else { return None };
    let &Op::Bin(Bin::AShr, product, two) = op(46)? else { return None };
    let &Op::Bin(Bin::LShr, product2, sign) = op(47)? else { return None };
    let &Op::Bin(Bin::Shl, quotient, one) = op(50)? else { return None };
    let &Op::Bin(Bin::Add, step, at) = op(234)? else { return None };
    let &Op::Cmp(pred::SLT, max, next) = op(235)? else { return None };
    let &Op::Cmp(pred::IULT, iterations, cap) = op(238)? else { return None };
    if !k(*flat, 96) || !k(*first, 118) || *src != v(1)? || !k(*lane, 111)
        || base != v(2)? || !k(high, 0xffff_ffe0) || op(27)? != &Op::Bin(Bin::Add, v(26)?, v(3)?)
        || !k(*ubfe, 52) || !k(*w, 3) || !k(*shift, 3) || *arg != v(27)?
        || op(29)? != &Op::Bin(Bin::Shl, v(28)?, *shift)
        || lo != v(3)? || !k(mask, 7) || op(31)? != &Op::Bin(Bin::Add, v(29)?, v(30)?)
        || !k(edge, 100) || start != v(31)?
        || !k(*mul, 41) || !k(*magic, 1_717_986_919) || *idx != v(43)?
        || op(45)? != &Op::Extract(v(44)?, 0) || product != v(45)? || product2 != v(45)?
        || !k(two, 2) || !k(sign, 31) || op(48)? != &Op::Bin(Bin::Add, v(46)?, v(47)?)
        || op(49)? != &Op::Bin(Bin::Shl, v(48)?, *shift) || quotient != v(48)? || !k(one, 1)
        || op(51)? != &Op::Bin(Bin::Add, v(49)?, v(50)?)
        || op(52)? != &Op::Bin(Bin::Sub, v(43)?, v(51)?)
        || !k(step, 64) || at != v(43)? || !k(max, 99) || next != v(234)?
        || op(237)? != &Op::Bin(Bin::Add, v(42)?, one)
        || iterations != v(237)? || !k(cap, 4096)
    {
        return None;
    }
    let (entry, init, loop_head, assign, fill, latch, post) =
        (b(1)?, b(37)?, b(43)?, b(121)?, b(162)?, b(237)?, b(242)?);
    let Term::CondBr(test, yes, bypass) = m.term(entry)? else { return None };
    let Term::CondBr(done, join, more) = m.term(fill)? else { return None };
    let Term::CondBr(guard, back, stop) = m.term(latch)? else { return None };
    // Match a direct back edge, or only the single empty latch that the
    // serializer folds into its predecessor on this exact image.
    let empty_to = |from: usize, to| {
        let blk = &m.blocks[from];
        blk.body.is_empty() && blk.phis.is_empty() && blk.term == Some(Term::Br(to))
    };
    let edge = if back == loop_head {
        latch
    } else if empty_to(back, loop_head) && m.reachable_graph().1[back] == [latch] {
        back
    } else {
        return None;
    };
    let Op::Phi(count) = op(42)? else { return None };
    let Op::Phi(rank) = op(43)? else { return None };
    let &[(zero, begin), (increment, from)] = count.as_slice() else { return None };
    if test != v(32)? || yes != init || !empty_to(bypass, post)
        || m.term(init) != Some(Term::Br(loop_head))
        || m.term(loop_head) != Some(Term::CondBr(v(119)?, assign, fill))
        || m.term(assign) != Some(Term::Br(fill))
        || done != v(235)? || !empty_to(join, post) || more != latch
        || guard != v(238)? || m.term(stop) != Some(Term::Ret)
        || !k(zero, 0) || begin != init || increment != v(237)? || from != edge
        || rank.as_slice() != [(v(31)?, init), (v(234)?, edge)]
        || b(30)? != entry || b(28)? != entry || b(31)? != entry
        || b(52)? != loop_head || b(48)? != loop_head || b(234)? != fill
    {
        return None;
    }
    Some(())
}

// Six independent fields. Field zero and field five used to be scalar
// planes, between them a block of 100 four-component records. Scratch at
// 600..664 is a separate zero store, retained even though it has no readers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Role {
    Write { field: u32, value: V },
    Zero,
    Read { field: u32, dx: u32, dy: u32, result: V },
}

#[derive(Clone, Copy)]
struct Site {
    block: usize,
    ptr: V,
    axes: [V; 2],
    role: Role,
}

const STORES: [(usize, usize, u32); 6] = [
    (210, 211, 3), (214, 216, 4), (219, 220, 1),
    (223, 224, 2), (228, 230, 5), (232, 233, 0),
];

// Result IDs. Rows ordered by 3*dx + dy, columns by logical field.
const READS: [[usize; 6]; 9] = [
    [363, 352, 356, 344, 348, 379],
    [367, 401, 405, 393, 397, 383],
    [361, 419, 423, 411, 415, 387],
    [454, 496, 500, 488, 492, 548],
    [458, 371, 375, 334, 338, 552],
    [452, 323, 327, 315, 319, 556],
    [465, 442, 446, 434, 438, 473],
    [469, 514, 518, 506, 510, 477],
    [463, 540, 544, 532, 536, 481],
];

struct Plan {
    fill: usize,
    post: usize,
    lane: V,
    sites: BTreeMap<V, Site>,
}

fn plan(m: &Module) -> Option<Plan> {
    let names = Numbers::new(m)?;
    coordinates(m, &names)?;
    let v = |i| names.v(i);
    let fill = names.b(162)?;
    let post = names.b(242)?;
    let mut sites = BTreeMap::new();
    let mut add = |block, n, axes, role| {
        let ptr = v(n)?;
        (names.b(n)? == block && sites.insert(ptr, Site { block, ptr, axes, role }).is_none()).then_some(())
    };
    for (ptr, value, field) in STORES {
        add(fill, ptr, [v(52)?, v(48)?], Role::Write { field, value: v(value)? })?;
    }
    let axes = [v(30)?, v(28)?];
    add(post, 247, axes, Role::Zero)?;
    for (tap, row) in READS.iter().enumerate() {
        for (field, &load) in row.iter().enumerate() {
            if names.b(load)? != post {
                return None;
            }
            add(post, load - 1, axes, Role::Read {
                field: field as u32, dx: tap as u32 / 3, dy: tap as u32 % 3, result: v(load)?,
            })?;
        }
    }
    Some(Plan { fill, post, lane: v(31)?, sites })
}

// The permutation depends only on the old dword address, never on the lane
// that performed the access. In particular, no new assumptions about Wave32
// scheduling, producer ownership or neighboring workgroups are necessary.
fn mapped(old: u32) -> Option<u32> {
    let (field, cell) = match old {
        0..=99 => (0, old),
        100..=499 => (1 + (old - 100) % 4, (old - 100) / 4),
        500..=599 => (5, old - 500),
        600..=663 => {
            let scratch = old - 600;
            return Some(12 * ((scratch % 8) * 8 + scratch / 8) + 10);
        }
        _ => return None,
    };
    Some(120 * field + 12 * (cell / 10) + cell % 10)
}

fn injective(layout: impl Fn(u32) -> Option<u32>) -> bool {
    let mut used = [false; 768];
    for old in 0..664 {
        let Some(addr) = layout(old) else { return false };
        let Some(slot) = used.get_mut(addr as usize) else {
            return false;
        };
        if std::mem::replace(slot, true) {
            return false;
        }
    }
    true
}

fn old_address(role: Role, x: u32, y: u32) -> Option<u32> {
    let (field, u, v) = match role {
        Role::Zero => return (x < 8 && y < 8).then_some(600 + 8 * x + y),
        Role::Read { field, dx, dy, .. } if x < 8 && y < 8 && dx <= 2 && dy <= 2 => {
            (field, x + dx, y + dy)
        }
        Role::Write { field, .. } if x < 10 && y < 10 => (field, x, y),
        _ => return None,
    };
    let cell = u * 10 + v;
    match field {
        0 => Some(cell),
        1..=4 => Some(100 + 4 * cell + field - 1),
        5 => Some(500 + cell),
        _ => None,
    }
}

fn eval(m: &Module, v: V, axes: [V; 2], point: [u32; 2], depth: u8) -> Option<u32> {
    if v == axes[0] {
        return Some(point[0]);
    }
    if v == axes[1] {
        return Some(point[1]);
    }
    if let Some((32, n)) = m.int_k(v) {
        return u32::try_from(n).ok();
    }
    let remaining = depth.checked_sub(1)?;
    if m.int_bits(m.type_of(v)) != Some(32) {
        return None;
    }
    let &Op::Bin(op, a, b) = m.op_of(v)? else { return None };
    let a = eval(m, a, axes, point, remaining)?;
    let b = eval(m, b, axes, point, remaining)?;
    match op {
        Bin::Add => a.checked_add(b),
        Bin::Mul => a.checked_mul(b),
        Bin::And => Some(a & b),
        Bin::Shl if b < 32 => u32::try_from(u64::from(a) << b).ok(),
        Bin::LShr => a.checked_shr(b),
        _ => None,
    }
}

fn verify_index(m: &Module, site: Site, index: V, changed: bool) -> bool {
    let extent = if matches!(site.role, Role::Write { .. }) { 10 } else { 8 };
    for x in 0..extent {
        for y in 0..extent {
            let Some(old) = old_address(site.role, x, y) else { return false };
            let expected = if changed { mapped(old) } else { Some(old) };
            if expected.is_none() || eval(m, index, site.axes, [x, y], 16) != expected {
                return false;
            }
        }
    }
    true
}

fn single_array(m: &Module) -> bool {
    let [g] = m.globals.as_slice() else { return false };
    let TypeDef::Array(768, element) = m.types[g.ty.0 as usize] else { return false };
    g.name == "lds" && g.space == 3 && !g.private && g.init.is_none()
        && m.int_bits(element) == Some(32)
        && m.types[g.ptr.0 as usize] == TypeDef::Ptr(g.ty, 3)
}

// Prove exclusive use of *every* address. No other global, pointer arithmetic,
// alias, metadata reference, conditional edge, barrier, atomics or LDS access
// may be omitted. Reads must be in the exact post-barrier block and use the
// same load value IDs. Store instructions retain their original data and order.
fn audit(m: &Module, p: &Plan, changed: bool) -> bool {
    if !single_array(m) || p.sites.len() != SITES || p.fill == p.post {
        return false;
    }
    let tracked = |v: V| matches!(v, V::Global(_)) || p.sites.contains_key(&v);
    if m.mds.iter().any(|md| matches!(md, MdDef::Value(_, v) if tracked(*v))) {
        return false;
    }
    let mut defined = std::collections::BTreeSet::new();
    let mut consumed = std::collections::BTreeSet::new();
    let (mut writes, mut reads, mut zeros, mut barriers) = (0, 0, 0, 0);
    for (block, blk) in m.blocks.iter().enumerate() {
        if matches!(blk.term, Some(Term::CondBr(cond, ..)) if tracked(cond)) {
            return false;
        }
        for &i in blk.phis.iter().chain(&blk.body) {
            let inst = &m.insts[i as usize];
            let dest = V::Inst(i);
            let op = &inst.op;
            let mut references = 0;
            for_each_operand(op, |v| references += usize::from(tracked(v)));
            match op {
                Op::Gep(ty, array, args) => {
                    let Some(&site) = p.sites.get(&dest) else { return false };
                    let &[zero, index] = args.as_slice() else { return false };
                    let TypeDef::Ptr(elem, 3) = m.types[inst.ty.0 as usize] else { return false };
                    if *ty != m.globals[0].ty || *array != V::Global(0) || references != 1
                        || m.int_bits(elem) != Some(32) || !integer(m, zero, 0)
                        || block != site.block || dest != site.ptr || !defined.insert(dest)
                        || !verify_index(m, site, index, changed)
                    {
                        return false;
                    }
                }
                Op::Load(ptr) | Op::Store(ptr, _) => {
                    let Some(&site) = p.sites.get(ptr) else { return false };
                    if references != 1 || block != site.block || !defined.contains(ptr)
                        || !consumed.insert(*ptr)
                    {
                        return false;
                    }
                    match (op, site.role) {
                        (Op::Load(_), Role::Read { result, .. }) if block == p.post
                            && barriers == 1 && result == dest && m.int_bits(inst.ty) == Some(32) => reads += 1,
                        (Op::Store(_, value), Role::Write { value: expected, .. }) if block == p.fill
                            && *value == expected && m.is_void(inst.ty) && m.int_bits(m.type_of(*value)) == Some(32) => writes += 1,
                        (Op::Store(_, value), Role::Zero) if block == p.post
                            && barriers == 0 && integer(m, *value, 0) && m.is_void(inst.ty) => zeros += 1,
                        _ => return false,
                    }
                }
                Op::Call(f, args) if m.funcs[*f as usize].name.starts_with("dx.op.barrier") => {
                    let &[code, mode] = args.as_slice() else { return false };
                    if m.funcs[*f as usize].name != "dx.op.barrier"
                        || block != p.post || zeros != 1 || barriers != 0 || references != 0
                        || !m.is_void(inst.ty) || !integer(m, code, 80) || !integer(m, mode, 9)
                    {
                        return false;
                    }
                    barriers += 1;
                }
                Op::AtomicRmw(..) | Op::CmpXchg(..) => return false,
                _ if references != 0 || p.sites.contains_key(&dest) => return false,
                _ => {}
            }
        }
    }
    defined.len() == SITES && consumed == defined
        && (writes, zeros, barriers, reads) == (6, 1, 1, 54)
}

// Only old pure integer address definitions may be removed. Require a closed
// cone rooted solely at those 61 GEP indices. Any other user vetoes the arm.
type Retire = std::collections::BTreeSet<V>;

fn collect(m: &Module, v: V, axes: [V; 2], dead: &mut Retire) -> Option<()> {
    if axes.contains(&v) || matches!(m.int_k(v), Some((32, _))) || !dead.insert(v) {
        return Some(());
    }
    let &Op::Bin(Bin::Shl | Bin::LShr | Bin::Add | Bin::And, a, b) = m.op_of(v)? else { return None };
    collect(m, a, axes, dead)?;
    collect(m, b, axes, dead)
}

fn closed_cone(m: &Module, p: &Plan) -> Option<Retire> {
    let mut dead = Retire::new();
    for site in p.sites.values() {
        let Op::Gep(_, _, args) = m.op_of(site.ptr)? else { return None };
        collect(m, *args.get(1)?, site.axes, &mut dead)?;
    }
    let gone = |v: V| dead.contains(&v);
    if gone(p.lane) || p.sites.values().any(|s| s.axes.iter().copied().any(gone))
        || m.mds.iter().any(|md| matches!(md, MdDef::Value(_, v) if gone(*v)))
    {
        return None;
    }
    let mut seen = Retire::new();
    for (b, blk) in m.blocks.iter().enumerate() {
        if matches!(blk.term, Some(Term::CondBr(c, ..)) if gone(c)) {
            return None;
        }
        for &i in blk.phis.iter().chain(&blk.body) {
            let dest = V::Inst(i);
            if gone(dest) {
                if (b != p.fill && b != p.post) || !seen.insert(dest) {
                    return None;
                }
            } else if !p.sites.contains_key(&dest) {
                let mut other = false;
                for_each_operand(&m.insts[i as usize].op, |v| other |= gone(v));
                if other {
                    return None;
                }
            }
        }
    }
    (seen == dead).then_some(dead)
}

fn rebuild(m: &mut Module, p: &Plan, b: usize, dead: &Retire) -> Option<()> {
    let body = std::mem::take(&mut m.blocks[b].body);
    let mut xy = None;
    let pitch = m.i32(12);
    for i in body {
        if dead.contains(&V::Inst(i)) {
            continue;
        }
        if let Some(&site) = p.sites.get(&V::Inst(i)) {
            let index = if site.role == Role::Zero {
                // Lane = 8*y+x, a permutation of the old 8*x+y scratch index.
                let ten = m.i32(10);
                let n = m.bin(b, Bin::Mul, p.lane, pitch);
                m.bin(b, Bin::Add, n, ten)
            } else {
                let (field, dx, dy) = match site.role {
                    Role::Write { field, .. } => (field, 0, 0),
                    Role::Read { field, dx, dy, .. } => (field, dx, dy),
                    Role::Zero => return None,
                };
                // One shared base per block. A field and tap are constant.
                let [x, y] = site.axes;
                let base = *xy.get_or_insert_with(|| {
                    let col = m.bin(b, Bin::Mul, x, pitch);
                    m.bin(b, Bin::Add, col, y)
                });
                let delta = 120 * field + 12 * dx + dy;
                if delta == 0 {
                    base
                } else {
                    let offset = m.i32(delta);
                    m.bin(b, Bin::Add, base, offset)
                }
            };
            let Op::Gep(_, _, args) = &mut m.insts[i as usize].op else { return None };
            *args.get_mut(1)? = index;
        }
        m.blocks[b].body.push(i);
    }
    Some(())
}

fn apply(m: &mut Module, p: &Plan) -> Option<()> {
    if !injective(mapped) || !audit(m, p, false) {
        return None;
    }
    let dead = closed_cone(m, p)?;
    let before = m.insts.len();
    rebuild(m, p, p.fill, &dead)?;
    rebuild(m, p, p.post, &dead)?;
    // Three multiply-add pairs, plus 5 nonzero producer offsets and
    // 53 nonzero consumer offsets. Only address arithmetic was replaced.
    (m.insts.len() == before + 64 && audit(m, p, true)).then_some(())
}

fn rewrite(m: &mut Module) -> bool {
    // Caller has separately checked the full control digest and exact module
    // serialization. The module is a disposable copy, even on partial failure.
    plan(m).is_some_and(|p| apply(m, &p).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::Attr;

    #[test]
    fn lds_planes_full_permutation_and_writer_lengths() {
        assert!(injective(mapped));
        assert_eq!(mapped(663), Some(766));
        assert_eq!(mapped(664), None);
        for old in 0..664 {
            assert!(!injective(|n| if n == old { None } else { mapped(n) }));
            assert!(!injective(|n| if n == old { Some(768) } else { mapped(n) }));
            assert!(!injective(|n| mapped(if n == old { (old + 1) % 664 } else { n })));
        }
        let mut written = [false; 100];
        for start in 0..64u32 {
            let mut at = start;
            loop {
                let high = (i64::from(at) * 1_717_986_919) >> 32;
                let q = (high >> 2) + ((high as u64 >> 31) as i64);
                assert_eq!(q, i64::from(at / 10));
                let r = i64::from(at) - q * 10;
                let cell = (r * 10 + q) as usize;
                assert!(!std::mem::replace(&mut written[cell], true));
                at += 64;
                if at > 99 {
                    break;
                }
            }
        }
        assert_eq!(written, [true; 100]);
    }

    fn add(m: &mut Module, block: usize, a: V, n: u32) -> V {
        let n = m.i32(n);
        m.bin(block, Bin::Add, a, n)
    }

    fn scale(m: &mut Module, block: usize, a: V, n: u32) -> V {
        let shift = m.i32(n);
        m.bin(block, Bin::Shl, a, shift)
    }

    // Independent spelling of the old byte-address layout, including the
    // shared scalar row, interleaved records and the separate last field.
    fn old(m: &mut Module, block: usize, axes: [V; 2], field: u32, dx: u32, dy: u32) -> V {
        let [x, y] = axes;
        let x8 = scale(m, block, x, 3);
        let x2 = scale(m, block, x, 1);
        let x10 = m.bin(block, Bin::Add, x8, x2);
        let cell = m.bin(block, Bin::Add, x10, y);
        let at = add(m, block, cell, 10 * dx + dy);
        let bytes = match field {
            0 => scale(m, block, at, 2),
            1..=4 => {
                let offset = scale(m, block, at, 4);
                add(m, block, offset, 400 + (field - 1) * 4)
            }
            5 => {
                let offset = scale(m, block, at, 2);
                add(m, block, offset, 2000)
            }
            _ => unreachable!(),
        };
        let two = m.i32(2);
        m.bin(block, Bin::LShr, bytes, two)
    }

    struct Synthetic {
        m: Module,
        p: Plan,
        barrier: u32,
        zero: V,
        first: V,
    }

    fn fixture() -> Synthetic {
        let mut m = Module::default();
        let ty = m.int(32);
        let void = m.void();
        let arr = m.array(768, ty);
        let memory = m.global("lds", arr, 3);
        let decl = m.func_ty(void, vec![ty, ty]);
        let barrier_fn = m.function("dx.op.barrier", decl, Some(Attr::NoUnwind), false);
        let fill = m.new_block();
        let post = m.new_block();
        let zero = m.i32(0);
        let axes = [0, 1].map(|_| m.bin(fill, Bin::Add, zero, zero));
        let origin = [0, 1].map(|_| m.bin(fill, Bin::Add, zero, zero));
        let y8 = scale(&mut m, fill, axes[1], 3);
        let lane = m.bin(fill, Bin::Add, axes[0], y8);
        let mut sites = BTreeMap::new();
        for field in [3, 4, 1, 2, 5, 0] {
            let index = old(&mut m, fill, origin, field, 0, 0);
            let ptr = m.element(fill, memory, index);
            let value = m.i32(17 + field);
            m.store(fill, ptr, value);
            sites.insert(ptr, Site { block: fill, ptr, axes: origin, role: Role::Write { field, value } });
        }
        m.terminate(fill, Term::Br(post));
        let x8 = scale(&mut m, post, axes[0], 3);
        let cell = m.bin(post, Bin::Add, x8, axes[1]);
        let at = add(&mut m, post, cell, 600);
        let ptr = m.element(post, memory, at);
        m.store(post, ptr, zero);
        sites.insert(ptr, Site { block: post, ptr, axes, role: Role::Zero });
        let opcode = m.i32(80);
        let mode = m.i32(9);
        let V::Inst(barrier) = m.call(post, barrier_fn, vec![opcode, mode]) else { unreachable!() };
        let mut first = None;
        for dx in 0..3 {
            for dy in 0..3 {
                for field in 0..6 {
                    let index = old(&mut m, post, axes, field, dx, dy);
                    let ptr = m.element(post, memory, index);
                    first.get_or_insert(ptr);
                    let result = m.load(post, ptr);
                    let role = Role::Read { field, dx, dy, result };
                    sites.insert(ptr, Site { block: post, ptr, axes, role });
                }
            }
        }
        m.terminate(post, Term::Ret);
        Synthetic {
            m, p: Plan { fill, post, lane, sites }, barrier, zero, first: first.unwrap(),
        }
    }

    #[test]
    fn lds_planes_exact_memory_order_no_extra_store_or_barrier() {
        fn memory(m: &Module) -> Vec<(u32, Op)> {
            m.blocks.iter().flat_map(|blk| blk.body.iter().copied()).filter_map(|i| {
                let op = &m.insts[i as usize].op;
                matches!(op, Op::Load(_) | Op::Store(..) | Op::Call(..)).then(|| (i, op.clone()))
            }).collect()
        }
        let Synthetic { mut m, p, .. } = fixture();
        let before = memory(&m);
        assert_eq!(before.len(), 62);
        assert!(apply(&mut m, &p).is_some());
        assert_eq!(before, memory(&m));
        assert!(audit(&m, &p, true));
        assert!(apply(&mut m, &p).is_none());
        assert!(plan(&m).is_none()); // no stock numbering, no ordinary route
    }

    #[test]
    fn lds_planes_refuse_alias_changed_address_changed_user_or_sync() {
        for cause in 0..15 {
            let Synthetic { mut m, mut p, barrier, zero, first } = fixture();
            let V::Inst(id) = first else { unreachable!() };
            let Op::Gep(_, _, index) = &m.insts[id as usize].op else { unreachable!() };
            let old_index = index[1];
            let one = m.i32(1);
            let barrier_pos = m.blocks[p.post].body.iter().position(|i| *i == barrier).unwrap();
            match cause {
                0 => m.globals[0].space = 0,
                1 => m.globals[0].private = true,
                2 => {
                    let Op::Gep(_, _, args) = &mut m.insts[id as usize].op else { unreachable!() };
                    args[0] = one;
                }
                3 => {
                    let Op::Gep(_, _, args) = &mut m.insts[id as usize].op else { unreachable!() };
                    args[1] = zero;
                }
                4 => { m.load(p.post, first); }
                5 => { m.store(p.post, first, zero); }
                6 => { m.md_value(first); }
                7 => { m.md_value(old_index); }
                8 => { m.bin(p.post, Bin::Add, old_index, one); }
                9 => {
                    let Op::Call(_, args) = &mut m.insts[barrier as usize].op else { unreachable!() };
                    args[1] = one;
                }
                10 => { m.blocks[p.post].body.remove(barrier_pos); }
                11 => { m.blocks[p.post].body.swap(barrier_pos - 1, barrier_pos); }
                12 => { p.sites.remove(&first); }
                13 => {
                    let Site { role: Role::Read { field, .. }, .. } = p.sites.get_mut(&first).unwrap() else { unreachable!() };
                    *field = 1;
                }
                14 => {
                    let at = m.blocks[p.fill].body.iter().find(|&&i| matches!(m.insts[i as usize].op, Op::Store(..))).copied().unwrap();
                    let Op::Store(_, value) = &mut m.insts[at as usize].op else { unreachable!() };
                    *value = zero;
                }
                _ => unreachable!(),
            }
            assert!(apply(&mut m, &p).is_none(), "accepted mutation {cause}");
        }
    }

    #[test]
    fn lds_planes_no_leak_on_retry_nested_or_wrong_program() {
        assert!(!pinned(&[]));
        assert!(!pinned(&[0; 64]));
        assert!(enter(CS, HwStage::Cs).is_none());
        scoped(|| {
            assert!(scoped(|| ()).is_none());
            for (id, stage) in [(CS, HwStage::Ms), (CS ^ 1, HwStage::Cs)] {
                let _guard = enter(id, stage);
                assert_eq!(PHASE.get(), Phase::Nested);
            }
            let _outer = enter(CS, HwStage::Cs);
            {
                let _nested = enter(CS, HwStage::Cs);
                assert_eq!(PHASE.get(), Phase::Nested);
            }
            let bytes = finish_form(|| {
                assert_eq!(PHASE.get(), Phase::Finishing);
                vec![1]
            });
            assert_eq!(bytes, [1]);
            assert_eq!(PHASE.get(), Phase::Emitting);
            RESULT.set(Some(Capture { control: blake3::hash(&bytes), candidate: bytes }));
            assert!(!requested(HwStage::Ps));
            assert!(RESULT.take().is_none());
        }).unwrap();
        assert_eq!(PHASE.get(), Phase::Idle);
        assert!(RESULT.take().is_none());
    }
}
