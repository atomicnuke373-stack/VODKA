//! Uncached pixel alternatives captured after all ordinary passes. Translation
//! still returns the control bytes inside each trial. Both words need a live
//! draw proof. The existing zero-word and new bit-30 forms are disjoint.
use super::{Bin, Const, Module, Op, V};
use crate::emit::{self, HostShader, HwStage, MeshExact, RootType, UserData, by_hash};
use std::cell::Cell;

const PS: u64 = 0x2af1_5279_e972_b948;
// The second pin is also used by the explicit promoted-word entry point.
// Its original zero alternative remains confined to offline_pixel19.
const OFFLINE: u64 = 0x19ac_d330_dacc_8f32;
const PROMOTED: u32 = 0x4000_0000;
const OFFLINE_SHIFTS: [usize;15] = [0,2,1,1,0,0,1,1,3,6,1,16,21,28,28];
const OFFLINE_MASKS: [usize;2] = [10,3];
const OFFLINE_COUNT: usize = 122; // 109 right shifts, 13 direct masks

fn offline_pin(dx: &[u8]) -> bool {
    dx.len()==78_883 && dx.starts_with(b"DXBC") && dx[24..28]==78_883u32.to_le_bytes()
        && blake3::Hasher::new().update(&dx[..4]).update(&dx[20..])
            .finalize().to_hex().as_str()=="f9b3b120ea52bdffcb8a79e98129f2460195b5119cd585d221a92588fb53772b"
}

// packed_shifts describes t252, not b0[4].z. Only 2af15 has t252 in
// the final, pinned resource list. Both programs consume the promoted word.
fn table_form(id:u64, packed:bool) -> bool {
    matches!((id,packed),(PS,true)|(OFFLINE,false))
}

fn target() -> u64 {
    PROMOTED_TARGET.get().unwrap_or_else(|| if OFFLINE_SCOPE.get() { OFFLINE } else { PS })
}

const CONTROL: &str = "6ee9892ee5aaf2e2f7631e8869101eee7ed3eb5b542c233377c87804269d6e09";

fn pinned(dx: &[u8]) -> bool {
    dx.len() == 85_661
        && dx.starts_with(b"DXBC")
        && dx[24..28] == 85_661u32.to_le_bytes()
        && blake3::Hasher::new()
            .update(&dx[..4])
            .update(&dx[20..])
            .finalize()
            .to_hex()
            .as_str()
            == CONTROL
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
    promoted: Option<u64>,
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
    static OFFLINE_SCOPE: Cell<bool> = const { Cell::new(false) };
    static PROMOTED_TARGET: Cell<Option<u64>> = const { Cell::new(None) };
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
    let ours = old == Phase::Pending && id == target() && stage == HwStage::Ps;
    PHASE.set(if ours { Phase::Emitting } else { Phase::Nested });
    Some(Emission(old))
}

fn clean() -> bool {
    emit::supports_mesh_timing()
        && emit::mesh_exact() == MeshExact::Live
        && !super::mesh_idle::busy()
        && !super::broad::busy()
}

pub(in crate::emit) fn requested(stage: HwStage, user: &[UserData], packed: bool) -> bool {
    if PHASE.get() != Phase::Emitting {
        return false;
    }
    // Even a retry that takes a fallback path invalidates a previous capture.
    RESULT.set(None);
    stage == HwStage::Ps
        && table_form(target(),packed)
        && layout(user)
        && by_hash::current_hash() == target()
        && by_hash::srv_bias_policy(target()) == Some(by_hash::current_opt_profile())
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
    if let Some(id) = PROMOTED_TARGET.get() {
        // An unrecognized or failed promoted form cannot fall through to
        // either zero-word capture. Compare again on this particular retry.
        if !OFFLINE_SCOPE.get() && by_hash::current_hash() == id && promoted_pin(id, control)
            && let Some(candidate) = serialize(m, parts, rewrite_promoted)
        {
            RESULT.set(Some(Capture {
                control: blake3::hash(control), candidate, promoted: Some(id),
            }));
        }
        return;
    }
    if OFFLINE_SCOPE.get() {
        if by_hash::current_hash() == OFFLINE && offline_pin(control)
            && let Some(candidate) = serialize(m, parts, rewrite_offline)
        {
            RESULT.set(Some(Capture { control: blake3::hash(control), candidate, promoted: None }));
        }
        return;
    }
    if by_hash::current_hash() == PS
        && pinned(control)
        && let Some(candidate) = alternate(m, parts)
    {
        RESULT.set(Some(Capture {
            control: blake3::hash(control),
            candidate,
            promoted: None,
        }));
    }
}

