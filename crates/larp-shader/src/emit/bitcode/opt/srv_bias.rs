//! Offline compiler trial only. A candidate is valid solely for a bind where
//! USER_PROMOTED_SRV_SHIFTS, the complete final DWORD, is known to be zero.
//! The ordinary pass pipeline runs first. Change only the address operand of
//! already emitted raw reads from promoted fixed-offset root SRVs.
use super::{Bin, Const, Module, Op, ROOT_CBV_SPACE, USER_DATA_SPACE, V};
use crate::emit::{
    self, HostShader, HwStage, RootType, UserData,
    by_hash::{self, OptProfile},
};
use std::cell::Cell;

// The same observed program roster as the private binding diagnostic.
// A roster hit never proves the layout, memory width or per-dispatch premise.
pub(super) const TARGETS: &[u64] = &[
    0x03e3_e267_83a5_799b,
    0x0a5e_cfee_6b79_e13b,
    0x0c02_8454_b585_43f0,
    0x1171_43a2_78e9_a631,
    0x17e7_3620_4a05_a105,
    0x2302_56e2_0bfd_61ab,
    0x231d_2daa_6678_9312,
    0x2bf9_1065_944b_cff4,
    0x2da4_beb3_8650_9b77,
    0x2f03_a2df_1050_3cef,
    0x2fe0_7814_6e70_45ff,
    0x3499_2f2b_65a7_89a5,
    0x39f0_e9ae_b156_a61c,
    0x3a65_9496_1b92_47e7,
    0x3b47_1c12_2be7_9b3e,
    0x3b9d_6c2d_daae_83d8,
    0x3d00_2bca_5106_9e01,
    0x488b_12f5_81b3_7bfc,
    0x4e65_e428_0be4_7b4b,
    0x5002_dc85_5d7c_1bdd,
    0x5772_4872_8544_d74b,
    0x5a51_983c_7d66_607b,
    0x5cf0_0dc3_9042_edaf,
    0x6338_1c32_50b2_87fa,
    0x6608_1415_3af4_3185,
    0x6802_9c67_dca0_1425,
    0x6bb4_93a3_9685_ddcc,
    0x7168_dd78_1ca7_efb9,
    0x7188_3e40_620a_567a,
    0x731a_3917_1b56_8298,
    0x764c_a63d_aec9_c616,
    0x84ca_b312_955c_0693,
    0x87bf_9e3f_2bf2_f052,
    0x87df_9971_1607_dd60,
    0x8bbc_bda6_008e_aa37,
    0x8cb2_7ccf_2d50_c606,
    0x922e_1d0e_e1e1_9a85,
    0x93cb_d0fb_e56c_13e3,
    0x982f_3ccc_d5c0_4294,
    0x9938_c251_a313_fe28,
    0x9a6e_b0b3_5e95_6927,
    0x9f01_7d90_1137_7efa,
    0xa3d1_a26a_d0c8_c2cd,
    0xa47d_0bb7_c7e1_e8ca,
    0xa539_9b21_4713_f180,
    0xa53a_7977_fe76_2268,
    0xa5dc_db5a_b74b_eaeb,
    0xa64f_464c_720e_baed,
    0xa732_84b6_0aa3_03ed,
    0xaa10_7f09_0718_11ca,
    0xb2b1_ea29_bc39_87db,
    0xb48d_48f8_304e_5bd3,
    0xb80c_d30e_37e3_fa05,
    0xba8d_7e91_86d1_3c60,
    0xbad0_1f53_f532_48e5,
    0xbe6c_e5d8_49d5_1127,
    0xc7fe_ccae_4e01_e454,
    0xcb6a_dcc6_da26_13ff,
    0xcf7a_9d32_8289_d2a8,
    0xd013_0073_bb6f_7a7d,
    0xd2c5_2fcd_9369_85b4,
    0xd997_8c76_c746_d809,
    0xdd41_1d22_d78b_3625,
    0xdf11_dcd0_12cd_7382,
    0xe824_63da_e16a_79ee,
    0xf1ef_f11f_3156_6a6e,
    0xf753_697c_1c03_772b,
    0xf802_d53d_2688_5280,
    0xfd46_5200_3220_8bed,
    0xffdb_4344_5541_c981,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Layout {
    pub(super) word: u32,
    bytes: u32,
    // Source table slot, entry and exclusive bound, indexed by root SRV
    // ordinal. A zero bound denotes an absent register.
    views: [(u8, u32, u32); 16],
}

pub(super) fn layout(user: &[UserData], promoted: &[(u8, u8, u32, u32)]) -> Option<Layout> {
    if !(1..=16).contains(&promoted.len()) {
        return None;
    }
    let mut word = None;
    let mut used = 0u64;
    for u in user {
        let bit = 1u64.checked_shl(u.index)?;
        if used & bit != 0 {
            return None;
        }
        used |= bit;
        if u.root == RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS) {
            if u.slot != 0 || u.dword != 0 || word.is_some() {
                return None;
            }
            word = Some(u.index);
        }
    }
    let word = word?;
    let bytes = (64 - used.leading_zeros()).next_multiple_of(4) * 4;
    let mut views = [(0, 0, 0); 16];
    for &(reg, slot, entry, end) in promoted {
        let k = usize::from(reg.checked_sub(emit::PROMOTED_SRV_BASE)?);
        if !(16..=65_536).contains(&end)
            || end % 4 != 0
            || views
                .iter()
                .any(|&(s, e, n)| n != 0 && (slot, entry) == (s, e))
            || views.get(k)?.2 != 0
        {
            return None;
        }
        views[k] = (slot, entry, end);
    }
    Some(Layout { word, bytes, views })
}

