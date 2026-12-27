//! Private offline test. Prepare the normal mesh first and derive a second
//! image only for an exact match. Never replace the returned translation.
use super::{Bin, Cast, Module, Op, Term, V, pred, successors};
use crate::emit::{self, HostShader, HwStage, MeshExact, by_hash};
use std::cell::Cell;

const ID: u64 = 0xda22_b2ad_fd4f_76d3;
const SOURCE: &str = "da22b2adfd4f76d3c60ec4c677a5bcf425ebd56efab5bb6bfaadc865cda827e7";
const BODY: &str = "58d041ca873061d989fd71f015f52feec0d6fdd7c39bf11d85fb805af5b9ea41";

fn pinned(dx: &[u8]) -> bool {
    dx.len() == 15453
        && dx.starts_with(b"DXBC")
        && dx[24..28] == (dx.len() as u32).to_le_bytes()
        && blake3::Hasher::new()
            .update(&dx[..4])
            .update(&dx[20..])
            .finalize()
            .to_hex()
            .as_str()
            == BODY
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Schedule {
    Count,
    Local,
    Rows,
}

fn schedule(mode: &str) -> Option<Schedule> {
    Some(match mode {
        "count" => Schedule::Count,
        "local" => Schedule::Local,
        "rows" => Schedule::Rows,
        _ => return None,
    })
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
    static ARM: Cell<Option<Schedule>> = const { Cell::new(None) };
    static RESULT: Cell<Option<Capture>> = const { Cell::new(None) };
}

fn scoped<T>(mode: Schedule, f: impl FnOnce() -> T) -> Option<T> {
    if PHASE.get() != Phase::Idle || ARM.get().is_some() {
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
    Some(crate::with_translation_setting(&ARM, Some(mode), || {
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
    let ours = old == Phase::Pending && id == ID && stage == HwStage::Ms;
    PHASE.set(if ours { Phase::Emitting } else { Phase::Nested });
    Some(Emission(old))
}

fn clean() -> bool {
    emit::supports_mesh_timing()
        && emit::mesh_exact() == MeshExact::Live
        && emit::view_heap_limit() == 999_999
        && emit::heap_view_slot() == 606_783
        && !super::mesh_idle::busy()
        && !super::broad::busy()
}

pub(in crate::emit) fn requested(stage: HwStage) -> bool {
    if PHASE.get() != Phase::Emitting {
        return false;
    }
    // A fallback or failed retry cannot inherit evidence for a discarded form.
    RESULT.set(None);
    stage == HwStage::Ms
        && by_hash::current_hash() == ID
        && by_hash::srv_bias_policy(ID) == Some(by_hash::current_opt_profile())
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
    if let Some(arm) = ARM.get()
        && by_hash::current_hash() == ID
        && pinned(control)
        && let Some(candidate) = alternate(m, parts, arm)
    {
        RESULT.set(Some(Capture {
            control: blake3::hash(control),
            candidate,
        }));
    }
}

pub(in crate::emit) fn candidate(
    container: &[u8],
    original: &HostShader,
    mode: &str,
) -> Option<HostShader> {
    let arm = schedule(mode)?;
    if PHASE.get() != Phase::Idle
        || ARM.get().is_some()
        || by_hash::current_hash() != 0
        || original.stage != HwStage::Ms
        || !pinned(&original.dxil)
        || blake3::hash(container).to_hex().as_str() != SOURCE
        || !emit::lower::srv_bias_context_clean()
        || !clean()
        || emit::translation_stage(container).ok()? != HwStage::Ms
    {
        return None;
    }
    by_hash::srv_bias_policy(ID)?;
    let alt = emit::with_postfx_strips(Default::default(), || {
        scoped(arm, || {
            let fresh = emit::translate(container).ok()?;
            let result = RESULT.take()?;
            (result.control == blake3::hash(&fresh.dxil)
                && emit::trial_mesh::same_original(original, fresh))
            .then_some(result.candidate)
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

fn alternate(m: &mut Module, parts: &[(&[u8; 4], &[u8])], arm: Schedule) -> Option<Vec<u8>> {
    let (last, rest) = parts.split_last()?;
    let dx = last.1;
    if last.0 != b"DXIL"
        || dx.len() < 24
        || dx.len() % 4 != 0
        || dx[..4] != 0x000d_0066u32.to_le_bytes()
        || dx[4..8] != u32::try_from(dx.len() / 4).ok()?.to_le_bytes()
        || &dx[8..12] != b"DXIL"
        || dx[12..16] != 0x106u32.to_le_bytes()
        || dx[16..20] != 16u32.to_le_bytes()
        || dx[20..24] != u32::try_from(dx.len() - 24).ok()?.to_le_bytes()
        || m.write().as_slice() != &dx[24..]
    {
        return None;
    }
    rewrite(m, arm)?;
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

// Only for the body verified by pinned(), checked again against m.write().
// Names here are the IDs in that exact DXC dump. Reconstruct the writer's
// numbering, counting live phis but never void calls. Reject any back edge.
#[derive(Clone, Copy)]
enum Slot {
    Block(usize),
    Value(u32),
}

fn slots(m: &Module) -> Option<Vec<Slot>> {
    const LABELS: [usize; 49] = [
        0, 30, 42, 64, 106, 107, 190, 195, 196, 209, 270, 343, 359, 375, 381, 443, 447, 463, 476,
        480, 496, 506, 510, 526, 844, 902, 903, 934, 949, 950, 951, 952, 953, 954, 955, 956, 957,
        959, 969, 970, 990, 991, 993, 995, 997, 998, 999, 1000, 1001,
    ];
    if m.blocks.is_empty()
        || m.blocks.len() > 1024
        || m.pixel_stage
        || !m.globals.is_empty()
        || !m.whole_quad.is_empty()
    {
        return None;
    }
    let (order, _) = m.reachable_graph();
    if order.len() != LABELS.len() {
        return None;
    }
    let live = m.live();
    let mut names = Vec::with_capacity(1002);
    let mut seen = vec![false; m.blocks.len()];
    for (b, expected) in order.into_iter().zip(LABELS) {
        let block = &m.blocks[b];
        seen[b] = true;
        if names.len() != expected
            || block.term.is_none()
            || successors(block.term).iter().any(|&s| seen[s])
        {
            return None;
        }
        names.push(Slot::Block(b));
        for &id in block
            .phis
            .iter()
            .filter(|&&i| live[i as usize])
            .chain(&block.body)
        {
            if !m.is_void(m.insts[id as usize].ty) {
                names.push(Slot::Value(id));
            }
        }
    }
    (names.len() == 1002).then_some(names)
}

fn rewrite(m: &mut Module, arm: Schedule) -> Option<()> {
    let names = slots(m)?;
    let b = |n: usize| match *names.get(n)? {
        Slot::Block(i) => Some(i),
        _ => None,
    };
    let id = |n: usize| match *names.get(n)? {
        Slot::Value(i) => Some(i),
        _ => None,
    };
    let v = |n| id(n).map(V::Inst);
    let (cut, producer, join, counts, tail, exit) =
        (b(64)?, b(526)?, b(844)?, b(934)?, b(991)?, b(1001)?);
    let (_, _, dom) = m.analyze();
    if !Module::dominates(&dom, cut, exit)
        || !Module::dominates(&dom, counts, exit)
        || !Module::dominates(&dom, b(107)?, producer)
        || m.term(cut) != Some(Term::CondBr(v(105)?, b(107)?, b(106)?))
        || m.term(b(106)?) != Some(Term::Br(join))
        || m.term(producer) != Some(Term::Br(join))
        || m.term(tail) != Some(Term::CondBr(v(992)?, b(1000)?, b(993)?))
        || m.term(b(993)?) != Some(Term::CondBr(v(994)?, b(995)?, b(997)?))
        || m.term(b(995)?) != Some(Term::Br(b(997)?))
        || m.term(b(997)?) != Some(Term::CondBr(v(994)?, b(999)?, b(998)?))
        || [998, 999, 1000]
            .into_iter()
            .any(|i| b(i).and_then(|j| m.term(j)) != Some(Term::Br(exit)))
        || m.term(exit) != Some(Term::Ret)
    {
        return None;
    }

    let k = |x, n| m.int_k(x) == Some((32, n));
    let op = |i| m.op_of(v(i)?);
    let [flat] = m.call_args(v(1)?, "dx.op.flattenedThreadIdInGroup.i32")? else {
        return None;
    };
    let [ubfe, width, shift, source] = m.call_args(v(12)?, "dx.op.tertiary.i32")? else {
        return None;
    };
    let [ubfe2, width2, shift2, word] = m.call_args(v(100)?, "dx.op.tertiary.i32")? else {
        return None;
    };
    let &Op::Bin(Bin::And, lane, mask) = op(11)? else {
        return None;
    };
    let &Op::Bin(Bin::Shl, bank, amount) = op(18)? else {
        return None;
    };
    let &Op::Bin(Bin::And, head, bits) = op(98)? else {
        return None;
    };
    let &Op::Bin(Bin::Add, raw_v, one) = op(102)? else {
        return None;
    };
    let &Op::Bin(Bin::Add, raw_p, one_p) = op(899)? else {
        return None;
    };
    let &Op::Cmp(pred::EQ, _, zero) = op(936)? else {
        return None;
    };
    let &Op::Cmp(pred::IULT, cap, _) = op(938)? else {
        return None;
    };
    let &Op::Select(_, _, yes) = op(992)? else {
        return None;
    };
    // Group size is 128. ((flat >> 6 & 15) << 6) + (flat & 63) == flat.
    // Both seven-bit lengths plus one lie in 1..=128 for every header.
    // Thus %942 is false, %943 == %102 and the complete store predicate
    // !%992 && %994 is precisely %105, the path through block 526.
    if !k(*flat, 96)
        || !k(*ubfe, 52)
        || !k(*width, 4)
        || !k(*shift, 6)
        || *source != v(1)?
        || lane != v(1)?
        || !k(mask, 63)
        || bank != v(12)?
        || !k(amount, 6)
        || op(19)? != &Op::Bin(Bin::Add, v(18)?, v(11)?)
        || *word != v(93)?
        || *ubfe2 != *ubfe
        || !k(*width2, 7)
        || !k(*shift2, 7)
        || head != v(93)?
        || !k(bits, 127)
        || raw_v != v(98)?
        || raw_p != v(100)?
        || !k(one, 1)
        || !k(one_p, 1)
        || !k(zero, 0)
        || !k(cap, 128)
        || m.int_k(yes) != Some((1, 1))
        || op(105)? != &Op::Cmp(pred::IUGT, v(102)?, v(19)?)
        || op(936)? != &Op::Cmp(pred::EQ, v(102)?, zero)
        || op(937)? != &Op::Cmp(pred::EQ, v(899)?, zero)
        || op(938)? != &Op::Cmp(pred::IULT, cap, v(102)?)
        || op(939)? != &Op::Cmp(pred::IULT, cap, v(899)?)
        || op(940)? != &Op::Bin(Bin::Or, v(937)?, v(936)?)
        || op(941)? != &Op::Bin(Bin::Or, v(938)?, v(940)?)
        || op(942)? != &Op::Bin(Bin::Or, v(939)?, v(941)?)
        || op(943)? != &Op::Select(v(942)?, one, v(102)?)
        || op(944)? != &Op::Select(v(942)?, one, v(899)?)
        || op(946)? != &Op::Cmp(pred::IULT, v(944)?, cap)
        || op(947)? != &Op::Select(v(946)?, v(944)?, cap)
        || op(992)? != &Op::Select(v(105)?, v(942)?, yes)
        || op(994)? != &Op::Cmp(pred::IULT, v(1)?, v(943)?)
        || op(996)? != &Op::Cast(Cast::Bitcast, v(849)?)
    {
        return None;
    }

    let mut early = vec![id(899)?];
    early.extend(
        (936..=944)
            .chain([946, 947])
            .map(id)
            .collect::<Option<Vec<_>>>()?,
    );
    let call = *m.blocks[counts].body.get(12)?;
    let [opcode, vertices, triangles] = m.call_args(V::Inst(call), "dx.op.setMeshOutputCounts")?
    else {
        return None;
    };
    if !k(*opcode, 168)
        || *vertices != v(943)?
        || *triangles != v(947)?
        || m.blocks[join].body.first().copied() != Some(id(899)?)
        || m.blocks[counts].body
            != [
                id(936)?,
                id(937)?,
                id(938)?,
                id(939)?,
                id(940)?,
                id(941)?,
                id(942)?,
                id(943)?,
                id(944)?,
                id(945)?,
                id(946)?,
                id(947)?,
                call,
                id(948)?,
            ]
    {
        return None;
    }
    early.push(call);

    if arm != Schedule::Count {
        // A store consumes either a producer-side phi incoming value or a
        // constant. Keep %861 and its primitive fallback path untouched.
        let mut sources = std::collections::BTreeMap::new();
        for i in (845..=898).filter(|&n| n != 861) {
            let Op::Phi(pair) = op(i)? else { return None };
            let [(_, other), (value, from)] = pair.as_slice() else {
                return None;
            };
            if *other != b(106)? || *from != producer {
                return None;
            }
            sources.insert(v(i)?, *value);
        }
        const ROW: [usize; 19] = [
            0, 1, 2, 3, 4, 5, 5, 5, 6, 7, 7, 8, 9, 10, 11, 12, 13, 14, 15,
        ];
        let mut output: [Vec<u32>; 16] = std::array::from_fn(|_| Vec::new());
        let mut ready = [0usize; 16];
        let mut changed = Vec::new();
        let mut ordered = Vec::new();
        let mut used = std::collections::BTreeSet::new();
        let producer_body = &m.blocks[producer].body;
        let mut row_count = [0usize; 16];
        for &i in m.blocks[b(995)?].body.iter().chain(&m.blocks[b(999)?].body) {
            let mut form = m.insts[i as usize].op.clone();
            let (row, value) = match &mut form {
                Op::Cast(Cast::Bitcast, value) if i == id(996)? => (3, value),
                Op::Call(f, args) if m.funcs[*f as usize].name == "dx.op.storeVertexOutput.f32" => {
                    let [code, sig, zero, _, value, vertex] = args.as_mut_slice() else {
                        return None;
                    };
                    if !k(*code, 171) || !k(*zero, 0) || *vertex != v(1)? {
                        return None;
                    }
                    let row = *ROW.get(usize::try_from(m.int_k(*sig)?.1).ok()?)?;
                    row_count[row] += 1;
                    (row, value)
                }
                _ => return None,
            };
            if *value != v(996)? && !matches!(*value, V::Const(_)) {
                used.insert(*value);
                *value = *sources.get(value)?;
                if let V::Inst(src) = *value
                    && let Some(at) = producer_body.iter().position(|&x| x == src)
                {
                    ready[row] = ready[row].max(at + 1);
                }
            }
            output[row].push(i);
            ordered.push(i);
            changed.push((i, form));
        }
        if ordered.len() != 61
            || used.len() != 53
            || row_count != [4, 8, 4, 4, 4, 4, 4, 4, 3, 3, 3, 3, 3, 3, 2, 4]
            || m.blocks[tail].body != [id(992)?]
        {
            return None;
        }
        // The producer is the sole active predecessor. A value arriving on
        // its old outgoing phi edge is available at the end of this block.
        // The row variant also checks every in-block definition, including
        // the operand of the bitcast within row 3, before issuing that row.
        let mut body = Vec::with_capacity(producer_body.len() + ordered.len());
        if arm == Schedule::Rows {
            for at in 0..=producer_body.len() {
                for row in 0..16 {
                    if ready[row] == at {
                        body.extend_from_slice(&output[row]);
                    }
                }
                if let Some(&i) = producer_body.get(at) {
                    body.push(i);
                }
            }
        } else {
            body.extend_from_slice(producer_body);
            body.extend(ordered);
        }
        for (i, op) in changed {
            m.insts[i as usize].op = op;
        }
        m.blocks[producer].body = body;
        // The writer elides dead phis. Clear all removed users, including
        // the duplicate guard tests, to avoid invisible liveness edges.
        for i in [991, 993, 995, 997, 998, 999, 1000] {
            m.blocks[b(i)?] = Default::default();
        }
        m.blocks[tail].term = Some(Term::Br(exit));
    }
    m.blocks[join].body.remove(0);
    m.blocks[counts].body.retain(|i| !early.contains(i));
    m.blocks[cut].body.extend(early);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_require_the_pinned_stage_and_one_request() {
        assert!(schedule("").is_none());
        assert!(schedule("Rows").is_none());
        assert!(schedule("unknown").is_none());
        assert_eq!(schedule("count"), Some(Schedule::Count));
        assert_eq!(schedule("local"), Some(Schedule::Local));
        assert_eq!(schedule("rows"), Some(Schedule::Rows));
        assert!(!pinned(&[]));
        assert!(!pinned(&[0; 15453]));
        assert!(enter(ID, HwStage::Ms).is_none());
        scoped(Schedule::Rows, || {
            assert!(scoped(Schedule::Count, || ()).is_none());
            for (program, stage) in [(ID, HwStage::Ps), (ID + 1, HwStage::Ms)] {
                let _reject = enter(program, stage);
                assert_eq!(PHASE.get(), Phase::Nested);
            }
            let _pass = enter(ID, HwStage::Ms);
            assert_eq!(PHASE.get(), Phase::Emitting);
            {
                let _nested = enter(ID, HwStage::Ms);
                assert_eq!(PHASE.get(), Phase::Nested);
            }
            let _ = finish_form(|| {
                assert_eq!(PHASE.get(), Phase::Finishing);
                Vec::new()
            });
            assert_eq!(PHASE.get(), Phase::Emitting);
        })
        .unwrap();
        assert_eq!(PHASE.get(), Phase::Idle);
        assert!(ARM.get().is_none());
        assert!(RESULT.take().is_none());
    }

    #[test]
    fn every_valid_lane_has_the_original_store_mask() {
        for bits in 0u32..16384 {
            let vertices = (bits & 127) + 1;
            let primitive = ((bits >> 7) & 127) + 1;
            let invalid = vertices == 0 || primitive == 0 || vertices > 128 || primitive > 128;
            let count = if invalid { 1 } else { vertices };
            for flat in 0u32..128 {
                let lane = (((flat >> 6) & 15) << 6) + (flat & 63);
                let generated = vertices > lane;
                let selected = generated && !invalid && flat < count;
                assert_eq!(selected, generated);
                assert_eq!(lane, flat);
            }
        }
    }
}
