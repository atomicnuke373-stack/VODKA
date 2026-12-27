//! Trial-only, before ordinary optimization. An exact primitive slot belongs
//! to its flattened lane. Transfer that lane's *last* packed word along the
//! real control-flow edges and write the triangle once at the sole return.
//! No new lane exchange and no evaluation of a skipped producer.
use super::{Attr, Tree, mesh_idle::Kind, successors};
use super::{Bin, Module, Op, Term, V, pred};
use crate::emit::{self, HostShader, HwStage, MeshExact, by_hash};
use std::cell::Cell;

#[derive(Clone, Copy)]
struct Bounds {
    flat: V,
    v: V,
    p: V,
    count: usize,
    mask: u32,
}

#[derive(Clone, Copy)]
struct Shape {
    vertices: usize,
    firsts: usize,
}

// Fingerprints are of the ordinary translated MS, excluding only the
// validator signature. The GPU harness separately pins the matching PS.
fn pin(id: u64) -> Option<(Shape, &'static str)> {
    // The planner sees the module before folding. These are exact pre-fold
    // counts. The final DXIL check separately requires 1 and 4 first-lane
    // operations respectively, with identical inputs and execution guards.
    let a = Shape {
        vertices: 53,
        firsts: 11,
    };
    let b = Shape {
        vertices: 62,
        firsts: 6,
    };
    Some(match id {
        0xfd08_d25a_8c75_5b78 => (
            a,
            "43da33b3683fab6f2618cac8a081471a84fb93a81e956e78dc3a53c21fc13ced",
        ),
        0x18bb_b989_c875_c8fb => (
            a,
            "b1cb12c1f69972a782fb232cb56faa908672f33f31dc248b9a8939d95519329e",
        ),
        0xb683_7618_1e9c_8b2f => (
            b,
            "73c4248bc35e09c26cda24faa0d2ade1295cb8e64093d484308b0928804e0342",
        ),
        0xba98_65c7_1b8d_1947 => (
            b,
            "6e81cd82f7c9afac0d2603666bcd059131544f32fca39c181660eb974afa2bdf",
        ),
        _ => return None,
    })
}

fn fingerprint(dx: &[u8]) -> Option<blake3::Hash> {
    if dx.len() < 32
        || !dx.starts_with(b"DXBC")
        || u32::from_le_bytes(dx[24..28].try_into().ok()?) as usize != dx.len()
    {
        return None;
    }
    Some(
        blake3::Hasher::new()
            .update(&dx[..4])
            .update(&dx[20..])
            .finalize(),
    )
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
    static REQUEST: Cell<u64> = const { Cell::new(0) };
    static PHASE: Cell<Phase> = const { Cell::new(Phase::Idle) };
    static RESULT: Cell<Option<[u8; 32]>> = const { Cell::new(None) };
}

