//! Recover structured fast-skip branches around expensive private lighting,
//! shadow, and material dependency cones feeding one or more `Select` ops.
//!
//! Adapted from @frizzynero (nerofrizzy/Whiskey v0.1.1).
//!
//! Supports:
//! - Statically wave-uniform predicates (`CondBr(cond, ...)`), merging via
//!   direct `Phi([(taken, arm), (bypass, pre)])`.
//! - Spatially coherent per-lane predicates (`LARP_WAVE_FAST_SKIP`, default on
//!   for compute; `LARP_PIXEL_WAVE_SKIP=1` opt-in for derivative-free pixel
//!   regions): emits `dx.op.waveAnyTrue(113, pred)` so an entire Wave32 skips
//!   heavy texture/buffer/ALU evaluation when no active lane needs it, while
//!   preserving exact per-lane `Select(cond, t, f)` inside `arm` when mixed
//!   lanes are active.
//! - Natural-loop interior blocks (`LARP_LOOP_LIGHTING_GATES`, default on),
//!   preserving loop headers, backedges, and self-loop PHIs cleanly.
//!
//! Safety invariants:
//! - Only pure ALU/math intrinsics and explicit-LOD read-only resource loads
//!   move into the gated arm.
//! - Implicit-LOD `Sample`/`SampleBias`/`SampleCmp`, derivatives, quad ops,
//!   wave ops, UAV/memory stores, atomics, barriers, and `discard` are never
//!   moved and act as hard collection fences.

use super::{
    Attr, Bin, Effect, FxHashMap, Inst, Module, Op, Term, TypeDef, V, for_each_operand, successors,
};

/// Weighted cost thresholds for hoisting a private dependency cone into a branch.
const UNIFORM_MIN_COST: u32 = 16;
const UNIFORM_MIN_PURE_INSTS: usize = 10;
const WAVE_SKIP_MIN_COST: u32 = 24;
const WAVE_SKIP_MIN_PURE_INSTS: usize = 18;
const MAX_GROUP_SELECTS: usize = 16;
const MAX_SCAN_BACK: usize = 192;
const MAX_GATES_PER_SHADER: usize = 16;
const MAX_BLOCKS_FOR_GATING: usize = 2048;

struct Gate {
    condition: V,
    take_true: bool,
    /// True when `condition` is per-lane and requires `dx.op.waveAnyTrue` + in-arm `Select`.
    dynamic_uniform: bool,
    start: usize,
    end: usize,
    moved: Vec<u32>,
}

#[derive(Clone, Copy)]
struct ConeStats {
    cost: u32,
    tex_ops: u32,
    mem_ops: u32,
    insts: usize,
}

pub(crate) fn lighting_gates_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        // Explicit `LARP_LIGHTING_GATES=0`/`off`/`false` disables all gating.
        // Default on when `LARP_LIGHTING_GATES` is unset or `1`/`on`, or when
        // `LARP_WAVE_FAST_SKIP` is enabled.
        match std::env::var("LARP_LIGHTING_GATES").ok().as_deref().map(str::trim) {
            Some(v) if v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false") => {
                false
            }
            Some(_) => true,
            None => wave_fast_skip_enabled(),
        }
    })
}

pub(crate) fn wave_fast_skip_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::emit::lower::env_switch_on("LARP_WAVE_FAST_SKIP"))
}

pub(crate) fn loop_lighting_gates_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::emit::lower::env_switch_on("LARP_LOOP_LIGHTING_GATES"))
}

pub(crate) fn pixel_wave_skip_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_PIXEL_WAVE_SKIP")
            .ok()
            .as_deref()
            .map(str::trim)
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true"))
    })
}

impl Module {
    pub(crate) fn guard_material_work(&mut self) {
        if !lighting_gates_enabled()
            || self.blocks.is_empty()
            || self.blocks.len() > MAX_BLOCKS_FOR_GATING
        {
            return;
        }
        if self.pixel_stage && !pixel_wave_skip_enabled() {
            return;
        }
        // `dx.op.waveAnyTrue` excludes pixel helper lanes, which can corrupt
        // downstream screen-space derivatives or quad ops; disallow dynamic
        // wave skipping in pixel stages until helper-independent demand is proven.
        let allow_wave_skip = wave_fast_skip_enabled() && !self.pixel_stage;
        let allow_loops = loop_lighting_gates_enabled();
        let uniform_strict = self.wave_uniform_mode() == (true, true);
        if !uniform_strict && !allow_wave_skip {
            return;
        }
        self.guard_material_work_with(uniform_strict, allow_wave_skip, allow_loops);
    }

    pub(crate) fn guard_material_work_with(
        &mut self,
        allow_uniform: bool,
        allow_wave_skip: bool,
        allow_loops: bool,
    ) {
        let allow_wave_skip = allow_wave_skip && !self.pixel_stage;
        if (!allow_uniform && !allow_wave_skip)
            || self.blocks.is_empty()
            || self.blocks.len() > MAX_BLOCKS_FOR_GATING
        {
            return;
        }
        let facts = self.wave_uniformity();
        let effects = self.effects();
        let mut uses = vec![0usize; self.insts.len()];
        for block in &self.blocks {
            for &id in block.phis.iter().chain(&block.body) {
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(i) = v {
                        uses[i as usize] += 1;
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(i), ..)) = block.term {
                uses[i as usize] += 1;
            }
        }

        let mut remaining = MAX_GATES_PER_SHADER;
        let orig_blocks = self.blocks.len();
        for b in 0..orig_blocks {
            if remaining == 0 {
                break;
            }
            if (!allow_loops && !facts.loops_of[b].is_empty()) || self.blocks[b].term.is_none() {
                continue;
            }
            let body = &self.blocks[b].body;
            let mut best: Option<(u32, Gate)> = None;
            let mut start = 0;
            while start < body.len() {
                let Op::Select(cond @ V::Inst(_), _, _) = self.insts[body[start] as usize].op else {
                    start += 1;
                    continue;
                };
                let mut end = start + 1;
                while end < body.len()
                    && end - start < MAX_GROUP_SELECTS
                    && matches!(self.insts[body[end] as usize].op, Op::Select(c, ..) if c == cond)
                {
                    end += 1;
                }
                let types_ok = body[start..end].iter().all(|&id| {
                    matches!(
                        self.types[self.insts[id as usize].ty.0 as usize],
                        TypeDef::Int(32) | TypeDef::Int(1) | TypeDef::Float
                    )
                });
                if types_ok {
                    let is_uniform = allow_uniform && facts.at(cond, b);
                    if is_uniform || allow_wave_skip {
                        let dynamic_uniform = !is_uniform;
                        for take_true in [true, false] {
                            if let Some((moved, stats)) = self.private_material_arm(
                                body,
                                start,
                                end,
                                take_true,
                                dynamic_uniform,
                                &uses,
                                &effects,
                            ) {
                                if best.as_ref().is_none_or(|(c, _)| stats.cost > *c) {
                                    best = Some((
                                        stats.cost,
                                        Gate {
                                            condition: cond,
                                            take_true,
                                            dynamic_uniform,
                                            start,
                                            end,
                                            moved,
                                        },
                                    ));
                                }
                            }
                        }
                    }
                }
                start = end;
            }
            if let Some((_, gate)) = best {
                self.split_material_arm(b, gate);
                remaining -= 1;
            }
        }
    }

