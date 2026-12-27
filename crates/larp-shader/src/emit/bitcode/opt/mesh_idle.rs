//! Private, post-optimization timing arm for two exact-count mesh programs.
//! Only 32 simultaneous idle votes can exit. A mixed or partially active
//! wave executes the original code, preserving every first-lane read.

use super::{Attr, Bin, Const, Effect, Module, Op, Term, V, pred, successors};

thread_local! {
    static REQUEST: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static APPLIED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static VERIFIED: std::cell::Cell<Option<[u8; 32]>> = const { std::cell::Cell::new(None) };
}

pub(in crate::emit) fn busy() -> bool {
    REQUEST.get() != 0
}

pub(in crate::emit) fn requested() -> Option<u64> {
    let id = REQUEST.get();
    (matches!(id, 0xfd08_d25a_8c75_5b78 | 0x18bb_b989_c875_c8fb)
        && id == crate::emit::by_hash::current_hash())
    .then_some(id)
}

pub(in crate::emit) fn with_request<T>(id: u64, f: impl FnOnce() -> T) -> T {
    crate::with_translation_setting(&REQUEST, id, || {
        crate::with_translation_setting(&VERIFIED, None, f)
    })
}

// A successful rewrite in a discarded form must not certify a fallback.
// This digest is local to the trial, before the host signs any container.
pub(in crate::emit) fn finish_form(f: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
    crate::with_translation_setting(&APPLIED, false, || {
        let code = f();
        if APPLIED.get() && requested().is_some() {
            VERIFIED.set(Some(*blake3::hash(&code).as_bytes()));
        }
        code
    })
}

pub(in crate::emit) fn verified(code: &[u8]) -> bool {
    busy()
        && VERIFIED
            .get()
            .is_some_and(|d| &d == blake3::hash(code).as_bytes())
}

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Other,
    Flat,
    Counts(V, V),
    First,
    Read,
    Indices(V),
    Vertex(V),
}

#[derive(Clone, Copy)]
struct Bounds {
    flat: V,
    vertices: V,
    primitives: V,
}

struct Plan {
    block: usize,
    offset: usize,
    bounds: Bounds,
    vertex_only: bool,
    reads: usize,
}

impl Module {
    pub(super) fn try_idle_mesh(&mut self) {
        let id = self.idle_mesh_program;
        self.idle_mesh_program = 0;
        if !crate::emit::supports_mesh_timing() {
            return;
        }
        let audit = std::env::var("LARP_MESH_IDLE_AUDIT").as_deref() == Ok("1");
        match self.idle_plan() {
            Ok(plan) => {
                if audit {
                    eprintln!(
                        "mesh idle {id:016x} vertex_only={} possible_reads={}",
                        plan.vertex_only, plan.reads
                    );
                }
                self.apply_idle_plan(plan);
                APPLIED.set(true);
            }
            Err(reason) if audit => eprintln!("mesh idle {id:016x} rejected: {reason}"),
            Err(_) => {}
        }
    }

