//! Isolated timing pass for reusing nearby immutable integer reads.
//! No new load, widened mask, relocated instruction or control-flow edge.

use super::{DEAD, FIXED, Module, REUSE};
use crate::emit::{self, HwStage};
use std::cell::Cell;

thread_local! {
    static REQUEST: Cell<Option<(u64, HwStage)>> = const { Cell::new(None) };
    static IN_FORM: Cell<bool> = const { Cell::new(false) };
    static APPLIED: Cell<bool> = const { Cell::new(false) };
    static RESULT: Cell<Option<[u8; 32]>> = const { Cell::new(None) };
}

pub(in crate::emit) fn busy() -> bool {
    REQUEST.get().is_some()
}

pub(in crate::emit) fn requested(stage: HwStage) -> bool {
    REQUEST.get().is_some_and(|(id, expected)| {
        id != 0
            && stage == expected
            && matches!(stage, HwStage::Cs | HwStage::Ms)
            && emit::by_hash::current_hash() == id
    })
}

pub(in crate::emit) fn with_request<T>(id: u64, stage: HwStage, f: impl FnOnce() -> T) -> T {
    crate::with_translation_setting(&REQUEST, Some((id, stage)), || {
        crate::with_translation_setting(&RESULT, None, f)
    })
}

// A successful but abandoned emission must never certify a later fallback.
pub(in crate::emit) fn finish_form(f: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
    crate::with_translation_setting(&IN_FORM, true, || {
        crate::with_translation_setting(&APPLIED, false, || {
            let code = f();
            if APPLIED.get() {
                RESULT.set(Some(*blake3::hash(&code).as_bytes()));
            }
            code
        })
    })
}

pub(in crate::emit) fn verified(code: &[u8]) -> bool {
    busy()
        && RESULT
            .get()
            .is_some_and(|digest| &digest == blake3::hash(code).as_bytes())
}

fn active() -> bool {
    IN_FORM.get()
        && REQUEST.get().is_some_and(|(_, stage)| requested(stage))
        && emit::supports_mesh_timing()
        && !super::mesh_idle::busy()
        && !emit::by_hash::tap_trial_active()
}

pub(in crate::emit) fn apply(m: &mut Module, passes: u32) {
    let required = DEAD | REUSE | FIXED;
    if active()
        && passes & required == required
        && !m.pixel_stage
        && m.idle_mesh_program == 0
        && reuse(m) != 0
    {
        APPLIED.set(true);
    }
}

use super::{Bin, Effect, FxHashMap, Op, ROOT_CBV_SPACE, SLOT_TABLES, USER_DATA_SPACE, V};

const MAX_GAP: usize = 288;
const MAX_WORDS: u8 = 8;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Row {
        func: u32,
        handle: V,
        row: V,
    },
    Table {
        func: u32,
        handle: V,
        base: V,
        offset: u32,
    },
}

struct Read {
    block: usize,
    epoch: usize,
    at: usize,
    end: usize,
    lanes: [Option<u32>; 4],
}

// The base must be the same SSA dword in both uses. Compare the exact two
// shifts and the offset after them. In particular, never move an addition
// through a shift and never infer equivalence from unsigned bounds alone.
fn address(m: &Module, at: V) -> Option<(V, u32, Vec<u32>)> {
    let mut chain = Vec::with_capacity(3);
    let V::Inst(first) = at else { return None };
    let (bytes, offset) = match *m.op_of(at)? {
        Op::Bin(Bin::Add, bytes, k) => {
            let (32, k) = m.int_k(k)? else { return None };
            if k % 4 != 0 || k >= 0x10_0000 {
                return None;
            }
            chain.push(first);
            (bytes, k as u32)
        }
        _ => (at, 0),
    };
    let (V::Inst(shl), &Op::Bin(Bin::Shl, index, two)) = (bytes, m.op_of(bytes)?) else {
        return None;
    };
    let (V::Inst(lshr), &Op::Bin(Bin::LShr, base, five)) = (index, m.op_of(index)?) else {
        return None;
    };
    if m.int_k(two) != Some((32, 2)) || m.int_k(five) != Some((32, 5)) {
        return None;
    }
    let &Op::Extract(row, 0..=3) = m.op_of(base)? else {
        return None;
    };
    let [_, h, _] = m.call_args(row, "dx.op.cbufferLoadLegacy.i32")? else {
        return None;
    };
    if m.singleton_binding(*h) != Some((0, u64::from(USER_DATA_SPACE), 2)) {
        return None;
    }
    chain.extend([shl, lshr]);
    Some((base, offset, chain))
}