    /// Returns `(cost, is_tex, is_mem)` if `id` is a side-effect-free,
    /// derivative-free, wave-independent operation safe to move into a
    /// guarded branch arm. Returns `None` for any disallowed operation.
    fn safe_speculative_op(&self, id: u32, effects: &[Effect]) -> Option<(u32, bool, bool)> {
        if matches!(self.class(effects, id), Effect::Writes | Effect::Lanes) {
            return None;
        }
        match &self.insts[id as usize].op {
            Op::Bin(Bin::SDiv | Bin::UDiv | Bin::URem, ..) => Some((2, false, false)),
            Op::Bin(..) | Op::Cast(..) | Op::Cmp(..) | Op::Extract(..) | Op::Select(..) => {
                Some((1, false, false))
            }
            Op::Call(f, args) => {
                let name = self.funcs[*f as usize].name.as_str();
                if self.material_read(id).is_some()
                    || name.starts_with("dx.op.textureLoad.")
                    || name.starts_with("dx.op.sampleLevel.")
                    || name.starts_with("dx.op.sampleCmpLevelZero.")
                    || name.starts_with("dx.op.textureGather.")
                    || name.starts_with("dx.op.textureGatherCmp.")
                {
                    return Some((10, true, true));
                }
                if name.starts_with("dx.op.rawBufferLoad.") || name.starts_with("dx.op.bufferLoad.")
                {
                    return Some((4, false, true));
                }
                if name.starts_with("dx.op.cbufferLoadLegacy.")
                    || name.starts_with("dx.op.cbufferLoad.")
                {
                    return Some((2, false, true));
                }
                if matches!(
                    name,
                    "dx.op.createHandleFromBinding"
                        | "dx.op.createHandleFromHeap"
                        | "dx.op.annotateHandle"
                        | "dx.op.getDimensions"
                ) {
                    return Some((1, false, false));
                }
                if matches!(
                    name,
                    "dx.op.dot2.f32"
                        | "dx.op.dot3.f32"
                        | "dx.op.dot4.f32"
                        | "dx.op.tertiary.f32"
                ) {
                    return Some((2, false, false));
                }
                if name == "dx.op.unary.f32" {
                    let code = args.first().and_then(|&v| self.int_k(v)).map(|(_, k)| k);
                    // DXIL unary.f32 opcodes 83..=86 are screen-space derivatives
                    // (DerivCoarseX/Y, DerivFineX/Y); never hoist across control flow.
                    if matches!(code, Some(83..=86)) {
                        return None;
                    }
                    let cost = if matches!(code, Some(12..=25)) { 2 } else { 1 };
                    return Some((cost, false, false));
                }
                if matches!(
                    name,
                    "dx.op.binary.f32"
                        | "dx.op.unary.i32"
                        | "dx.op.binary.i32"
                        | "dx.op.tertiary.i32"
                        | "dx.op.unaryBits.i32"
                        | "dx.op.isSpecialFloat.f32"
                        | "dx.op.legacyF16ToF32"
                        | "dx.op.legacyF32ToF16"
                        | "dx.op.makeDouble"
                        | "dx.op.splitDouble"
                ) {
                    return Some((1, false, false));
                }
                None
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn private_material_arm(
        &self,
        body: &[u32],
        start: usize,
        end: usize,
        take_true: bool,
        dynamic_uniform: bool,
        uses: &[usize],
        effects: &[Effect],
    ) -> Option<(Vec<u32>, ConeStats)> {
        let mut needed: FxHashMap<u32, usize> = FxHashMap::default();
        for &id in &body[start..end] {
            let Op::Select(_, t, f) = self.insts[id as usize].op else {
                return None;
            };
            // All results become parallel PHIs at the join. A later select in this
            // group cannot consume an earlier result in the same group.
            if [t, f]
                .iter()
                .any(|v| matches!(v, V::Inst(i) if body[start..end].contains(i)))
            {
                return None;
            }
            let chosen = if take_true { t } else { f };
            if let V::Inst(src) = chosen {
                *needed.entry(src).or_default() += 1;
            }
        }
        if needed.is_empty() {
            return None;
        }
        let mut moved = Vec::new();
        let mut cost = 0u32;
        let mut tex_ops = 0u32;
        let mut mem_ops = 0u32;
        for &id in body[..start].iter().rev().take(MAX_SCAN_BACK) {
            let Some((op_cost, is_tex, is_mem)) = self.safe_speculative_op(id, effects) else {
                // Hard fence: never move loads or expressions across stores,
                // barriers, wave ops, derivatives, or unknown calls.
                break;
            };
            // Only move instructions whose EVERY user in the entire function is
            // already inside this private arm (external uses pin the def in `b`).
            if needed.get(&id) != Some(&uses[id as usize]) {
                continue;
            }
            moved.push(id);
            cost = cost.saturating_add(op_cost);
            tex_ops += u32::from(is_tex);
            mem_ops += u32::from(is_mem);
            for_each_operand(&self.insts[id as usize].op, |v| {
                if let V::Inst(src) = v {
                    *needed.entry(src).or_default() += 1;
                }
            });
        }
        let stats = ConeStats {
            cost,
            tex_ops,
            mem_ops,
            insts: moved.len(),
        };
        let worthwhile = if dynamic_uniform {
            stats.cost >= WAVE_SKIP_MIN_COST
                && (stats.tex_ops >= 1
                    || stats.mem_ops >= 3
                    || stats.insts >= WAVE_SKIP_MIN_PURE_INSTS)
        } else {
            stats.cost >= UNIFORM_MIN_COST
                && (stats.mem_ops >= 1 || stats.insts >= UNIFORM_MIN_PURE_INSTS)
        };
        if !worthwhile {
            return None;
        }
        moved.reverse();
        Some((moved, stats))
    }

    fn split_material_arm(&mut self, b: usize, gate: Gate) {
        let arm = self.new_block();
        let join = self.new_block();
        let mut body = std::mem::take(&mut self.blocks[b].body);
        self.blocks[join].body = body.split_off(gate.end);
        let selects = body.split_off(gate.start);
        let mut moving = gate.moved.iter().copied().peekable();
        body.retain(|id| moving.next_if_eq(id).is_none());
        self.blocks[b].body = body;
        self.blocks[arm].body = gate.moved;

        // Retarget outgoing edges of `b` (including self-loops `b -> b`) so PHIs
        // in successors receive incoming edges from `join`.
        let term = self.blocks[b].term.take();
        for &succ in successors(term).iter() {
            for &phi in &self.blocks[succ].phis {
                if let Op::Phi(ref mut incoming) = self.insts[phi as usize].op {
                    for (_, pred) in incoming {
                        if *pred == b {
                            *pred = join;
                        }
                    }
                }
            }
        }
        self.blocks[join].term = term;
        self.blocks[arm].term = Some(Term::Br(join));

        if gate.dynamic_uniform {
            // Emit `pred = take_true ? cond : !cond`, `any = waveAnyTrue(pred)`,
            // `CondBr(any, arm, join)`. Inside `arm`, keep exact per-lane
            // `Select(cond, t, f)` so inactive lanes in a mixed wave still
            // produce `bypass` identically.
            let i1_ty = self.int(1);
            let i32_ty = self.int(32);
            let vote_pred = if gate.take_true {
                gate.condition
            } else {
                let true_v = self.bool(true);
                let not_id = self.insts.len() as u32;
                self.insts.push(Inst {
                    ty: i1_ty,
                    op: Op::Bin(Bin::Xor, gate.condition, true_v),
                });
                self.blocks[b].body.push(not_id);
                V::Inst(not_id)
            };
            let sig = self.func_ty(i1_ty, vec![i32_ty, i1_ty]);
            self.ptr(sig);
            let V::Func(f_any) =
                self.function("dx.op.waveAnyTrue", sig, Some(Attr::NoUnwind), false)
            else {
                unreachable!()
            };
            let op_any = self.i32(113);
            let any_id = self.insts.len() as u32;
            self.insts.push(Inst {
                ty: i1_ty,
                op: Op::Call(f_any, vec![op_any, vote_pred]),
            });
            self.blocks[b].body.push(any_id);
            self.blocks[b].term = Some(Term::CondBr(V::Inst(any_id), arm, join));

            for &id in &selects {
                let ty = self.insts[id as usize].ty;
                let Op::Select(cond, t, f) = self.insts[id as usize].op else {
                    unreachable!()
                };
                let bypass = if gate.take_true { f } else { t };
                let arm_sel_id = self.insts.len() as u32;
                self.insts.push(Inst {
                    ty,
                    op: Op::Select(cond, t, f),
                });
                self.blocks[arm].body.push(arm_sel_id);
                self.insts[id as usize].op = Op::Phi(vec![(V::Inst(arm_sel_id), arm), (bypass, b)]);
            }
        } else {
            let (yes, no) = if gate.take_true { (arm, join) } else { (join, arm) };
            self.blocks[b].term = Some(Term::CondBr(gate.condition, yes, no));
            for &id in &selects {
                let Op::Select(_, t, f) = self.insts[id as usize].op else {
                    unreachable!()
                };
                let (taken, bypass) = if gate.take_true { (t, f) } else { (f, t) };
                self.insts[id as usize].op = Op::Phi(vec![(taken, arm), (bypass, b)]);
            }
        }
        self.blocks[join].phis = selects;
    }
}

// A timing-only extension of the existing material gates. Keep the original
// gate collector, operation whitelist and split logic unchanged in production.
#[cfg(feature = "compiler-trials")]
mod tap_trial {
    use super::*;
    use crate::emit::bitcode::Cast;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kind {
        Fence,
        Fixed,
        Channel,
        Read,
    }

    #[derive(Clone, Copy)]
    struct Info {
        kind: Kind,
        uses: usize,
    }

    struct Plan {
        end: usize,
        condition: V,
        take_true: bool,
        selects: Vec<u32>,
        moved: Vec<u32>,
        reads: usize,
    }

    fn count(map: &mut FxHashMap<u32, usize>, v: V) {
        if let V::Inst(src) = v {
            *map.entry(src).or_default() += 1;
        }
    }

    impl Module {
        // The load, channel extraction, bit reinterpretation and integer packing
        // may travel together. Do not move floating-point arithmetic, coordinates,
        // handles, other memory operations or any implicit-LOD or wave operation.
        fn tap_kind(&self, id: u32, effects: &[Effect]) -> Kind {
            let inst = &self.insts[id as usize];
            match self.class(effects, id) {
                Effect::Reads => {
                    // material_read checks the annotated non-UAV, non-coherent
                    // resource properties, not just the name of the intrinsic.
                    if let Some((f, args)) = self.material_read(id) {
                        let name = self.funcs[f as usize].name.as_str();
                        let opcode = args.first().and_then(|&v| self.int_k(v));
                        if matches!((name, opcode, args.len()),
                            ("dx.op.textureLoad.f32" | "dx.op.textureLoad.i32", Some((32, 66)), 9)
                            | ("dx.op.sampleLevel.f32", Some((32, 62)), 11))
                        {
                            return Kind::Read;
                        }
                    }
                    Kind::Fence
                }
                Effect::Pure => match &inst.op {
                    Op::Extract(..) | Op::Cast(Cast::Bitcast, _) => Kind::Channel,
                    Op::Bin(Bin::And | Bin::Or | Bin::Xor | Bin::Shl | Bin::LShr | Bin::AShr, ..)
                        if matches!(self.types[inst.ty.0 as usize], TypeDef::Int(32)) => Kind::Channel,
                    Op::Select(..) => Kind::Fixed,
                    op if self.propagates_demand(op) => Kind::Fixed,
                    _ => Kind::Fence,
                },
                Effect::Writes | Effect::Lanes => Kind::Fence,
            }
        }

        // Count every user, including branches and PHI edges. Only inspect live
        // instructions: dead declarations can already have been dropped.
        fn tap_info(&self) -> Vec<Info> {
            let effects = self.effects();
            let mut info = vec![Info { kind: Kind::Fence, uses: 0 }; self.insts.len()];
            for block in &self.blocks {
                for &id in block.phis.iter().chain(&block.body) {
                    info[id as usize].kind = self.tap_kind(id, &effects);
                    for_each_operand(&self.insts[id as usize].op, |v| {
                        if let V::Inst(src) = v {
                            info[src as usize].uses += 1;
                        }
                    });
                }
                if let Some(Term::CondBr(V::Inst(src), ..)) = block.term {
                    info[src as usize].uses += 1;
                }
            }
            info
        }

        // A def is movable iff *all* uses are already inside the arm. Stop at
        // the texture call, leaving every input to that call where it was. A
        // forward sweep pins even private packing work unrelated to a read.
        fn private_taps(
            &self, body: &[u32], info: &[Info], mut needed: FxHashMap<u32, usize>,
        ) -> (Vec<u32>, usize) {
            let mut moved = Vec::new();
            let mut reads = 0;
            for &id in body.iter().rev().take(MAX_SCAN_BACK) {
                let Info { kind, uses } = info[id as usize];
                if kind == Kind::Fence {
                    break;
                }
                if kind == Kind::Fixed || needed.get(&id) != Some(&uses) {
                    continue;
                }
                if kind == Kind::Read {
                    reads += 1;
                } else {
                    for_each_operand(&self.insts[id as usize].op, |v| count(&mut needed, v));
                }
                moved.push(id);
            }
            if reads == 0 {
                return (Vec::new(), 0);
            }
            moved.reverse();
            let mut from_read = FxHashMap::default();
            moved.retain(|&id| {
                let mut live = info[id as usize].kind == Kind::Read;
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(src) = v {
                        live |= from_read.contains_key(&src);
                    }
                });
                if live {
                    from_read.insert(id, ());
                }
                live
            });
            (moved, reads)
        }

        // Unlike the baseline this can group extract/select/extract/select.
        // Stop before the first use of any selected result. Therefore delaying
        // those selects to the end of the span preserves SSA dominance.
        fn tap_plan(&self, b: usize, info: &[Info]) -> Option<Plan> {
            let body = &self.blocks[b].body;
            let mut best: Option<Plan> = None;
            let mut start = 0;
            while start < body.len() {
                let Op::Select(cond @ V::Inst(_), _, _) = self.insts[body[start] as usize].op else {
                    start += 1;
                    continue;
                };
                let mut group = Vec::new();
                let mut end = start;
                for (index, &id) in body.iter().enumerate().skip(start).take(MAX_SCAN_BACK) {
                    if info[id as usize].kind == Kind::Fence {
                        break;
                    }
                    let inst = &self.insts[id as usize];
                    let mut dependent = false;
                    for_each_operand(&inst.op, |v| {
                        dependent |= matches!(v, V::Inst(src) if group.contains(&src));
                    });
                    if dependent {
                        break;
                    }
                    if let Op::Select(c, ..) = inst.op {
                        if c != cond || !matches!(self.types[inst.ty.0 as usize],
                            TypeDef::Int(32) | TypeDef::Float)
                        {
                            break;
                        }
                        group.push(id);
                        end = index + 1;
                        if group.len() == MAX_GROUP_SELECTS {
                            break;
                        }
                    }
                }
                start = end.max(start + 1);
                if group.is_empty() {
                    continue;
                }
                for take_true in [true, false] {
                    let chosen = |id: u32| {
                        let Op::Select(_, t, f) = self.insts[id as usize].op else { unreachable!() };
                        if take_true { t } else { f }
                    };
                    let mut needed = FxHashMap::default();
                    for &id in &group {
                        count(&mut needed, chosen(id));
                    }
                    let (moved, reads) = self.private_taps(&body[..end], info, needed);
                    if reads == 0 {
                        continue;
                    }
                    let selects: Vec<_> = group.iter().copied().filter(|&id| {
                        matches!(chosen(id), V::Inst(src) if moved.contains(&src))
                    }).collect();
                    if selects.is_empty() || (reads == 1 && selects.len() == 1 && moved.len() < 4) {
                        continue;
                    }
                    if best.as_ref().is_none_or(|p| (reads, moved.len()) > (p.reads, p.moved.len())) {
                        best = Some(Plan { end, condition: cond, take_true, selects, moved, reads });
                    }
                }
            }
            best
        }

        fn apply_tap_plan(&mut self, b: usize, plan: Plan) {
            let Plan { end, condition, take_true, selects, moved, .. } = plan;
            let body = &mut self.blocks[b].body;
            let tail = body.split_off(end);
            body.retain(|id| !selects.contains(id));
            let start = body.len();
            body.extend(selects);
            body.extend(tail);
            // The vote controls the entire wave. Each mixed wave retains the
            // exact per-lane selects; the uniform bypass copies the old bits.
            self.split_material_arm(b, Gate {
                condition, take_true, dynamic_uniform: true, start, end, moved,
            });
        }

        // Secondary experiment only: no new branch or PHI. Move the last
        // private SRV reads to the beginning of a sole-predecessor successor
        // if that successor alone uses all their results. No load crosses
        // a store, barrier, implicit texture access or convergent operation.
        fn tap_sink(
            &self, from: usize, to: usize, info: &[Info],
        ) -> (Vec<u32>, usize) {
            let target = &self.blocks[to];
            let mut needed = FxHashMap::default();
            for &id in &target.body {
                for_each_operand(&self.insts[id as usize].op, |v| count(&mut needed, v));
            }
            if let Some(Term::CondBr(v, ..)) = target.term {
                count(&mut needed, v);
            }
            self.private_taps(&self.blocks[from].body, info, needed)
        }

        pub(crate) fn trial_compute_taps(&mut self, before_gates: usize) -> (usize, usize, usize) {
            if !lighting_gates_enabled() || !wave_fast_skip_enabled() {
                return (0, 0, 0);
            }
            self.guard_compute_taps(before_gates)
        }

        /// Return added gates, existing branches used and guarded texture
        /// calls. Count static sites, not dynamically skipped instructions.
        pub(super) fn guard_compute_taps(&mut self, before_gates: usize) -> (usize, usize, usize) {
            if self.pixel_stage || !self.whole_quad.is_empty() || self.blocks.is_empty()
                || self.blocks.len() > MAX_BLOCKS_FOR_GATING
            {
                return (0, 0, 0);
            }
            let tree = self.dominator_tree();
            let depth = self.loop_depths(&tree);
            let info = self.tap_info();
            let mut plans = Vec::new();
            let mut reads = 0;
            // Never re-gate the baseline's generated arm or join. Analyze
            // before editing so every use count refers to this precise CFG.
            for &b in &tree.order {
                if b < before_gates && depth[b] == 0 && self.blocks[b].term.is_some()
                    && let Some(plan) = self.tap_plan(b, &info)
                {
                    reads += plan.reads;
                    plans.push((b, plan));
                    if plans.len() == MAX_GATES_PER_SHADER {
                        break;
                    }
                }
            }
            if !plans.is_empty() {
                let gates = plans.len();
                for (b, plan) in plans {
                    self.apply_tap_plan(b, plan);
                }
                return (gates, 0, reads);
            }

            let mut sinks = 0;
            // Children first. No instruction is moved a second time and
            // no edge is rewritten. Use counts are unchanged by relocation.
            for &b in tree.order.iter().rev() {
                let Some(Term::CondBr(_, yes, no)) = self.blocks[b].term else { continue };
                if b >= before_gates || yes == no || depth[b] != 0 {
                    continue;
                }
                for to in [yes, no] {
                    if to == b || depth[to] != 0 || tree.idom[to] != b
                        || tree.preds[to].as_slice() != [b] || !self.blocks[to].phis.is_empty()
                    {
                        continue;
                    }
                    let (moved, n) = self.tap_sink(b, to, &info);
                    if n > 0 {
                        let mut moving = moved.iter().copied().peekable();
                        self.blocks[b].body.retain(|id| moving.next_if_eq(id).is_none());
                        self.blocks[to].body.splice(0..0, moved);
                        reads += n;
                        sinks += 1;
                        if sinks == MAX_GATES_PER_SHADER {
                            return (0, sinks, reads);
                        }
                    }
                }
            }
            (0, sinks, reads)
        }
    }
}

#[cfg(all(test, feature = "compiler-trials"))]
mod tap_tests {
    use super::*;
    use crate::emit::{bitcode::pred, shader::Shader};

