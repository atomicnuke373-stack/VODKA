//! Private, uncached compute experiment. Form new single-entry guarded
//! arithmetic groups after the ordinary optimizer. A mixed wave executes
//! the original computation and the original selects in every active lane.
use super::{
    Attr, Bin, Cast, Const, Effect, FxHashMap, Module, Op, Term, TypeDef, V, for_each_operand,
    successors,
};
use crate::emit::{
    self, HostShader, HwStage,
    by_hash::{self, OptProfile},
};
use std::cell::Cell;

// Candidate identities from the V21 Default static screen. Approval requires
// an additional proof per site and the exact stock/candidate form checks.
const PROGRAMS: &[u64] = &[
    0x0a5e_cfee_6b79_e13b,
    0x2302_56e2_0bfd_61ab,
    0x231d_2daa_6678_9312,
    0x2bf9_1065_944b_cff4,
    0x2da4_beb3_8650_9b77,
    0x2fe0_7814_6e70_45ff,
    0x3499_2f2b_65a7_89a5,
    0x39f0_e9ae_b156_a61c,
    0x3a65_9496_1b92_47e7,
    0x3b9d_6c2d_daae_83d8,
    0x5002_dc85_5d7c_1bdd,
    0x5a51_983c_7d66_607b,
    0x6338_1c32_50b2_87fa,
    0x6bb4_93a3_9685_ddcc,
    0x7168_dd78_1ca7_efb9,
    0x7188_3e40_620a_567a,
    0x764c_a63d_aec9_c616,
    0x87df_9971_1607_dd60,
    0x8cb2_7ccf_2d50_c606,
    0x982f_3ccc_d5c0_4294,
    0x9a6e_b0b3_5e95_6927,
    0xa3d1_a26a_d0c8_c2cd,
    0xa47d_0bb7_c7e1_e8ca,
    0xa539_9b21_4713_f180,
    0xa53a_7977_fe76_2268,
    0xa5dc_db5a_b74b_eaeb,
    0xa732_84b6_0aa3_03ed,
    0xaa10_7f09_0718_11ca,
    0xb80c_d30e_37e3_fa05,
    0xba8d_7e91_86d1_3c60,
    0xbe6c_e5d8_49d5_1127,
    0xd013_0073_bb6f_7a7d,
    0xd2c5_2fcd_9369_85b4,
    0xd997_8c76_c746_d809,
    0xe824_63da_e16a_79ee,
];
const LIMIT: usize = 8;
const MIN_SCORE: usize = 16;
const MAX_RESULTS: usize = 16;
const SPAN: usize = 256;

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
        && PROGRAMS.binary_search(&req.program).is_ok()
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
    PROGRAMS.binary_search(&program).ok()?;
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
        if !(1..=LIMIT).contains(&(sites as usize)) || !emit::trial_mesh::same_abi(original, &host)
        {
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Fence,
    Channel,
    Math,
    Read,
}

// The declaration is not proof of a read-only view. Require a literal,
// uniform, singleton register in the correct class, with exactly the
// corresponding typed resource properties. No descriptor heap or UAV.
fn fixed(m: &Module, handle: V, class: u64) -> Option<(u64, u64)> {
    let [op, binding, V::Const(properties)] = m.call_args(handle, "dx.op.annotateHandle")? else {
        return None;
    };
    let [create, _, index, _] = m.call_args(*binding, "dx.op.createHandleFromBinding")? else {
        return None;
    };
    let (register, _, actual) = m.singleton_binding(handle)?;
    if actual != class
        || m.int_k(*op) != Some((32, 216))
        || m.int_k(*create) != Some((32, 217))
        || m.int_k(*index) != Some((32, register))
    {
        return None;
    }
    let Const::Aggregate(fields) = &m.consts[*properties as usize].1 else {
        return None;
    };
    let &[a, b] = fields.as_slice() else {
        return None;
    };
    let (32, kind) = m.int_k(V::Const(a))? else {
        return None;
    };
    let (32, properties) = m.int_k(V::Const(b))? else {
        return None;
    };
    Some((kind, properties))
}