fn key(m: &Module, id: u32) -> Option<(Key, Vec<u32>)> {
    let Op::Call(f, args) = &m.insts[id as usize].op else {
        return None;
    };
    match (m.funcs[*f as usize].name.as_str(), args.as_slice()) {
        ("dx.op.cbufferLoadLegacy.i32", &[op, handle, row]) => {
            let (_, space, class) = m.singleton_binding(handle)?;
            if m.int_k(op) != Some((32, 59))
                || space != u64::from(ROOT_CBV_SPACE)
                || class != 2
                || !matches!(m.int_k(row), Some((32, 0..=4095)))
            {
                return None;
            }
            Some((
                Key::Row {
                    func: *f,
                    handle,
                    row,
                },
                Vec::new(),
            ))
        }
        ("dx.op.rawBufferLoad.i32", &[op, handle, at, element, mask, align]) => {
            if m.int_k(op) != Some((32, 139))
                || m.host_table_slot(handle) != Some(SLOT_TABLES)
                || !m.is_host_table_read(id)
                || !m.undef_value(element)
                || m.int_k(mask) != Some((8, 1))
                || m.int_k(align) != Some((32, 4))
            {
                return None;
            }
            let (base, offset, chain) = address(m, at)?;
            Some((
                Key::Table {
                    func: *f,
                    handle,
                    base,
                    offset,
                },
                chain,
            ))
        }
        _ => None,
    }
}

// Every use must extract a unique existing i32 lane in this very block.
// Status, aggregate uses, non-uniform heap indices and untracked uses fail
// closed. A later load is removed only when all its lanes already exist.
fn projections(
    m: &Module,
    tail: &[u32],
    read: u32,
    uses: &[u32],
    index_kinds: &[u8],
    table: bool,
) -> Option<([Option<u32>; 4], usize)> {
    let mut lanes = [None; 4];
    let mut left = uses[read as usize];
    let max = if table { 1 } else { 4 };
    if left == 0 || left > max {
        return None;
    }
    for (pos, &i) in tail.iter().take(MAX_GAP).enumerate() {
        let inst = &m.insts[i as usize];
        let Op::Extract(V::Inst(src), lane) = inst.op else {
            continue;
        };
        if src != read {
            continue;
        }
        if lane >= max
            || m.int_bits(inst.ty) != Some(32)
            || index_kinds[i as usize] != 0
            || lanes[lane as usize].replace(i).is_some()
        {
            return None;
        }
        left -= 1;
        if left == 0 {
            return Some((lanes, pos + 1));
        }
    }
    None
}