    fn id(value: V) -> u32 {
        let V::Inst(id) = value else { panic!("instruction expected") };
        id
    }

    fn fixture(pixel: bool, kind: &str) -> (Shader, V, V) {
        let mut s = Shader::new(pixel);
        let b = s.entry;
        let image = if kind == "uav" {
            s.table_uav_handle(0, (2, 0x409))
        } else {
            s.table_srv_handle(0, (2, 0x409))
        };
        let lane = s.op(b, "waveGetLaneIndex", Attr::ReadNone, s.t.i32, 111, &[]);
        let zero = s.m.i32(0);
        let cond = s.m.cmp(b, pred::NE, lane, zero);
        let ui = s.m.undef(s.t.i32);
        let read = if matches!(kind, "load" | "uav") {
            let mip = if kind == "uav" { ui } else { zero };
            s.op(b, "textureLoad.f32", Attr::ReadOnly, s.t.res_ret, 66,
                &[image, mip, lane, zero, ui, ui, ui, ui])
        } else {
            let sampler = s.table_sampler_handle(0, false);
            let uf = s.m.undef(s.t.f32);
            let x = s.m.f32(0.5f32.to_bits());
            let (name, code) = if kind == "implicit" { ("sample.f32", 60) }
                else { ("sampleLevel.f32", 62) };
            s.op(b, name, Attr::ReadOnly, s.t.res_ret, code,
                &[image, sampler, x, x, uf, uf, zero, zero, ui, x])
        };
        (s, cond, read)
    }

