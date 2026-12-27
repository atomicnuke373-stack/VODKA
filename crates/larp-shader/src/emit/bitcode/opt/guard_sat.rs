//! Private uncached trial. Exchange the last two RHSs of an exact four-op
//! guard without changing the comparison, multiplication, CFG or argument order.
//! Nothing here selects a runtime PSO or populates an ordinary shader cache.
use super::{Attr, Bin, Cast, Const, MdDef, Module, Op, Term, TypeDef, V, for_each_operand, pred};
use crate::emit::{
    self, HostShader, HwStage,
    by_hash::{self, OptProfile},
};
use std::cell::Cell;

// Approved V22 CS forms, BLAKE3 over all bytes except the mutable validator
// digest. A caller cannot admit an unknown ID by supplying its own site count.
pub(super) fn approved(program: u64, sites: u32) -> Option<&'static str> {
    Some(match (program, sites) {
        (0x87df_9971_1607_dd60, 9) => {
            "71f228eccbbf604f5da5fd5ab1c6ed08fb641b8649cd7cef84ffbd680877a1da"
        }
        (0xc7fe_ccae_4e01_e454, 7) => {
            "779b08d99ce513e72c6fabf188e94d0623af00200567f2262a6e57eb72fb3d7e"
        }
        (0x5772_4872_8544_d74b, 2) => {
            "b6c42d25c21d63946a46c3bb1c2171f498c16621c3dbbc6e5a494d5ac39c1810"
        }
        (0x5cf0_0dc3_9042_edaf, 8) => {
            "f0c1d2a1c750832569a702cefb41d5a4757d8596da605ef8bd87d5d6013885e1"
        }
        (0x7168_dd78_1ca7_efb9, 1) => {
            "67d46e92d4380dcb7943049de099a868a42d13dc4ba34c0fd037c925bfa8c988"
        }
        _ => return None,
    })
}

pub(super) fn normalized(bytes: &[u8]) -> Option<blake3::Hash> {
    let mut h = blake3::Hasher::new();
    h.update(bytes.get(..4)?);
    h.update(bytes.get(20..)?);
    Some(h.finalize())
}

#[derive(Clone, Copy)]
struct Request {
    program: u64,
    count: u32,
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
    static STATE: Cell<Phase> = const { Cell::new(Phase::Idle) };
    static REQUEST: Cell<Option<Request>> = const { Cell::new(None) };
    static EDITED: Cell<Option<u32>> = const { Cell::new(None) };
    static RESULT: Cell<Option<([u8; 32], u32)>> = const { Cell::new(None) };
}

fn scoped<T>(request: Request, run: impl FnOnce() -> T) -> Option<T> {
    if STATE.get() != Phase::Idle {
        return None;
    }
    Some(crate::with_translation_setting(
        &REQUEST,
        Some(request),
        || {
            crate::with_translation_setting(&STATE, Phase::Pending, || {
                crate::with_translation_setting(&RESULT, None, run)
            })
        },
    ))
}

pub(in crate::emit) struct Emission(Phase);

impl Drop for Emission {
    fn drop(&mut self) {
        STATE.set(self.0);
    }
}

pub(in crate::emit) fn enter(id: u64, stage: HwStage) -> Option<Emission> {
    let old = STATE.get();
    if old == Phase::Idle {
        return None;
    }
    let matching = old == Phase::Pending
        && stage == HwStage::Cs
        && REQUEST
            .get()
            .is_some_and(|r| id == r.program && approved(id, r.count).is_some());
    STATE.set(if matching {
        Phase::Emitting
    } else {
        Phase::Nested
    });
    Some(Emission(old))
}

fn clean() -> bool {
    emit::supports_mesh_timing()
        && emit::lower::srv_bias_context_clean()
        && !super::mesh_idle::busy()
}

fn active() -> Option<Request> {
    let r = REQUEST.get()?;
    (approved(r.program, r.count).is_some()
        && by_hash::current_hash() == r.program
        && by_hash::current_opt_profile() == r.policy
        && by_hash::srv_bias_policy(r.program) == Some(r.policy)
        && clean())
    .then_some(r)
}