fn kind(m: &Module, effects: &[Effect], id: u32) -> Kind {
    let op = &m.insts[id as usize].op;
    let Op::Call(f, args) = op else {
        return match op {
            Op::Bin(Bin::Add | Bin::Sub | Bin::Mul | Bin::ExactAdd | Bin::ExactMul, ..)
            | Op::Cmp(..) => Kind::Math,
            Op::Bin(Bin::Shl | Bin::LShr | Bin::AShr | Bin::And | Bin::Or | Bin::Xor, ..)
            | Op::Select(..)
            | Op::Extract(..)
            | Op::Cast(Cast::Bitcast, _) => Kind::Channel,
            Op::Cast(..) => Kind::Math,
            _ => Kind::Fence,
        };
    };
    let name = m.funcs[*f as usize].name.as_str();
    let Some((32, opcode)) = args.first().and_then(|&v| m.int_k(v)) else {
        return Kind::Fence;
    };
    let shape = (name, opcode, args.len());
    if effects[*f as usize] == Effect::Pure {
        return match shape {
            ("dx.op.unary.f32", 6 | 7 | 12..=29, 2)
            | ("dx.op.unaryBits.i32", 30..=33, 2)
            | ("dx.op.binary.f32", 35 | 36, 3)
            | ("dx.op.binary.i32", 37..=40, 3)
            | ("dx.op.tertiary.f32", 46 | 47, 4)
            | ("dx.op.tertiary.i32", 48..=52, 4)
            | ("dx.op.isSpecialFloat.f32", 8..=11, 2)
            | ("dx.op.legacyF16ToF32", 131, 2)
            | ("dx.op.legacyF32ToF16", 130, 2)
            | ("dx.op.dot2.f32", 54, 5)
            | ("dx.op.dot3.f32", 55, 7)
            | ("dx.op.dot4.f32", 56, 9) => Kind::Math,
            ("dx.op.cbufferLoadLegacy.i32" | "dx.op.cbufferLoadLegacy.f32", 59, 3)
                if matches!(fixed(m, args[1], 2), Some((13, 1..=65536))) =>
            {
                Kind::Read
            }
            _ => Kind::Fence,
        };
    }
    if effects[*f as usize] != Effect::Reads {
        return Kind::Fence;
    }
    let allowed = match shape {
        ("dx.op.rawBufferLoad.i32" | "dx.op.rawBufferLoad.f32", 139, 6) => {
            fixed(m, args[1], 0) == Some((11, 0))
        }
        ("dx.op.bufferLoad.i32" | "dx.op.bufferLoad.f32", 68, 4) => {
            matches!(fixed(m, args[1], 0), Some((10, _)))
        }
        ("dx.op.textureLoad.i32" | "dx.op.textureLoad.f32", 66, 9) => {
            matches!(fixed(m, args[1], 0), Some((1..=7 | 9, _)))
        }
        ("dx.op.sampleLevel.f32", 62, 11) => {
            matches!(fixed(m, args[1], 0), Some((1..=7 | 9, _)))
                && fixed(m, args[2], 3) == Some((14, 0))
        }
        ("dx.op.sampleCmpLevelZero.f32", 65, 11) => {
            matches!(fixed(m, args[1], 0), Some((1..=7 | 9, _)))
                && fixed(m, args[2], 3) == Some((32782, 0))
        }
        _ => false,
    };
    if allowed { Kind::Read } else { Kind::Fence }
}

#[derive(Debug)]
struct Plan {
    block: usize,
    end: usize,
    mask: V,
    take_true: bool,
    results: Vec<u32>,
    moved: Vec<u32>,
    score: usize,
}

fn mask_ok(m: &Module, mask: V) -> bool {
    let V::Inst(i) = mask else { return false };
    let inst = &m.insts[i as usize];
    if m.int_bits(inst.ty) != Some(1)
        || !matches!(
            inst.op,
            Op::Cmp(..) | Op::Bin(Bin::And | Bin::Or | Bin::Xor, ..) | Op::Select(..) | Op::Phi(..)
        )
    {
        return false;
    }
    // A lane-local select can be discarded by its consumer. A wave vote
    // instead makes this value control a branch for every participating lane.
    // Trace the whole scalar dependency graph, including *both* select arms
    // and every incoming PHI. Visiting a node still on the stack is a cycle.
    let mut work = vec![(mask, false)];
    let mut done: FxHashMap<u32, bool> = FxHashMap::default();
    while let Some((v, leaving)) = work.pop() {
        let V::Inst(i) = v else {
            if !matches!(v, V::Const(c) if matches!(m.consts[c as usize].1, Const::Int(_) | Const::Float(_)))
            {
                return false;
            }
            continue;
        };
        if leaving {
            done.insert(i, true);
            continue;
        }
        if let Some(&complete) = done.get(&i) {
            if !complete {
                return false;
            }
            continue;
        }
        if done.len() >= 256 {
            return false;
        }
        done.insert(i, false);
        let inst = &m.insts[i as usize];
        let bits = m.int_bits(inst.ty);
        if bits.is_none() && !matches!(m.types[inst.ty.0 as usize], TypeDef::Float) {
            return false;
        }
        let safe = match &inst.op {
            Op::Bin(Bin::Add | Bin::Sub | Bin::Mul | Bin::And | Bin::Or | Bin::Xor, ..) => {
                bits.is_some()
            }
            Op::Bin(Bin::Shl | Bin::LShr | Bin::AShr, _, shift) => {
                let small = |x| {
                    m.int_k(x)
                        .is_some_and(|(w, n)| Some(w) == bits && n < u64::from(w))
                };
                small(*shift)
                    || matches!(m.op_of(*shift), Some(Op::Bin(Bin::And, a, b)) if small(*a) || small(*b))
            }
            Op::Cast(Cast::Bitcast | Cast::Trunc | Cast::ZExt | Cast::SExt, _) => true,
            Op::Cmp(1..=14 | 32..=41, ..) | Op::Select(..) => true,
            Op::Phi(arms) => !arms.is_empty() && arms.len() <= 64,
            Op::Call(f, args) if bits == Some(32) => {
                let f = &m.funcs[*f as usize];
                !f.body
                    && match (f.name.as_str(), args.as_slice()) {
                        ("dx.op.waveGetLaneIndex", [op]) => {
                            f.attr == Some(Attr::ReadOnly) && m.int_k(*op) == Some((32, 111))
                        }
                        ("dx.op.flattenedThreadIdInGroup.i32", [op]) => {
                            f.attr == Some(Attr::ReadNone) && m.int_k(*op) == Some((32, 96))
                        }
                        (name, [op, axis]) => {
                            f.attr == Some(Attr::ReadNone)
                                && matches!(m.int_k(*axis), Some((32, 0..=2)))
                                && matches!(
                                    (name, m.int_k(*op)),
                                    ("dx.op.threadId.i32", Some((32, 93)))
                                        | ("dx.op.groupId.i32", Some((32, 94)))
                                        | ("dx.op.threadIdInGroup.i32", Some((32, 95)))
                                )
                        }
                        _ => false,
                    }
            }
            // No read/extract, float arithmetic, FP-to-int, division, or
            // lane exchange is evidence of a defined vote in this trial.
            _ => false,
        };
        if !safe {
            return false;
        }
        work.push((v, true));
        for_each_operand(&inst.op, |input| work.push((input, false)));
    }
    true
}