    #[test]
    fn tap_trial_validates_the_first_wave_operation_successor_phis_and_divergent_sinks() {
        for sink in [false, true] {
            let mut s = Shader::new(false);
            s.threads = Some([64, 1, 1]);
            let b = s.entry;
            let [yes, no, merge] = std::array::from_fn(|_| s.m.new_block());
            let image = s.table_srv_handle(0, (2, 0x409));
            let out = s.table_uav_handle(0, (2, 0x409));
            let tid = s.op(b, "flattenedThreadIdInGroup.i32", Attr::ReadNone, s.t.i32, 96, &[]);
            let (zero, ui) = (s.m.i32(0), s.m.undef(s.t.i32));
            let one = s.m.i32(1);
            let lane = s.m.bin(b, Bin::And, tid, one);
            let odd = s.m.cmp(b, pred::NE, lane, zero);
            let routed = s.m.cmp(b, pred::NE, tid, zero);
            let old = s.m.f32(0.25f32.to_bits());
            let read = s.op(
                b, "textureLoad.f32", Attr::ReadOnly, s.t.res_ret, 66,
                &[image, zero, tid, zero, ui, ui, ui, ui],
            );
            let put = |s: &mut Shader, block, a, y| {
                let mask = s.m.i8(15);
                let args = [out, tid, zero, ui, a, y, old, old, mask];
                s.op(block, "textureStore.f32", Attr::NoUnwind, s.t.void, 67, &args);
            };
            if sink {
                let x = s.m.extract(b, read, 0);
                let y = s.m.extract(b, read, 1);
                s.m.terminate(b, Term::CondBr(odd, yes, no));
                put(&mut s, yes, x, y);
                s.m.terminate(yes, Term::Br(merge));
                s.m.terminate(no, Term::Br(merge));
            } else {
                let x = s.m.extract(b, read, 0);
                let x = s.m.select(b, odd, x, old);
                let y = s.m.extract(b, read, 1);
                let y = s.m.select(b, odd, y, old);
                s.m.terminate(b, Term::CondBr(routed, merge, no));
                s.m.terminate(no, Term::Br(yes));
                s.m.terminate(yes, Term::Br(merge));
                let a = s.m.phi(merge, s.t.f32);
                let t = s.m.phi(merge, s.t.f32);
                s.m.set_phi(a, vec![(x, b), (old, yes)]);
                s.m.set_phi(t, vec![(y, b), (old, yes)]);
                put(&mut s, merge, a, t);
            }
            s.m.terminate(merge, Term::Ret);
            assert!(!s.m.usage().wave_ops);
            let count = s.m.block_count();
            let record = s.m.guard_compute_taps(count);
            assert_eq!(record, if sink { (0, 1, 1) } else { (1, 0, 1) });
            assert_eq!(s.m.usage().wave_ops, !sink);
            let mut bytes = s.finish();
            if let Some(path) = crate::emit::validator::Validator::default_path() {
                let mut validator = crate::emit::validator::Validator::load(Some(&path)).expect("load dxil.dll");
                validator.validate(&mut bytes).expect("valid guarded compute DXIL");
            }
        }
    }