fn selected(control: &[u8]) -> Option<Vec<u8>> {
    let result = RESULT.take()?;
    (result.promoted == PROMOTED_TARGET.get() && result.control == blake3::hash(control))
        .then_some(result.candidate)
}

pub(in crate::emit) fn candidate(container: &[u8], original: &HostShader) -> Option<HostShader> {
    if PHASE.get() != Phase::Idle
        || PROMOTED_TARGET.get().is_some()
        || by_hash::current_hash() != 0
        || original.stage != HwStage::Ps
        || !pinned(&original.dxil)
        || !original.packed_shifts
        || !layout(&original.user_data)
        || original.user_data_dwords() != 20
        || original.root_dwords() != 36
        || !original.root_srvs.contains(&emit::SLOT_TABLES)
        || !emit::lower::srv_bias_context_clean()
        || !clean()
        || emit::key::program_id(container) != PS
        || emit::translation_stage(container).ok()? != HwStage::Ps
    {
        return None;
    }
    by_hash::srv_bias_policy(PS)?;
    let alt = emit::with_postfx_strips(Default::default(), || {
        scoped(|| {
            let fresh = emit::translate(container).ok()?;
            let alt = selected(&fresh.dxil)?;
            emit::trial_mesh::same_original(original, fresh).then_some(alt)
        })?
    })?;
    checked_output(original, alt)
}

// Explicitly offline. A fresh ordinary translation must independently recreate the
// precise control bytes and metadata. No shader registry or pipeline calls this.
pub(in crate::emit) fn offline_candidate(container: &[u8], original: &HostShader) -> Option<HostShader> {
    if PHASE.get()!=Phase::Idle || OFFLINE_SCOPE.get() || PROMOTED_TARGET.get().is_some()
        || by_hash::current_hash()!=0
        || original.stage!=HwStage::Ps || !offline_pin(&original.dxil)
        || !table_form(OFFLINE,original.packed_shifts) || !layout(&original.user_data) || original.user_data_dwords()!=20
        || !(20..=64).contains(&original.root_dwords())
        || original.root_srvs.contains(&emit::SLOT_TABLES)
        || !emit::lower::srv_bias_context_clean() || !clean()
        || emit::key::program_id(container)!=OFFLINE
        || emit::translation_stage(container).ok()?!=HwStage::Ps
    {
        return None;
    }
    by_hash::srv_bias_policy(OFFLINE)?;
    let alt=emit::with_postfx_strips(Default::default(), || {
        crate::with_translation_setting(&OFFLINE_SCOPE,true,|| {
            scoped(|| {
                let fresh=emit::translate(container).ok()?;
                let alt=selected(&fresh.dxil)?;
                emit::trial_mesh::same_original(original,fresh).then_some(alt)
            })?
        })
    })?;
    checked_output(original,alt)
}

fn promoted_pin(id: u64, code: &[u8]) -> bool {
    match id {
        PS => pinned(code),
        OFFLINE => offline_pin(code),
        _ => false,
    }
}

fn promoted_layout(id: u64, user_dwords: u32, cost: u32, packed: bool, table: bool) -> bool {
    user_dwords == 20 && packed == table && table_form(id, packed)
        && match id {
            PS => cost == 36,
            // The final cost, including every table and bundle, must also
            // match the freshly translated control in same_original.
            OFFLINE => (20..=64).contains(&cost),
            _ => false,
        }
}