pub(in crate::emit) fn requested(stage: HwStage) -> bool {
    if STATE.get() != Phase::Emitting || stage != HwStage::Cs {
        return false;
    }
    // A rejected or ineligible retry cannot certify a different winning form.
    RESULT.set(None);
    active().is_some()
}

pub(in crate::emit) fn finish_form(f: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
    crate::with_translation_setting(&STATE, Phase::Finishing, || {
        crate::with_translation_setting(&EDITED, None, || {
            let bytes = f();
            RESULT.set(EDITED.get().map(|n| (*blake3::hash(&bytes).as_bytes(), n)));
            bytes
        })
    })
}

fn verified(bytes: &[u8], count: u32) -> bool {
    count != 0 && RESULT.get() == Some((*blake3::hash(bytes).as_bytes(), count))
}

pub(in crate::emit) fn apply(m: &mut Module) {
    if STATE.get() != Phase::Finishing || m.pixel_stage || m.idle_mesh_program != 0 {
        return;
    }
    if let Some(r) = active() {
        EDITED.set(rewrite(m, r.count));
    }
}

pub(in crate::emit) fn candidate(
    container: &[u8],
    original: &HostShader,
    program: u64,
    count: u32,
) -> Option<(HostShader, u32)> {
    let pin = approved(program, count)?;
    if STATE.get() != Phase::Idle
        || by_hash::current_hash() != 0
        || original.stage != HwStage::Cs
        || !clean()
        || emit::key::program_id(container) != program
        || emit::translation_stage(container).ok()? != HwStage::Cs
        || normalized(&original.dxil)?.to_hex().as_str() != pin
    {
        return None;
    }
    let req = Request {
        program,
        count,
        policy: by_hash::srv_bias_policy(program)?,
    };
    emit::with_postfx_strips(Default::default(), || {
        if !emit::trial_mesh::same_original(original, emit::translate(container).ok()?) {
            return None;
        }
        let host = scoped(req, || {
            let alt = emit::translate(container).ok()?;
            verified(&alt.dxil, count).then_some(alt)
        })??;
        if !emit::trial_mesh::same_abi(original, &host) {
            return None;
        }
        use emit::FourCC;
        let a = emit::Container::parse(&original.dxil).ok()?;
        let b = emit::Container::parse(&host.dxil).ok()?;
        if a.size != original.dxil.len()
            || b.size != host.dxil.len()
            || a.version != b.version
            || a.parts.len() != b.parts.len()
            || a.parts.iter().filter(|p| p.fourcc == FourCC::DXIL).count() != 1
            || a.part(FourCC::DXIL)?.data == b.part(FourCC::DXIL)?.data
            || a.parts.iter().zip(&b.parts).any(|(x, y)| {
                x.fourcc != y.fourcc
                    || (!matches!(x.fourcc, FourCC::HASH | FourCC::DXIL) && x.data != y.data)
            })
        {
            return None;
        }
        Some((host, count))
    })
}

// Exactly the writer's effective 0x1f rule, including the fneg case and
// both signs of zero. The backing strict cone can reach distant producers
// via PHIs and LDS. Never use only a local is-strict predicate here.
fn flags(m: &Module) -> Vec<bool> {
    if !m.fast_fp {
        return vec![false; m.insts.len()];
    }
    let strict = m.strict_fp_insts();
    m.insts
        .iter()
        .enumerate()
        .map(|(i, inst)| {
            let Op::Bin(op, a, _) = inst.op else {
                return false;
            };
            !strict[i]
                && !(op == Bin::Sub && m.f32_value(a) == Some(0.0))
                && matches!(m.types[inst.ty.0 as usize], TypeDef::Float)
                && matches!(op, Bin::Add | Bin::Sub | Bin::Mul | Bin::SDiv)
        })
        .collect()
}

struct Uses {
    count: Vec<u8>,
    placed: Vec<bool>,
}