    #[test]
    fn tap_trial_skips_interleaved_channels_only_on_a_unanimous_bypass() {
        for take_true in [false, true] {
            let (mut s, cond, read) = fixture(false, "level");
            let b = s.entry;
            let old = s.m.f32(0x7fc0_2351);
            let out = s.m.global("tap_out", s.t.f32, 3);
            let mut results = Vec::new();
            for ch in [0, 1] {
                let x = s.m.extract(b, read, ch);
                let (t, f) = if take_true { (x, old) } else { (old, x) };
                results.push((id(s.m.select(b, cond, t, f)), t, f));
            }
            for &(sel, _, _) in &results {
                s.m.store(b, out, V::Inst(sel));
            }
            s.m.terminate(b, Term::Ret);
            let n = s.m.block_count();
            s.m.guard_material_work_with(false, true, true);
            assert_eq!(n, s.m.block_count(), "baseline can't move a shared tap");
            assert_eq!(s.m.guard_compute_taps(n), (1, 0, 1));
            let Some(Term::CondBr(vote, arm, join)) = s.m.blocks[b].term else { panic!() };
            let args = s.m.call_args(vote, "dx.op.waveAnyTrue").unwrap();
            if take_true {
                assert_eq!(args[1], cond);
            } else {
                assert!(matches!(s.m.insts[id(args[1]) as usize].op,
                    Op::Bin(Bin::Xor, c, _) if c == cond));
            }
            assert!(s.m.blocks[arm].body.contains(&id(read)));
            assert!(!s.m.blocks[b].body.contains(&id(read)));
            assert_eq!(s.m.blocks[arm].term, Some(Term::Br(join)));
            for (sel, t, f) in results {
                let Op::Phi(incoming) = &s.m.insts[sel as usize].op else { panic!() };
                assert_eq!(incoming[1], (old, b));
                assert_eq!(incoming[0].1, arm);
                assert_eq!(s.m.insts[id(incoming[0].0) as usize].op, Op::Select(cond, t, f));
            }
        }
    }