struct Search<'a> {
    m: &'a Module,
    kinds: Vec<Kind>,
    uses: Vec<u32>,
}

impl<'a> Search<'a> {
    fn new(m: &'a Module) -> Self {
        let effects = m.effects();
        let mut kinds = vec![Kind::Fence; m.inst_count()];
        for block in &m.blocks {
            for &id in &block.body {
                kinds[id as usize] = kind(m, &effects, id);
            }
        }
        Self {
            m,
            kinds,
            uses: m.instruction_uses(),
        }
    }

    // A segment contains no write, LDS, handle creation, unknown call,
    // derivative, wave operation, barrier or implicit sampling. Even an
    // unrelated occurrence of one of those ends the search.
    fn group(
        &self,
        block: usize,
        start: usize,
        positions: &[usize],
        mask: V,
        take_true: bool,
    ) -> Option<Plan> {
        let m = self.m;
        let body = &m.blocks[block].body;
        let end = positions.last()? + 1;
        if positions.len() > MAX_RESULTS || !mask_ok(m, mask) {
            return None;
        }
        let results: Vec<_> = positions.iter().map(|&i| body[i]).collect();
        // Delaying the selected results to the common join is legal only
        // if no earlier result feeds a later operation in this span.
        for &id in &body[positions[0]..end] {
            let mut dependent = false;
            for_each_operand(&m.insts[id as usize].op, |v| {
                dependent |= matches!(v, V::Inst(i) if results.contains(&i));
            });
            if dependent {
                return None;
            }
        }
        let mut needed: FxHashMap<u32, u32> = FxHashMap::default();
        let mut inputs = Vec::new();
        for &id in &results {
            let inst = &m.insts[id as usize];
            let Op::Select(c, t, f) = inst.op else {
                return None;
            };
            if c != mask
                || t == f
                || m.type_of(t) != inst.ty
                || m.type_of(f) != inst.ty
                || !matches!(
                    m.types[inst.ty.0 as usize],
                    TypeDef::Int(1 | 32) | TypeDef::Float
                )
            {
                return None;
            }
            let (chosen, prior) = if take_true { (t, f) } else { (f, t) };
            let V::Inst(src) = chosen else { return None };
            if matches!(prior, V::Const(c) if matches!(m.consts[c as usize].1, Const::Undef)) {
                return None;
            }
            inputs.push((src, prior));
            *needed.entry(src).or_default() += 1;
        }

        // A definition joins the arm only if all uses, including repeated
        // operands, branch tests and PHI edges, already belong to it.
        let mut moved = Vec::new();
        let (mut math, mut reads) = (0, 0);
        for &id in body[start..end].iter().rev() {
            if needed.get(&id) != Some(&self.uses[id as usize]) {
                continue;
            }
            if results.contains(&id) || V::Inst(id) == mask {
                return None;
            }
            match self.kinds[id as usize] {
                Kind::Fence => return None,
                Kind::Math => math += 1,
                Kind::Read => reads += 1,
                Kind::Channel => {}
            }
            moved.push(id);
            for_each_operand(&m.insts[id as usize].op, |v| {
                if let V::Inst(i) = v {
                    *needed.entry(i).or_default() += 1;
                }
            });
        }
        let score = moved.len() + 9 * reads;
        // Leave the V19 channel-only experiment and cheap masks alone.
        if math == 0
            || score < MIN_SCORE
            || inputs.iter().any(|&(chosen, prior)| {
                !moved.contains(&chosen) || matches!(prior, V::Inst(i) if moved.contains(&i))
            })
        {
            return None;
        }
        moved.reverse();
        Some(Plan {
            block,
            end,
            mask,
            take_true,
            results,
            moved,
            score,
        })
    }