fn uses(m: &Module) -> Option<Uses> {
    let mut count = vec![0u8; m.insts.len()];
    let mut placed = vec![false; m.insts.len()];
    let mut invalid = false;
    let mut add = |v| {
        if let V::Inst(i) = v {
            if let Some(n) = count.get_mut(i as usize) {
                *n = n.saturating_add(1);
            } else {
                invalid = true;
            }
        }
    };
    for block in &m.blocks {
        for &i in block.phis.iter().chain(&block.body) {
            if std::mem::replace(placed.get_mut(i as usize)?, true) {
                return None;
            }
            for_each_operand(&m.insts[i as usize].op, &mut add);
        }
        if let Some(Term::CondBr(v, _, _)) = block.term {
            add(v);
        }
    }
    for md in &m.mds {
        if let MdDef::Value(_, v) = md {
            add(*v);
        }
    }
    (!invalid && count.iter().zip(&placed).all(|(&n, &live)| n == 0 || live))
        .then_some(Uses { count, placed })
}

fn float(m: &Module, v: V) -> bool {
    let ty = match v {
        V::Inst(i) => m.insts[i as usize].ty,
        V::Const(i) => m.consts[i as usize].0,
        _ => return false,
    };
    matches!(m.types[ty.0 as usize], TypeDef::Float)
}

fn positive_zero(m: &Module, v: V) -> bool {
    float(m, v) && matches!(v, V::Const(i) if m.consts[i as usize].1 == Const::Float(0))
}

// The sole operation evaluated on a different input must be DXIL's
// unconditional, pure, nontrapping saturate. Require the declared signature,
// constant opcode and attributes. Never infer a function by its name only.
fn saturate(m: &Module, f: u32, code: V) -> bool {
    let func = &m.funcs[f as usize];
    let TypeDef::Func(ret, args) = &m.types[func.ty.0 as usize] else {
        return false;
    };
    !func.body
        && func.attr == Some(Attr::ReadNone)
        && func.name == "dx.op.unary.f32"
        && matches!(m.types[ret.0 as usize], TypeDef::Float)
        && args.len() == 2
        && m.int_bits(args[0]) == Some(32)
        && args[1] == *ret
        && m.int_k(code) == Some((32, 7))
}

// Walk every scalar use, including all PHI arms. This is a screen for
// explicitly undefined or unsupported producers under the original program's
// defined-execution contract. It is not a proof of dynamic load contents.
// A read of an already fetched typed scalar is a leaf. Inactive texture
// operands and raw buffer element offsets can be undef in ordinary DXIL.
fn read(m: &Module, value: V, field: u32) -> bool {
    let Some(Op::Call(f, args)) = m.op_of(value) else {
        return false;
    };
    let decl = &m.funcs[*f as usize];
    let Some((32, code)) = args.first().and_then(|&v| m.int_k(v)) else {
        return false;
    };
    if decl.body || field >= 4 || !matches!(args.get(1), Some(V::Inst(_))) {
        return false;
    }
    let defined = |v: V| {
        matches!(v, V::Inst(_))
            || matches!(v, V::Const(i) if matches!(m.consts[i as usize].1, Const::Float(_) | Const::Int(_)))
    };
    if !args.get(2).is_some_and(|&v| defined(v)) {
        return false;
    }
    match (decl.name.as_str(), code) {
        ("dx.op.rawBufferLoad.f32", 139) => {
            args.len() == 6
                && m.int_k(args[4])
                    .is_some_and(|(bits, mask)| bits == 8 && mask <= 15 && mask & (1 << field) != 0)
        }
        ("dx.op.cbufferLoadLegacy.i32", 59) => args.len() == 3,
        ("dx.op.bufferLoad.f32", 68) => args.len() == 4,
        ("dx.op.textureLoad.f32" | "dx.op.textureLoad.i32", 66) => {
            args.len() == 9 && defined(args[3])
        }
        ("dx.op.sampleLevel.f32", 62)
        | ("dx.op.textureGather.f32", 73)
        | ("dx.op.sampleGrad.f32", 63) => {
            matches!(args[2], V::Inst(_)) && args.get(3).is_some_and(|&x| defined(x))
        }
        _ => false,
    }
}