    #[test]
    fn tap_trial_rejects_external_users_and_nonlocal_operations() {
        for case in ["control", "pixel", "uav", "implicit", "share", "wave", "gradient", "store", "dependent"] {
            let (mut s, cond, read) = fixture(case == "pixel", case);
            let b = s.entry;
            let old = s.m.f32(0x8000_0000);
            let out = s.m.global("tap_out", s.t.f32, 3);
            match case {
                "wave" => { s.op(b, "waveGetLaneIndex", Attr::ReadNone, s.t.i32, 111, &[]); }
                "gradient" => { s.op(b, "unary.f32", Attr::ReadNone, s.t.f32, 83, &[old]); }
                "store" => s.m.store(b, out, old),
                _ => {}
            }
            let x = s.m.extract(b, read, 0);
            let sel = s.m.select(b, cond, x, old);
            let y = s.m.extract(b, read, 1);
            let second = s.m.select(b, cond, y, if case == "dependent" { sel } else { old });
            s.m.store(b, out, second);
            if case == "share" {
                s.m.store(b, out, x);
            }
            s.m.store(b, out, sel);
            s.m.terminate(b, Term::Ret);
            let n = s.m.block_count();
            let body = s.m.blocks[b].body.clone();
            if case == "control" {
                assert_eq!(s.m.guard_compute_taps(n), (1, 0, 1));
                continue;
            }
            assert_eq!(s.m.guard_compute_taps(n), (0, 0, 0), "{case}");
            assert_eq!(s.m.blocks[b].body, body);
            assert_eq!(s.m.block_count(), n);
        }
    }