// Like memory_regions, with wave and derivative operations also cutting
// the region. A join inherits an epoch only from unanimous predecessors.
// A backedge that has not been walked starts a new epoch at the loop head.
fn reuse(m: &mut Module) -> usize {
    if m.blocks.is_empty() {
        return 0;
    }
    let tree = m.dominator_tree();
    let depth = m.loop_depths(&tree);
    let effects = m.effects();
    let uses = m.instruction_uses();
    let kinds = m.heap_index_kinds();
    let mut exit = vec![None; m.blocks.len()];
    let mut seen: FxHashMap<Key, Vec<Read>> = FxHashMap::default();
    let mut replace = vec![None; m.insts.len()];
    let mut remove = vec![false; m.insts.len()];
    let mut pressure = vec![0u8; m.insts.len() + m.blocks.len() + 1];
    let mut pos = 0usize;
    let mut saved = 0;
    for &b in &tree.order {
        let mut epoch = b;
        if let Some((&p, rest)) = tree.preds[b].split_first()
            && let Some(old) = exit[p]
            && rest.iter().all(|&q| exit[q] == Some(old))
        {
            epoch = old;
        }
        let block = &m.blocks[b];
        pos += block.phis.len() + 1;
        for (n, &id) in block.body.iter().enumerate() {
            let at = pos;
            pos += 1;
            match m.class(&effects, id) {
                Effect::Writes | Effect::Lanes => {
                    epoch = m.blocks.len() + id as usize;
                    continue;
                }
                Effect::Reads => continue,
                Effect::Pure => {}
            }
            let Some((kind, chain)) = key(m, id) else {
                continue;
            };
            let Some((lanes, span)) = projections(
                m,
                &block.body[n + 1..],
                id,
                &uses,
                &kinds,
                matches!(kind, Key::Table { .. }),
            ) else {
                continue;
            };
            let end = at + span;
            let words = lanes.iter().flatten().count() as u8;
            let list = seen.entry(kind).or_default();
            let source = list
                .iter()
                .rev()
                .take_while(|r| end - r.at <= MAX_GAP)
                .find(|r| {
                    r.epoch == epoch
                        && r.block != b
                        && r.end < at
                        && depth[r.block] == depth[b]
                        && Module::dominates(&tree.idom, r.block, b)
                        && lanes
                            .iter()
                            .zip(r.lanes)
                            .all(|(new, old)| new.is_none() || old.is_some())
                        && pressure[r.at..=end]
                            .iter()
                            .all(|&charge| charge + words <= MAX_WORDS)
                });
            let Some(source) = source else {
                list.push(Read {
                    block: b,
                    epoch,
                    at,
                    end,
                    lanes,
                });
                continue;
            };
            // Only retained reads enter seen. Neither a removed row nor
            // one of its projections can become a transitive source.
            for slot in &mut pressure[source.at..=end] {
                *slot += words;
            }
            for (new, old) in lanes.into_iter().zip(source.lanes) {
                if let (Some(new), Some(old)) = (new, old) {
                    replace[new as usize] = Some(V::Inst(old));
                    remove[new as usize] = true;
                }
            }
            remove[id as usize] = true;
            // Delete only the now-unused private address prefix, stopping
            // before any shared arithmetic. No general DCE or later CSE.
            for i in chain {
                if uses[i as usize] != 1 {
                    break;
                }
                remove[i as usize] = true;
            }
            saved += 1;
        }
        exit[b] = Some(epoch);
    }
    if saved == 0 {
        return 0;
    }
    let peak = m.compute_liveness_info(&tree).5;
    let before = (m.blocks.clone(), m.insts.clone());
    for b in &mut m.blocks {
        b.body.retain(|&i| !remove[i as usize]);
    }
    m.rewrite_values(&replace);
    // The range charge is a cheap preliminary bound. Recompute actual
    // scalar SSA liveness over all CFG edges before accepting this form.
    let after = m.compute_liveness_info(&tree).5;
    if after > peak + 2 {
        (m.blocks, m.insts) = before;
        return 0;
    }
    saved
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::bitcode::{Attr, Bin, Op, Term, V, pred};
    use crate::emit::shader::{SLOT_TABLES, Shader};

    struct Fixture {
        m: Module,
        original: V,
        duplicate: V,
        start: usize,
        end: usize,
    }

    fn fixture(table: bool, case: &str) -> Fixture {
        let mut s = Shader::new(false);
        let entry = s.entry;
        let (head, side, join, done) = (
            s.m.new_block(),
            s.m.new_block(),
            s.m.new_block(),
            s.m.new_block(),
        );
        let h = if !table {
            s.root_cbv_handle(128)
        } else {
            match case {
                "uav" => s.root_uav_handle(SLOT_TABLES),
                "other_srv" => s.root_srv_handle(7),
                _ => s.root_srv_handle(SLOT_TABLES),
            }
        };
        let other = s.root_cbv_handle(129);
        let user = s.user_data_handle();
        let zero = s.m.i32(0);
        let group = s.op(entry, "groupId.i32", Attr::ReadNone, s.t.i32, 94, &[zero]);
        let data = s.op(
            entry,
            "cbufferLoadLegacy.i32",
            Attr::ReadOnly,
            s.t.cbuf_ret,
            59,
            &[user, zero],
        );
        let base = s.m.extract(entry, data, 1);
        let other_base = s.m.extract(entry, data, 2);
        let cond = s.m.cmp(entry, pred::NE, group, zero);
        let sink = s.m.global("result", s.t.i32, 3);
        s.m.terminate(entry, Term::Br(head));
        let get = |s: &mut Shader, block: usize, second: bool| {
            let row = if case == "dynamic" {
                group
            } else {
                s.m.i32(if second && case == "row" { 4 } else { 3 })
            };
            let read = if table {
                let ptr = if second && case == "base" {
                    other_base
                } else {
                    base
                };
                let shift = s.m.i32(if second && case == "shift" { 4 } else { 5 });
                let two = s.m.i32(2);
                let index = s.m.bin(block, Bin::LShr, ptr, shift);
                let bytes = s.m.bin(block, Bin::Shl, index, two);
                if case == "shared_address" {
                    s.m.bin(block, Bin::Xor, bytes, group);
                }
                let offset = s.m.i32(if second && case == "offset" { 24 } else { 20 });
                let at = s.m.bin(block, Bin::Add, bytes, offset);
                let element = if case == "structured" {
                    zero
                } else {
                    s.m.undef(s.t.i32)
                };
                let mask = s.m.i8(if case == "mask" { 3 } else { 1 });
                let align = s.m.i32(4);
                let ty = s.m.named_struct("dx.types.ResRet.i32", vec![s.t.i32; 5]);
                let read = s.op(
                    block,
                    "rawBufferLoad.i32",
                    Attr::ReadOnly,
                    ty,
                    139,
                    &[h, at, element, mask, align],
                );
                // Shader::op inserts a safety UMin. This pass sees the IR
                // after integer simplification. Only model that form when
                // the normal simplifier proves it safe to remove the clamp.
                if case != "guarded" {
                    let V::Inst(load) = read else { unreachable!() };
                    let Op::Call(_, args) = &s.m.insts[load as usize].op else {
                        unreachable!()
                    };
                    let V::Inst(guard) = args[2] else {
                        unreachable!()
                    };
                    assert_eq!(
                        s.m.umin_limit(&s.m.insts[guard as usize].op),
                        Some((at, 0x7fff_ffc0))
                    );
                    assert_eq!(s.m.simplify_integer(guard, &mut false), Some(at));
                    let Op::Call(_, args) = &mut s.m.insts[load as usize].op else {
                        unreachable!()
                    };
                    args[2] = at;
                    s.m.blocks[block].body.retain(|&x| x != guard);
                }
                read
            } else {
                let handle = if second && case == "other_cbv" {
                    other
                } else {
                    h
                };
                s.op(
                    block,
                    "cbufferLoadLegacy.i32",
                    Attr::ReadOnly,
                    s.t.cbuf_ret,
                    59,
                    &[handle, row],
                )
            };
            if second && case == "aggregate" {
                let _ = s.m.extract(block, read, if table { 4 } else { 1 });
            }
            let lane = if second && case == "lane" { 2 } else { 0 };
            s.m.extract(block, read, lane)
        };
        let start = if case == "sibling" { side } else { head };
        let original = get(&mut s, start, false);
        let _first_use = s.m.bin(start, Bin::Xor, group, original);
        s.m.terminate(head, Term::CondBr(cond, side, join));
        match case {
            "barrier" => {
                let mode = s.m.i32(9);
                s.op(side, "barrier", Attr::NoUnwind, s.t.void, 80, &[mode]);
            }
            "wave" => {
                s.op(
                    side,
                    "waveReadLaneFirst.i32",
                    Attr::NoUnwind,
                    s.t.i32,
                    118,
                    &[group],
                );
            }
            "store" => s.m.store(side, sink, group),
            "far" => {
                let mut sum = group;
                for _ in 0..300 {
                    sum = s.m.bin(side, Bin::Add, sum, group);
                }
            }
            _ => {}
        }
        s.m.terminate(side, Term::Br(join));
        let duplicate = get(&mut s, join, true);
        s.m.store(join, sink, duplicate);
        let term = match case {
            "loop_entry" => Term::CondBr(cond, join, done),
            "loop_body" => Term::CondBr(cond, head, done),
            _ => Term::Br(done),
        };
        s.m.terminate(join, term);
        s.m.terminate(done, Term::Ret);
        Fixture {
            m: s.m,
            original,
            duplicate,
            start,
            end: join,
        }
    }

    fn snapshot(m: &Module) -> Vec<(Vec<(u32, Op)>, Option<Term>)> {
        m.blocks
            .iter()
            .map(|b| {
                let body = b
                    .phis
                    .iter()
                    .chain(&b.body)
                    .map(|&id| (id, m.insts[id as usize].op.clone()))
                    .collect();
                (body, b.term)
            })
            .collect()
    }

    #[test]
    fn broad_reuses_only_the_preexisting_dominating_word() {
        for table in [false, true] {
            for case in ["plain", "loop_body"] {
                let mut f = fixture(table, case);
                let before = snapshot(&f.m);
                assert_eq!(reuse(&mut f.m), 1, "table={table}, case={case}");
                let after = snapshot(&f.m);
                assert_eq!(after[f.start], before[f.start]);
                assert!(before.iter().zip(&after).all(|(a, b)| a.1 == b.1));
                let result = after[f.end].0.last().unwrap();
                assert!(matches!(result.1, Op::Store(_, v) if v == f.original));
                assert!(
                    !after[f.end]
                        .0
                        .iter()
                        .any(|(id, _)| V::Inst(*id) == f.duplicate)
                );
                assert_eq!(
                    before[f.end].0.len() - after[f.end].0.len(),
                    if table { 5 } else { 2 }
                );
                assert_eq!(reuse(&mut f.m), 0);
            }
        }
    }

    #[test]
    fn broad_keeps_an_address_used_by_another_instruction() {
        let mut f = fixture(true, "shared_address");
        let before = snapshot(&f.m);
        assert_eq!(reuse(&mut f.m), 1);
        let after = snapshot(&f.m);
        assert_eq!(before[f.end].0.len() - after[f.end].0.len(), 3);
        assert_eq!(before[f.end].0[..3], after[f.end].0[..3]);
    }

    #[test]
    fn broad_shares_the_same_three_components_of_a_literal_row() {
        let mut s = Shader::new(false);
        let first = s.entry;
        let next = s.m.new_block();
        let h = s.root_cbv_handle(129);
        let k = s.m.i32(149);
        let dest = s.m.global("result", s.t.i32, 3);
        let mut words = Vec::new();
        for b in [first, next] {
            let row = s.op(
                b,
                "cbufferLoadLegacy.i32",
                Attr::ReadOnly,
                s.t.cbuf_ret,
                59,
                &[h, k],
            );
            let lanes = [0, 1, 2].map(|lane| s.m.extract(b, row, lane));
            words.push(lanes);
        }
        s.m.terminate(first, Term::Br(next));
        for (old, new) in words[0].into_iter().zip(words[1]) {
            let x = s.m.bin(next, Bin::Xor, old, new);
            s.m.store(next, dest, x);
        }
        s.m.terminate(next, Term::Ret);
        assert_eq!(reuse(&mut s.m), 1);
        let body = &s.m.blocks[next].body;
        assert_eq!(body.len(), 6);
        for (&x, pair) in words[0].iter().zip(body.chunks_exact(2)) {
            assert_eq!(s.m.insts[pair[0] as usize].op, Op::Bin(Bin::Xor, x, x));
            assert_eq!(
                s.m.insts[pair[1] as usize].op,
                Op::Store(dest, V::Inst(pair[0]))
            );
        }
    }

    #[test]
    fn broad_keeps_siblings_effects_loop_boundaries_and_different_inputs() {
        for table in [false, true] {
            let all = [
                "sibling",
                "far",
                "loop_entry",
                "barrier",
                "store",
                "wave",
                "aggregate",
            ];
            let specific: &[&str] = if table {
                &[
                    "uav",
                    "guarded",
                    "other_srv",
                    "base",
                    "offset",
                    "shift",
                    "structured",
                    "mask",
                ]
            } else {
                &["dynamic", "row", "lane", "other_cbv"]
            };
            for &case in all.iter().chain(specific) {
                let mut f = fixture(table, case);
                let before = snapshot(&f.m);
                assert_eq!(reuse(&mut f.m), 0, "table={table}, case={case}");
                assert_eq!(snapshot(&f.m), before);
            }
        }
    }

    #[test]
    fn broad_scope_does_not_leak_across_stages_hashes_fallbacks_or_unwind() {
        let id = 37;
        let _hash = emit::by_hash::enter_hash(id);
        assert!(!busy());
        let unwind = std::panic::catch_unwind(|| {
            with_request(id, HwStage::Cs, || {
                assert!(requested(HwStage::Cs));
                assert!(!requested(HwStage::Ms));
                let accepted = finish_form(|| {
                    APPLIED.set(true);
                    vec![1, 2, 3]
                });
                let fallback = finish_form(|| vec![4, 5, 6]);
                assert!(verified(&accepted));
                assert!(!verified(&fallback));
                let _other = emit::by_hash::enter_hash(id + 1);
                assert!(!requested(HwStage::Cs));
                std::panic::panic_any(17u32);
            });
        });
        assert_eq!(unwind.unwrap_err().downcast_ref::<u32>(), Some(&17));
        assert!(!busy());
        assert!(!verified(&[1, 2, 3]));
    }
}
