//! Private coverage observations for ordinary indirect mesh commands.
//! Audit never changes a draw. The isolated promoted module requires its
//! own signed, reviewed identities before it can time an indirect sibling.
mod route;
pub(crate) mod promoted;

use super::{HostList, HostPipeline, State, padding, pixel_shift};
use crate::pipeline::host::Stage;
use larp_shader::{HwStage, emit};
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, D3D12_ROOT_PARAMETER1, D3D12_SHADER_VISIBILITY_MESH,
    D3D12_SHADER_VISIBILITY_PIXEL,
};
use windows::core::Interface;

const A: u64 = 0x19ac_d330_dacc_8f32;
const B: u64 = 0x2af1_5279_e972_b948;
const N: usize = 20;
const MESH: u32 = 10;
const PAIRS: [(u64, u64); 4] = [
    (0x0a2e_a81c_a59d_6510, A),
    (0x29f7_805f_fefc_2e63, A),
    (0xfd08_d25a_8c75_5b78, B),
    (0x18bb_b989_c875_c8fb, B),
];

fn id(s: &str, n: usize) -> Option<u128> {
    if s.len() != n
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let v = u128::from_str_radix(s, 16).ok()?;
    (v != 0).then_some(v)
}

fn pair(mesh: &str, pixel: &str) -> Option<(u64, u64)> {
    let value = (id(mesh, 16)? as u64, id(pixel, 16)? as u64);
    PAIRS.contains(&value).then_some(value)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    mesh: u64,
    pixel: u64,
    pso: u128,
    ms: blake3::Hash,
    ps: blake3::Hash,
    root: blake3::Hash,
    param: u32,
    shape: [u32; 4], // observed MS bytes / root DWORDs, PS bytes / root DWORDs
    mesh_pinned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Outcome {
    SingleZero,
    SingleShift,
    ManyZero,
    ManyShift,
    CountedZero,
    CountedShift,
    Route,
    Signature,
    Binding,
    Words,
    Missing,
    Alias,
}
const OUTCOMES: usize = Outcome::Alias as usize + 1;

struct Row {
    key: Key,
    alias: AtomicBool,
    values: [AtomicU64; OUTCOMES],
    routes: route::Watch,
}

static ROWS: [OnceLock<Row>; 32] = [const { OnceLock::new() }; 32];
static REJECTED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static OVERFLOW: AtomicU64 = AtomicU64::new(0);

fn register(rows: &[OnceLock<Row>], key: Key) -> Option<&Row> {
    for cell in rows {
        let row = cell.get_or_init(|| Row {
            key,
            alias: AtomicBool::new(false),
            values: [const { AtomicU64::new(0) }; OUTCOMES],
            routes: route::Watch::default(),
        });
        if key.pso == row.key.pso {
            if key != row.key {
                row.alias.store(true, std::sync::atomic::Ordering::Release);
                return None;
            }
            return Some(row);
        }
    }
    None
}

pub(crate) struct Profile {
    row: &'static Row,
    pso: usize,
    root: usize,
    trial: Option<std::sync::Arc<promoted::Trial>>,
}

fn visible(params: &[D3D12_ROOT_PARAMETER1], ms: u32, ps: u32) -> bool {
    if ms >= 64 || ps >= 64 || ms == ps || params.len() > 64 {
        return false;
    }
    let mut constants = 0;
    for (i, p) in params.iter().enumerate() {
        if p.ParameterType == D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS {
            if !((i == ms as usize && p.ShaderVisibility == D3D12_SHADER_VISIBILITY_MESH)
                || (i == ps as usize && p.ShaderVisibility == D3D12_SHADER_VISIBILITY_PIXEL))
            {
                return false;
            }
            constants += 1;
        }
    }
    constants == 2
}

fn pin(pixel: u64, bytes: usize, digest: &str, cost: u32) -> bool {
    match pixel {
        A => {
            bytes == 78_883
                && digest == "f9b3b120ea52bdffcb8a79e98129f2460195b5119cd585d221a92588fb53772b"
                && (20..=64).contains(&cost)
        }
        B => padding::pin("2af15279e972b948") == Some((bytes, cost, digest)),
        _ => false,
    }
}

// Called only in the ordinary mesh builder with the very byte slices supplied
// to CreatePipelineState. Preserve the root blob separately from the PSO name.
#[allow(clippy::too_many_arguments)]
pub(crate) fn profile(
    stages: &[Stage],
    ms: &[u8],
    ps: &[u8],
    name: &str,
    root_blob: &[u8],
    params: &[D3D12_ROOT_PARAMETER1],
    pso: usize,
    root: usize,
    ordinary: bool,
) -> Option<Profile> {
    if !crate::joint::auditing() && !crate::joint::pixel_promoted() {
        return None;
    }
    let [m, p] = stages else { return None };
    let (mesh, pixel) = pair(&m.shader.hash, &p.shader.hash)?;
    let inspect = || {
        if !ordinary || root_blob.is_empty() || root == 0 || pso == 0 || emit::USER_DATA_SPACE != 0
        {
            return None;
        }
        let (mp, mn) = m.user_data?;
        let (param, n) = p.user_data?;
        // The only constant parameter constructed for a Stage is b0 in
        // USER_DATA_SPACE, using that same Stage.user_data size and index.
        if n != N as u32 || !visible(params, mp, param) {
            return None;
        }
        let reserved = (1u64 << mp) | (1u64 << param);
        let ms_hash = padding::fingerprint(ms)?;
        let ps_hash = padding::fingerprint(ps)?;
        for (s, hash, role, tag, kind, len) in [
            (m, ms_hash, mesh, "mesh", HwStage::Ms, mn),
            (p, ps_hash, pixel, "pixel", HwStage::Ps, n),
        ] {
            let t = s.translated();
            let h = &t.host;
            if s.shader.stage != tag
                || h.stage != kind
                || t.replaced
                || s.quad
                || s.lean
                || s.fallback
                || s.walks_listed
                || s.heap_structures
                || s.plan.needs_inline_v2
                || s.plan.inline.is_some()
                || s.class_slots.is_some()
                || !s.matches_source_program(role)
                || len == 0
                || len > 64
                || h.user_data_dwords() != len
                || !padding::matched_srvs(s)
                || !padding::outside_roots(s, reserved)
                || !s
                    .root_srvs
                    .iter()
                    .all(|&(_, r)| r < 64 && reserved & (1u64 << r) == 0)
                || (!h.dxil.is_empty() && padding::fingerprint(&h.dxil) != Some(hash))
            {
                return None;
            }
        }
        let host = &p.translated().host;
        // packed_shifts describes the t252 table, not the promoted b0 word.
        let table = host.root_srvs.contains(&emit::SLOT_TABLES);
        if table != (pixel == B)
            || host.packed_shifts != table
            || !pixel_shift::fields(&host.user_data)
            || !pin(
                pixel,
                ps.len(),
                ps_hash.to_hex().as_str(),
                host.root_dwords(),
            )
        {
            return None;
        }
        // The 19acd3 partners have no approved host mesh images yet.
        // Preserve their digests as observations without certifying them.
        let mesh_pinned = if let Some((bytes, cost, want)) = padding::pin(&m.shader.hash) {
            if bytes != ms.len()
                || cost != m.translated().host.root_dwords()
                || want != ms_hash.to_hex().as_str()
            {
                return None;
            }
            true
        } else if pixel == A {
            false
        } else {
            return None;
        };
        let shape = [
            u32::try_from(ms.len()).ok()?,
            m.translated().host.root_dwords(),
            u32::try_from(ps.len()).ok()?,
            host.root_dwords(),
        ];
        Some(Key {
            mesh,
            pixel,
            pso: id(name, 32)?,
            ms: ms_hash,
            ps: ps_hash,
            shape,
            root: blake3::hash(root_blob),
            param,
            mesh_pinned,
        })
    };
    let Some(key) = inspect() else {
        if let Some(i) = PAIRS.iter().position(|v| *v == (mesh, pixel)) {
            if REJECTED[i].fetch_add(1, Relaxed) == 0 {
                // Refusal evidence only. Linked, replaced and renamed images never get a ticket.
                let ps_hash = padding::fingerprint(ps);
                let ms_hash = padding::fingerprint(ms);
                tracing::info!(mesh=%m.shader.hash,pixel=%p.shader.hash,pso=%name,
                    ?ms_hash,?ps_hash,ordinary,"indirect PS: first refused layout");
            }
        }
        return None;
    };
    let Some(row) = register(&ROWS, key) else {
        OVERFLOW.fetch_add(1, Relaxed);
        return None;
    };
    row.routes.install(key, m, p, params);
    Some(Profile { row, pso, root, trial: None })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Binding {
    list: u64,
    title: usize,
    root: usize,
    pso: usize,
    sig: (u32, u32, usize),
}

fn signature(state: &State) -> Option<(u32, u32, usize)> {
    let (kind, stride, cached) = &state.last_sig;
    let raw = cached.as_ref()?.0.as_raw() as usize;
    // A retained MRU hit is checked independently against the command
    // signature cache. Borrow failure and duplicate entries both refuse.
    super::HOST_SIGNATURES
        .try_with(|cache| {
            let slots = cache.try_borrow().ok()?;
            let mut matching = slots.iter().filter(|(k, _)| *k == (*kind, *stride));
            let host = matching.next()?.1.as_raw() as usize;
            (matching.next().is_none() && host == raw && raw != 0).then_some((*kind, *stride, raw))
        })
        .ok()?
}

// These records hold CPU identities only while a single command is recorded.
// No pointer is dereferenced, retained by the ledger or emitted in a report.
pub(super) struct Ticket {
    row: &'static Row,
    binding: Binding,
    words: Words,
}

#[derive(Default)]
struct Words {
    values: Option<[u32; N]>,
    bad: bool,
}

impl Words {
    fn record(&mut self, values: &[u32], packed: u32) {
        if self.values.is_some() || values.len() != N || values[18] != packed {
            self.bad = true;
        } else {
            self.values = values.try_into().ok();
        }
    }

    fn verified(&self, sent: Option<&[u32; N]>) -> Option<u32> {
        let data = self.values.as_ref()?;
        if self.bad || sent != Some(data) || data[17] != 0 || data[19] != 0 {
            return None;
        }
        Some(data[18])
    }

    fn zero(&self, sent: Option<&[u32; N]>) -> Option<bool> {
        self.verified(sent).map(|word| word == 0)
    }
}

impl Ticket {
    pub(super) fn capture(&mut self, stage: usize, param: u32, values: &[u32], packed: u32) {
        if stage == 1 && param == self.row.key.param {
            self.words.record(values, packed);
        } else if stage == 1 || param == self.row.key.param {
            self.words.bad = true;
        }
    }

    pub(super) fn issued_direct(self, state: &State, list: &HostList, requested: u32, groups: u32) {
        if !crate::joint::auditing() || self.row.alias.load(Relaxed) { return; }
        let actual = Binding {
            list: list.id(), title: state.pipeline, root: state.host_roots[0], pso: state.host_pipeline,
            sig: (0, 0, 0),
        };
        let sent = pixel_shift::final_words(&state.sent, self.row.key.param, actual.list);
        let ordinary = route::direct(self.binding, actual, state.kept_list, requested, groups)
            && !state.quad_hidden && !crate::rrraw::configured() && !crate::rrraw::armed();
        self.row.routes.direct(
            ordinary.then(|| self.words.verified(sent)).flatten(), groups, &state.sent,
        );
    }
}

#[derive(Clone, Copy)]
pub(super) struct Command {
    pub original: (u32, u32),
    pub executed: (u32, u32),
    pub signature: (u32, u32, usize),
    pub expected_args: (usize, u64),
    pub args: (usize, u64),
    pub expected_counter: Option<(usize, u64)>,
    pub counter: Option<(usize, u64)>,
    pub maximum: u32,
    pub bytes: u64,
    pub plain: bool,
}

impl Command {
    pub(super) fn ordinary(&self) -> bool {
        let (kind, stride) = self.original;
        self.plain
            && kind == MESH
            && self.executed == self.original
            && stride >= 12
            && stride.is_multiple_of(4)
            && self.maximum != 0
            && self.bytes == u64::from(stride) * u64::from(self.maximum)
            && self.expected_args == self.args
            && self.args.0 != 0
            && self.args.1.is_multiple_of(4)
            && self.args.1.checked_add(self.bytes).is_some()
            && self.expected_counter == self.counter
            && self.counter.is_none_or(|(p, offset)| {
                p != 0 && offset.is_multiple_of(4) && offset.checked_add(4).is_some()
            })
    }
}

fn classify(
    cmd: Command,
    expected: Binding,
    live: Binding,
    kept: u64,
    zero: Option<bool>,
) -> Outcome {
    if !cmd.ordinary() {
        return Outcome::Route;
    }
    let (kind, stride, raw) = cmd.signature;
    if raw == 0
        || cmd.executed != (kind, stride)
        || cmd.signature != expected.sig
        || cmd.signature != live.sig
    {
        return Outcome::Signature;
    }
    if expected != live
        || live.list == 0
        || kept != live.list
        || live.root == 0
        || live.pso == 0
        || live.title == 0
    {
        return Outcome::Binding;
    }
    let Some(zero) = zero else {
        return Outcome::Words;
    };
    match (cmd.counter.is_some(), cmd.maximum == 1, zero) {
        (true, _, true) => Outcome::CountedZero,
        (true, _, false) => Outcome::CountedShift,
        (false, false, true) => Outcome::ManyZero,
        (false, false, false) => Outcome::ManyShift,
        (false, true, true) => Outcome::SingleZero,
        (false, true, false) => Outcome::SingleShift,
    }
}

impl Profile {
    pub(super) fn begin_direct(&self, state: &State, list: &HostList, p: &HostPipeline) -> Option<Ticket> {
        if self.trial.is_some() || !self.row.routes.enabled() || !crate::joint::auditing() || self.row.alias.load(Relaxed)
            || self.pso != p.pso.as_raw() as usize || self.root != p.root.as_raw() as usize
        {
            return None;
        }
        Some(Ticket {
            row: self.row,
            binding: Binding {
                list: list.id(), title: state.pipeline, root: self.root, pso: self.pso, sig: (0, 0, 0),
            },
            words: Words::default(),
        })
    }

    pub(super) fn begin(&self, state: &State, list: &HostList, p: &HostPipeline) -> Option<Ticket> {
        if self.pso != p.pso.as_raw() as usize
            || self.root != p.root.as_raw() as usize
            || self.row.alias.load(Relaxed)
            || !(crate::joint::auditing() || (self.trial.is_some() && crate::joint::pixel_promoted()))
        {
            return None;
        }
        let binding = Binding {
            list: list.id(),
            title: state.pipeline,
            root: self.root,
            pso: self.pso,
            sig: signature(state)?,
        };
        Some(Ticket {
            row: self.row,
            binding,
            words: Words::default(),
        })
    }

    pub(super) fn issued(
        &self,
        ticket: Option<Ticket>,
        state: &State,
        list: &HostList,
        cmd: Command,
    ) {
        // The single descriptor in host_signature_made is the mesh dispatch.
        // No root values are arguments. This observer must be retired if that changes.
        let result = if self.row.alias.load(Relaxed) {
            Outcome::Alias
        } else if let Some(ticket) = ticket {
            if !std::ptr::eq(ticket.row, self.row)
                || self.root != ticket.binding.root
                || self.pso != ticket.binding.pso
            {
                Outcome::Binding
            } else {
                let live = Binding {
                    list: list.id(),
                    title: state.pipeline,
                    root: state.host_roots[0],
                    pso: state.host_pipeline,
                    sig: signature(state).unwrap_or_default(),
                };
                let sent = pixel_shift::final_words(&state.sent, self.row.key.param, live.list);
                let classified = classify(
                    cmd,
                    ticket.binding,
                    live,
                    state.kept_list,
                    ticket.words.zero(sent),
                );
                if matches!(classified, Outcome::SingleZero | Outcome::SingleShift) {
                    self.row.routes.single(ticket.words.verified(sent), &state.sent);
                }
                classified
            }
        } else {
            Outcome::Missing
        };
        self.row.values[result as usize].fetch_add(1, Relaxed);
    }
}

pub(crate) fn report(frame: u64) {
    for row in ROWS.iter().filter_map(OnceLock::get) {
        let key = row.key;
        let counts = row.values.each_ref().map(|x| x.load(Relaxed));
        let total = counts.iter().sum::<u64>();
        tracing::info!(frame, mesh=format_args!("{:016x}",key.mesh),pixel=format_args!("{:016x}",key.pixel),
            pso=format_args!("{:032x}",key.pso),ms=%key.ms,ps=%key.ps,root=%key.root,param=key.param,
            shape=?key.shape,mesh_pinned=key.mesh_pinned,tainted=row.alias.load(Relaxed),total,?counts,
            "indirect PS: commands");
        row.routes.report(frame, key, row.alias.load(Relaxed), counts[0] + counts[1]);
    }
    let rejected = REJECTED.each_ref().map(|x| x.load(Relaxed));
    tracing::info!(
        frame,
        ?rejected,
        collision_or_full = OVERFLOW.load(Relaxed),
        "indirect PS: layouts"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D12::D3D12_SHADER_VISIBILITY_ALL;

    fn issued() -> (Binding, Command) {
        let sig = (10, 12, 9);
        (
            Binding {
                list: 1,
                title: 2,
                root: 3,
                pso: 4,
                sig,
            },
            Command {
                original: (10, 12),
                executed: (10, 12),
                signature: sig,
                expected_args: (7, 16),
                args: (7, 16),
                expected_counter: None,
                counter: None,
                maximum: 1,
                bytes: 12,
                plain: true,
            },
        )
    }

    #[test]
    fn indirect_pixel_distinguishes_command_classes_and_checks_every_signature() {
        let (b, c) = issued();
        let classify_with = |cmd, zero| classify(cmd, b, b, 1, Some(zero));
        assert_eq!(classify_with(c, true), Outcome::SingleZero);
        assert_eq!(classify_with(c, false), Outcome::SingleShift);
        let mut many = c;
        many.maximum = 4;
        many.bytes = 48;
        assert_eq!(classify_with(many, true), Outcome::ManyZero);
        assert_eq!(classify_with(many, false), Outcome::ManyShift);
        many.expected_counter = Some((21, 8));
        many.counter = many.expected_counter;
        assert_eq!(classify_with(many, true), Outcome::CountedZero);
        assert_eq!(classify_with(many, false), Outcome::CountedShift);
        for sig in [(2, 12, 9), (10, 16, 9), (10, 12, 10), (10, 12, 0)] {
            assert_eq!(
                classify_with(
                    Command {
                        signature: sig,
                        ..c
                    },
                    true
                ),
                Outcome::Signature
            );
            assert_eq!(
                classify(c, b, Binding { sig, ..b }, 1, Some(true)),
                Outcome::Signature
            );
        }
        for bad in [
            Command { plain: false, ..c },
            Command {
                original: (2, 12),
                ..c
            },
            Command {
                executed: (2, 12),
                ..c
            },
            Command {
                executed: (10, 16),
                ..c
            },
            Command {
                original: (10, 8),
                executed: (10, 8),
                bytes: 8,
                ..c
            },
            Command {
                original: (10, 13),
                executed: (10, 13),
                bytes: 13,
                ..c
            },
            Command {
                maximum: 0,
                bytes: 0,
                ..c
            },
            Command { bytes: 24, ..c },
            Command { args: (8, 16), ..c },
            Command { args: (7, 20), ..c },
            Command {
                args: (7, 17),
                expected_args: (7, 17),
                ..c
            },
            Command {
                counter: None,
                ..many
            },
            Command {
                counter: Some((21, 0)),
                ..many
            },
            Command {
                args: (7, u64::MAX - 3),
                expected_args: (7, u64::MAX - 3),
                ..c
            },
        ] {
            assert_eq!(classify_with(bad, true), Outcome::Route);
        }
    }

    #[test]
    fn indirect_pixel_reused_bind_and_stale_dword_do_not_count_as_zero() {
        let (b, c) = issued();
        for bad in [
            Binding { list: 2, ..b },
            Binding { root: 42, ..b },
            Binding { title: 77, ..b },
            Binding { pso: 55, ..b },
            Binding { pso: 0, ..b },
        ] {
            assert_eq!(classify(c, b, bad, 1, Some(true)), Outcome::Binding);
        }
        assert_eq!(classify(c, b, b, 2, Some(true)), Outcome::Binding);
        assert_eq!(classify(c, b, b, 1, None), Outcome::Words);
        let mut w = Words::default();
        let mut x = [0u32; N];
        assert_eq!(w.zero(Some(&x)), None);
        w.record(&x, 0);
        assert_eq!(w.zero(Some(&x)), Some(true));
        assert_eq!(w.zero(None), None);
        x[1] = 3;
        assert_eq!(w.zero(Some(&x)), None);
        x[1] = 0;
        w.record(&x, 0);
        assert_eq!(w.zero(Some(&x)), None);
        for i in 17..=19 {
            let mut data = [0u32; N];
            data[i] = 12;
            let mut w = Words::default();
            w.record(&data, data[18]);
            assert_eq!(w.zero(Some(&data)), (i == 18).then_some(false));
        }
        for (len, shift) in [(19usize, 0), (20, 1)] {
            let mut w = Words::default();
            w.record(&x[..len], shift);
            assert_eq!(w.zero(Some(&x)), None);
        }
    }

    #[test]
    fn indirect_pixel_rejects_crossed_pairs_ambiguous_roots_and_aliases() {
        for (m, p) in PAIRS {
            assert_eq!(
                pair(&format!("{m:016x}"), &format!("{p:016x}")),
                Some((m, p))
            );
            let other = if p == A { B } else { A };
            assert!(pair(&format!("{m:016x}"), &format!("{other:016x}")).is_none());
        }
        assert!(id("A", 1).is_none() && id("00", 2).is_none() && id("a", 2).is_none());
        let digest = "f9b3b120ea52bdffcb8a79e98129f2460195b5119cd585d221a92588fb53772b";
        assert!(pin(A, 78883, digest, 35));
        assert!(!pin(A, 79443, digest, 35) && !pin(A, 78883, "wrong", 35));
        let mut root = [D3D12_ROOT_PARAMETER1::default(); 2];
        for p in &mut root {
            p.ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        }
        root[0].ShaderVisibility = D3D12_SHADER_VISIBILITY_MESH;
        root[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        assert!(visible(&root, 0, 1));
        assert!(!visible(&root, 1, 0) && !visible(&root, 0, 0) && !visible(&root, 0, 64));
        root[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
        assert!(!visible(&root, 0, 1));
        let hash = blake3::hash(b"seen");
        let key = Key {
            mesh: PAIRS[0].0,
            pixel: A,
            pso: 101,
            ms: hash,
            ps: hash,
            root: hash,
            param: 3,
            shape: [100, 26, 78883, 35],
            mesh_pinned: false,
        };
        let rows = [OnceLock::new()];
        let r = register(&rows, key).unwrap();
        assert!(std::ptr::eq(r, register(&rows, key).unwrap()));
        assert!(register(&rows, Key { pso: 102, ..key }).is_none());
        assert!(!r.alias.load(Relaxed));
        assert!(
            register(
                &rows,
                Key {
                    ms: blake3::hash(b"alias"),
                    ..key
                }
            )
            .is_none()
        );
        assert!(r.alias.load(Relaxed));
    }
}