    #[test]
    fn tap_trial_sinks_only_into_the_sole_user_branch_without_a_new_edge() {
        for case in ["allowed", "other_arm", "phi", "store", "uav"] {
            let (mut s, cond, read) = fixture(false, if case == "uav" { "uav" } else { "load" });
            let (b, yes, no) = (s.entry, s.m.new_block(), s.m.new_block());
            let x = s.m.extract(b, read, 0);
            let out = s.m.global("out", s.t.f32, 3);
            if case == "store" {
                let old = s.m.f32(0);
                s.m.store(b, out, old);
            }
            s.m.terminate(b, Term::CondBr(cond, yes, no));
            if case == "other_arm" {
                s.m.store(no, out, x);
            }
            let used = if case == "phi" {
                let p = s.m.phi(yes, s.t.f32);
                s.m.set_phi(p, vec![(x, b)]);
                p
            } else { x };
            s.m.store(yes, out, used);
            s.m.terminate(yes, Term::Ret);
            s.m.terminate(no, Term::Ret);
            let n = s.m.block_count();
            let expected = usize::from(case == "allowed");
            assert_eq!(s.m.guard_compute_taps(n), (0, expected, expected), "{case}");
            assert_eq!(s.m.block_count(), n);
            assert_eq!(s.m.blocks[b].term, Some(Term::CondBr(cond, yes, no)));
            assert_eq!(s.m.blocks[b].body.contains(&id(read)), expected == 0);
            assert_eq!(s.m.blocks[yes].body.contains(&id(read)), expected == 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::bitcode::pred;

    #[test]
    fn wave_fast_skip_emits_wave_any_true_and_preserves_mixed_lane_select() {
        let mut s = crate::emit::shader::Shader::new(false);
        let b = s.entry;
        let ptr_c = s.m.global("gc", s.t.i32, 3);
        let ptr_x = s.m.global("gx", s.t.f32, 3);
        let ptr_o0 = s.m.global("go0", s.t.f32, 3);
        let ptr_o1 = s.m.global("go1", s.t.f32, 3);
        let lane = s.op(b, "waveGetLaneIndex", Attr::ReadNone, s.t.i32, 111, &[]);
        let c_val = s.m.load(b, ptr_c);
        let x = s.m.load(b, ptr_x);
        let sum_lane = s.m.bin(b, Bin::Add, c_val, lane);
        let zero_i = s.m.i32(0);
        let cond = s.m.cmp(b, pred::NE, sum_lane, zero_i);
        // Build an expensive private RGB cone (18 pure ALU + FMad ops) feeding two selects.
        let one = s.m.f32(1.0f32.to_bits());
        let mut acc = x;
        for _ in 0..16 {
            acc = s.op(b, "tertiary.f32", Attr::ReadNone, s.t.f32, 46, &[acc, x, one]);
        }
        let r0 = s.op(b, "unary.f32", Attr::ReadNone, s.t.f32, 24, &[acc]);
        let r1 = s.m.bin(b, Bin::Mul, acc, one);
        let zero_f = s.m.f32(0.0f32.to_bits());
        let sel0 = s.m.select(b, cond, r0, zero_f);
        let sel1 = s.m.select(b, cond, r1, zero_f);
        s.m.store(b, ptr_o0, sel0);
        s.m.store(b, ptr_o1, sel1);
        s.m.terminate(b, Term::Ret);

        let before_blocks = s.m.blocks.len();
        s.m.guard_material_work_with(false, true, true);
        assert_eq!(s.m.blocks.len(), before_blocks + 2, "expected arm + join blocks");
        let any_calls: usize = s.m.blocks[b]
            .body
            .iter()
            .filter(|&&id| s.m.call_args(V::Inst(id), "dx.op.waveAnyTrue").is_some())
            .count();
        assert_eq!(any_calls, 1, "per-lane gate must emit dx.op.waveAnyTrue");
        // Verify arm still executes per-lane Select(cond, t, f) for both results.
        let arm = before_blocks;
        let arm_selects = s.m.blocks[arm]
            .body
            .iter()
            .filter(|&&id| matches!(s.m.insts[id as usize].op, Op::Select(c, _, _) if c == cond))
            .count();
        assert_eq!(arm_selects, 2, "arm must preserve per-lane selects for mixed waves");
        // Join block has both PHIs merging arm select and bypass zero.
        let join = before_blocks + 1;
        assert_eq!(s.m.blocks[join].phis.len(), 2);
    }

    #[test]
    fn inverted_polarity_wave_fast_skip_emits_xor_and_wave_any_true() {
        let mut s = crate::emit::shader::Shader::new(false);
        let b = s.entry;
        let ptr_x = s.m.global("ix", s.t.f32, 3);
        let ptr_o = s.m.global("io", s.t.f32, 3);
        let lane = s.op(b, "waveGetLaneIndex", Attr::ReadNone, s.t.i32, 111, &[]);
        let zero_i = s.m.i32(0);
        let cond = s.m.cmp(b, pred::EQ, lane, zero_i);
        let x = s.m.load(b, ptr_x);
        let one = s.m.f32(1.0f32.to_bits());
        let mut acc = x;
        for _ in 0..18 {
            acc = s.op(b, "tertiary.f32", Attr::ReadNone, s.t.f32, 46, &[acc, x, one]);
        }
        let zero_f = s.m.f32(0.0f32.to_bits());
        // Heavy cone is on the FALSE arm (`take_true == false`).
        let sel = s.m.select(b, cond, zero_f, acc);
        s.m.store(b, ptr_o, sel);
        s.m.terminate(b, Term::Ret);

        let before = s.m.blocks.len();
        s.m.guard_material_work_with(false, true, true);
        assert_eq!(s.m.blocks.len(), before + 2);
        let has_not = s.m.blocks[b]
            .body
            .iter()
            .any(|&id| matches!(s.m.insts[id as usize].op, Op::Bin(Bin::Xor, c, _) if c == cond));
        assert!(has_not, "false-arm wave skip must negate cond before waveAnyTrue");
    }

    #[test]
    fn loop_lighting_gate_retargets_self_loop_phis_cleanly() {
        let mut s = crate::emit::shader::Shader::new(false);
        let entry = s.entry;
        let loop_b = s.m.new_block();
        let exit_b = s.m.new_block();
        let ptr_x = s.m.global("lx", s.t.f32, 3);
        let ptr_o = s.m.global("lo", s.t.f32, 3);
        let x = s.m.load(entry, ptr_x);
        let zero_i = s.m.i32(0);
        let one_i = s.m.i32(1);
        let four_i = s.m.i32(4);
        s.m.terminate(entry, Term::Br(loop_b));

        let iv_id = s.m.insts.len() as u32;
        s.m.insts.push(Inst { ty: s.t.i32, op: Op::Phi(vec![(zero_i, entry)]) });
        s.m.blocks[loop_b].phis.push(iv_id);
        let iv = V::Inst(iv_id);
        let lane = s.op(loop_b, "waveGetLaneIndex", Attr::ReadNone, s.t.i32, 111, &[]);
        let cond = s.m.cmp(loop_b, pred::NE, lane, iv);
        let one_f = s.m.f32(1.0f32.to_bits());
        let mut acc = x;
        for _ in 0..18 {
            acc = s.op(loop_b, "tertiary.f32", Attr::ReadNone, s.t.f32, 46, &[acc, x, one_f]);
        }
        let zero_f = s.m.f32(0.0f32.to_bits());
        let sel = s.m.select(loop_b, cond, acc, zero_f);
        s.m.store(loop_b, ptr_o, sel);
        let next_iv = s.m.bin(loop_b, Bin::Add, iv, one_i);
        let keep = s.m.cmp(loop_b, pred::IULT, next_iv, four_i);
        if let Op::Phi(ref mut inc) = s.m.insts[iv_id as usize].op {
            inc.push((next_iv, loop_b));
        }
        s.m.terminate(loop_b, Term::CondBr(keep, loop_b, exit_b));
        s.m.terminate(exit_b, Term::Ret);

        let before = s.m.blocks.len();
        s.m.guard_material_work_with(false, true, true);
        assert_eq!(s.m.blocks.len(), before + 2, "loop block must split when allow_loops=true");
        let join = before + 1;
        // Self-loop backedge PHI in `loop_b` must now name `join` instead of `loop_b`.
        let Op::Phi(ref inc) = s.m.insts[iv_id as usize].op else { unreachable!() };
        assert!(inc.contains(&(zero_i, entry)));
        assert!(inc.contains(&(next_iv, join)));
        assert!(!inc.iter().any(|&(_, p)| p == loop_b));
    }

    #[test]
    fn side_effect_fence_blocks_moving_across_store() {
        let mut s = crate::emit::shader::Shader::new(false);
        let b = s.entry;
        let ptr_x = s.m.global("fx", s.t.f32, 3);
        let ptr_side = s.m.global("fside", s.t.f32, 3);
        let ptr_o = s.m.global("fo", s.t.f32, 3);
        let lane = s.op(b, "waveGetLaneIndex", Attr::ReadNone, s.t.i32, 111, &[]);
        let zero_i = s.m.i32(0);
        let cond = s.m.cmp(b, pred::NE, lane, zero_i);
        let x = s.m.load(b, ptr_x);
        let one = s.m.f32(1.0f32.to_bits());
        let mut acc = x;
        for _ in 0..18 {
            acc = s.op(b, "tertiary.f32", Attr::ReadNone, s.t.f32, 46, &[acc, x, one]);
        }
        // Intervening store acts as a hard fence between `acc` and `sel`.
        s.m.store(b, ptr_side, one);
        let zero_f = s.m.f32(0.0f32.to_bits());
        let sel = s.m.select(b, cond, acc, zero_f);
        s.m.store(b, ptr_o, sel);
        s.m.terminate(b, Term::Ret);

        let before = s.m.blocks.len();
        s.m.guard_material_work_with(false, true, true);
        assert_eq!(s.m.blocks.len(), before, "store fence must block speculative motion");
    }

    #[test]
    fn wave_fast_skip_compute_shader_passes_dxil_validation() {
        let mut s = crate::emit::shader::Shader::new(false);
        s.threads = Some([64, 1, 1]);
        s.lds_dwords = 4;
        let b = s.entry;
        let lds = s.lds();
        let tid = s.op(b, "flattenedThreadIdInGroup.i32", Attr::ReadNone, s.t.i32, 96, &[]);
        let zero_i = s.m.i32(0);
        let one_i = s.m.i32(1);
        let p0 = s.m.element(b, lds, zero_i);
        let p1 = s.m.element(b, lds, one_i);
        let raw_x = s.m.load(b, p0);
        let x = s.m.cast(b, super::super::Cast::Bitcast, raw_x, s.t.f32);
        let cond = s.m.cmp(b, pred::NE, tid, zero_i);
        let one_f = s.m.f32(1.0f32.to_bits());
        let mut acc = x;
        for _ in 0..18 {
            acc = s.op(b, "tertiary.f32", Attr::ReadNone, s.t.f32, 46, &[acc, x, one_f]);
        }
        let zero_f = s.m.f32(0.0f32.to_bits());
        let sel = s.m.select(b, cond, acc, zero_f);
        let out_bits = s.m.cast(b, super::super::Cast::Bitcast, sel, s.t.i32);
        s.m.store(b, p1, out_bits);
        s.m.terminate(b, Term::Ret);

        // `finish()` runs `optimise`, then `guard_material_work()`, then sets `WAVE_OPS`.
        let mut blob = s.finish();
        if let Some(path) = crate::emit::validator::Validator::default_path() {
            let mut v = crate::emit::validator::Validator::load(Some(&path))
                .expect("load dxil.dll");
            v.validate(&mut blob)
                .expect("DXIL validation of wave-fast-skip guarded compute shader");
        }
    }

    #[test]
    fn pixel_stage_disallows_dynamic_wave_any_true_skip() {
        let mut s = crate::emit::shader::Shader::new(false);
        s.m.pixel_stage = true;
        let b = s.entry;
        let ptr_x = s.m.global("px", s.t.f32, 3);
        let ptr_o = s.m.global("po", s.t.f32, 3);
        let lane = s.op(b, "waveGetLaneIndex", Attr::ReadNone, s.t.i32, 111, &[]);
        let zero_i = s.m.i32(0);
        let cond = s.m.cmp(b, pred::NE, lane, zero_i);
        let x = s.m.load(b, ptr_x);
        let one = s.m.f32(1.0f32.to_bits());
        let mut acc = x;
        for _ in 0..18 {
            acc = s.op(b, "tertiary.f32", Attr::ReadNone, s.t.f32, 46, &[acc, x, one]);
        }
        let zero_f = s.m.f32(0.0f32.to_bits());
        let sel = s.m.select(b, cond, acc, zero_f);
        s.m.store(b, ptr_o, sel);
        s.m.terminate(b, Term::Ret);

        let before = s.m.blocks.len();
        s.m.guard_material_work_with(false, true, true);
        assert_eq!(s.m.blocks.len(), before, "pixel stage must never emit dynamic waveAnyTrue skip");
    }

    #[test]
    fn derivative_opcode_blocks_hoisting_into_gate() {
        let mut s = crate::emit::shader::Shader::new(false);
        let b = s.entry;
        let ptr_x = s.m.global("dx", s.t.f32, 3);
        let ptr_o = s.m.global("do", s.t.f32, 3);
        let lane = s.op(b, "waveGetLaneIndex", Attr::ReadNone, s.t.i32, 111, &[]);
        let zero_i = s.m.i32(0);
        let cond = s.m.cmp(b, pred::NE, lane, zero_i);
        let x = s.m.load(b, ptr_x);
        let one = s.m.f32(1.0f32.to_bits());
        let mut acc = x;
        for _ in 0..18 {
            acc = s.op(b, "tertiary.f32", Attr::ReadNone, s.t.f32, 46, &[acc, x, one]);
        }
        // DXIL opcode 83 = DerivCoarseX; must act as a hard non-movable op.
        let ddx = s.op(b, "unary.f32", Attr::ReadNone, s.t.f32, 83, &[acc]);
        let zero_f = s.m.f32(0.0f32.to_bits());
        let sel = s.m.select(b, cond, ddx, zero_f);
        s.m.store(b, ptr_o, sel);
        s.m.terminate(b, Term::Ret);

        let before = s.m.blocks.len();
        s.m.guard_material_work_with(false, true, true);
        assert_eq!(s.m.blocks.len(), before, "derivative opcodes 83..=86 must never move into a gate");
    }
}