fn small_shift(m: &Module, v: V, width: u32) -> bool {
    let small = |x| {
        m.int_k(x)
            .is_some_and(|(w, n)| w == width && n < u64::from(w))
    };
    small(v)
        || match m.op_of(v) {
            Some(Op::Bin(Bin::And, a, b)) => small(*a) || small(*b),
            Some(Op::Select(_, a, b)) => small(*a) && small(*b),
            _ => false,
        }
}

fn scalar_sources(m: &Module, placed: &[bool], mut work: Vec<V>) -> bool {
    let mut seen = vec![false; m.insts.len()];
    while let Some(v) = work.pop() {
        let V::Inst(i) = v else {
            if !matches!(v, V::Const(k) if matches!(m.consts[k as usize].1, Const::Int(_) | Const::Float(_)))
            {
                return false;
            }
            continue;
        };
        if !placed[i as usize] {
            return false;
        }
        if std::mem::replace(&mut seen[i as usize], true) {
            continue;
        }
        let inst = &m.insts[i as usize];
        let bits = m.int_bits(inst.ty);
        let ok = match &inst.op {
            Op::Bin(
                Bin::Add
                | Bin::Sub
                | Bin::Mul
                | Bin::ExactAdd
                | Bin::ExactMul
                | Bin::And
                | Bin::Or
                | Bin::Xor,
                ..,
            ) => true,
            Op::Bin(Bin::SDiv, ..) => float(m, v),
            Op::Bin(Bin::Shl | Bin::LShr | Bin::AShr, _, shift) => {
                bits.is_some_and(|width| small_shift(m, *shift, width))
            }
            Op::Cast(Cast::FpToUi | Cast::FpToSi, arg) => {
                // No new cast. Reject a static out-of-domain source or a
                // different target shape even if such a producer was masked.
                let signed = matches!(inst.op, Op::Cast(Cast::FpToSi, _));
                bits == Some(32)
                    && m.float_k(*arg).is_none_or(|x| {
                        let v = f64::from(x).trunc();
                        if signed {
                            (i32::MIN as f64..=i32::MAX as f64).contains(&v)
                        } else {
                            (0.0..=u32::MAX as f64).contains(&v)
                        }
                    })
            }
            Op::Cast(..) | Op::Cmp(1..=14 | 32..=41, ..) | Op::Select(..) => true,
            Op::Phi(arms) => !arms.is_empty() && arms.iter().all(|(_, b)| *b < m.blocks.len()),
            Op::Extract(value, field) => {
                if read(m, *value, *field) {
                    continue;
                }
                // Two-result integer arithmetic is not a read.
                *field < 2 && m.call_args(*value, "dx.op.binaryWithTwoOuts.i32").is_some()
            }
            Op::Load(V::Inst(_) | V::Global(_)) => continue,
            Op::AtomicRmw(_, V::Inst(_) | V::Global(_), value) => {
                work.push(*value);
                continue;
            }
            Op::Call(f, args) => {
                let decl = &m.funcs[*f as usize];
                let Some((32, code)) = args.first().and_then(|&x| m.int_k(x)) else {
                    return false;
                };
                !decl.body
                    && matches!(
                        (decl.name.as_str(), code),
                        ("dx.op.unary.f32", 6 | 7 | 12 | 13 | 21..=27 | 29)
                            | ("dx.op.binary.f32", 35 | 36)
                            | ("dx.op.tertiary.f32", 46)
                            | ("dx.op.tertiary.i32", 52)
                            | ("dx.op.binaryWithTwoOuts.i32", 42)
                            | ("dx.op.isSpecialFloat.f32", 9)
                            | ("dx.op.legacyF16ToF32", 131)
                            | ("dx.op.groupId.i32", 94)
                            | ("dx.op.threadIdInGroup.i32", 95)
                            | ("dx.op.flattenedThreadIdInGroup.i32", 96)
                            | ("dx.op.waveGetLaneIndex", 111)
                            | ("dx.op.waveReadLaneFirst.i32", 118)
                    )
            }
            _ => false,
        };
        if !ok {
            return false;
        }
        for_each_operand(&inst.op, |input| work.push(input));
    }
    true
}