    fn best(&self, block: usize) -> Option<Plan> {
        let m = self.m;
        let term = m.term(block)?;
        if matches!(term, Term::CondBr(_, t, f) if t == f) {
            return None;
        }
        for &succ in successors(Some(term)).iter() {
            for &p in &m.blocks[succ].phis {
                let Op::Phi(arms) = &m.insts[p as usize].op else {
                    return None;
                };
                if arms.iter().filter(|&&(_, from)| from == block).count() != 1 {
                    return None;
                }
            }
        }
        let body = &m.blocks[block].body;
        let mut best: Option<Plan> = None;
        let mut start = 0;
        while start < body.len() {
            if self.kinds[body[start] as usize] == Kind::Fence {
                start += 1;
                continue;
            }
            let mut order = Vec::new();
            let mut groups: FxHashMap<V, Vec<usize>> = FxHashMap::default();
            let mut end = start;
            while end < body.len() && end - start < SPAN {
                let id = body[end];
                if self.kinds[id as usize] == Kind::Fence {
                    break;
                }
                if let Op::Select(mask @ V::Inst(_), ..) = m.insts[id as usize].op {
                    let group = groups.entry(mask).or_insert_with(|| {
                        order.push(mask);
                        Vec::new()
                    });
                    group.push(end);
                }
                end += 1;
            }
            for mask in order {
                for take_true in [true, false] {
                    if let Some(plan) = self.group(block, start, &groups[&mask], mask, take_true)
                        && best.as_ref().is_none_or(|prior| plan.score > prior.score)
                    {
                        best = Some(plan);
                    }
                }
            }
            start = end;
        }
        best
    }
}

fn vote_decl_ok(m: &Module) -> bool {
    m.funcs
        .iter()
        .filter(|f| f.name == "dx.op.waveAnyTrue")
        .all(|f| {
            let TypeDef::Func(ret, params) = &m.types[f.ty.0 as usize] else {
                return false;
            };
            !f.body
                && f.attr == Some(Attr::NoUnwind)
                && m.int_bits(*ret) == Some(1)
                && params.len() == 2
                && m.int_bits(params[0]) == Some(32)
                && m.int_bits(params[1]) == Some(1)
        })
}

fn plans(m: &Module) -> Vec<Plan> {
    if m.blocks.is_empty()
        || m.blocks.len() > 4096
        || !m.usage().wave_ops
        || m.pixel_stage
        || m.idle_mesh_program != 0
        || !vote_decl_ok(m)
    {
        return Vec::new();
    }
    let search = Search::new(m);
    let (order, preds) = m.reachable_graph();
    let mut plans = Vec::new();
    for b in order {
        // Do not re-gate the taken arm of an existing dynamic skip.
        if let &[from] = preds[b].as_slice()
            && let Some(Term::CondBr(c, t, _)) = m.term(from)
            && t == b
            && m.call_args(c, "dx.op.waveAnyTrue").is_some()
        {
            continue;
        }
        if let Some(plan) = search.best(b) {
            plans.push(plan);
        }
    }
    plans.sort_by_key(|p| std::cmp::Reverse(p.score));
    plans.truncate(LIMIT);
    plans
}

fn split(m: &mut Module, vote: V, p: Plan) {
    let b = p.block;
    let arm = m.new_block();
    let join = m.new_block();
    let mut pre = std::mem::take(&mut m.blocks[b].body);
    m.blocks[join].body = pre.split_off(p.end);
    pre.retain(|id| !p.results.contains(id) && !p.moved.contains(id));
    m.blocks[b].body = pre;
    m.blocks[arm].body = p.moved;

    let old = m.blocks[b].term.take();
    for &succ in successors(old).iter() {
        for &id in &m.blocks[succ].phis {
            let Op::Phi(arms) = &mut m.insts[id as usize].op else {
                unreachable!()
            };
            for (_, from) in arms {
                if *from == b {
                    *from = join;
                }
            }
        }
    }
    m.blocks[join].term = old;
    m.terminate(arm, Term::Br(join));

    let predicate = if p.take_true {
        p.mask
    } else {
        let one = m.bool(true);
        m.bin(b, Bin::Xor, p.mask, one)
    };
    let opcode = m.i32(113);
    let any = m.call(b, vote, vec![opcode, predicate]);
    m.terminate(b, Term::CondBr(any, arm, join));

    for id in p.results {
        let Op::Select(mask, t, f) = m.insts[id as usize].op else {
            unreachable!()
        };
        let prior = if p.take_true { f } else { t };
        let selected = m.select(arm, mask, t, f);
        m.insts[id as usize].op = Op::Phi(vec![(selected, arm), (prior, b)]);
        m.blocks[join].phis.push(id);
    }
}