pub(in crate::emit) fn promoted_candidate(
    container: &[u8], original: &HostShader,
) -> Option<HostShader> {
    if PHASE.get() != Phase::Idle || OFFLINE_SCOPE.get() || PROMOTED_TARGET.get().is_some()
        || by_hash::current_hash() != 0 || original.stage != HwStage::Ps
        || !emit::lower::srv_bias_context_clean() || !clean() || !layout(&original.user_data)
    {
        return None;
    }
    let id = emit::key::program_id(container);
    if !promoted_pin(id, &original.dxil)
        || !promoted_layout(id, original.user_data_dwords(), original.root_dwords(),
            original.packed_shifts, original.root_srvs.contains(&emit::SLOT_TABLES))
        || emit::translation_stage(container).ok()? != HwStage::Ps
    {
        return None;
    }
    by_hash::srv_bias_policy(id)?;
    let alt = emit::with_postfx_strips(Default::default(), || {
        crate::with_translation_setting(&PROMOTED_TARGET, Some(id), || {
            scoped(|| {
                let fresh = emit::translate(container).ok()?;
                let alt = selected(&fresh.dxil)?;
                emit::trial_mesh::same_original(original, fresh).then_some(alt)
            })?
        })
    })?;
    let host = checked_output(original, alt)?;
    // As for the zero path, driver validation is a separate proof.
    let digest = emit::container::hash(host.dxil.get(20..)?);
    (host.dxil.get(4..20)? == digest.as_slice()).then_some(host)
}