#[derive(Clone, Copy, Debug)]
struct Request {
    program: u64,
    policy: OptProfile,
    layout: Layout,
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

// Every emit_forms invocation has its own guard. Even an unrelated nested
// emission of the same hash cannot inherit an active request. Ordinary retries
// restore Pending when the previous emission returns or unwinds.
pub(in crate::emit) fn enter(id: u64, stage: HwStage) -> Option<Emission> {
    let before = PHASE.get();
    if before == Phase::Idle {
        return None;
    }
    let own = before == Phase::Pending
        && stage == HwStage::Cs
        && id != 0
        && REQUEST.get().is_some_and(|r| r.program == id);
    PHASE.set(if own { Phase::Emitting } else { Phase::Nested });
    Some(Emission(before))
}

fn active() -> Option<Request> {
    let req = REQUEST.get()?;
    (req.program != 0
        && by_hash::current_hash() == req.program
        && by_hash::current_opt_profile() == req.policy
        && by_hash::srv_bias_policy(req.program) == Some(req.policy)
        && emit::supports_mesh_timing()
        && emit::lower::srv_bias_context_clean()
        && !super::mesh_idle::busy())
    .then_some(req)
}

pub(in crate::emit) fn requested(
    stage: HwStage,
    user: &[UserData],
    promoted: &[(u8, u8, u32, u32)],
) -> bool {
    if PHASE.get() != Phase::Emitting || stage != HwStage::Cs {
        return false;
    }
    // A failed or unrecognized retry must not inherit an earlier proof.
    RESULT.set(None);
    active().is_some_and(|req| layout(user, promoted) == Some(req.layout))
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

// An internal call from Shader::finish, after normal optimization and guards.
// At this point register allocation, view promotion, read widening, memory
// bounds, loops, derivatives, wave repairs and barrier decisions already stand.
pub(in crate::emit) fn apply(m: &mut Module) {
    if PHASE.get() != Phase::Finishing || m.pixel_stage || m.idle_mesh_program != 0 {
        return;
    }
    if let Some(req) = active() {
        SITES.set(rewrite(m, req.layout));
    }
}

pub(in crate::emit) fn candidate(
    container: &[u8],
    original: &HostShader,
) -> Option<(HostShader, u32, u32)> {
    if PHASE.get() != Phase::Idle
        || by_hash::current_hash() != 0
        || original.stage != HwStage::Cs
        || !emit::supports_mesh_timing()
        || !emit::lower::srv_bias_context_clean()
        || super::mesh_idle::busy()
        || !emit::promote_bindings_enabled()
    {
        return None;
    }
    let program = emit::key::program_id(container);
    if TARGETS.binary_search(&program).is_err()
        || emit::translation_stage(container).ok()? != HwStage::Cs
    {
        return None;
    }
    let policy = by_hash::srv_bias_policy(program)?;
    let layout = layout(&original.user_data, &original.promoted_srvs)?;
    if original
        .promoted_srvs
        .iter()
        .any(|&(reg, _, _, _)| original.root_srvs.iter().filter(|&&v| v == reg).count() != 1)
    {
        return None;
    }
    let request = Request {
        program,
        layout,
        policy,
    };
    // Never use a caller's replacement as the reference. Equal metadata and
    // complete bytes excluding the validator digest must be reproducible.
    emit::with_postfx_strips(Default::default(), || {
        if !emit::trial_mesh::same_original(original, emit::translate(container).ok()?) {
            return None;
        }
        let (host, sites) = scoped(request, || {
            let host = emit::translate(container).ok()?;
            let sites = verified(&host.dxil)?;
            Some((host, sites))
        })??;
        if !emit::trial_mesh::same_abi(original, &host) {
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
        Some((host, layout.word, sites))
    })
}

// A raw root SRV has properties (11, 0). The dedicated user-data CBV has
// properties (13, its rounded byte count), distinct from title root CBVs.
fn properties(m: &Module, handle: V, kind: u32, size: u32) -> bool {
    let Some([op, _, V::Const(props)]) = m.call_args(handle, "dx.op.annotateHandle") else {
        return false;
    };
    let Const::Aggregate(words) = &m.consts[*props as usize].1 else {
        return false;
    };
    words.len() == 2
        && m.int_k(*op) == Some((32, 216))
        && m.int_k(V::Const(words[0])) == Some((32, u64::from(kind)))
        && m.int_k(V::Const(words[1])) == Some((32, u64::from(size)))
}

fn term(m: &Module, v: V, op: Bin, literal: u32) -> Option<V> {
    let Op::Bin(found, left, right) = *m.op_of(v)? else {
        return None;
    };
    (found == op && m.int_k(right) == Some((32, u64::from(literal)))).then_some(left)
}

fn address(m: &Module, v: V, k: usize, plan: Layout) -> Option<u32> {
    // Match only a bare bias or one exact i32 addition with a fixed
    // nonnegative byte offset. Leave all clamps and wrap guards opaque.
    let (bias, offset) = match *m.op_of(v)? {
        Op::Bin(Bin::Add, x, y) => match (m.int_k(x), m.int_k(y)) {
            (Some((32, n)), None) => (y, u32::try_from(n).ok()?),
            (None, Some((32, n))) => (x, u32::try_from(n).ok()?),
            _ => return None,
        },
        _ => (v, 0),
    };
    // Match precisely Lower::view_shift for this same root register. In
    // particular a title root CBV, t252 carrier or different pair cannot
    // satisfy the proof by merely having similar-looking bit arithmetic.
    let packed = match k {
        0 => term(m, term(m, bias, Bin::Shl, 2)?, Bin::And, 3)?,
        1 => term(m, bias, Bin::And, 12)?,
        2..=15 => term(m, term(m, bias, Bin::And, 12)?, Bin::LShr, 2 * k as u32 - 2)?,
        _ => return None,
    };
    let Op::Extract(row, component) = *m.op_of(packed)? else {
        return None;
    };
    let [op, handle, at] = m.call_args(row, "dx.op.cbufferLoadLegacy.i32")? else {
        return None;
    };
    (m.int_k(*op) == Some((32, 59))
        && component == plan.word % 4
        && m.int_k(*at) == Some((32, u64::from(plan.word / 4)))
        && m.singleton_binding(*handle) == Some((0, u64::from(USER_DATA_SPACE), 2))
        && properties(m, *handle, 13, plan.bytes))
    .then_some(offset)
}

// None is a veto, including after a completely proved read from the same
// register. Only a positively disjoint resource can be left unexamined.
enum RawSource {
    Disjoint,
    Promoted(usize),
}

fn raw_source(m: &Module, handle: V) -> Option<RawSource> {
    let [_, source, _] = m.call_args(handle, "dx.op.annotateHandle")? else {
        return None;
    };
    let class = if properties(m, handle, 11, 0) {
        0
    } else if [0x100b, 0x300b, 0x500b, 0x700b]
        .into_iter()
        .any(|raw| properties(m, handle, raw, 0))
    {
        1 // A raw UAV, possibly ordered or coherent.
    } else {
        return None;
    };
    let valid_index = |index: V, nonuniform: V| {
        matches!(index, V::Inst(_) | V::Const(_))
            && m.int_bits(m.type_of(index)) == Some(32)
            && !m.undef_value(index)
            && matches!(m.int_k(nonuniform), Some((1, 0 | 1)))
    };
    if let Some([op, index, sampler, nonuniform]) =
        m.call_args(*source, "dx.op.createHandleFromHeap")
    {
        // The heap-indexed descriptor has no fixed-register shift. It can
        // still alias a resource, so its complete read must remain unchanged.
        return (m.int_k(*op) == Some((32, 218))
            && m.int_k(*sampler) == Some((1, 0))
            && valid_index(*index, *nonuniform))
        .then_some(RawSource::Disjoint);
    }
    let [op, V::Const(bind), index, nonuniform] =
        m.call_args(*source, "dx.op.createHandleFromBinding")?
    else {
        return None;
    };
    if m.int_k(*op) != Some((32, 217)) || !valid_index(*index, *nonuniform) {
        return None;
    }
    let Const::Aggregate(fields) = &m.consts[*bind as usize].1 else {
        return None;
    };
    let [lo, hi, space, kind] = fields[..] else {
        return None;
    };
    let (32, first) = m.int_k(V::Const(lo))? else {
        return None;
    };
    let (32, last) = m.int_k(V::Const(hi))? else {
        return None;
    };
    let (32, space) = m.int_k(V::Const(space))? else {
        return None;
    };
    if first > last
        || m.int_k(V::Const(kind)) != Some((8, class))
        || m.int_k(*index)
            .is_some_and(|(_, i)| !(first..=last).contains(&i))
    {
        return None;
    }
    let base = u64::from(emit::PROMOTED_SRV_BASE);
    if class != 0 || space != u64::from(ROOT_CBV_SPACE) || last < base || first >= base + 16 {
        return Some(RawSource::Disjoint);
    }
    // The declared registration touches the promoted interval. The full
    // range, literal index and uniformity must prove exactly one root.
    let (reg, _, _) = m.singleton_binding(handle)?;
    Some(RawSource::Promoted((reg - base) as usize))
}

fn changes(m: &Module, plan: Layout) -> Option<Vec<(u32, u32)>> {
    let mut edits = Vec::new();
    let mut seen = 0u32;
    for block in &m.blocks {
        for &id in &block.body {
            let Op::Call(f, args) = &m.insts[id as usize].op else {
                continue;
            };
            if !m.funcs[*f as usize]
                .name
                .starts_with("dx.op.rawBufferLoad.")
            {
                continue;
            }
            let k = match raw_source(m, *args.get(1)?)? {
                RawSource::Disjoint => continue,
                RawSource::Promoted(k) => k,
            };
            let end = plan.views[k].2;
            // A single unexplained root read vetoes the whole experiment.
            // raw_read_args checks type, consecutive mask and undef element.
            let (_, args, width) = m.raw_read_args(V::Inst(id))?;
            m.raw_srv_load(id)?;
            if end == 0
                || !properties(m, args[1], 11, 0)
                || m.int_k(args[0]) != Some((32, 139))
                || m.int_k(args[5]) != Some((32, 4))
            {
                return None;
            }
            let offset = address(m, args[2], k, plan)?;
            if offset % 4 != 0 || offset.checked_add(width * 4)? > end {
                return None;
            }
            edits.push((id, offset));
            seen |= 1u32 << k;
        }
    }
    // The ABI inventory can include dead registrations. Keep only programs
    // with evidence for every promoted root in this first private trial.
    if edits.is_empty()
        || plan
            .views
            .iter()
            .enumerate()
            .any(|(k, v)| v.2 != 0 && seen & (1u32 << k) == 0)
    {
        return None;
    }
    Some(edits)
}

pub(super) fn rewrite(m: &mut Module, plan: Layout) -> Option<u32> {
    let edits = changes(m, plan)?;
    let n = u32::try_from(edits.len()).ok()?;
    // Complete all validation before changing the first operand. The raw
    // call, its type, mask, alignment, descriptor and result uses stay put.
    // Leave even the old pure definitions to the driver. In particular we
    // neither discard another consumer nor run a second optimization policy.
    for (id, byte) in edits {
        let fixed = m.i32(byte);
        let Op::Call(_, args) = &mut m.insts[id as usize].op else {
            unreachable!()
        };
        args[2] = fixed;
    }
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::bitcode::{Attr, Term};
    use crate::emit::shader::Shader;

    fn words() -> [UserData; 2] {
        [
            UserData {
                index: 5,
                slot: 0,
                dword: 0,
                root: RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS),
            },
            UserData {
                index: 6,
                slot: 0,
                dword: 0,
                root: RootType::Other(emit::USER_GROUP_BASE),
            },
        ]
    }

    fn plan(k: u8) -> Layout {
        layout(&words(), &[(128 + k, 6, 3, 64)]).unwrap()
    }

    fn pair(s: &mut Shader, word: V, k: u8) -> V {
        let b = s.entry;
        let two = s.m.i32(2);
        if k == 0 {
            let three = s.m.i32(3);
            let lo = s.m.bin(b, Bin::And, word, three);
            return s.m.bin(b, Bin::Shl, lo, two);
        }
        let bits = if k == 1 {
            word
        } else {
            let shift = s.m.i32(2 * u32::from(k) - 2);
            s.m.bin(b, Bin::LShr, word, shift)
        };
        let mask = s.m.i32(12);
        s.m.bin(b, Bin::And, bits, mask)
    }

    fn read(s: &mut Shader, h: V, address: V, mask: u8, float: bool, defect: &str) -> usize {
        let b = s.entry;
        let element = if defect == "structured" {
            s.m.i32(0)
        } else {
            s.m.undef(s.t.i32)
        };
        let lanes = s.m.i8(if defect == "mask" { 5 } else { mask });
        let align = s.m.i32(if defect == "alignment" { 8 } else { 4 });
        let (name, ty) = if float {
            (
                "rawBufferLoad.f32",
                s.m.named_struct(
                    "dx.types.ResRet.f32",
                    vec![s.t.f32, s.t.f32, s.t.f32, s.t.f32, s.t.i32],
                ),
            )
        } else {
            (
                "rawBufferLoad.i32",
                s.m.named_struct("dx.types.ResRet.i32", vec![s.t.i32; 5]),
            )
        };
        let loaded = s.op(
            b,
            name,
            Attr::ReadOnly,
            ty,
            139,
            &[h, address, element, lanes, align],
        );
        let V::Inst(id) = loaded else { unreachable!() };
        // This trial executes after ordinary integer simplification. Keep
        // the automatic bound if that same simplifier cannot prove it dead.
        let Op::Call(_, args) = &s.m.insts[id as usize].op else {
            unreachable!()
        };
        let V::Inst(guard) = args[2] else {
            unreachable!()
        };
        assert_eq!(
            s.m.umin_limit(&s.m.insts[guard as usize].op),
            Some((address, 0x7fff_ffc0))
        );
        if defect != "guarded" && s.m.simplify_integer(guard, &mut false) == Some(address) {
            let Op::Call(_, args) = &mut s.m.insts[id as usize].op else {
                unreachable!()
            };
            args[2] = address;
            s.m.blocks[b].body.retain(|&i| i != guard);
        }
        let _used = s.m.extract(b, loaded, 0);
        id as usize
    }

    // An additional read between two recognized sites. It uses the same SSA
    // address, so a good first access cannot justify skipping its handle.
    fn extra_handle(s: &mut Shader, k: u8, word: V, kind: &str) -> Option<V> {
        let b = s.entry;
        let reg = 128 + u32::from(k);
        if matches!(kind, "heap" | "sampler_heap") {
            let sampler = s.m.bool(kind == "sampler_heap");
            let divergent = s.m.bool(true);
            let h = s.op(
                b,
                "createHandleFromHeap",
                Attr::ReadNone,
                s.t.handle,
                218,
                &[word, sampler, divergent],
            );
            return Some(s.annotate(b, h, 11, 0));
        }
        if kind == "opaque" {
            return Some(s.m.undef(s.t.handle));
        }
        let (lo, hi, space, class, reg_index) = match kind {
            "nonliteral" | "nonuniform" | "wrong_index" | "unknown_props" => (reg, reg, 1, 0, reg),
            "same_range" => (reg, reg + 1, 1, 0, reg),
            "lower_edge" => (127, 128, 1, 0, 127),
            "upper_edge" => (143, 144, 1, 0, 144),
            "invalid_range" => (reg + 1, reg, 1, 0, reg),
            "other_space" => (reg, reg, 2, 0, reg),
            "other_class" => (reg, reg, 1, 1, reg),
            "below" => (121, 127, 1, 0, 127),
            "above" => (144, 146, 1, 0, 144),
            _ => return None,
        };
        let fields = [s.m.i32(lo), s.m.i32(hi), s.m.i32(space), s.m.i8(class)];
        let bind = s.m.aggregate(s.t.bind, &fields);
        let index = match kind {
            "nonliteral" => word,
            "wrong_index" => s.m.i32(reg_index + 1),
            _ => s.m.i32(reg_index),
        };
        let flag = s.m.bool(kind == "nonuniform");
        let h = s.op(
            b,
            "createHandleFromBinding",
            Attr::ReadNone,
            s.t.handle,
            217,
            &[bind, index, flag],
        );
        let props = if class == 1 {
            0x100b
        } else if kind == "unknown_props" {
            10
        } else {
            11
        };
        Some(s.annotate(b, h, props, 0))
    }

    fn fixture(k: u8, mask: u8, float: bool, defect: &str) -> (Module, [usize; 2]) {
        let mut s = Shader::new(false);
        let b = s.entry;
        let handle = s.root_srv_handle(128 + k);
        let other = s.root_srv_handle(7);
        let user = s.user_data_handle();
        let bound = s.m.call_args(user, "dx.op.annotateHandle").unwrap()[1];
        let cbv = if defect == "title" {
            s.root_cbv_handle(0)
        } else {
            s.annotate(b, bound, 13, if defect == "size" { 48 } else { 32 })
        };
        let row = s.m.i32(if defect == "row" { 0 } else { 1 });
        let loaded = s.op(
            b,
            "cbufferLoadLegacy.i32",
            Attr::ReadOnly,
            s.t.cbuf_ret,
            59,
            &[cbv, row],
        );
        let word =
            s.m.extract(b, loaded, if defect == "component" { 2 } else { 1 });
        let bias = pair(&mut s, word, k);
        let first = read(&mut s, handle, bias, mask, float, "");
        // A consumer with the exact same address but a non-promoted resource
        // cannot be affected even when both share the SSA chain.
        let _other = read(&mut s, other, bias, mask, float, "");
        if let Some(extra) = extra_handle(&mut s, k, word, defect) {
            read(&mut s, extra, bias, mask, float, "");
        }
        let mode = s.m.i32(9);
        s.op(b, "barrier", Attr::NoUnwind, s.t.void, 80, &[mode]);
        s.op(
            b,
            "waveReadLaneFirst.i32",
            Attr::NoUnwind,
            s.t.i32,
            118,
            &[bias],
        );
        let byte = s.m.i32(match defect {
            "bounds" => 52,
            "unaligned" => 1,
            "wrap" => u32::MAX - 3,
            _ => 48,
        });
        let address = match defect {
            "pair" => pair(&mut s, word, k ^ 1),
            "clamp" => s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[bias, byte]),
            "dynamic" => s.m.bin(b, Bin::Add, word, bias),
            "reverse" => s.m.bin(b, Bin::Add, bias, byte),
            _ => s.m.bin(b, Bin::Add, byte, bias),
        };
        let last = read(&mut s, handle, address, mask, float, defect);
        s.m.terminate(b, Term::Ret);
        (s.m, [first, last])
    }

    fn exact(k: u8, mask: u8, float: bool, kind: &str) {
        let (mut m, [first, last]) = fixture(k, mask, float, kind);
        let mut expected: Vec<Op> = m.insts.iter().map(|i| i.op.clone()).collect();
        let body: Vec<_> = m.blocks.iter().map(|b| (b.body.clone(), b.term)).collect();
        for (id, offset) in [(first, 0), (last, 48)] {
            let Op::Call(_, args) = &mut expected[id] else {
                unreachable!()
            };
            args[2] = m.i32(offset);
        }
        assert_eq!(rewrite(&mut m, plan(k)), Some(2));
        assert_eq!(
            m.insts.iter().map(|i| i.op.clone()).collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            m.blocks
                .iter()
                .map(|b| (b.body.clone(), b.term))
                .collect::<Vec<_>>(),
            body
        );
        assert_eq!(rewrite(&mut m, plan(k)), None);
    }

    #[test]
    fn srv_bias_rewrites_only_exact_root_addresses_at_every_ordinal() {
        for k in 0..16 {
            exact(k, 15, false, "");
        }
    }

    #[test]
    fn srv_bias_keeps_all_read_masks_float_bits_and_operand_orders() {
        for mask in [1, 3, 7, 15] {
            for float in [false, true] {
                exact(0, mask, float, "");
                exact(1, mask, float, "reverse");
                exact(15, mask, float, "reverse");
            }
        }
    }

    #[test]
    fn srv_bias_rejects_a_second_unproved_handle_even_for_an_already_seen_register() {
        for defect in [
            "nonliteral",
            "nonuniform",
            "same_range",
            "lower_edge",
            "upper_edge",
            "invalid_range",
            "wrong_index",
            "opaque",
            "sampler_heap",
            "unknown_props",
        ] {
            let (mut m, _) = fixture(3, 1, false, defect);
            let before: Vec<_> = m.insts.iter().map(|i| i.op.clone()).collect();
            assert_eq!(changes(&m, plan(3)), None, "{defect}");
            assert_eq!(rewrite(&mut m, plan(3)), None, "{defect}");
            assert_eq!(
                m.insts.iter().map(|i| i.op.clone()).collect::<Vec<_>>(),
                before,
                "{defect}"
            );
        }
    }

    #[test]
    fn srv_bias_preserves_heap_and_disjoint_binding_reads_in_the_same_shader() {
        for other in ["heap", "other_space", "other_class", "below", "above"] {
            exact(3, 7, false, other);
        }
    }

    #[test]
    fn srv_bias_rejects_uncertain_sites_without_partial_changes() {
        for defect in [
            "title",
            "size",
            "row",
            "component",
            "pair",
            "clamp",
            "guarded",
            "dynamic",
            "bounds",
            "unaligned",
            "wrap",
            "structured",
            "mask",
            "alignment",
        ] {
            let (mut m, _) = fixture(3, 15, false, defect);
            let before: Vec<_> = m.insts.iter().map(|i| i.op.clone()).collect();
            assert!(changes(&m, plan(3)).is_none(), "{defect}");
            assert_eq!(rewrite(&mut m, plan(3)), None, "{defect}");
            assert_eq!(
                m.insts.iter().map(|i| i.op.clone()).collect::<Vec<_>>(),
                before,
                "{defect}"
            );
        }
        let (m, _) = fixture(0, 1, false, "");
        let mut stale = plan(0);
        stale.views[1] = (7, 1, 16);
        assert_eq!(changes(&m, stale), None);
        assert_eq!(changes(&m, plan(2)), None);
    }

    #[test]
    fn srv_bias_requires_one_unambiguous_word_and_valid_promoted_root_inventory() {
        let reg = (128, 6, 3, 64);
        assert_eq!(plan(0).bytes, 32);
        assert_eq!(plan(0).word, 5);
        assert!(layout(&words(), &[]).is_none());
        assert!(layout(&words()[1..], &[reg]).is_none());
        let mut user = words();
        user[1].root = user[0].root;
        assert!(layout(&user, &[reg]).is_none());
        for change in [
            UserData {
                index: 6,
                ..words()[0]
            },
            UserData {
                index: 64,
                ..words()[0]
            },
            UserData {
                slot: 9,
                ..words()[0]
            },
            UserData {
                dword: 1,
                ..words()[0]
            },
        ] {
            assert!(layout(&[change, words()[1]], &[reg]).is_none());
        }
        for bad in [
            (127, 4, 8, 32),
            (144, 4, 8, 32),
            (128, 4, 8, 32),
            (129, 6, 3, 16),
            (129, 4, 8, 8),
            (129, 4, 8, 18),
            (129, 4, 8, 65_540),
        ] {
            assert!(layout(&words(), &[reg, bad]).is_none());
        }
    }

    #[test]
    fn srv_bias_scope_excludes_recursive_emissions_and_restores_after_unwind() {
        let id = TARGETS[0];
        let req = Request {
            program: id,
            policy: OptProfile::Auto,
            layout: plan(0),
        };
        assert_eq!(PHASE.get(), Phase::Idle);
        assert!(TARGETS.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(TARGETS.len(), 70);
        let outer = std::panic::catch_unwind(|| {
            scoped(req, || {
                assert!(scoped(req, || panic!("no nested request")).is_none());
                for _ in 0..2 {
                    let _top = enter(id, HwStage::Cs);
                    assert_eq!(PHASE.get(), Phase::Emitting);
                    for (hash, stage) in
                        [(id, HwStage::Cs), (id ^ 1, HwStage::Cs), (id, HwStage::Ps)]
                    {
                        let _inner = enter(hash, stage);
                        assert_eq!(PHASE.get(), Phase::Nested);
                    }
                    assert_eq!(PHASE.get(), Phase::Emitting);
                    let failed =
                        std::panic::catch_unwind(|| finish_form(|| std::panic::panic_any(17u32)));
                    assert!(failed.is_err());
                    assert_eq!(PHASE.get(), Phase::Emitting);
                }
                for (hash, stage) in [(id ^ 1, HwStage::Cs), (id, HwStage::Ms)] {
                    let _wrong = enter(hash, stage);
                    assert_eq!(PHASE.get(), Phase::Nested);
                }
                assert_eq!(PHASE.get(), Phase::Pending);
                std::panic::panic_any(9u32);
            })
        });
        assert!(outer.is_err());
        assert_eq!(PHASE.get(), Phase::Idle);
        assert!(REQUEST.get().is_none());
        assert!(RESULT.get().is_none());
    }

    #[test]
    fn srv_bias_proof_cannot_certify_an_unrelated_or_abandoned_form() {
        let req = Request {
            program: TARGETS[0],
            policy: OptProfile::Auto,
            layout: plan(0),
        };
        scoped(req, || {
            let _top = enter(req.program, HwStage::Cs);
            let done = finish_form(|| {
                SITES.set(Some(3));
                vec![1, 2, 3]
            });
            assert_eq!(verified(&done), Some(3));
            assert_eq!(verified(&[1, 2, 4]), None);
            let _normal = finish_form(|| vec![1, 2, 3]);
            assert_eq!(verified(&done), None);
        })
        .unwrap();
        assert!(verified(&[1, 2, 3]).is_none());
    }
}