#[derive(Clone, Copy)]
struct Site {
    product: u32,
    guard: u32,
    select: u32,
    result: u32,
    zero: V,
    function: u32,
    code: V,
    operands: [V; 2],
}

fn site(m: &Module, uses: &Uses, fast: &[bool], ids: &[u32]) -> Option<Site> {
    let &[product, guard, select, result] = ids else {
        return None;
    };
    let Op::Bin(Bin::Mul | Bin::ExactMul, a @ V::Inst(_), b @ V::Inst(_)) =
        m.insts[product as usize].op
    else {
        return None;
    };
    let Op::Cmp(pred::OEQ, checked, z) = m.insts[guard as usize].op else {
        return None;
    };
    let Op::Select(q, zero, p) = m.insts[select as usize].op else {
        return None;
    };
    let Op::Call(function, args) = &m.insts[result as usize].op else {
        return None;
    };
    let &[code, arg] = args.as_slice() else {
        return None;
    };
    if fast[product as usize]
        || (checked != a && checked != b)
        || !positive_zero(m, z)
        || !positive_zero(m, zero)
        || q != V::Inst(guard)
        || p != V::Inst(product)
        || arg != V::Inst(select)
        || uses.count[product as usize] != 1
        || uses.count[select as usize] != 1
        || m.int_bits(m.insts[guard as usize].ty) != Some(1)
        || ![a, b, p, arg, V::Inst(result)]
            .into_iter()
            .all(|v| float(m, v))
        || !saturate(m, *function, code)
    {
        return None;
    }
    Some(Site {
        product,
        guard,
        select,
        result,
        zero,
        function: *function,
        code,
        operands: [a, b],
    })
}

fn plans(m: &Module, expected: u32, fast: &[bool]) -> Option<Vec<Site>> {
    if !(1..=9).contains(&expected) || m.pixel_stage || m.idle_mesh_program != 0 {
        return None;
    }
    let uses = uses(m)?;
    let mut sites = Vec::new();
    for block in &m.blocks {
        for ids in block.body.windows(4) {
            if let Some(s) = site(m, &uses, fast, ids) {
                if sites.len() == expected as usize || block.term.is_none() {
                    return None;
                }
                sites.push(s);
            }
        }
    }
    if sites.len() != expected as usize
        || !scalar_sources(
            m,
            &uses.placed,
            sites.iter().flat_map(|s| s.operands).collect(),
        )
    {
        return None;
    }
    Some(sites)
}

fn commit(m: &mut Module, sites: &[Site], old: &[bool]) -> Option<u32> {
    // The guards and the product remain in place. If q is false the result
    // remains sat(p). If q is true it remains +0 since sat(+0) is +0. No
    // statement about sat(-0), NaN propagation, FTZ or the operands is used.
    let mut saved = Vec::with_capacity(sites.len());
    for s in sites {
        let left = Op::Call(s.function, vec![s.code, V::Inst(s.product)]);
        let right = Op::Select(V::Inst(s.guard), s.zero, V::Inst(s.select));
        saved.push((
            std::mem::replace(&mut m.insts[s.select as usize].op, left),
            std::mem::replace(&mut m.insts[s.result as usize].op, right),
        ));
    }
    if flags(m).as_slice() != old {
        for (s, (left, right)) in sites.iter().zip(saved) {
            m.insts[s.select as usize].op = left;
            m.insts[s.result as usize].op = right;
        }
        return None;
    }
    Some(sites.len() as u32)
}