fn checked_output(original: &HostShader, alt: Vec<u8>) -> Option<HostShader> {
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
fn alternate(m: &mut Module, parts: &[(&[u8; 4], &[u8])]) -> Option<Vec<u8>> {
    serialize(m, parts, rewrite)
}

fn serialize(
    m: &mut Module, parts: &[(&[u8; 4], &[u8])], edit: fn(&mut Module)->bool,
) -> Option<Vec<u8>> {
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
        || !edit(m)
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

// Match the protected b0 load literally. In particular, [4 + USER_ZERO].z
// may never be recognized as a fixed [4].z, nor as a title CBV. Reuse the
// handle's existing register-zero i32 to avoid changing the constant table.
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

// Expected counts of direct LEFT operands, by shift / 2, and the two
// unshifted masks. No replacement inside CBV loads, address guards, memory
// calls or data-dependent control flow. The original extraction stays put.
const SHIFTS: [usize; 15] = [0, 3, 2, 1, 0, 0, 1, 1, 4, 6, 1, 18, 21, 30, 31];
const MASKS: [usize; 2] = [10, 7];

#[derive(Clone, Copy)]
enum Replacement {
    Zero,
    LastField,
}

fn rewrite(m: &mut Module) -> bool {
    rewrite_exact(m, 136, SHIFTS, MASKS, Replacement::Zero)
}

fn rewrite_offline(m: &mut Module) -> bool {
    rewrite_exact(m, OFFLINE_COUNT, OFFLINE_SHIFTS, OFFLINE_MASKS, Replacement::Zero)
}

fn rewrite_promoted(m: &mut Module) -> bool {
    if OFFLINE_SCOPE.get() { return false; }
    match PROMOTED_TARGET.get() {
        Some(PS) => rewrite_exact(m, 136, SHIFTS, MASKS, Replacement::LastField),
        Some(OFFLINE) => rewrite_exact(
            m, OFFLINE_COUNT, OFFLINE_SHIFTS, OFFLINE_MASKS, Replacement::LastField,
        ),
        _ => false,
    }
}

fn rewrite_exact(
    m: &mut Module, count: usize, expected_shifts: [usize;15], expected_masks: [usize;2],
    replacement: Replacement,
) -> bool {
    if !m.pixel_stage || m.idle_mesh_program != 0 || m.blocks.is_empty() {
        return false;
    }
    let uses = m.instruction_uses();
    let order = m.reachable_graph().0;
    let mut found = None;
    for &b in &order {
        for &id in &m.blocks[b].body {
            if let Some(zero) = source(m, V::Inst(id), &uses)
                && found.replace((id, zero)).is_some()
            {
                return false;
            }
        }
    }
    let Some((id, zero)) = found else {
        return false;
    };
    if uses[id as usize] as usize != count {
        return false;
    }
    let mut shifts = [0usize; 15];
    let mut masks = [0usize; 2];
    let mut edits = Vec::with_capacity(count);
    for &b in &order {
        for &j in &m.blocks[b].body {
            let inst = &m.insts[j as usize];
            let Op::Bin(op, x, y) = inst.op else { continue };
            if x != V::Inst(id) {
                continue;
            }
            if m.int_bits(inst.ty) != Some(32) {
                return false;
            }
            match (op, m.int_k(y)) {
                (Bin::LShr, Some((32, k))) if k <= 28 && k % 2 == 0 => {
                    shifts[k as usize / 2] += 1;
                }
                (Bin::And, Some((32, 3))) => masks[0] += 1,
                (Bin::And, Some((32, 12))) => masks[1] += 1,
                _ => return false,
            }
            edits.push(j);
        }
    }
    if edits.len() != count || shifts != expected_shifts || masks != expected_masks {
        return false;
    }
    // Insert only after the complete producer and use census. Keep each
    // logical shift and mask intact, including field 15 where
    // (0x40000000 >> 28) & 12 gives a four-byte adjustment. A substitution
    // of 4 at the source would instead bias field 1.
    let literal = match replacement {
        Replacement::Zero => zero,
        Replacement::LastField => m.i32(PROMOTED),
    };
    for j in edits {
        let Op::Bin(_, x, _) = &mut m.insts[j as usize].op else {
            unreachable!()
        };
        *x = literal;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::bitcode::{Attr, Term};
    use crate::emit::shader::Shader;

    fn words() -> [UserData; 2] {
        [
            UserData {
                index: 18,
                slot: 0,
                root: RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS),
                dword: 0,
            },
            UserData {
                index: 17,
                slot: 0,
                root: RootType::Other(emit::USER_ZERO),
                dword: 0,
            },
        ]
    }

    #[test]
    fn pixel_shift_requires_exact_unique_indices_and_semantics() {
        let good = words();
        assert!(layout(&good));
        for i in 0..2 {
            assert!(!layout(&good[i..=i]));
            for index in [0, 16, 17, 18, 19, 20, u32::MAX] {
                let mut bad = good;
                bad[i].index = index;
                assert_eq!(layout(&bad), index == good[i].index);
            }
            let mut bad = good;
            bad[i].slot = 1;
            assert!(!layout(&bad));
            bad = good;
            bad[i].dword = 1;
            assert!(!layout(&bad));
            bad = good;
            bad[i].root = good[1 - i].root;
            assert!(!layout(&bad));
            let mut extra = good[i];
            assert!(!layout(&[good[0], good[1], extra]));
            extra.index = 4;
            assert!(!layout(&[good[0], good[1], extra]));
            extra.root = RootType::Other(emit::USER_GROUP_BASE);
            assert!(layout(&[good[0], good[1], extra]));
            extra.index = good[i].index;
            assert!(!layout(&[good[0], good[1], extra]));
        }
    }

    fn load(s: &mut Shader, h: V, row: V, component: u32) -> V {
        let b = s.entry;
        let loaded = s.op(
            b,
            "cbufferLoadLegacy.i32",
            Attr::ReadOnly,
            s.t.cbuf_ret,
            59,
            &[h, row],
        );
        s.m.extract(b, loaded, component)
    }

    fn fixture(defect: &str) -> (Module, V, Vec<u32>) {
        fixture_for(defect, false)
    }

    fn fixture_for(defect: &str, offline: bool) -> (Module, V, Vec<u32>) {
        let mut s = Shader::new(defect != "compute");
        let b = s.entry;
        let user = s.user_data_handle();
        let bound = s.m.call_args(user, "dx.op.annotateHandle").unwrap()[1];
        let h = if defect == "title" {
            s.root_cbv_handle(0)
        } else {
            s.annotate(b, bound, 13, if defect == "size" { 64 } else { 80 })
        };
        let four = s.m.i32(4);
        let base = s.m.i32(if defect == "zero_row" { 3 } else { 4 });
        let guard = load(&mut s, h, base, if defect == "zero_lane" { 0 } else { 1 });
        let index = match defect {
            "unprotected" => four,
            "reversed" => s.m.bin(b, Bin::Add, guard, four),
            "row" => {
                let other = s.m.i32(3);
                s.m.bin(b, Bin::Add, other, guard)
            }
            _ => s.m.bin(b, Bin::Add, four, guard),
        };
        let cbv = if defect == "mixed" {
            s.root_cbv_handle(0)
        } else {
            h
        };
        let word = load(&mut s, cbv, index, if defect == "lane" { 3 } else { 2 });
        if defect == "duplicate" {
            let index = s.m.bin(b, Bin::Add, four, guard);
            load(&mut s, h, index, 2);
        }
        if defect == "extra" {
            s.m.bin(b, Bin::Add, word, guard);
        }
        if defect == "row_reused" {
            s.m.bin(b, Bin::Add, index, guard);
        }
        let mut sites = Vec::new();
        let mut last = guard;
        // Spell the offline census independently of the pass under test.
        let form=if offline { [
            (Bin::LShr,2,2),(Bin::LShr,4,1),(Bin::LShr,6,1),
            (Bin::LShr,12,1),(Bin::LShr,14,1),(Bin::LShr,16,3),
            (Bin::LShr,18,6),(Bin::LShr,20,1),(Bin::LShr,22,16),
            (Bin::LShr,24,21),(Bin::LShr,26,28),(Bin::LShr,28,28),
            (Bin::And,3,10),(Bin::And,12,3),
        ] } else { [
            (Bin::LShr, 2, 3),
            (Bin::LShr, 4, 2),
            (Bin::LShr, 6, 1),
            (Bin::LShr, 12, 1),
            (Bin::LShr, 14, 1),
            (Bin::LShr, 16, 4),
            (Bin::LShr, 18, 6),
            (Bin::LShr, 20, 1),
            (Bin::LShr, 22, 18),
            (Bin::LShr, 24, 21),
            (Bin::LShr, 26, 30),
            (Bin::LShr, 28, 31),
            (Bin::And, 3, 10),
            (Bin::And, 12, 7),
        ] };
        for (op,k,n) in form {
            for _ in 0..n {
                let final_use = sites.len() == if offline { 121 } else { 135 };
                if final_use && defect == "missing" {
                    continue;
                }
                let rhs = s.m.i32(k);
                last = match (final_use, defect) {
                    (true, "other_op") => s.m.bin(b, Bin::Add, word, rhs),
                    (true, "other_mask") => {
                        let three = s.m.i32(3);
                        s.m.bin(b, Bin::And, word, three)
                    }
                    (true, "dynamic") => s.m.bin(b, op, word, guard),
                    (true, "side") => s.m.bin(b, op, rhs, word),
                    _ => s.m.bin(b, op, word, rhs),
                };
                let V::Inst(id) = last else { unreachable!() };
                sites.push(id);
            }
        }
        // A second USER_ZERO consumer and a clamped raw load downstream.
        let off = s.m.bin(b, Bin::Add, guard, last);
        let srv = s.root_srv_handle(128);
        let undef = s.m.undef(s.t.i32);
        let mask = s.m.i8(1);
        let ty = s.m.named_struct("dx.types.ResRet.i32", vec![s.t.i32; 5]);
        let read = s.op(
            b,
            "rawBufferLoad.i32",
            Attr::ReadOnly,
            ty,
            139,
            &[srv, off, undef, mask, four],
        );
        let args = s.m.call_args(read, "dx.op.rawBufferLoad.i32").unwrap();
        let V::Inst(clamp) = args[2] else {
            unreachable!()
        };
        assert_eq!(
            s.m.umin_limit(&s.m.insts[clamp as usize].op),
            Some((off, 0x7fff_ffc0))
        );
        s.m.terminate(b, Term::Ret);
        (s.m, word, sites)
    }

    fn ops(m: &Module) -> Vec<Op> {
        m.insts.iter().map(|i| i.op.clone()).collect()
    }

    #[test]
    fn promoted29_requires_original_cost_and_table_form() {
        assert!(promoted_layout(PS, 20, 36, true, true));
        assert!(!promoted_layout(PS, 20, 35, true, true));
        assert!(!promoted_layout(PS, 20, 37, true, true));
        assert!(!promoted_layout(OFFLINE, 20, 19, false, false));
        assert!(!promoted_layout(OFFLINE, 20, 65, false, false));
        for (id, packed) in [(PS, true), (OFFLINE, false)] {
            assert!(promoted_layout(id, 20, 36, packed, packed));
            assert!(!promoted_layout(id, 20, 36, !packed, packed));
            assert!(!promoted_layout(id, 20, 36, packed, !packed));
            assert!(!promoted_layout(id, 20, 36, !packed, !packed));
            assert!(!promoted_layout(id ^ 1, 20, 36, packed, packed));
            for n in [0, 17, 18, 19, 21, 24, 64] {
                assert!(!promoted_layout(id, n, 36, packed, packed));
            }
            assert!(!promoted_pin(id, b"DXBC"));
        }
    }

    #[test]
    fn promoted29_bit30_is_four_bytes_only_in_the_last_field() {
        // Independent two-bit unpacking oracle. The lowering puts the bias
        // directly in bits 2..3 for fields 1..15 and shifts field 0 left.
        fn lowered(word: u32, field: u32) -> u32 {
            match field {
                0 => (word & 3) << 2,
                1 => word & 12,
                n => (word >> (n * 2 - 2)) & 12,
            }
        }
        for field in 0..16 {
            for word in [0, 1, 4, 0x2000_0000, 0x4000_0000, 0x8000_0000, 0xc000_0000, u32::MAX] {
                assert_eq!(lowered(word, field), ((word >> (field * 2)) & 3) * 4);
            }
            assert_eq!(lowered(PROMOTED, field), if field == 15 { 4 } else { 0 });
        }
        for (id, n, final_uses) in [(PS, 136, 31), (OFFLINE, 122, 28)] {
            let (mut m, word, sites) = fixture_for("", id == OFFLINE);
            let mut expected = ops(&m);
            let body = m.blocks[0].body.clone();
            let nconst = m.consts.len();
            assert_eq!(sites.len(), n);
            assert!(crate::with_translation_setting(&PROMOTED_TARGET, Some(id), || {
                rewrite_promoted(&mut m)
            }));
            let mut last = 0;
            for i in sites {
                let Op::Bin(op, x, y) = m.insts[i as usize].op else { panic!() };
                assert_eq!(m.int_k(x), Some((32, 1 << 30)));
                let Op::Bin(_, old, _) = &mut expected[i as usize] else { panic!() };
                assert_eq!(*old, word);
                *old = x;
                let (32, k) = m.int_k(y).unwrap() else { panic!() };
                let literal = m.int_k(x).unwrap().1 as u32;
                let bias = match (op, k) {
                    (Bin::And, 3) => (literal & 3) << 2,
                    (Bin::And, 12) => literal & 12,
                    (Bin::LShr, 28) => {
                        last += 1;
                        assert_eq!(literal >> 28, 4);
                        continue;
                    }
                    (Bin::LShr, shift) => (literal >> shift) & 12,
                    _ => panic!(),
                };
                assert_eq!(bias, 0);
            }
            assert_eq!(last, final_uses);
            assert_eq!(ops(&m), expected);
            assert_eq!(m.blocks[0].body, body);
            assert!(m.consts.len() == nconst || m.consts.len() == nconst + 1);
            assert!(!rewrite(&mut m) && !rewrite_offline(&mut m));
            assert_eq!(ops(&m), expected);
        }
    }

    #[test]
    fn promoted29_bad_masks_producers_and_targets_leave_the_module_intact() {
        for id in [PS, OFFLINE] {
            for defect in [
                "compute", "title", "size", "zero_row", "zero_lane", "unprotected", "reversed",
                "row", "mixed", "lane", "duplicate", "extra", "row_reused", "missing", "other_op",
                "other_mask", "dynamic", "side", "shift30", "wrong_final", "wide_mask",
            ] {
                let (mut m, _, sites) = fixture_for(defect, id == OFFLINE);
                if matches!(defect, "shift30" | "wrong_final" | "wide_mask") {
                    let literal = m.i32(match defect {
                        "shift30" => 30, "wrong_final" => 26, _ => 15,
                    });
                    let (kind, k) = if defect == "wide_mask" { (Bin::And, 12) } else { (Bin::LShr, 28) };
                    let i = sites.into_iter().find(|&i| {
                        matches!(m.insts[i as usize].op, Op::Bin(op, _, y)
                            if op == kind && m.int_k(y) == Some((32, k)))
                    }).unwrap();
                    let Op::Bin(_, _, y) = &mut m.insts[i as usize].op else { panic!() };
                    *y = literal;
                }
                let before = ops(&m);
                let constants = m.consts.len();
                crate::with_translation_setting(&PROMOTED_TARGET, Some(id), || {
                    assert!(!rewrite_promoted(&mut m), "{id:016x} {defect}");
                });
                assert_eq!(ops(&m), before, "{defect}");
                assert_eq!(m.consts.len(), constants, "{defect}");
            }
            let (mut m, _, _) = fixture_for("", id == OFFLINE);
            let before = ops(&m);
            let other = if id == PS { OFFLINE } else { PS };
            for target in [None, Some(other), Some(id ^ 1)] {
                crate::with_translation_setting(&PROMOTED_TARGET, target, || {
                    assert!(!rewrite_promoted(&mut m));
                });
            }
            crate::with_translation_setting(&PROMOTED_TARGET, Some(id), || {
                crate::with_translation_setting(&OFFLINE_SCOPE, true, || {
                    assert!(!rewrite_promoted(&mut m));
                });
            });
            assert_eq!(ops(&m), before);
        }
    }

    #[test]
    fn promoted29_cannot_reuse_a_different_form_after_retry_or_unwind() {
        for id in [PS, OFFLINE] {
            let other = if id == PS { OFFLINE } else { PS };
            crate::with_translation_setting(&PROMOTED_TARGET, Some(id), || {
                scoped(|| {
                    assert_eq!(target(), id);
                    {
                        let _foreign = enter(other, HwStage::Ps);
                        assert_eq!(PHASE.get(), Phase::Nested);
                    }
                    let _ours = enter(id, HwStage::Ps);
                    assert_eq!(PHASE.get(), Phase::Emitting);
                    for wrong in [None, Some(other)] {
                        capture();
                        crate::with_translation_setting(&PROMOTED_TARGET, wrong, || {
                            assert!(selected(b"selected").is_none());
                        });
                        assert!(selected(b"selected").is_none());
                    }
                    capture();
                    assert!(!requested(HwStage::Ps, &words(), id != PS));
                    assert!(selected(b"selected").is_none());
                    capture();
                    assert_eq!(selected(b"selected"), Some(vec![7]));
                }).unwrap();
            });
            assert_eq!(target(), PS);
            assert_eq!(PHASE.get(), Phase::Idle);
            assert!(PROMOTED_TARGET.get().is_none());
        }
        assert!(std::panic::catch_unwind(|| {
            crate::with_translation_setting(&PROMOTED_TARGET, Some(OFFLINE), || {
                scoped(|| {
                    let _active = enter(OFFLINE, HwStage::Ps);
                    capture();
                    std::panic::panic_any(29u32);
                })
            })
        }).is_err());
        assert_eq!(PHASE.get(), Phase::Idle);
        assert!(PROMOTED_TARGET.get().is_none() && selected(b"selected").is_none());
    }

    #[test]
    fn pixel_shift_only_substitutes_136_operands_after_ordinary_passes() {
        let (mut m, word, sites) = fixture("");
        let mut expected = ops(&m);
        let zero = m.i32(0);
        let constants = m.consts.len();
        let body = m.blocks[0].body.clone();
        assert_eq!(sites.len(), 136);
        for id in sites {
            let Op::Bin(_, x, _) = &mut expected[id as usize] else {
                unreachable!()
            };
            assert_eq!(*x, word);
            *x = zero;
        }
        assert!(rewrite(&mut m));
        assert_eq!(m.blocks[0].body, body);
        assert_eq!(m.consts.len(), constants);
        assert_eq!(ops(&m), expected);
        assert!(!rewrite(&mut m));
        assert_eq!(ops(&m), expected);
    }

    #[test]
    fn pixel_shift_refuses_wrong_producers_and_partial_use_sets_atomically() {
        for defect in [
            "compute",
            "title",
            "size",
            "zero_row",
            "zero_lane",
            "unprotected",
            "reversed",
            "row",
            "mixed",
            "lane",
            "duplicate",
            "extra",
            "row_reused",
            "missing",
            "other_op",
            "other_mask",
            "dynamic",
            "side",
        ] {
            let (mut m, _, _) = fixture(defect);
            let before = ops(&m);
            assert!(!rewrite(&mut m), "{defect}");
            assert_eq!(ops(&m), before, "{defect}");
        }
    }

    #[test]
    fn offline19_rewrites_exactly_109_shifts_and_13_masks_but_no_guard_or_clamp() {
        let (mut m,word,sites)=fixture_for("",true);
        let mut expected=ops(&m);
        let zero=m.i32(0);
        let body=m.blocks[0].body.clone();
        let const_count=m.consts.len();
        assert_eq!(sites.len(),122);
        assert!(!rewrite(&mut m));
        assert_eq!(ops(&m),expected);
        for i in sites {
            let Op::Bin(_,x,_) = &mut expected[i as usize] else { unreachable!() };
            assert_eq!(*x,word);
            *x=zero;
        }
        assert!(rewrite_offline(&mut m));
        assert_eq!(ops(&m),expected);
        assert_eq!(m.consts.len(),const_count);
        assert_eq!(m.blocks[0].body,body);
        assert!(!rewrite_offline(&mut m));
    }

    #[test]
    fn offline19_refuses_direct_layout_crossovers_partial_and_wrong_users() {
        let (mut direct,_,_)=fixture("");
        let before=ops(&direct);
        assert!(!rewrite_offline(&mut direct));
        assert_eq!(ops(&direct),before);
        for bad in [
            "compute","title","size","zero_row","zero_lane","unprotected","reversed","row",
            "mixed","lane","duplicate","extra","row_reused","missing","other_op","other_mask","dynamic","side",
        ] {
            let (mut m,_,_)=fixture_for(bad,true);
            let before=ops(&m);
            assert!(!rewrite_offline(&mut m),"{bad}");
            assert_eq!(ops(&m),before,"{bad}");
        }
    }

    #[test]
    fn offline19_does_not_cross_the_existing_direct_retry_scope() {
        assert!(table_form(PS,true) && !table_form(PS,false));
        assert!(table_form(OFFLINE,false) && !table_form(OFFLINE,true));
        assert_eq!(target(),PS);
        crate::with_translation_setting(&OFFLINE_SCOPE,true,|| {
            assert_eq!(target(),OFFLINE);
            scoped(|| {
                {
                    let _wrong=enter(PS,HwStage::Ps);
                    assert_eq!(PHASE.get(),Phase::Nested);
                }
                {
                    let _mine=enter(OFFLINE,HwStage::Ps);
                    assert_eq!(PHASE.get(),Phase::Emitting);
                    capture();
                }
                let _other=enter(OFFLINE,HwStage::Cs);
                assert_eq!(PHASE.get(),Phase::Nested);
                assert!(selected(b"selected").is_none());
            }).unwrap();
        });
        assert_eq!(target(),PS);
        assert_eq!(PHASE.get(),Phase::Idle);
        assert!(selected(b"selected").is_none());
    }

    fn capture() {
        RESULT.set(Some(Capture {
            control: blake3::hash(b"selected"),
            candidate: vec![7],
            promoted: PROMOTED_TARGET.get(),
        }));
    }

    #[test]
    fn pixel_shift_no_nested_retry_or_abandoned_form_can_certify() {
        scoped(|| {
            assert!(scoped(|| ()).is_none());
            {
                let _outer = enter(PS, HwStage::Ps);
                assert_eq!(PHASE.get(), Phase::Emitting);
                {
                    let _nested = enter(PS, HwStage::Ps);
                    assert_eq!(PHASE.get(), Phase::Nested);
                    assert!(!requested(HwStage::Ps, &words(), true));
                }
                capture();
                assert!(!requested(HwStage::Ps, &words(), false));
                assert!(selected(b"selected").is_none());
                capture();
                assert!(selected(b"different").is_none());
                assert!(selected(b"selected").is_none());
                capture();
                assert_eq!(selected(b"selected"), Some(vec![7]));
                assert!(selected(b"selected").is_none());
                capture();
            }
            let _other = enter(PS ^ 1, HwStage::Ps);
            assert_eq!(PHASE.get(), Phase::Nested);
            assert!(selected(b"selected").is_none());
        })
        .unwrap();
        assert!(
            std::panic::catch_unwind(|| {
                scoped(|| {
                    let _outer = enter(PS, HwStage::Ps);
                    finish_form(|| {
                        capture();
                        std::panic::panic_any(17u32);
                    })
                })
            })
            .is_err()
        );
        assert_eq!(PHASE.get(), Phase::Idle);
        assert!(selected(b"selected").is_none());
    }
}