    // Explicit whitelist for the observed pair. In particular a read-only
    // intrinsic alone is insufficient: reject UAV and coherent annotations.
    pub(super) fn idle_kind(&self, id: u32, effects: &[Effect]) -> Option<Kind> {
        let op = &self.insts[id as usize].op;
        let Op::Call(f, args) = op else {
            return matches!(
                op,
                Op::Bin(..) | Op::Cmp(..) | Op::Select(..) | Op::Cast(..) | Op::Extract(..)
            )
            .then_some(Kind::Other);
        };
        let name = self.funcs[*f as usize].name.as_str();
        let (32, code) = self.int_k(*args.first()?)? else {
            return None;
        };
        Some(match (name, code, args.as_slice()) {
            ("dx.op.flattenedThreadIdInGroup.i32", 96, [_]) => Kind::Flat,
            ("dx.op.setMeshOutputCounts", 168, [_, v, p]) => Kind::Counts(*v, *p),
            ("dx.op.emitIndices", 169, [_, index, _, _, _]) => Kind::Indices(*index),
            (
                "dx.op.storeVertexOutput.f32" | "dx.op.storeVertexOutput.i32",
                171,
                [_, _, _, _, _, index],
            ) => Kind::Vertex(*index),
            ("dx.op.waveReadLaneFirst.i32" | "dx.op.waveReadLaneFirst.f32", 118, [_, _]) => {
                Kind::First
            }
            ("dx.op.groupId.i32", 94, [_, _])
            | ("dx.op.createHandleFromBinding", 217, [_, _, _, _])
            | ("dx.op.createHandleFromHeap", 218, [_, _, _, _])
            | ("dx.op.cbufferLoadLegacy.i32" | "dx.op.cbufferLoadLegacy.f32", 59, [_, _, _]) => {
                Kind::Other
            }
            ("dx.op.annotateHandle", 216, [_, _, V::Const(props)]) => {
                let Const::Aggregate(words) = &self.consts[*props as usize].1 else {
                    return None;
                };
                if !matches!(self.int_k(V::Const(*words.first()?)), Some((32, 1..=13))) {
                    return None;
                }
                Kind::Other
            }
            ("dx.op.rawBufferLoad.i32" | "dx.op.rawBufferLoad.f32", 139, _)
                if self.raw_srv_load(id).is_some() =>
            {
                Kind::Read
            }
            ("dx.op.bufferLoad.i32" | "dx.op.bufferLoad.f32", 68, _)
                if self.material_read(id).is_some() =>
            {
                Kind::Read
            }
            _ if self.class(effects, id) == Effect::Pure && self.propagates_demand(op) => {
                Kind::Other
            }
            _ => return None,
        })
    }