pub(super) fn rewrite(m: &mut Module, expected: u32) -> Option<u32> {
    let old = flags(m);
    let sites = plans(m, expected, &old)?;
    commit(m, &sites, &old)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(v: V) -> usize {
        let V::Inst(i) = v else {
            panic!("expected SSA value")
        };
        i as usize
    }

    fn add(m: &mut Module, block: usize, right: bool) -> [V; 6] {
        let ty = m.float();
        let i = m.int(32);
        let fty = m.func_ty(ty, vec![i, ty]);
        let sat = m.function("dx.op.unary.f32", fty, Some(Attr::ReadNone), false);
        let (x, y) = (m.i32(1.5f32.to_bits()), m.i32(2.5f32.to_bits()));
        let a = m.cast(block, Cast::Bitcast, x, ty);
        let b = m.cast(block, Cast::Bitcast, y, ty);
        let p = m.bin(block, Bin::Mul, a, b);
        let z = m.f32(0);
        let q = m.cmp(block, pred::OEQ, if right { b } else { a }, z);
        let s = m.select(block, q, z, p);
        let code = m.i32(7);
        let result = m.call(block, sat, vec![code, s]);
        m.terminate(block, Term::Ret);
        [a, b, p, q, s, result]
    }

    fn fixture() -> (Module, [V; 6]) {
        let mut m = Module::default();
        let b = m.new_block();
        let ids = add(&mut m, b, false);
        (m, ids)
    }

    fn ops(m: &Module) -> Vec<Op> {
        m.insts.iter().map(|i| i.op.clone()).collect()
    }

    fn refused(m: &mut Module, expected: u32) {
        let old = ops(m);
        assert_eq!(rewrite(m, expected), None);
        assert_eq!(old, ops(m));
    }

    // Deliberately opaque on every nonzero pattern. Only SAT(+0)=+0 matters.
    fn eval(m: &Module, v: V, product: V, guard: V, bits: u32, q: bool) -> u32 {
        if v == product {
            return bits;
        }
        if positive_zero(m, v) {
            return 0;
        }
        match &m.insts[id(v)].op {
            Op::Select(c, t, f) => {
                assert_eq!(*c, guard);
                eval(m, if q { *t } else { *f }, product, guard, bits, q)
            }
            Op::Call(f, args) => {
                assert!(saturate(m, *f, args[0]));
                let x = eval(m, args[1], product, guard, bits, q);
                if x == 0 {
                    0
                } else {
                    x.rotate_left(9) ^ 0xae5a_9113
                }
            }
            _ => panic!("unexpected value"),
        }
    }

    #[test]
    fn guard_sat_preserves_product_guard_and_final_name_for_arbitrary_payloads() {
        for side in [false, true] {
            let mut old = Module::default();
            let mut new = Module::default();
            let (b0, b1) = (old.new_block(), new.new_block());
            let ids = add(&mut old, b0, side);
            let [a, b, p, q, s, out] = add(&mut new, b1, side);
            assert_eq!(ids, [a, b, p, q, s, out]);
            let used = new.select(b1, q, out, a);
            let before = ops(&new);
            let structure = new.blocks[b1].body.clone();
            assert_eq!(rewrite(&mut new, 1), Some(1));
            assert_eq!(new.blocks[b1].body, structure);
            let after = ops(&new);
            let changed: Vec<_> = before
                .iter()
                .zip(&after)
                .enumerate()
                .filter_map(|(n, (a, b))| (a != b).then_some(n))
                .collect();
            assert_eq!(changed, [id(s), id(out)]);
            assert_eq!(after[id(used)], Op::Select(q, out, a));
            assert!(matches!(&after[id(s)], Op::Call(_, args) if args[1] == p));
            assert!(
                matches!(after[id(out)], Op::Select(c, z, v) if c == q && positive_zero(&new, z) && v == s)
            );
            for raw in [
                0,
                0x8000_0000,
                1,
                0x807f_ffff,
                0x0080_0000,
                0x3f7f_ffff,
                0x3f80_0000,
                0x3f80_0001,
                0xbf80_0000,
                0x7f80_0000,
                0xff80_0000,
                0x7fc0_0001,
                0xff80_0011,
                u32::MAX,
            ] {
                for cond in [false, true] {
                    assert_eq!(
                        eval(&old, out, p, q, raw, cond),
                        eval(&new, out, p, q, raw, cond)
                    );
                }
            }
            refused(&mut new, 1);
        }
    }

    #[test]
    fn guard_sat_refuses_malformed_forms_signed_zero_and_other_intrinsics() {
        for case in 0..17 {
            let (mut m, [a, b, p, q, s, result]) = fixture();
            let z = m.f32(0);
            let nz = m.f32(0x8000_0000);
            let ty = m.float();
            match case {
                0 => m.insts[id(q)].op = Op::Cmp(pred::OEQ, a, nz),
                1 => m.insts[id(s)].op = Op::Select(q, nz, p),
                2 => m.insts[id(q)].op = Op::Cmp(pred::UEQ, a, z),
                3 => m.insts[id(q)].op = Op::Cmp(pred::OEQ, z, a),
                4 => m.insts[id(q)].op = Op::Cmp(pred::OEQ, z, z),
                5 => m.insts[id(s)].op = Op::Select(q, p, z),
                6 => m.insts[id(p)].op = Op::Bin(Bin::Add, a, b),
                7 => m.funcs[0].name = "llvm.experimental.constrained.fmul".into(),
                8 => m.funcs[0].body = true,
                9 => m.funcs[0].attr = Some(Attr::ReadOnly),
                10 => {
                    let code = m.i32(6);
                    m.insts[id(result)].op = Op::Call(0, vec![code, s]);
                }
                11 => {
                    let code = m.i8(7);
                    m.insts[id(result)].op = Op::Call(0, vec![code, s]);
                }
                12 => m.insts[id(q)].ty = ty,
                13 => m.insts[id(result)].ty = m.int(32),
                14 => m.funcs[0].ty = m.func_ty(ty, vec![ty, ty]),
                15 => m.pixel_stage = true,
                _ => m.idle_mesh_program = 1,
            }
            refused(&mut m, 1);
        }
    }

    #[test]
    fn guard_sat_refuses_shared_values_and_nonadjacency_including_phi_edges() {
        for case in 0..8 {
            let (mut m, [a, b, p, _, s, _]) = fixture();
            let ty = m.float();
            let other = m.new_block();
            m.terminate(other, Term::Ret);
            match case {
                0 => {
                    m.bin(0, Bin::Mul, p, a);
                }
                1 => {
                    m.bin(0, Bin::Add, s, b);
                }
                2 => {
                    m.terminate(0, Term::Br(other));
                    let phi = m.phi(other, ty);
                    m.set_phi(phi, vec![(s, 0)]);
                }
                3 => {
                    m.md_value(p);
                }
                4 => m.terminate(0, Term::CondBr(p, 0, other)),
                5 => {
                    let tail = m.blocks[0].body.split_off(4);
                    m.blocks[other].body = tail;
                    m.terminate(0, Term::Br(other));
                }
                6 => {
                    m.bin(0, Bin::Mul, a, b);
                    let extra = m.blocks[0].body.pop().unwrap();
                    m.blocks[0].body.insert(3, extra);
                }
                _ => m.blocks[0].body.push(id(p) as u32),
            }
            refused(&mut m, 1);
        }
    }

    #[test]
    fn guard_sat_explicit_undef_and_excessive_shift_cannot_be_hidden() {
        for case in 0..6 {
            let (mut m, [a, b, p, ..]) = fixture();
            let f32_ty = m.float();
            let i32_ty = m.int(32);
            let u = m.undef(f32_ty);
            let ui = m.undef(i32_ty);
            let z = m.f32(0);
            let yes = m.bool(true);
            match case {
                0 => m.insts[id(p)].op = Op::Bin(Bin::Mul, a, u),
                1 => m.insts[id(b)].op = Op::Cast(Cast::Bitcast, ui),
                2 => m.insts[id(b)].op = Op::Select(yes, z, u),
                3 => {
                    let phi = m.phi(0, f32_ty);
                    m.set_phi(phi, vec![(z, 0), (u, 0)]);
                    m.insts[id(p)].op = Op::Bin(Bin::Mul, a, phi);
                }
                4 => {
                    let (one, too_far) = (m.i32(1), m.i32(32));
                    let bad = m.bin(0, Bin::Shl, one, too_far);
                    m.insts[id(b)].op = Op::Cast(Cast::Bitcast, bad);
                }
                _ => {
                    let nan = m.f32(0x7fc0_1234);
                    let bad = m.cast(0, Cast::FpToSi, nan, i32_ty);
                    m.insts[id(b)].op = Op::Cast(Cast::Bitcast, bad);
                }
            }
            refused(&mut m, 1);
        }
    }

    #[test]
    fn guard_sat_requires_full_roster_and_rolls_back_even_distant_flag_drift() {
        let (mut m, [a, b, p, _, _, out]) = fixture();
        m.set_fast_fp(true);
        assert!(flags(&m)[id(p)]);
        refused(&mut m, 1);
        m.cmp(0, pred::UNO, out, out);
        let far = m.bin(0, Bin::Add, a, b);
        let plus = m.f32(0);
        let minus = m.f32(1 << 31);
        let neg = m.bin(0, Bin::Sub, minus, b);
        let also = m.bin(0, Bin::Sub, plus, b);
        let exact = m.bin(0, Bin::ExactMul, a, b);
        let before = flags(&m);
        assert!(!before[id(p)] && before[id(far)]);
        assert!(!before[id(neg)] && !before[id(also)] && !before[id(exact)]);
        let plan = plans(&m, 1, &before).unwrap();
        let saved = ops(&m);
        let mut drift = before.clone();
        drift[id(far)] = false;
        assert_eq!(commit(&mut m, &plan, &drift), None);
        assert_eq!(ops(&m), saved);
        assert_eq!(rewrite(&mut m, 1), Some(1));
        assert_eq!(flags(&m), before);
        let (mut both, _) = fixture();
        add(&mut both, 0, true);
        for count in [0, 1, 3, 10] {
            refused(&mut both, count);
        }
        assert_eq!(rewrite(&mut both, 2), Some(2));
    }

    #[test]
    fn guard_sat_restricts_program_count_and_excludes_only_validator_bytes() {
        let program = 0x87df_9971_1607_dd60;
        assert!(approved(program, 9).is_some());
        for count in [0, 1, 8, 10] {
            assert!(approved(program, count).is_none());
        }
        for other in [0, program ^ 1, 0xdf11_dcd0_12cd_7382, 0x7188_3e40_620a_567a] {
            assert!(approved(other, 9).is_none());
        }
        let raw = [7; 48];
        for i in 0..raw.len() {
            let mut changed = raw;
            changed[i] ^= 1;
            assert_eq!(
                normalized(&raw) == normalized(&changed),
                (4..20).contains(&i)
            );
        }
        assert!(normalized(&[0; 19]).is_none());
    }

    #[test]
    fn guard_sat_scopes_drop_nested_forms_and_restore_on_unwind() {
        let req = Request {
            program: 0x7168_dd78_1ca7_efb9,
            count: 1,
            policy: OptProfile::Auto,
        };
        let caught = std::panic::catch_unwind(|| {
            scoped(req, || {
                for (hash, stage) in [(req.program ^ 1, HwStage::Cs), (req.program, HwStage::Ms)] {
                    let _wrong = enter(hash, stage);
                    assert_eq!(STATE.get(), Phase::Nested);
                }
                let _scope = enter(req.program, HwStage::Cs);
                assert_eq!(STATE.get(), Phase::Emitting);
                {
                    let _nested = enter(req.program, HwStage::Cs);
                    assert_eq!(STATE.get(), Phase::Nested);
                    assert!(scoped(req, || ()).is_none());
                }
                finish_form(|| {
                    EDITED.set(Some(1));
                    vec![3, 9]
                });
                assert!(verified(&[3, 9], 1));
                assert!(!verified(&[3, 9], 2) && !verified(&[3, 8], 1));
                finish_form(|| vec![3, 9]);
                assert!(!verified(&[3, 9], 1));
                finish_form(|| {
                    EDITED.set(Some(1));
                    std::panic::panic_any(27u32);
                });
            })
        });
        assert!(caught.is_err());
        assert_eq!(STATE.get(), Phase::Idle);
        assert!(REQUEST.get().is_none() && RESULT.get().is_none() && EDITED.get().is_none());
    }
}