pub(super) fn rewrite(m: &mut Module, program: u64) -> Option<u32> {
    PROGRAMS.binary_search(&program).ok()?;
    let sites = plans(m);
    if sites.is_empty() {
        return None;
    }
    let count = sites.len() as u32;
    let before = m.usage();
    let strict = m.fast_fp.then(|| m.strict_fp_insts());
    let (i1, i32t) = (m.int(1), m.int(32));
    let sig = m.func_ty(i1, vec![i32t, i1]);
    m.ptr(sig);
    let vote = m.function("dx.op.waveAnyTrue", sig, Some(Attr::NoUnwind), false);
    for site in sites {
        split(m, vote, site);
    }
    // This is the private second translation only. A changed feature or
    // strictness bit invalidates this whole candidate before its digest can
    // be certified. The caller still holds the independent ordinary host.
    if before != m.usage() {
        return None;
    }
    if let Some(prior) = strict {
        let after = m.strict_fp_insts();
        if prior.iter().enumerate().any(|(i, &old)| {
            let inst = &m.insts[i];
            old != after[i]
                && matches!(m.types[inst.ty.0 as usize], TypeDef::Float)
                && matches!(
                    inst.op,
                    Op::Bin(Bin::Add | Bin::Sub | Bin::Mul | Bin::SDiv, ..)
                )
        }) {
            return None;
        }
    }
    Some(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::{bitcode::pred, shader::Shader};

    fn id(v: V) -> usize {
        let V::Inst(i) = v else {
            panic!("expected an instruction")
        };
        i as usize
    }

    struct Fixture {
        m: Module,
        b: usize,
        lane: V,
        mask: V,
        roots: [V; 2],
        unrelated: V,
        back: Option<(V, V, usize)>,
    }

    fn block(side: bool, looped: bool, defect: &str) -> Fixture {
        let mut s = Shader::new(false);
        let e = s.entry;
        let b = if looped { s.m.new_block() } else { e };
        let lane = if defect == "no wave" {
            s.op(
                b,
                "flattenedThreadIdInGroup.i32",
                Attr::ReadNone,
                s.t.i32,
                96,
                &[],
            )
        } else {
            s.op(b, "waveGetLaneIndex", Attr::ReadOnly, s.t.i32, 111, &[])
        };
        let m = &mut s.m;
        let (zero, one) = (m.i32(0), m.i32(1));
        let mask = m.cmp(b, pred::NE, lane, zero);
        let old_x = m.i32(0x8000_0000);
        let old_y = m.i32(0x7fc1_2345);
        let select = |m: &mut Module, chosen, keep| {
            if side {
                m.select(b, mask, chosen, keep)
            } else {
                m.select(b, mask, keep, chosen)
            }
        };
        let mut src = lane;
        for j in 0..9 {
            let n = m.i32(0xf000_0101 + j);
            src = m.bin(b, Bin::Add, src, n);
        }
        let x = select(m, src, old_x);
        // The pre-existing baseline groups adjacent selects only. Interleave
        // another result whose unrelated predicate and uses must stay put.
        let other = m.cmp(b, pred::EQ, lane, one);
        let unrelated = m.select(b, other, old_y, zero);
        match defect {
            "early use" => {
                m.bin(b, Bin::Add, x, lane);
            }
            "external use" => {
                m.bin(b, Bin::Add, src, lane);
            }
            "store" => {
                let g = m.global("lds", s.t.i32, 3);
                m.store(b, g, lane);
            }
            "barrier" => {
                let ty = m.func_ty(s.t.void, vec![s.t.i32, s.t.i32]);
                let f = m.function("dx.op.barrier", ty, Some(Attr::NoDuplicate), false);
                let (op, mode) = (m.i32(80), m.i32(9));
                m.call(b, f, vec![op, mode]);
            }
            "wave" | "derivative" => {
                let (name, op, ty, payload, attr) = if defect == "wave" {
                    (
                        "dx.op.waveReadLaneFirst.i32",
                        118,
                        s.t.i32,
                        lane,
                        Attr::NoUnwind,
                    )
                } else {
                    ("dx.op.unary.f32", 83, s.t.f32, m.f32(0), Attr::ReadNone)
                };
                let sig = m.func_ty(ty, vec![s.t.i32, ty]);
                let f = m.function(name, sig, Some(attr), false);
                let op = m.i32(op);
                m.call(b, f, vec![op, payload]);
            }
            _ => {}
        }
        let mut right = lane;
        for j in 0..10 {
            let n = m.i32(3 + 2 * j);
            right = m.bin(b, Bin::Mul, right, n);
        }
        let y = select(m, right, old_y);
        let result = m.bin(b, Bin::Add, x, y);
        let back = if looped {
            let exit = m.new_block();
            let p = m.phi(b, s.t.i32);
            m.set_phi(p, vec![(zero, e), (x, b)]);
            m.terminate(e, Term::Br(b));
            // A loop exit through each successor must be repaired.
            let again = m.cmp(b, pred::NE, result, p);
            m.terminate(b, Term::CondBr(again, b, exit));
            let q = m.phi(exit, s.t.i32);
            m.set_phi(q, vec![(result, b)]);
            m.terminate(exit, Term::Ret);
            Some((p, q, exit))
        } else {
            m.terminate(b, Term::Ret);
            None
        };
        Fixture {
            m: s.m,
            b,
            lane,
            mask,
            roots: [x, y],
            unrelated,
            back,
        }
    }

    // CPU interpretation of the original and actual rewritten graph. The
    // mask is supplied per lane, independently of active-lane membership.
    fn value(x: &Fixture, v: V, lane: u32, mask: u32, active: u32, from: usize) -> u32 {
        if v == x.lane {
            return lane;
        }
        if v == x.mask {
            return (mask >> lane) & 1;
        }
        if let Some((_, k)) = x.m.int_k(v) {
            return k as u32;
        }
        let get = |v| value(x, v, lane, mask, active, from);
        match &x.m.insts[id(v)].op {
            Op::Bin(Bin::Add, a, b) => get(*a).wrapping_add(get(*b)),
            Op::Bin(Bin::Mul, a, b) => get(*a).wrapping_mul(get(*b)),
            Op::Bin(Bin::Xor, a, b) => get(*a) ^ get(*b),
            Op::Select(c, a, b) => get(if get(*c) != 0 { *a } else { *b }),
            Op::Phi(arms) => get(arms.iter().find(|&&(_, edge)| edge == from).unwrap().0),
            Op::Call(f, args) => {
                assert_eq!(x.m.funcs[*f as usize].name, "dx.op.waveAnyTrue");
                assert_eq!(x.m.int_k(args[0]), Some((32, 113)));
                u32::from((0..32u32).any(|i| {
                    active & (1 << i) != 0 && value(x, args[1], i, mask, active, from) != 0
                }))
            }
            op => panic!("unexpected {op:?}"),
        }
    }

    #[test]
    fn wave_pred_rejects_unsafe_vote_inputs_before_moving_any_work() {
        for case in [
            "undef",
            "shift",
            "risky mask",
            "shifted undef",
            "fp-to-int",
            "read",
            "div",
            "wrong lane",
        ] {
            let mut x = block(true, false, "");
            let (m, b, lane) = (&mut x.m, x.b, x.lane);
            let pos = m.blocks[b]
                .body
                .iter()
                .position(|&i| i as usize == id(x.mask))
                .unwrap();
            let suffix = m.blocks[b].body.split_off(pos);
            let (ty, z, one) = (m.type_of(lane), m.i32(0), m.i32(1));
            let hidden = match case {
                "undef" => {
                    let u = m.undef(ty);
                    let pick = m.cmp(b, pred::EQ, lane, one);
                    m.select(b, pick, lane, u)
                }
                "shift" => {
                    let amount = m.i32(32);
                    m.bin(b, Bin::LShr, lane, amount)
                }
                "risky mask" | "shifted undef" => {
                    let (input, n) = if case == "risky mask" {
                        (lane, m.i32(63))
                    } else {
                        (m.undef(ty), m.i32(31))
                    };
                    let amount = m.bin(b, Bin::And, input, n);
                    m.bin(b, Bin::Shl, one, amount)
                }
                "fp-to-int" => {
                    let nan = m.f32(0x7fc0_0001);
                    m.cast(b, Cast::FpToUi, nan, ty)
                }
                "read" => {
                    let ptr = m.global("unsafe_vote", ty, 3);
                    m.load(b, ptr)
                }
                "div" => m.bin(b, Bin::UDiv, lane, z),
                "wrong lane" => {
                    let Op::Call(_, args) = &mut m.insts[id(lane)].op else {
                        panic!()
                    };
                    args[0] = one;
                    lane
                }
                _ => unreachable!(),
            };
            let input = m.bin(b, Bin::Xor, hidden, one);
            m.insts[id(x.mask)].op = Op::Cmp(pred::NE, input, z);
            m.blocks[b].body.extend(suffix);
            assert!(!mask_ok(m, x.mask), "{case}");
            let before = (m.inst_count(), m.reachable_graph());
            assert_eq!(rewrite(m, PROGRAMS[0]), None, "{case}");
            assert_eq!(before, (m.inst_count(), m.reachable_graph()));
        }
    }

    #[test]
    fn wave_pred_checks_every_phi_path_and_bounded_shared_shift() {
        for case in ["constant", "undef", "cycle"] {
            let mut x = block(false, true, "");
            let (p, _, _) = x.back.unwrap();
            let m = &mut x.m;
            let z = m.i32(0);
            let ty = m.type_of(p);
            let other = match case {
                "constant" => m.i32(1),
                "undef" => m.undef(ty),
                "cycle" => p,
                _ => unreachable!(),
            };
            m.set_phi(p, vec![(z, 0), (other, x.b)]);
            m.insts[id(x.mask)].op = Op::Cmp(pred::NE, p, z);
            assert_eq!(mask_ok(m, x.mask), case == "constant", "{case}");
            assert_eq!(
                rewrite(m, PROGRAMS[0]),
                (case == "constant").then_some(1),
                "{case}"
            );
        }
        let mut x = block(true, false, "");
        let (m, b, lane) = (&mut x.m, x.b, x.lane);
        let pos = m.blocks[b]
            .body
            .iter()
            .position(|&i| i as usize == id(x.mask))
            .unwrap();
        let suffix = m.blocks[b].body.split_off(pos);
        let (bits, z, n) = (m.i32(31), m.i32(0), m.i32(17));
        let ix = m.bin(b, Bin::Add, lane, n);
        let amount = m.bin(b, Bin::And, ix, bits);
        let valid = m.bin(b, Bin::AShr, ix, amount);
        m.insts[id(x.mask)].op = Op::Cmp(pred::NE, valid, z);
        m.blocks[b].body.extend(suffix);
        assert!(mask_ok(m, x.mask));
        assert_eq!(rewrite(m, PROGRAMS[0]), Some(1));
    }

    #[test]
    fn wave_pred_all_inactive_mixed_and_partial_waves_match_both_polarities() {
        for side in [false, true] {
            let old = block(side, false, "");
            let mut new = block(side, false, "");
            let before = new.m.usage();
            assert!(before.wave_ops);
            assert_eq!(rewrite(&mut new.m, PROGRAMS[0]), Some(1));
            assert_eq!(before, new.m.usage());
            let Term::CondBr(vote, arm, join) = new.m.term(new.b).unwrap() else {
                panic!()
            };
            assert_eq!(new.m.term(arm), Some(Term::Br(join)));
            assert_eq!(new.m.term(join), Some(Term::Ret));
            assert_eq!(new.m.blocks[join].phis.len(), 2);
            assert!(
                new.m.blocks[new.b]
                    .body
                    .contains(&(id(new.unrelated) as u32))
            );
            for active in [1u32, 1 << 31, 0x5555_aaaa, 0x8000_0003, u32::MAX] {
                for mask in [0u32, 1, 1 << 31, 0xdead_beef, 0xaaaa_5555, u32::MAX] {
                    let chosen = value(&new, vote, 0, mask, active, new.b) != 0;
                    assert_eq!(chosen, active & (if side { mask } else { !mask }) != 0);
                    let from = if chosen { arm } else { new.b };
                    for lane in 0..32 {
                        if active & (1 << lane) == 0 {
                            continue;
                        }
                        for (x, y) in old.roots.into_iter().zip(new.roots) {
                            assert_eq!(
                                value(&old, x, lane, mask, active, old.b),
                                value(&new, y, lane, mask, active, from)
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn wave_pred_retargets_loop_latch_and_exit_without_touching_other_edges() {
        let mut x = block(true, true, "");
        let (p, q, exit) = x.back.unwrap();
        assert_eq!(rewrite(&mut x.m, PROGRAMS[0]), Some(1));
        let Term::CondBr(_, arm, join) = x.m.term(x.b).unwrap() else {
            panic!()
        };
        assert!(matches!(x.m.term(join), Some(Term::CondBr(_, b, e)) if b == x.b && e == exit));
        assert_eq!(x.m.term(arm), Some(Term::Br(join)));
        for v in [p, q] {
            let Op::Phi(arms) = &x.m.insts[id(v)].op else {
                panic!()
            };
            assert!(arms.iter().all(|&(_, from)| from != x.b));
            assert_eq!(arms.iter().filter(|&&(_, from)| from == join).count(), 1);
        }
        let (_, preds) = x.m.reachable_graph();
        assert_eq!(preds[exit], vec![join]);
        assert!(preds[x.b].contains(&0));
        assert!(preds[x.b].contains(&join));
    }

    #[test]
    fn wave_pred_keeps_shared_values_and_hard_fences() {
        for defect in [
            "no wave",
            "early use",
            "external use",
            "store",
            "barrier",
            "wave",
            "derivative",
        ] {
            let mut x = block(true, false, defect);
            let before = (x.m.inst_count(), x.m.reachable_graph());
            assert_eq!(rewrite(&mut x.m, PROGRAMS[0]), None, "{defect}");
            assert_eq!(before, (x.m.inst_count(), x.m.reachable_graph()));
        }
        let mut x = block(true, false, "");
        assert_eq!(rewrite(&mut x.m, 0), None);
        x.m.pixel_stage = true;
        assert_eq!(rewrite(&mut x.m, PROGRAMS[0]), None);
    }

    fn read_chain(mode: &str) -> (Module, usize, V, V) {
        let mut s = Shader::new(false);
        let b = s.entry;
        let lane = s.op(b, "waveGetLaneIndex", Attr::ReadOnly, s.t.i32, 111, &[]);
        let (zero, ui) = (s.m.i32(0), s.m.undef(s.t.i32));
        let mask = s.m.cmp(b, pred::NE, lane, zero);
        let image = match mode {
            "uav" => s.table_uav_handle(0, (2, 0x409)),
            "heap" => s.heap_handle(b, lane, false, true, (2, 0x409)),
            "coherent" => s.table_srv_handle(0, (0x4002, 0x409)),
            _ => s.table_srv_handle(0, (2, 0x409)),
        };
        if matches!(mode, "dynamic" | "nonuniform" | "opcode") {
            let binding = s.m.call_args(image, "dx.op.annotateHandle").unwrap()[1];
            let one = s.m.bool(true);
            let Op::Call(_, args) = &mut s.m.insts[id(binding)].op else {
                panic!()
            };
            match mode {
                "dynamic" => args[2] = lane,
                "nonuniform" => args[3] = one,
                _ => args[0] = zero,
            }
        }
        let half = s.m.f32(0x3f00_0000);
        let loaded = if matches!(mode, "implicit" | "level") {
            let sampler = s.table_sampler_handle(0, false);
            let uf = s.m.undef(s.t.f32);
            let (name, code) = if mode == "level" {
                ("sampleLevel.f32", 62)
            } else {
                ("sample.f32", 60)
            };
            s.op(
                b,
                name,
                Attr::ReadOnly,
                s.t.res_ret,
                code,
                &[image, sampler, half, half, uf, uf, zero, zero, ui, half],
            )
        } else {
            s.op(
                b,
                "textureLoad.f32",
                Attr::ReadOnly,
                s.t.res_ret,
                66,
                &[image, zero, lane, zero, ui, ui, ui, ui],
            )
        };
        let mut channel = s.m.extract(b, loaded, 0);
        if mode == "channel only" {
            for _ in 0..4 {
                let i = s.m.cast(b, Cast::Bitcast, channel, s.t.i32);
                channel = s.m.cast(b, Cast::Bitcast, i, s.t.f32);
            }
        } else {
            for _ in 0..6 {
                channel = s.m.bin(b, Bin::Add, channel, half);
            }
        }
        let prior = s.m.f32(0x8000_0000);
        let keep = s.m.select(b, mask, channel, prior);
        if mode == "shared" {
            s.m.extract(b, loaded, 1);
        }
        s.m.bin(b, Bin::Add, keep, half);
        s.m.terminate(b, Term::Ret);
        (s.m, b, loaded, image)
    }

    #[test]
    fn wave_pred_moves_only_literal_readonly_explicit_reads_with_private_arithmetic() {
        for mode in [
            "load",
            "level",
            "uav",
            "heap",
            "coherent",
            "nonuniform",
            "opcode",
            "dynamic",
            "implicit",
            "channel only",
            "shared",
        ] {
            let (mut m, b, loaded, image) = read_chain(mode);
            let original = m.insts[id(loaded)].op.clone();
            let before = m.usage();
            let sites = rewrite(&mut m, PROGRAMS[0]);
            if matches!(mode, "load" | "level") {
                assert_eq!(sites, Some(1), "{mode}");
                let Term::CondBr(_, arm, _) = m.term(b).unwrap() else {
                    panic!()
                };
                assert!(m.blocks[arm].body.contains(&(id(loaded) as u32)));
                assert!(m.blocks[b].body.contains(&(id(image) as u32)));
            } else {
                assert_eq!(sites, None, "{mode}");
                assert!(m.blocks[b].body.contains(&(id(loaded) as u32)));
            }
            assert_eq!(m.insts[id(loaded)].op, original);
            assert_eq!(m.usage(), before);
        }
    }

    #[test]
    fn wave_pred_scopes_restore_and_only_the_final_form_is_certified() {
        assert!(PROGRAMS.windows(2).all(|w| w[0] < w[1]));
        let req = Request {
            program: PROGRAMS[0],
            policy: OptProfile::Auto,
        };
        assert_eq!(PHASE.get(), Phase::Idle);
        let caught = std::panic::catch_unwind(|| {
            scoped(req, || {
                for (hash, stage) in [(0, HwStage::Cs), (req.program, HwStage::Ms)] {
                    let _wrong = enter(hash, stage);
                    assert_eq!(PHASE.get(), Phase::Nested);
                }
                let _own = enter(req.program, HwStage::Cs);
                assert_eq!(PHASE.get(), Phase::Emitting);
                {
                    let _nested = enter(req.program, HwStage::Cs);
                    assert_eq!(PHASE.get(), Phase::Nested);
                    assert!(scoped(req, || ()).is_none());
                }
                finish_form(|| {
                    SITES.set(Some(2));
                    vec![2, 4]
                });
                assert_eq!(verified(&[2, 4]), Some(2));
                assert_eq!(verified(&[2, 5]), None);
                finish_form(|| vec![2, 4]);
                assert_eq!(verified(&[2, 4]), None);
                std::panic::panic_any(7u32);
            })
        });
        assert!(caught.is_err());
        assert_eq!(PHASE.get(), Phase::Idle);
        assert!(REQUEST.get().is_none());
        assert!(RESULT.get().is_none());
        assert!(SITES.get().is_none());
    }
}