fn scoped<T>(id: u64, f: impl FnOnce() -> T) -> Option<T> {
    if PHASE.get() != Phase::Idle || pin(id).is_none() {
        return None;
    }
    Some(crate::with_translation_setting(&REQUEST, id, || {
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
    let ours = old == Phase::Pending && stage == HwStage::Ms && REQUEST.get() == id;
    PHASE.set(if ours { Phase::Emitting } else { Phase::Nested });
    Some(Emission(old))
}

fn clean() -> bool {
    emit::supports_mesh_timing()
        && emit::mesh_exact() == MeshExact::Live
        && emit::lower::srv_bias_context_clean()
        && !super::mesh_idle::busy()
        && !super::broad::busy()
}

pub(in crate::emit) fn requested(stage: HwStage) -> Option<u64> {
    if PHASE.get() != Phase::Emitting || stage != HwStage::Ms {
        return None;
    }
    // A discarded attempt cannot certify an ordinary or ineligible retry.
    RESULT.set(None);
    let id = REQUEST.get();
    (by_hash::current_hash() == id
        && by_hash::srv_bias_policy(id) == Some(by_hash::current_opt_profile())
        && emit::supports_mesh_timing()
        && emit::mesh_exact() == MeshExact::Live
        && emit::lower::primitive_retry_context_clean()
        && !super::mesh_idle::busy()
        && !super::broad::busy())
    .then_some(id)
}

pub(in crate::emit) fn finish_form(f: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
    crate::with_translation_setting(&PHASE, Phase::Finishing, || {
        let bytes = f();
        RESULT.set(Some(*blake3::hash(&bytes).as_bytes()));
        bytes
    })
}

fn verified(bytes: &[u8]) -> bool {
    RESULT
        .get()
        .is_some_and(|digest| digest == *blake3::hash(bytes).as_bytes())
}

pub(in crate::emit) fn candidate(ms: &[u8], original: &HostShader) -> Option<HostShader> {
    if PHASE.get() != Phase::Idle
        || by_hash::current_hash() != 0
        || original.stage != HwStage::Ms
        || !clean()
    {
        return None;
    }
    let id = emit::key::program_id(ms);
    by_hash::srv_bias_policy(id)?;
    let (_, digest) = pin(id)?;
    if fingerprint(&original.dxil)?.to_hex().as_str() != digest
        || emit::translation_stage(ms).ok()? != HwStage::Ms
    {
        return None;
    }
    emit::with_postfx_strips(Default::default(), || {
        if !emit::trial_mesh::same_original(original, emit::translate(ms).ok()?) {
            return None;
        }
        let host = scoped(id, || {
            let host = emit::translate(ms).ok()?;
            verified(&host.dxil).then_some(host)
        })??;
        if !emit::trial_mesh::same_abi(original, &host) {
            return None;
        }
        use emit::FourCC;
        let a = emit::Container::parse(&original.dxil).ok()?;
        let b = emit::Container::parse(&host.dxil).ok()?;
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
        Some(host)
    })
}

pub(in crate::emit) fn apply(m: &mut Module, id: u64, flat: V, v: V, p: V, count: usize) -> bool {
    let Some((shape, _)) = pin(id) else {
        return false;
    };
    if PHASE.get() != Phase::Emitting || id != REQUEST.get() || id != by_hash::current_hash() {
        return false;
    }
    let bounds = Bounds {
        flat,
        v,
        p,
        count,
        mask: emit::corner_index_mask(),
    };
    let result = rewrite(m, bounds, shape);
    if std::env::var("LARP_PRIMITIVE_FINAL_AUDIT").as_deref() == Ok("1") {
        eprintln!("primitive final {id:016x} {result:?}");
    }
    result.is_ok()
}

fn clamped(m: &Module, v: V) -> bool {
    let Some(&Op::Select(test, x, cap)) = m.op_of(v) else {
        return false;
    };
    m.int_k(cap) == Some((32, 128))
        && m.op_of(test) == Some(&Op::Cmp(pred::IULT, x, cap))
        && m.int_bits(m.type_of(x)) == Some(32)
}

// Match the actual pre-optimization sequence from emit_indices and
// mesh_check_primitive. Require every shift, fixed and live bound, sign,
// select and tuple position. No other work may share this guarded block.
fn payload(m: &Module, b: Bounds, ids: &[u32], tuple: &[V], zero: V) -> Option<V> {
    if ids.len() != 23 || tuple.len() != 3 {
        return None;
    }
    let at = |k: usize| V::Inst(ids[k]);
    let op = |k: usize| &m.insts[ids[k] as usize].op;
    let Op::Cmp(pred::SLT, word, z) = *op(0) else {
        return None;
    };
    if z != zero {
        return None;
    }
    let mut corners = [zero; 3];
    let mut bad = at(0);
    for (k, out) in corners.iter_mut().enumerate() {
        let i = 1 + 4 * k;
        let Op::Bin(Bin::LShr, x, shift) = *op(i) else {
            return None;
        };
        let Op::Bin(Bin::And, shifted, mask) = *op(i + 1) else {
            return None;
        };
        let Op::Cmp(pred::IUGE, index, cap) = *op(i + 2) else {
            return None;
        };
        if x != word
            || m.int_k(shift) != Some((32, 10 * k as u64))
            || shifted != at(i)
            || m.int_k(mask) != Some((32, u64::from(b.mask)))
            || index != at(i + 1)
            || m.int_k(cap) != Some((32, 128))
            || op(i + 3) != &Op::Bin(Bin::Or, bad, at(i + 2))
        {
            return None;
        }
        *out = index;
        bad = at(i + 3);
    }
    if op(13) != &Op::Cmp(pred::IUGE, corners[0], b.v)
        || op(14) != &Op::Cmp(pred::IUGE, corners[1], b.v)
        || op(15) != &Op::Bin(Bin::Or, at(13), at(14))
        || op(16) != &Op::Cmp(pred::IUGE, corners[2], b.v)
        || op(17) != &Op::Bin(Bin::Or, at(15), at(16))
        || op(18) != &Op::Bin(Bin::Or, bad, at(17))
        || (0..3)
            .any(|k| tuple[k] != at(19 + k) || op(19 + k) != &Op::Select(at(18), zero, corners[k]))
    {
        return None;
    }
    Some(word)
}

struct Plan {
    tree: Tree,
    exit: usize,
    inside: V,
    func: u32,
    zero: V,
    writes: [(usize, V); 3],
}

// Also admit the two ReadNone integer products in the larger meshes.
fn product(m: &Module, i: u32) -> bool {
    let Op::Call(f, args) = &m.insts[i as usize].op else {
        return false;
    };
    let func = &m.funcs[*f as usize];
    func.attr == Some(Attr::ReadNone)
        && func.name == "dx.op.binaryWithTwoOuts.i32"
        && args.len() == 3
        && matches!(m.int_k(args[0]), Some((32, 41 | 42)))
}

// Before ordinary folding the pinned meshes contain Bfrev of a literal.
// Admit only the exact ReadNone integer operation that the ordinary folder
// reduces to a constant. Do not move, replace or re-evaluate it here.
fn constant_reverse(m: &Module, i: u32) -> bool {
    let inst = &m.insts[i as usize];
    let Op::Call(f, args) = &inst.op else {
        return false;
    };
    let [op, value] = args.as_slice() else {
        return false;
    };
    let func = &m.funcs[*f as usize];
    func.attr == Some(Attr::ReadNone)
        && func.name == "dx.op.unary.i32"
        && m.int_bits(inst.ty) == Some(32)
        && m.int_k(*op) == Some((32, 30))
        && matches!(m.int_k(*value), Some((32, _)))
}

fn plan(m: &Module, b: Bounds, shape: Shape) -> Result<Plan, &'static str> {
    let n = m.blocks.len();
    if !(1..=1024).contains(&n)
        || b.count >= n
        || m.pixel_stage
        || m.idle_mesh_program != 0
        || !m.globals.is_empty()
        || !m.whole_quad.is_empty()
        || !matches!(b.mask, 0x1ff | 0x3ff)
        || !clamped(m, b.v)
        || !clamped(m, b.p)
    {
        return Err("settings or count clamp");
    }
    for block in &m.blocks {
        if block.term.is_none()
            || successors(block.term).iter().any(|&next| next >= n)
            || matches!(block.term, Some(Term::CondBr(_, a, c)) if a == c)
        {
            return Err("invalid edge");
        }
    }
    let tree = m.dominator_tree();
    if tree.order.len() != n {
        return Err("unreachable block");
    }
    let dom = |a, c| Module::dominates(&tree.idom, a, c);
    let effects = m.effects();
    let mut defs = vec![usize::MAX; m.insts.len()];
    let mut seen = vec![false; n];
    let mut sites = Vec::new();
    let (mut exit, mut count, mut flat) = (None, false, false);
    let (mut vertices, mut firsts) = (0, 0);
    for &block in &tree.order {
        let bb = &m.blocks[block];
        seen[block] = true;
        if successors(bb.term).iter().any(|&s| seen[s]) {
            return Err("cycle");
        }
        if bb.term == Some(Term::Ret) && exit.replace(block).is_some() {
            return Err("multiple returns");
        }
        for &id in bb.phis.iter().chain(&bb.body) {
            if std::mem::replace(&mut defs[id as usize], block) != usize::MAX {
                return Err("duplicate definition");
            }
        }
        for &id in &bb.body {
            // Check the reserved opcode before the general pure-call rule.
            // That rule also accepts other ordinary unaryBits declarations.
            if let Op::Call(_, args) = &m.insts[id as usize].op
                && args.first().and_then(|v| m.int_k(*v)) == Some((32, 30))
            {
                if !constant_reverse(m, id) {
                    return Err("nonliteral or malformed bit reverse");
                }
                continue;
            }
            match m.idle_kind(id, &effects) {
                Some(Kind::Flat) => {
                    if flat || block != 0 || V::Inst(id) != b.flat {
                        return Err("owner");
                    }
                    flat = true;
                }
                Some(Kind::Counts(v, p)) => {
                    if count || block != b.count || (v, p) != (b.v, b.p) {
                        return Err("counts");
                    }
                    count = true;
                }
                Some(Kind::Vertex(slot) | Kind::Indices(slot))
                    if !count || slot != b.flat || !dom(b.count, block) =>
                {
                    return Err("nonlocal or uncounted output");
                }
                Some(Kind::Vertex(_)) => vertices += 1,
                Some(Kind::Indices(_)) => sites.push((block, id)),
                Some(Kind::First) => firsts += 1,
                Some(Kind::Read | Kind::Other) => {}
                None if product(m, id) => {}
                None => return Err("unknown effect or resource"),
            }
        }
    }
    let exit = exit.ok_or("no return")?;
    if !count || !flat || !dom(b.count, exit) || sites.len() != 3 || vertices != shape.vertices {
        return Err("shape or count dominance");
    }
    if firsts != shape.firsts {
        return Err("wave shape");
    }
    let available = |x, bits, at| match x {
        V::Inst(i) => {
            let d = defs[i as usize];
            d != usize::MAX && dom(d, at) && m.int_bits(m.type_of(x)) == Some(bits)
        }
        V::Const(_) => m.int_k(x).is_some_and(|(width, _)| width == bits),
        _ => false,
    };
    let Some(Term::CondBr(inside, default, after)) = m.term(b.count) else {
        return Err("missing default");
    };
    if default != sites[0].0
        || !dom(after, exit)
        || !available(inside, 1, b.count)
        || !available(b.v, 32, b.count)
        || !available(b.p, 32, b.count)
        || !available(b.flat, 32, b.count)
        || m.op_of(inside) != Some(&Op::Cmp(pred::IULT, b.flat, b.p))
    {
        return Err("partial default");
    }
    let Op::Call(func, args) = &m.insts[sites[0].1 as usize].op else {
        return Err("default");
    };
    let zero = args[2];
    if m.int_k(zero) != Some((32, 0)) || args[2..] != [zero; 3] {
        return Err("default tuple");
    }
    let mut writes = [(default, zero); 3];
    for (k, &(block, id)) in sites.iter().enumerate() {
        let bb = &m.blocks[block];
        let &[head] = tree.preds[block].as_slice() else {
            return Err("shared write");
        };
        let Some(Term::CondBr(test, yes, join)) = m.term(head) else {
            return Err("write guard");
        };
        if block != yes
            || bb.term != Some(Term::Br(join))
            || !bb.phis.is_empty()
            || bb.body.last() != Some(&id)
            || tree.preds[join].len() != 2
        {
            return Err("nonlocal join");
        }
        if k == 0 {
            if head != b.count || bb.body.len() != 1 {
                return Err("default block");
            }
            continue;
        }
        let live = match m.op_of(test) {
            Some(&Op::Bin(Bin::And, guard, live)) if available(guard, 1, head) => live,
            _ => test,
        };
        if !dom(after, head)
            || !available(test, 1, head)
            || !available(live, 1, head)
            || m.op_of(live) != Some(&Op::Cmp(pred::IULT, b.flat, b.p))
        {
            return Err("unproved write guard");
        }
        let Op::Call(f, args) = &m.insts[id as usize].op else {
            return Err("write");
        };
        if f != func {
            return Err("different emit declaration");
        }
        let word = payload(m, b, &bb.body, &args[2..], zero).ok_or("unrecognized decode")?;
        if !available(word, 32, head) {
            return Err("missing packed word");
        }
        writes[k] = (block, word);
    }
    Ok(Plan {
        tree,
        exit,
        inside,
        func: *func,
        zero,
        writes,
    })
}

fn rewrite(m: &mut Module, b: Bounds, shape: Shape) -> Result<(), &'static str> {
    // No mutation until every guard and every old write has been proved.
    let Plan {
        tree,
        exit,
        inside,
        func,
        zero,
        writes,
    } = plan(m, b, shape)?;
    let mut last = vec![zero; m.blocks.len()];
    let ty = m.type_of(zero);
    // Acyclic RPO is topological. Each path carries its last *executed*
    // write, including a later degenerate triangle. Never OR masks or data.
    for &block in &tree.order {
        if let Some(&(_, word)) = writes.iter().find(|&&(at, _)| at == block) {
            last[block] = word;
            // Remove only emitIndices. Dead integer nodes go through the
            // usual DCE. Other uses, if any, keep the original calculation.
            m.blocks[block].body.pop();
            continue;
        }
        let preds = &tree.preds[block];
        if let Some(&first) = preds.first() {
            let value = last[first];
            last[block] = if preds.iter().all(|&p| last[p] == value) {
                value
            } else {
                let phi = m.phi(block, ty);
                m.set_phi(phi, preds.iter().map(|&p| (last[p], p)).collect());
                phi
            };
        }
    }

    // The old return is the only edited terminator. The original guard
    // dominates it, and there is no later wave-sensitive instruction.
    let write = m.new_block();
    let done = m.new_block();
    m.terminate(exit, Term::CondBr(inside, write, done));
    let x = last[exit];
    let mask = m.i32(b.mask);
    let mut bad = m.cmp(write, pred::SLT, x, zero);
    let mut corners = [zero; 3];
    for (k, out) in corners.iter_mut().enumerate() {
        let shift = m.i32(10 * k as u32);
        let part = m.bin(write, Bin::LShr, x, shift);
        *out = m.bin(write, Bin::And, part, mask);
        // v = min(raw_v, 128) unsigned, so i >= v subsumes i >= 128.
        let past = m.cmp(write, pred::IUGE, *out, b.v);
        bad = m.bin(write, Bin::Or, bad, past);
    }
    let op = m.i32(169);
    let mut args = vec![op, b.flat];
    for index in corners {
        args.push(m.select(write, bad, zero, index));
    }
    m.call(write, V::Func(func), args);
    m.terminate(write, Term::Br(done));
    m.terminate(done, Term::Ret);
    Ok(())
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    #[test]
    fn exactly_four_mesh_programs_and_only_the_signature_is_ignored() {
        for (id, n) in [
            (0xfd08_d25a_8c75_5b78, 53),
            (0x18bb_b989_c875_c8fb, 53),
            (0xb683_7618_1e9c_8b2f, 62),
            (0xba98_65c7_1b8d_1947, 62),
        ] {
            let (shape, digest) = pin(id).unwrap();
            assert_eq!(shape.vertices, n);
            assert_eq!(shape.firsts, if n == 53 { 11 } else { 6 });
            assert_eq!(digest.len(), 64);
            assert!(pin(id ^ 1).is_none());
        }
        assert!(pin(0xff2a_fa5e_9a46_0ff0).is_none());
        assert!(pin(0x2af1_5279_e972_b948).is_none());
        let mut bytes = [0; 48];
        bytes[..4].copy_from_slice(b"DXBC");
        bytes[24..28].copy_from_slice(&48u32.to_le_bytes());
        let expected = fingerprint(&bytes).unwrap();
        for i in 0..bytes.len() {
            let mut other = bytes;
            other[i] ^= 1;
            assert_eq!(fingerprint(&other) == Some(expected), (4..20).contains(&i));
            assert_eq!(fingerprint(&bytes[..i]), None);
        }
    }

    #[test]
    fn request_is_scoped_and_an_earlier_form_cannot_certify_a_retry() {
        let id = 0xfd08_d25a_8c75_5b78;
        assert!(scoped(0, || ()).is_none());
        assert!(enter(id, HwStage::Ms).is_none());
        scoped(id, || {
            assert!(scoped(id, || ()).is_none());
            for (program, stage) in [(id, HwStage::Ps), (id ^ 1, HwStage::Ms)] {
                let _wrong = enter(program, stage).unwrap();
                assert_eq!(PHASE.get(), Phase::Nested);
            }
            let _mine = enter(id, HwStage::Ms).unwrap();
            assert_eq!(PHASE.get(), Phase::Emitting);
            {
                let _nested = enter(id, HwStage::Ms).unwrap();
                assert_eq!(PHASE.get(), Phase::Nested);
                assert!(requested(HwStage::Ms).is_none());
            }
            let bytes = finish_form(|| vec![3, 9]);
            assert!(verified(&bytes) && !verified(&[3, 8]));
            // No active by_hash emission here: a subsequent ineligible
            // attempt must still revoke the earlier success.
            assert!(requested(HwStage::Ms).is_none());
            assert!(!verified(&bytes));
        })
        .unwrap();
        assert_eq!(PHASE.get(), Phase::Idle);
        assert_eq!(REQUEST.get(), 0);
        assert_eq!(RESULT.get(), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::{bitcode::Attr, shader::Shader};

    // One vertex attribute suffices for a miniature version of the lowering.
    // Each branch writes a different packed word local to its original path.
    const SHAPE: Shape = Shape {
        vertices: 1,
        firsts: 1,
    };

    fn clamp(m: &mut Module, at: usize, x: V) -> V {
        let high = m.i32(128);
        let less = m.cmp(at, pred::IULT, x, high);
        m.select(at, less, x, high)
    }

    fn build(case: &str, mask: u32) -> (Module, Bounds) {
        let mut s = Shader::new(false);
        let h = s.entry;
        let z = s.m.i32(0);
        let one = s.m.i32(1);
        let cap = s.m.i32(128);
        let flat = s.op(
            h,
            "flattenedThreadIdInGroup.i32",
            Attr::ReadNone,
            s.t.i32,
            96,
            &[],
        );
        let axis = s.m.i32(2);
        let raw_v = s.op(h, "groupId.i32", Attr::ReadNone, s.t.i32, 94, &[z]);
        let raw_p = s.op(h, "groupId.i32", Attr::ReadNone, s.t.i32, 94, &[one]);
        let decisions = s.op(h, "groupId.i32", Attr::ReadNone, s.t.i32, 94, &[axis]);
        match case {
            "brev_1" | "brev_6" | "brev_op" | "brev_dynamic" | "brev_effect" | "brev_name"
            | "brev_input_bits" | "brev_output_bits" | "brev_arity" => {
                let k = s.m.i32(if case == "brev_6" { 6 } else { 1 });
                let attr = if case == "brev_effect" { Attr::NoUnwind } else { Attr::ReadNone };
                let name = if case == "brev_name" { "unaryBits.i32" } else { "unary.i32" };
                let code = if case == "brev_op" { 31 } else { 30 };
                let ty = if case == "brev_output_bits" { s.m.int(8) } else { s.t.i32 };
                let args = if case == "brev_input_bits" {
                    vec![s.m.i8(1)]
                } else if case == "brev_dynamic" {
                    vec![raw_v]
                } else if case == "brev_arity" {
                    vec![k, k]
                } else {
                    vec![k]
                };
                s.op(h, name, attr, ty, code, &args);
            }
            _ => {}
        }
        let v = if case == "unclamped" {
            raw_v
        } else {
            clamp(&mut s.m, h, raw_v)
        };
        let p = clamp(&mut s.m, h, raw_p);
        let actual_p = if case == "wrong_count" { raw_p } else { p };
        s.op(
            h,
            "setMeshOutputCounts",
            Attr::NoUnwind,
            s.t.void,
            168,
            &[v, actual_p],
        );
        let mut head = h;
        let mut split = None;
        let mut saved = None;
        let mut back = h;
        for step in 0..3 {
            if step == 1 && case == "fork" {
                let a = s.m.new_block();
                let b = s.m.new_block();
                let fork = s.m.cmp(head, pred::IULT, flat, raw_v);
                s.m.terminate(head, Term::CondBr(fork, a, b));
                (head, split) = (a, Some(b));
            }
            if step == 2
                && let Some(b) = split
            {
                saved = Some(head);
                head = b;
            }
            let body = s.m.new_block();
            let join = s.m.new_block();
            let test = if case == "wrong_guard" && step == 1 {
                v
            } else {
                p
            };
            let inside = s.m.cmp(head, pred::IULT, flat, test);
            let mut guard = inside;
            // Construct overlapping masks without relying on a
            // wave operation. Bit 0/1 choose the paths, bit 2 sets the edge
            // flag, and bit 3 makes the second word explicitly culled.
            let mut word = z;
            if step != 0 {
                let choose = s.m.i32(step);
                let test = s.m.bin(head, Bin::And, decisions, choose);
                let execute = s.m.cmp(head, pred::NE, test, z);
                guard = s.m.bin(head, Bin::And, execute, inside);
                let pack = if step == 1 {
                    1 | (2 << 10) | (3 << 20)
                } else {
                    4 | (5 << 10) | (6 << 20)
                };
                let base = s.m.i32(pack);
                let bit = s.m.i32(if step == 1 { 4 } else { 8 });
                let shift = s.m.i32(if step == 1 { 7 } else { 28 });
                let flag = s.m.bin(head, Bin::And, decisions, bit);
                let flag = s.m.bin(head, Bin::Shl, flag, shift);
                word = s.m.bin(head, Bin::Or, base, flag);
            }
            if step == 0 && case == "partial_default" {
                guard = s.m.cmp(head, pred::IULT, flat, v);
            }
            s.m.terminate(head, Term::CondBr(guard, body, join));
            let mut tuple = [z; 3];
            if step > 0 {
                let mut bad = s.m.cmp(
                    body,
                    if case == "sign" { pred::NE } else { pred::SLT },
                    word,
                    z,
                );
                for (k, out) in tuple.iter_mut().enumerate() {
                    let shift = s.m.i32(10 * k as u32);
                    let bits = s.m.i32(if case == "mask" { mask ^ 0x200 } else { mask });
                    let index = s.m.bin(body, Bin::LShr, word, shift);
                    *out = s.m.bin(body, Bin::And, index, bits);
                    let beyond = s.m.cmp(body, pred::IUGE, *out, cap);
                    bad = s.m.bin(body, Bin::Or, bad, beyond);
                }
                let bound = if case == "wrong_bound" { p } else { v };
                let mut past = s.m.cmp(body, pred::IUGE, tuple[0], bound);
                for &index in &tuple[1..] {
                    let beyond = s.m.cmp(body, pred::IUGE, index, bound);
                    past = s.m.bin(body, Bin::Or, past, beyond);
                }
                let cull = s.m.bin(body, Bin::Or, bad, past);
                for index in &mut tuple {
                    *index = s.m.select(body, cull, z, *index);
                }
                if case == "swap" {
                    tuple.swap(0, 1);
                }
            } else if case == "default" {
                tuple[1] = one;
            }
            let owner = if case == "lane" && step == 2 {
                raw_v
            } else {
                flat
            };
            let args = [owner, tuple[0], tuple[1], tuple[2]];
            s.op(body, "emitIndices", Attr::NoUnwind, s.t.void, 169, &args);
            if case == "fourth" && step == 2 {
                s.op(body, "emitIndices", Attr::NoUnwind, s.t.void, 169, &args);
            }
            s.m.terminate(body, Term::Br(join));
            if step == 1 {
                back = head;
            }
            head = join;
        }
        if let Some(left) = saved {
            let join = s.m.new_block();
            s.m.terminate(left, Term::Br(join));
            s.m.terminate(head, Term::Br(join));
            let existing = s.m.phi(join, s.t.i32);
            s.m.set_phi(existing, vec![(one, left), (z, head)]);
            head = join;
        }
        let first = s.op(
            head,
            "waveReadLaneFirst.i32",
            Attr::NoUnwind,
            s.t.i32,
            118,
            &[flat],
        );
        let col = s.m.i8(0);
        let vertex = if case == "vertex" { raw_p } else { flat };
        s.op(
            head,
            "storeVertexOutput.i32",
            Attr::NoUnwind,
            s.t.void,
            171,
            &[z, z, col, first, vertex],
        );
        if case == "uav" {
            s.root_uav_handle(1);
        }
        if case == "wave" {
            s.op(
                head,
                "waveReadLaneFirst.i32",
                Attr::NoUnwind,
                s.t.i32,
                118,
                &[flat],
            );
        }
        if case == "effect" {
            s.op(head, "barrier", Attr::NoDuplicate, s.t.void, 80, &[one]);
        }
        let exit = match case {
            "cycle" => Term::Br(back),
            "two_exits" => {
                let a = s.m.new_block();
                let b = s.m.new_block();
                s.m.terminate(a, Term::Ret);
                s.m.terminate(b, Term::Ret);
                let cond = s.m.cmp(head, pred::IULT, flat, v);
                Term::CondBr(cond, a, b)
            }
            _ => Term::Ret,
        };
        s.m.terminate(head, exit);
        (
            s.m,
            Bounds {
                flat,
                v,
                p,
                count: h,
                mask,
            },
        )
    }

    // Execute the exact generated integer instructions and original guards.
    // first stands for an opaque wave result. Its site and argument are
    // checked to stay unchanged, separately from the index equivalence.
    #[derive(Debug, PartialEq, Eq)]
    struct Trace {
        counts: Vec<(u32, u32)>,
        vertex: Vec<(usize, u32, u32)>,
        wave: Vec<(usize, u32)>,
        indices: Vec<(u32, [u32; 3])>,
    }

    fn run(m: &Module, lane: u32, group: [u32; 3]) -> Trace {
        let mut trace = Trace {
            counts: vec![],
            vertex: vec![],
            wave: vec![],
            indices: vec![],
        };
        let mut data = vec![None; m.insts.len()];
        let (mut block, mut from) = (0, usize::MAX);
        for _ in 0..m.blocks.len() {
            let at = &m.blocks[block];
            for &id in at.phis.iter().chain(&at.body) {
                let get = |v: V| -> u32 {
                    match v {
                        V::Inst(i) => data[i as usize].expect("value not available on edge"),
                        _ => m.int_k(v).unwrap().1 as u32,
                    }
                };
                let x = match &m.insts[id as usize].op {
                    Op::Phi(edges) => {
                        let mut incoming = edges.iter().filter(|edge| edge.1 == from);
                        let d = get(incoming.next().unwrap().0);
                        assert!(incoming.next().is_none());
                        d
                    }
                    Op::Call(_, args) => match get(args[0]) {
                        94 => group[get(args[1]) as usize],
                        96 => lane,
                        118 => {
                            trace.wave.push((block, get(args[1])));
                            99
                        }
                        168 => {
                            trace.counts.push((get(args[1]), get(args[2])));
                            0
                        }
                        169 => {
                            trace
                                .indices
                                .push((get(args[1]), [get(args[2]), get(args[3]), get(args[4])]));
                            0
                        }
                        171 => {
                            trace.vertex.push((block, get(args[4]), get(args[5])));
                            0
                        }
                        _ => panic!(),
                    },
                    Op::Cmp(op, a, b) => u32::from(match *op {
                        pred::SLT => (get(*a) as i32) < get(*b) as i32,
                        pred::IULT => get(*a) < get(*b),
                        pred::IUGE => get(*a) >= get(*b),
                        pred::NE => get(*a) != get(*b),
                        _ => panic!(),
                    }),
                    Op::Bin(op, a, b) => match *op {
                        Bin::And => get(*a) & get(*b),
                        Bin::Or => get(*a) | get(*b),
                        Bin::Shl => get(*a) << get(*b),
                        Bin::LShr => get(*a) >> get(*b),
                        _ => panic!(),
                    },
                    Op::Select(c, yes, no) => get(if get(*c) != 0 { *yes } else { *no }),
                    _ => panic!(),
                };
                data[id as usize] = Some(x);
            }
            from = block;
            block = match m.term(block).unwrap() {
                Term::CondBr(V::Inst(i), yes, no) => {
                    if data[i as usize].unwrap() != 0 {
                        yes
                    } else {
                        no
                    }
                }
                Term::Br(next) => next,
                Term::Ret => return trace,
                _ => panic!(),
            };
        }
        panic!("invalid control flow")
    }

    #[test]
    fn last_actual_write_wins_even_when_it_culls() {
        for mask in [0x1ff, 0x3ff] {
            for case in ["ordered", "fork"] {
                let (before, _) = build(case, mask);
                let (mut m, b) = build(case, mask);
                rewrite(&mut m, b, SHAPE).unwrap();
                let sites = m
                    .blocks
                    .iter()
                    .flat_map(|bb| &bb.body)
                    .filter(|&&i| m.call_args(V::Inst(i), "dx.op.emitIndices").is_some())
                    .count();
                assert_eq!(sites, 1);
                for (v, p) in [
                    (0, 0),
                    (0, 1),
                    (3, 4),
                    (4, 20),
                    (6, 127),
                    (7, 128),
                    (129, 999),
                ] {
                    for decisions in 0..16 {
                        for lane in [0, 1, 3, 5, 7, 31, 32, 63, 64, 95, 126, 127] {
                            let group = [v, p, decisions];
                            let mut old = run(&before, lane, group);
                            assert_eq!(old.indices.is_empty(), lane >= p);
                            if case == "ordered" && lane == 0 && v == 7 && decisions == 11 {
                                assert_eq!(old.indices, [(0, [0; 3]), (0, [1, 2, 3]), (0, [0; 3])]);
                            }
                            old.indices = old.indices.last().copied().into_iter().collect();
                            assert_eq!(old, run(&m, lane, group), "{case} {mask} {group:?} {lane}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn folded_bitreverse_requires_an_exact_constant_and_pure_opcode() {
        for case in ["brev_1", "brev_6"] {
            let (mut m, b) = build(case, 0x1ff);
            rewrite(&mut m, b, SHAPE).unwrap();
        }
    }

    #[test]
    fn wrong_prefold_first_count_never_edits_the_module() {
        for firsts in [0, 2, 4, 6, 11] {
            let (mut m, b) = build("ordered", 0x1ff);
            let snapshot = |m: &Module| format!("{:?} {:?}", m.blocks, m.insts);
            let before = snapshot(&m);
            let altered = Shape { firsts, ..SHAPE };
            assert_eq!(rewrite(&mut m, b, altered), Err("wave shape"));
            assert_eq!(before, snapshot(&m));
        }
    }

    #[test]
    fn rejected_forms_change_nothing() {
        for case in [
            "brev_op",
            "brev_dynamic",
            "brev_effect",
            "brev_name",
            "brev_input_bits",
            "brev_output_bits",
            "brev_arity",
            "unclamped",
            "wrong_count",
            "wrong_guard",
            "partial_default",
            "lane",
            "sign",
            "mask",
            "wrong_bound",
            "swap",
            "default",
            "fourth",
            "cycle",
            "two_exits",
            "vertex",
            "wave",
            "uav",
            "effect",
        ] {
            let (mut m, b) = build(case, 0x1ff);
            let snapshot = |m: &Module| format!("{:?} {:?}", m.blocks, m.insts);
            let before = snapshot(&m);
            assert!(rewrite(&mut m, b, SHAPE).is_err(), "{case}");
            assert_eq!(before, snapshot(&m), "{case}");
        }
    }
}