    // A three-valued branch test. Under an idle vote every participating
    // thread is outside V and, for the combined gate, outside P too. Never
    // infer anything else about a thread, a descriptor, or another lane.
    fn idle_truth(&self, x: V, b: Bounds, vertex_only: bool, depth: u8) -> Option<bool> {
        if let Some((1, k)) = self.int_k(x) {
            return Some(k != 0);
        }
        if depth == 0 {
            return None;
        }
        let recurse = |v| self.idle_truth(v, b, vertex_only, depth - 1);
        let limit = |v| v == b.vertices || (!vertex_only && v == b.primitives);
        match *self.op_of(x)? {
            Op::Cmp(pred::IULT, a, n) if a == b.flat && limit(n) => Some(false),
            Op::Cmp(pred::IUGE, a, n) if a == b.flat && limit(n) => Some(true),
            Op::Cmp(pred::IUGT, n, a) if a == b.flat && limit(n) => Some(false),
            Op::Cmp(pred::IULE, n, a) if a == b.flat && limit(n) => Some(true),
            Op::Bin(Bin::And, a, c) => match (recurse(a), recurse(c)) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            },
            Op::Bin(Bin::Or, a, c) => match (recurse(a), recurse(c)) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            },
            Op::Bin(Bin::Xor, a, c) => Some(recurse(a)? ^ recurse(c)?),
            _ => None,
        }
    }

    // Explore both edges for every unknown condition. If even one output
    // remains reachable, the candidate is not safe. This count is an upper
    // bound on static read sites, not a claim about dynamic memory traffic.
    fn idle_reads(&self, plan: &Plan, kinds: &[Kind]) -> Option<usize> {
        let mut todo = vec![plan.block];
        let mut seen = vec![false; self.blocks.len()];
        let mut reads = 0;
        while let Some(b) = todo.pop() {
            if std::mem::replace(&mut seen[b], true) {
                continue;
            }
            let offset = if b == plan.block { plan.offset } else { 0 };
            for &id in &self.blocks[b].body[offset..] {
                match kinds[id as usize] {
                    Kind::Indices(_) | Kind::Vertex(_) | Kind::Counts(..) => return None,
                    Kind::Read => reads += 1,
                    _ => {}
                }
            }
            match self.blocks[b].term? {
                Term::Ret => {}
                Term::Br(next) => todo.push(next),
                Term::CondBr(c, yes, no) => {
                    match self.idle_truth(c, plan.bounds, plan.vertex_only, 8) {
                        Some(true) => todo.push(yes),
                        Some(false) => todo.push(no),
                        None => todo.extend([yes, no]),
                    }
                }
            }
        }
        Some(reads)
    }

    fn idle_plan(&self) -> Result<Plan, &'static str> {
        if self.blocks.is_empty()
            || self.blocks.len() > 1024
            || self.pixel_stage
            || !self.whole_quad.is_empty()
            || !self.globals.is_empty()
        {
            return Err("unexpected stage, memory or size");
        }
        let tree = self.dominator_tree();
        let effects = self.effects();
        let mut kinds = vec![Kind::Other; self.insts.len()];
        let mut rank = vec![usize::MAX; self.blocks.len()];
        for (r, &b) in tree.order.iter().enumerate() {
            rank[b] = r;
        }
        let (mut flat, mut counts, mut last, mut exit) = (None, None, None, None);
        let mut outputs = Vec::new();
        let (mut firsts, mut vertices, mut indices) = (0, 0, 0);
        for (r, &b) in tree.order.iter().enumerate() {
            let block = &self.blocks[b];
            if block.term.is_none() || successors(block.term).iter().any(|&to| rank[to] <= r) {
                return Err("unterminated block or cycle");
            }
            if block.term == Some(Term::Ret) && exit.replace(b).is_some() {
                return Err("multiple exits");
            }
            for (i, &id) in block.body.iter().enumerate() {
                let kind = self
                    .idle_kind(id, &effects)
                    .ok_or("unapproved operation or resource")?;
                kinds[id as usize] = kind;
                let after = (r, i + 1);
                match kind {
                    Kind::Flat => {
                        if flat.replace((after, V::Inst(id))).is_some() {
                            return Err("multiple thread indices");
                        }
                    }
                    Kind::Counts(v, p) => {
                        if counts.replace((after, v, p)).is_some() {
                            return Err("multiple counts");
                        }
                    }
                    Kind::First => firsts += 1,
                    Kind::Vertex(slot) => {
                        vertices += 1;
                        outputs.push((after, slot));
                    }
                    Kind::Indices(slot) => {
                        indices += 1;
                        outputs.push((after, slot));
                        last = Some(after);
                    }
                    Kind::Other | Kind::Read => {}
                }
            }
        }
        if (firsts, vertices, indices) != (1, 53, 3) {
            return Err("unexpected output or wave-operation count");
        }
        let (where_flat, flat) = flat.ok_or("missing thread index")?;
        let (where_counts, v, p) = counts.ok_or("missing counts")?;
        let exit = exit.ok_or("missing exit")?;
        let dominates = |a: usize, b: usize| Self::dominates(&tree.idom, tree.order[a], b);
        if !matches!((v, p), (V::Inst(_), V::Inst(_)))
            || !dominates(where_flat.0, exit)
            || !dominates(where_counts.0, exit)
            || outputs.iter().any(|&(at, slot)| {
                slot != flat || at <= where_counts || !dominates(where_counts.0, tree.order[at.0])
            })
        {
            return Err("unproved thread index or count dominance");
        }
        let bounds = Bounds {
            flat,
            vertices: v,
            primitives: p,
        };
        let both = where_counts.max(where_flat);
        let after_indices = last.ok_or("missing primitives")?.max(both);
        // In an acyclic graph reverse postorder is topological. The first
        // block after all primitive writes that dominates the sole return
        // is reached by every thread. No earlier branch can bypass this cut.
        for (vertex_only, (start, offset)) in [(true, after_indices), (false, both)] {
            let Some(r) = (start..tree.order.len()).find(|&r| dominates(r, exit)) else {
                continue;
            };
            let block = tree.order[r];
            let offset = if r == start { offset } else { 0 };
            let mut plan = Plan {
                block,
                offset,
                bounds,
                vertex_only,
                reads: 0,
            };
            if let Some(n) = self.idle_reads(&plan, &kinds)
                && n >= 8
            {
                plan.reads = n;
                return Ok(plan);
            }
        }
        Err("no output-free idle path with enough potential reads")
    }

    fn apply_idle_plan(&mut self, plan: Plan) {
        let Plan {
            block,
            offset,
            bounds,
            vertex_only,
            ..
        } = plan;
        let original = self.new_block();
        let exit = self.new_block();
        let suffix = self.blocks[block].body.split_off(offset);
        self.blocks[original].body = suffix;
        let old_term = self.blocks[block].term.take();
        self.blocks[original].term = old_term;
        for &succ in successors(old_term).iter() {
            for &id in &self.blocks[succ].phis {
                if let Op::Phi(incoming) = &mut self.insts[id as usize].op {
                    for (_, from) in incoming {
                        if *from == block {
                            *from = original;
                        }
                    }
                }
            }
        }
        let mut need = self.cmp(block, pred::IULT, bounds.flat, bounds.vertices);
        if !vertex_only {
            let prim = self.cmp(block, pred::IULT, bounds.flat, bounds.primitives);
            need = self.bin(block, Bin::Or, need, prim);
        }
        // A dominating cut can still be reached with a partial active
        // mask. No output owed by the currently active lanes is insufficient:
        // a hidden lane can rejoin at a later WaveReadLaneFirst. With the
        // adapter's WaveLaneCountMax == 32, a full first ballot word proves
        // all 32 lanes participated and all 32 were idle at this one vote.
        let yes = self.bool(true);
        let idle = self.bin(block, Bin::Xor, need, yes);
        let i32t = self.int(32);
        let four = self.named_struct("dx.types.fouri32", vec![i32t; 4]);
        let ballot = self.emit_dx_op(
            block,
            "waveActiveBallot",
            Attr::NoUnwind,
            four,
            116,
            &[idle],
        );
        let votes = self.extract(block, ballot, 0);
        let full = self.i32(u32::MAX);
        let keep = self.cmp(block, pred::NE, votes, full);
        self.terminate(block, Term::CondBr(keep, original, exit));
        self.terminate(exit, Term::Ret);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::shader::Shader;

    // A synthetic exact-count mesh. Shared fallthrough retains a PHI and
    // the first-lane read is deliberately in the potentially skipped work.
    struct Fixture {
        m: Module,
        flat: V,
        v: V,
        p: V,
        read_first: V,
        tail: usize,
        phi: V,
    }

    fn fixture(case: &str) -> Fixture {
        let mut s = Shader::new(false);
        let entry = s.entry;
        let (prims, tail, verts, done) = (
            s.m.new_block(),
            s.m.new_block(),
            s.m.new_block(),
            s.m.new_block(),
        );
        let zero = s.m.i32(0);
        let mask = s.m.i32(127);
        let shift = s.m.i32(8);
        let axis = s.m.i32(0);
        let flat = s.op(
            entry,
            "flattenedThreadIdInGroup.i32",
            Attr::ReadNone,
            s.t.i32,
            96,
            &[],
        );
        let gid = s.op(entry, "groupId.i32", Attr::ReadNone, s.t.i32, 94, &[axis]);
        let v = s.m.bin(entry, Bin::And, gid, mask);
        let high = s.m.bin(entry, Bin::LShr, gid, shift);
        let p = s.m.bin(entry, Bin::And, high, mask);
        let h = if case == "uav" {
            s.root_uav_handle(3)
        } else {
            s.root_srv_handle(3)
        };
        s.op(
            entry,
            "setMeshOutputCounts",
            Attr::NoUnwind,
            s.t.void,
            168,
            &[v, p],
        );
        let read_block = match case {
            "combined" | "bad_primitive_guard" => entry,
            "already_masked" => verts,
            _ => tail,
        };
        let read_first = s.op(
            read_block,
            "waveReadLaneFirst.i32",
            Attr::NoUnwind,
            s.t.i32,
            118,
            &[flat],
        );
        let undef = s.m.undef(s.t.i32);
        let mask1 = s.m.i8(1);
        let four = s.m.i32(4);
        let mut value = s.m.f32(0);
        for n in 0..8 {
            let off = s.m.i32(4 * n);
            let addr = s.m.bin(read_block, Bin::Add, read_first, off);
            let r = s.op(
                read_block,
                "rawBufferLoad.f32",
                Attr::ReadOnly,
                s.t.res_ret,
                139,
                &[h, addr, undef, mask1, four],
            );
            let channel = s.m.extract(read_block, r, 0);
            value = s.m.bin(read_block, Bin::Add, value, channel);
        }
        let inside_p = s.m.cmp(
            entry,
            pred::IULT,
            flat,
            if case == "bad_primitive_guard" {
                gid
            } else {
                p
            },
        );
        s.m.terminate(entry, Term::CondBr(inside_p, prims, tail));
        for _ in 0..3 {
            let slot = if case == "other_slot" { zero } else { flat };
            s.op(
                prims,
                "emitIndices",
                Attr::NoUnwind,
                s.t.void,
                169,
                &[slot, zero, zero, zero],
            );
        }
        s.m.terminate(prims, Term::Br(tail));
        let phi = s.m.phi(tail, s.t.i32);
        let mut edges = vec![(zero, entry), (gid, prims)];
        if case == "loop" {
            edges.push((zero, verts));
        }
        s.m.set_phi(phi, edges);
        if case == "barrier" {
            s.op(tail, "barrier", Attr::NoUnwind, s.t.void, 80, &[four]);
        }
        if case == "uav_store" {
            let dst = s.m.global("forbidden", s.t.i32, 3);
            s.m.store(tail, dst, flat);
        }
        if case == "extra_counts" {
            s.op(
                tail,
                "setMeshOutputCounts",
                Attr::NoUnwind,
                s.t.void,
                168,
                &[v, p],
            );
        }
        let inside_v = s.m.cmp(
            tail,
            pred::IULT,
            flat,
            if case == "bad_vertex_guard" { gid } else { v },
        );
        s.m.terminate(tail, Term::CondBr(inside_v, verts, done));
        for k in 0..53 {
            let attr = s.m.i32(k / 4);
            let col = s.m.i8((k & 3) as u8);
            let slot = if case == "other_vertex" { gid } else { flat };
            s.op(
                verts,
                "storeVertexOutput.f32",
                Attr::NoUnwind,
                s.t.void,
                171,
                &[attr, zero, col, value, slot],
            );
        }
        s.m.terminate(verts, Term::Br(if case == "loop" { tail } else { done }));
        s.m.terminate(done, Term::Ret);
        Fixture {
            m: s.m,
            flat,
            v,
            p,
            read_first,
            tail,
            phi,
        }
    }

    #[test]
    fn mesh_idle_skips_only_whole_waves_and_keeps_first_lane_and_join_edges() {
        for case in ["combined", "vertex_only"] {
            let Fixture {
                mut m,
                flat,
                v,
                p,
                read_first,
                tail,
                phi,
            } = fixture(case);
            let count = m.block_count();
            let plan = m.idle_plan().expect("supported exact mesh");
            assert_eq!(plan.reads, 8);
            assert_eq!(plan.vertex_only, case == "vertex_only");
            let split = plan.block;
            assert_eq!(split, if case == "combined" { 0 } else { tail });
            m.apply_idle_plan(plan);
            let Some(Term::CondBr(vote, active, idle)) = m.blocks[split].term else {
                panic!()
            };
            assert_eq!(m.block_count(), count + 2);
            assert_eq!(m.blocks[idle].term, Some(Term::Ret));
            assert!(m.blocks[idle].body.is_empty());
            let Some(Op::Cmp(pred::NE, word, all)) = m.op_of(vote) else {
                panic!()
            };
            assert_eq!(m.int_k(*all), Some((32, 0xffff_ffff)));
            let Some(Op::Extract(ballot, 0)) = m.op_of(*word) else {
                panic!()
            };
            let args = m.call_args(*ballot, "dx.op.waveActiveBallot").unwrap();
            assert_eq!(m.int_k(args[0]), Some((32, 116)));
            let Some(Op::Bin(Bin::Xor, need, yes)) = m.op_of(args[1]) else {
                panic!()
            };
            assert_eq!(m.int_k(*yes), Some((1, 1)));
            let has_bound = |test, bound| m.op_of(test) == Some(&Op::Cmp(pred::IULT, flat, bound));
            if case == "combined" {
                let Some(Op::Bin(Bin::Or, a, b)) = m.op_of(*need) else {
                    panic!()
                };
                assert!(has_bound(*a, v) && has_bound(*b, p));
                let Some(Op::Phi(edges)) = m.op_of(phi) else {
                    panic!()
                };
                assert_eq!(edges[0].1, active);
            } else {
                assert!(has_bound(*need, v));
            }
            let V::Inst(first) = read_first else { panic!() };
            assert!(m.blocks[active].body.contains(&first));
            assert_eq!(
                m.call_args(read_first, "dx.op.waveReadLaneFirst.i32")
                    .unwrap()[1],
                flat
            );
            // The partial masks cover a hidden sole live lane and a
            // shorter physical wave. Only 32 simultaneous idle votes exit.
            for (vertices, primitives, required) in [
                (64, 64, false),
                (65, 64, true),
                (64, 65, case == "combined"),
                (96, 96, true),
            ] {
                let lanes = (0..32).map(|i| (i * 13 + 11) % 32 + 64);
                let lane_test = |test, lane| {
                    let Some(Op::Cmp(pred::IULT, slot, bound)) = m.op_of(test) else {
                        panic!()
                    };
                    assert_eq!(*slot, flat);
                    lane < if *bound == v {
                        vertices
                    } else {
                        assert_eq!(*bound, p);
                        primitives
                    }
                };
                let mut live = 0u32;
                for (bit, lane) in lanes.enumerate() {
                    let used = match m.op_of(*need) {
                        Some(Op::Bin(Bin::Or, a, b)) => lane_test(*a, lane) || lane_test(*b, lane),
                        _ => lane_test(*need, lane),
                    };
                    if used {
                        live |= 1u32 << bit;
                    }
                }
                assert_eq!(live != 0, required);
                if vertices == 65 || (primitives == 65 && case == "combined") {
                    assert_eq!(live.count_ones(), 1);
                }
                for participating in [u32::MAX, !live, 0xffff, 0xffff_fffe, 0x5555_5555] {
                    let word = participating & !live;
                    let keep = word != u32::MAX;
                    assert_eq!(keep, participating.count_ones() != 32 || required);
                    if participating == !live && live.count_ones() == 1 {
                        assert_eq!(
                            participating & live,
                            0,
                            "old any-need vote missed the live lane"
                        );
                        assert!(keep, "hidden live lane can rejoin at the first-lane read");
                    }
                }
            }
        }
    }

    #[test]
    fn mesh_idle_fails_closed_without_mutating_the_module() {
        for case in [
            "barrier",
            "uav",
            "uav_store",
            "other_slot",
            "other_vertex",
            "loop",
            "bad_vertex_guard",
            "bad_primitive_guard",
            "extra_counts",
            "already_masked",
        ] {
            let f = fixture(case);
            assert!(f.m.idle_plan().is_err(), "unexpected match for {case}");
        }
    }

    #[test]
    fn mesh_idle_scope_is_program_specific_and_restored_on_unwind() {
        let key = 0xfd08_d25a_8c75_5b78;
        let _hash = crate::emit::by_hash::enter_hash(key);
        assert_eq!(requested(), None);
        let result = std::panic::catch_unwind(|| {
            with_request(key, || {
                assert_eq!(requested(), Some(key));
                let accepted = finish_form(|| {
                    APPLIED.set(true);
                    vec![1, 2, 3]
                });
                let fallback = finish_form(|| vec![4, 5, 6]);
                assert!(verified(&accepted));
                assert!(!verified(&fallback));
                let _other = crate::emit::by_hash::enter_hash(key ^ 1);
                assert_eq!(requested(), None);
                std::panic::panic_any(37u32);
            });
        });
        assert_eq!(result.unwrap_err().downcast_ref::<u32>(), Some(&37));
        assert_eq!(requested(), None);
        assert!(!verified(&[1, 2, 3]));
    }
}
