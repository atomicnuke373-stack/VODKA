//! Read-only screen for forwarding fixed t252 descriptor words through unused b0[19].
//! No alternate shader, PSO, allocation strategy or root binding. Only successful
//! commands get tags, and only validated landed command spans earn any ticks.
use super::{Arg, Sent};
use crate::pipeline::host::Stage;
use larp_shader::{
    HwStage, RootType,
    emit::{self, UserData},
};
use std::sync::{
    OnceLock,
    atomic::{AtomicU64, Ordering::Relaxed},
};

fn authorized(flag: Option<&str>, timer: Option<&str>, host: bool, isolated: bool) -> bool {
    flag == Some("1") && timer == Some("1") && host && isolated
}

pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let flag = std::env::var("VODKA_TEST_PADDING_WATCH").ok();
        if flag.is_none() {
            return false;
        }
        let isolated = [
            ("LARP_NO_MODS", "1"),
            ("LARP_EVIDENCE_TELEMETRY", "1"),
            ("LARP_WINDOW_MEMORY", "0"),
            ("LARP_RT", "hardware"),
            ("LARP_RESOLUTION", "3440x1440"),
        ]
        .into_iter()
        .all(|(k, v)| std::env::var(k).as_deref() == Ok(v))
            && [
                "VODKA_TEST_MESH_PAIR",
                "VODKA_TEST_MESH_IDLE",
                "VODKA_TEST_MESH_WORDS",
                "VODKA_TEST_DRAW_ARMS",
                "VODKA_TEST_SRV_BIAS",
                "VODKA_TEST_COMBINED",
                "VODKA_TEST_INSTANCE_TIMES",
                "VODKA_TEST_CLASS_SLOTS",
                "VODKA_TEST_NATIVE_BANDS",
                "VODKA_TEST_PRIVATE_TILES",
                "VODKA_TEST_TEXTURE_DONOR",
                "VODKA_TEST_OBJECT_UPLOADS",
                "VODKA_TEST_MEMORY_COUNTS",
                "VODKA_TEST_RT_DECODE_PACK",
                "VODKA_TEST_RT_DECODE_COUNTS",
                "VODKA_TEST_DISPATCH_UAV",
                "VODKA_TEST_RESIDENCY_MAP",
                "VODKA_TEST_GEOMETRY_POOL",
                "VODKA_TEST_SLAB_INDEX",
                "VODKA_TEST_IDLE_WINDOW",
                "LARP_ALLOCATOR_RESETS",
                "LARP_RECORD",
                "LARP_SHADER_PROFILES",
                "LARP_INLINE_COMPUTE_V2",
                "LARP_INLINE_COMPUTE",
                "LARP_INLINE_GRAPHICS_BIND",
                "LARP_MESH_DRAIN",
                "LARP_ALIAS_OWN",
            ]
            .into_iter()
            .all(|k| std::env::var_os(k).is_none());
        let host = !cfg!(feature = "diagnostics")
            && !larp_tracy::ON
            && crate::vendor::selected()
            && crate::vendor::supports_band_trial()
            && emit::supports_mesh_timing()
            && crate::cardzones::times()
            && !crate::gamedisplay::memory_enabled()
            && !crate::rrraw::configured()
            && !crate::rrraw::armed();
        let on = authorized(
            flag.as_deref(),
            std::env::var("LARP_CARD_TIMES").ok().as_deref(),
            host,
            isolated,
        );
        tracing::info!(on, "padding watch gate");
        on
    })
}

struct Pair {
    mesh: &'static str,
    pixel: &'static str,
    label: &'static str,
    ms: (u8, u8),
    ps: Option<(u8, u8)>,
}

macro_rules! pair {
    ($m:literal, $p:literal, $slot:literal, $entry:literal, $ps:expr) => {
        Pair {
            mesh: $m,
            pixel: $p,
            ms: ($slot, $entry),
            ps: $ps,
            label: concat!("draws: mesh ", $m, " padding + pixel ", $p),
        }
    };
}

// The exact selected words and final unlinked DXBC of the verified V20 screen.
// No external data or environment value can add a pair or extend the roster.
const PAIRS: [Pair; 5] = [
    pair!("fd08d25a8c755b78", "2af15279e972b948", 0, 48, Some((0, 89))),
    pair!("18bbb989c875c8fb", "2af15279e972b948", 0, 48, Some((0, 89))),
    pair!("b68376181e9c8b2f", "b3d05023ed08e15e", 1, 4, None),
    pair!("ba9865c71b8d1947", "a6e15c9b7799fbf5", 1, 13, None),
    pair!("ff2afa5e9a460ff0", "3084ebdc38f9b9ec", 1, 0, None),
];

fn pair(mesh: &str, pixel: &str) -> Option<u8> {
    let mut found = PAIRS
        .iter()
        .enumerate()
        .filter(|(_, p)| p.mesh == mesh && p.pixel == pixel);
    let (i, _) = found.next()?;
    found.next().is_none().then_some(i as u8)
}

pub(super) fn pin(id: &str) -> Option<(usize, u32, &'static str)> {
    Some(match id {
        "18bbb989c875c8fb" => (
            27660,
            26,
            "b1cb12c1f69972a782fb232cb56faa908672f33f31dc248b9a8939d95519329e",
        ),
        "2af15279e972b948" => (
            85661,
            36,
            "6ee9892ee5aaf2e2f7631e8869101eee7ed3eb5b542c233377c87804269d6e09",
        ),
        "3084ebdc38f9b9ec" => (
            3639,
            26,
            "e06b5bfa748e3f6c9ef6edb986f1ba13b5eff524ae57edede324e7d9164faf94",
        ),
        "a6e15c9b7799fbf5" => (
            44547,
            34,
            "ec19750b76bd910577cb48ff151ba44bdabefeebdaa9b4918b6d5f0fc25ae60d",
        ),
        "b3d05023ed08e15e" => (
            84783,
            35,
            "025983b5edd07489d0d9345ecac80d0205142ae3b73f911754d696a769ed0746",
        ),
        "b68376181e9c8b2f" => (
            27146,
            26,
            "73c4248bc35e09c26cda24faa0d2ade1295cb8e64093d484308b0928804e0342",
        ),
        "ba9865c71b8d1947" => (
            28818,
            26,
            "6e81cd82f7c9afac0d2603666bcd059131544f32fca39c181660eb974afa2bdf",
        ),
        "fd08d25a8c755b78" => (
            24088,
            26,
            "43da33b3683fab6f2618cac8a081471a84fb93a81e956e78dc3a53c21fc13ced",
        ),
        "ff2afa5e9a460ff0" => (
            48927,
            28,
            "0fd00015e124a970b51db023de691936172fd6e4ba9a55ef3431498e12c0b08a",
        ),
        _ => return None,
    })
}

// Match variant_replay::fingerprint. Only the validator's signature is mutable.
pub(super) fn fingerprint(dx: &[u8]) -> Option<blake3::Hash> {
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

// Reject holes mistaken for trailing space and all collisions in b0.
// Only one DWORD-zero table root is admitted at the requested slot.
fn indices(users: &[UserData], slot: Option<u8>) -> Option<(u8, u8)> {
    let mut seen = 0u32;
    let (mut base, mut zero) = (None, None);
    for u in users {
        if u.index >= 19 || seen & (1 << u.index) != 0 {
            return None;
        }
        seen |= 1 << u.index;
        if u.root == RootType::Other(emit::USER_ZERO) {
            if u.slot != 0 || u.dword != 0 || zero.is_some() {
                return None;
            }
            zero = Some(u.index as u8);
        }
        if u.root == RootType::Table && Some(u.slot) == slot {
            if u.dword != 0 || base.is_some() {
                return None;
            }
            base = Some(u.index as u8);
        }
    }
    if seen & (1 << 18) == 0 {
        return None;
    }
    Some((if slot.is_some() { base? } else { 0 }, zero?))
}

#[derive(Clone, Copy)]
struct Layout {
    slot: u8,
    entry: u8,
    base: u8,
    zero: u8,
    constants: u8,
    table: u8,
}

// Root SRVs are partitioned when the host signature is built. The shader
// stores promotions sorted by register, while the two stage arrays preserve
// the traversal order of the original root slots. Keep all three orders.
type Promotion = (u8, u8, u32, u32);
type BoundPromotion = (u8, u8, u32, u32, u32);

fn srv_partition(
    slots: &[u8],
    promotions: &[Promotion],
    plain: &[(u8, u32)],
    elevated: &[BoundPromotion],
) -> bool {
    if slots.len() > 64
        || slots.len() != plain.len() + elevated.len()
        || promotions.len() != elevated.len()
        || promotions.iter().any(|r| !(emit::PROMOTED_SRV_BASE..emit::sites::SLOT_RTAS).contains(&r.0))
    {
        return false;
    }
    let mut roots = plain.iter();
    let mut raised = elevated.iter();
    let mut occupied = 0u64;
    for (i, &slot) in slots.iter().enumerate() {
        if slots[..i].contains(&slot) {
            return false;
        }
        let mut found = promotions.iter().filter(|r| r.0 == slot);
        let param = if let Some(&(_, table, entry, bytes)) = found.next() {
            let Some(&(idx, t, e, n, param)) = raised.next() else { return false };
            if found.next().is_some()
                || (idx, t, e, n) != (slot - emit::PROMOTED_SRV_BASE, table, entry, bytes)
            {
                return false;
            }
            param
        } else {
            let Some(&(s, param)) = roots.next() else { return false };
            if s != slot {
                return false;
            }
            param
        };
        let Some(bit) = 1u64.checked_shl(param) else { return false };
        if occupied & bit != 0 {
            return false;
        }
        occupied |= bit;
    }
    roots.next().is_none() && raised.next().is_none()
}

pub(super) fn matched_srvs(stage: &Stage) -> bool {
    let h = &stage.translated().host;
    srv_partition(
        &h.root_srvs,
        &h.promoted_srvs,
        &stage.root_srvs,
        &stage.promoted_srvs,
    )
}

#[cfg(test)]
mod promotion_tests {
    use super::*;
    #[test]
    fn real_pixel_register_order_and_plain_mesh_survive_partition() {
        // The PS uses precisely this register permutation. Descriptor
        // entries, lengths and host parameter numbers here are synthetic.
        let order = [132, 252, 129, 131, 128, 130];
        let meta: [Promotion; 5] = std::array::from_fn(|n| (128+n as u8, 0, 50+n as u32, 16+n as u32));
        let table = [(252, 9)];
        let mut bound = [(4,0,54,20,8), (1,0,51,17,10), (3,0,53,19,11), (0,0,50,16,12), (2,0,52,18,13)];
        assert!(srv_partition(&order, &meta, &table, &bound));
        assert!(!table.iter().map(|r|r.0).eq(order));
        assert!(srv_partition(&[252,255,3], &[], &[(252,2),(255,1),(3,4)], &[]));
        assert!(!srv_partition(&order, &meta, &table, &bound[..4]));
        assert!(!srv_partition(&order, &meta[..4], &table, &bound));
        assert!(!srv_partition(&order, &meta, &[(252,13)], &bound));
        assert!(!srv_partition(&order, &meta, &[(252,64)], &bound));
        for row in [(5,0,54,20,8),(4,1,54,20,8),(4,0,53,20,8),(4,0,54,21,8),(4,0,54,20,10)] {
            let mut bad = bound;
            bad[0] = row;
            assert!(!srv_partition(&order, &meta, &table, &bad));
        }
        bound.swap(0,1);
        assert!(!srv_partition(&order, &meta, &table, &bound));
    }
    #[test]
    fn reject_duplicate_slots_bad_registers_or_detached_metadata() {
        assert!(!srv_partition(&[252,252], &[], &[(252,1),(252,2)], &[]));
        assert!(!srv_partition(&[252,4], &[], &[(4,1),(252,2)], &[]));
        assert!(!srv_partition(&[0], &[(0,0,1,8)], &[], &[(0,0,1,8,2)]));
        assert!(!srv_partition(&[252], &[(252,0,1,8)], &[], &[(124,0,1,8,2)]));
        assert!(!srv_partition(&[128,129], &[(128,0,1,8);2], &[], &[(0,0,1,8,2),(1,0,1,8,3)]));
        assert!(!srv_partition(&[128,129], &[(128,0,1,8),(130,0,1,8)], &[], &[(0,0,1,8,2),(1,0,1,8,3)]));
    }
}

fn stage_layout(
    stage: &Stage,
    code: &[u8],
    kind: HwStage,
    target: Option<(u8, u8)>,
    used: &mut u64,
) -> Option<Option<Layout>> {
    let id = stage.shader.hash.as_str();
    let (len, cost, expected) = pin(id)?;
    if stage.quad
        || stage.lean
        || stage.fallback
        || stage.walks_listed
        || stage.heap_structures
        || stage.plan.needs_inline_v2
        || stage.plan.inline.is_some()
        || stage.class_slots.is_some()
        || stage.translated().replaced
        || !stage.matches_source_program(u64::from_str_radix(id, 16).ok()?)
        || code.len() != len
        || fingerprint(code)?.to_hex().as_str() != expected
    {
        return None;
    }
    let host = &stage.translated().host;
    let (base, zero) = indices(&host.user_data, target.map(|(slot, _)| slot))?;
    let (param, n) = stage.user_data?;
    let expected_stage = if kind == HwStage::Ms { "mesh" } else { "pixel" };
    if host.stage != kind
        || stage.shader.stage != expected_stage
        || !matched_srvs(stage)
        || host.user_data_dwords() != 20
        || host.root_dwords() != cost
        || n != 20
        || host.packed_shifts != target.is_some()
        || stage.plan.lists != target.is_some()
        || host
            .root_srvs
            .iter()
            .filter(|&&s| s == emit::SLOT_TABLES)
            .count()
            != usize::from(target.is_some())
        || param >= 64
        || *used & (1 << param) != 0
    {
        return None;
    }
    *used |= 1 << param;
    let mut tables = stage
        .root_srvs
        .iter()
        .filter(|&&(s, _)| s == emit::SLOT_TABLES);
    let Some((slot, entry)) = target else {
        return tables.next().is_none().then_some(None);
    };
    let &(_, table) = tables.next()?;
    if tables.next().is_some()
        || table >= 64
        || *used & (1 << table) != 0
        || stage.plan.tables.iter().filter(|p| p.slot == slot).count() != 1
    {
        return None;
    }
    *used |= 1 << table;
    Some(Some(Layout {
        slot,
        entry,
        base,
        zero,
        constants: param as u8,
        table: table as u8,
    }))
}

// Other root views can be shared by both stages. Only the b0 and t252
// parameters reserved above must be exclusive to their stage and kind.
pub(super) fn outside_roots(stage: &Stage, reserved: u64) -> bool {
    let clear = |param: u32| param < 64 && reserved & (1 << param) == 0;
    stage
        .root_srvs
        .iter()
        .all(|&(slot, p)| slot == emit::SLOT_TABLES || clear(p))
        && stage
            .root_cbvs
            .iter()
            .chain(&stage.root_uavs)
            .all(|v| clear(v.1))
        && stage.promoted_cbvs.iter().all(|v| clear(v.2))
        && stage.promoted_srvs.iter().all(|v| clear(v.4))
        && stage.promoted_table_srvs.iter().all(|v| clear(v.4))
        && stage.promoted_table_uavs.iter().all(|v| clear(v.4))
        && stage.promoted_samplers.iter().all(|v| clear(v.3))
        && stage
            .promoted_bundle
            .iter()
            .chain(&stage.promoted_uav_bundle)
            .all(|v| clear(v.param))
}

#[derive(Clone, Copy)]
pub(crate) struct Profile {
    pair: u8,
    ms: Layout,
    ps: Option<Layout>,
}

// Called after the driver's ordinary PSO succeeds, with the exact byte slices
// used to create it. Never used for a replacement, retry or sampled PSO.
pub(crate) fn plan(stages: &[Stage], ms: &[u8], ps: &[u8], ordinary: bool) -> Option<Profile> {
    if !crate::cardzones::times() || !enabled() {
        return None;
    }
    let [m, p] = stages else { return None };
    let id = pair(&m.shader.hash, &p.shader.hash)?;
    let row = &PAIRS[usize::from(id)];
    let proof = || {
        let mut used = 0;
        let mesh = stage_layout(m, ms, HwStage::Ms, Some(row.ms), &mut used)??;
        let pixel = stage_layout(p, ps, HwStage::Ps, row.ps, &mut used)?;
        if !stages.iter().all(|stage| outside_roots(stage, used)) {
            return None;
        }
        Some(Profile {
            pair: id,
            ms: mesh,
            ps: pixel,
        })
    };
    let profile = if ordinary { proof() } else { None };
    edge(if profile.is_some() {
        Edge::QualifiedPSO
    } else {
        Edge::RefusedPSO
    });
    profile
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum ResultKind {
    Absent,
    Table,
    Own,
    Cached,
    Missing,
    Alias,
    Short,
    Placement,
    Root,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Outcome {
    kind: ResultKind,
    stable: bool,
    promoted: bool,
}

const ABSENT: Outcome = Outcome {
    kind: ResultKind::Absent,
    stable: false,
    promoted: false,
};

fn known(sent: &Sent, param: u32) -> Option<&[u32]> {
    if param >= 64
        || sent.valid[0] & (1 << param) == 0
        || sent.slots[0][param as usize].kind != Some(Arg::Constants)
    {
        return None;
    }
    sent.const_params[0]
        .iter()
        .find(|(p, _)| *p == param)
        .map(|(_, v)| v.words())
}

// This is strictly local to one command. No CPU values or handles survive
// the bind. In particular no prior draw is allowed to supply a missing word.
pub(super) struct Probe {
    layout: Layout,
    kind: ResultKind,
    seen: bool,
    base: Option<u32>,
    image: Option<([u32; 20], u64)>,
    stable: bool,
    promoted: bool,
}

impl Probe {
    fn new(layout: Layout) -> Self {
        Self {
            layout,
            kind: ResultKind::Missing,
            seen: false,
            base: None,
            image: None,
            stable: false,
            promoted: false,
        }
    }

    // A cached private list reports Source::Table even though the table's
    // original CPU image is not evidence of the private list's actual words.
    pub(super) fn cached(&mut self, slot: u8) {
        if self.layout.slot == slot {
            self.kind = ResultKind::Cached;
        }
    }

    pub(super) fn placed(
        &mut self,
        slot: u8,
        offset: u64,
        root: Option<u32>,
        words: Option<&[u32]>,
        own: bool,
    ) {
        if slot != self.layout.slot {
            return;
        }
        if self.seen {
            self.kind = ResultKind::Alias;
            return;
        }
        self.seen = true;
        if self.kind == ResultKind::Cached {
            return;
        }
        self.kind = ResultKind::Placement;
        let Some(base) = u32::try_from(offset).ok().and_then(|n| n.checked_mul(8)) else {
            return;
        };
        let Some(words) = words else { return };
        if offset % 4 != 0 || root != Some(base) {
            return;
        }
        // The instruction is a scalar i32 load, mask one. All 32 bits of
        // the final CPU word are usable, including zero and packed shifts.
        if words.get(usize::from(self.layout.entry)).is_none() {
            self.kind = ResultKind::Short;
            return;
        }
        self.base = Some(base);
        self.kind = if own {
            ResultKind::Own
        } else {
            ResultKind::Table
        };
    }

    // Observe the previous Sent image immediately before Sent::constants.
    // A promoted-stage hit is independent of a cached private list.
    pub(super) fn capture(
        &mut self,
        param: u32,
        values: &[u32],
        view: Option<u64>,
        sent: &Sent,
        promoted: bool,
    ) {
        let l = self.layout;
        self.stable = known(sent, param) == Some(values);
        self.promoted = promoted;
        if self.image.is_some()
            || param != u32::from(l.constants)
            || values.len() != 20
            || values[19] != 0
            || values[usize::from(l.zero)] != 0
            || view.is_none_or(|v| v == 0)
        {
            self.kind = ResultKind::Root;
            return;
        }
        if let (Ok(image), Some(ptr)) = (values.try_into(), view) {
            self.image = Some((image, ptr));
        }
    }

    fn finish(&self, sent: &Sent) -> Outcome {
        let l = self.layout;
        let bit = 1u64 << l.table;
        let table = sent.slots[0][usize::from(l.table)];
        let exact = self.image.as_ref().is_some_and(|(image, handle)| {
            known(sent, u32::from(l.constants)) == Some(image.as_slice())
                && sent.valid[0] & sent.visited & bit != 0
                && sent.dirty[0] & bit == 0
                && table.kind == Some(Arg::Table)
                && table.value == *handle
                && self.base == Some(image[usize::from(l.base)])
        });
        let kind = if matches!(self.kind, ResultKind::Own | ResultKind::Table) && !exact {
            ResultKind::Root
        } else {
            self.kind
        };
        Outcome {
            kind,
            stable: self.stable,
            promoted: self.promoted,
        }
    }
}

pub(super) struct Ticket {
    pair: u8,
    stages: [Option<Probe>; 2],
}

impl Ticket {
    pub(super) fn new(profile: Profile) -> Self {
        Self {
            pair: profile.pair,
            stages: [Some(Probe::new(profile.ms)), profile.ps.map(Probe::new)],
        }
    }

    pub(super) fn stage(&mut self, index: usize) -> Option<&mut Probe> {
        self.stages.get_mut(index)?.as_mut()
    }

    pub(super) fn finish(self, sent: &Sent, indirect: bool) -> Case {
        let [ms, ps] = self.stages.map(|p| p.map_or(ABSENT, |p| p.finish(sent)));
        Case {
            pair: self.pair,
            ms,
            ps,
            path: if indirect {
                Path::Indirect
            } else {
                Path::Direct
            },
        }
    }
}

// MaxCommandCount and count-buffer presence are CPU metadata. Neither is
// the amount of work actually done by an indirect command.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum Path {
    Direct,
    Zero,
    Clamped,
    Indirect,
    Counted,
    NoRecords,
    Unknown,
}

impl Path {
    pub(super) fn indirect(max: u32, counted: bool, ordinary: bool) -> Self {
        if !ordinary {
            Self::Unknown
        } else if max == 0 {
            Self::NoRecords
        } else if counted {
            Self::Counted
        } else {
            Self::Indirect
        }
    }

    fn direct(self) -> bool {
        matches!(self, Self::Direct | Self::Zero | Self::Clamped)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct Case {
    pair: u8,
    path: Path,
    ms: Outcome,
    ps: Outcome,
}

impl Case {
    pub(super) fn name(self) -> &'static str {
        PAIRS[usize::from(self.pair)].label
    }

    fn ready(self) -> (bool, bool, bool) {
        // A counted indirect command remains a command-level opportunity only.
        let active = matches!(self.path, Path::Direct | Path::Counted | Path::Indirect);
        let ready = |s: Outcome| active && matches!(s.kind, ResultKind::Own | ResultKind::Table);
        let (m, p) = (ready(self.ms), ready(self.ps));
        (m, p, m && (p || PAIRS[usize::from(self.pair)].ps.is_none()))
    }

    pub(crate) fn valid(self, name: &str, work: u32) -> bool {
        self.name() == name
            && match self.path {
                Path::Direct => (1..=65535).contains(&work),
                Path::Zero | Path::NoRecords => work == 0,
                Path::Clamped => work == 65535,
                Path::Indirect | Path::Counted => work > 0,
                Path::Unknown => true,
            }
    }

    pub(super) fn route(self, path: Path, work: u32) -> Option<Self> {
        let case = Self { path, ..self };
        if path.direct() != self.path.direct() || !case.valid(self.name(), work) {
            return None;
        }
        Some(case)
    }
}

#[derive(Default)]
struct Cost {
    commands: u64,
    groups: u64,
    max_records: u64,
    ticks: u64,
    longest: u64,
}

#[derive(Default)]
pub(crate) struct Window {
    cases: std::collections::BTreeMap<Case, Cost>,
}

impl Window {
    pub(crate) fn add(&mut self, case: Case, work: u32, ticks: u64) {
        let row = self.cases.entry(case).or_default();
        row.commands += 1;
        row.ticks += ticks;
        row.longest = row.longest.max(ticks);
        if case.path.direct() {
            row.groups += u64::from(work);
        } else if case.path != Path::Unknown {
            row.max_records += u64::from(work);
        }
    }

    pub(crate) fn commands(&self) -> u64 {
        self.cases.values().map(|r| r.commands).sum()
    }

    // Exact count, ticks and longest per label, including zero recorded
    // commands. Extra/missing commands at different pairs cannot cancel.
    fn residual(&self, landed: impl Fn(&str) -> (u64, u64, u64)) -> u64 {
        let mut error = 0;
        for (i, pair) in PAIRS.iter().enumerate() {
            let (mut count, mut ticks, mut longest) = (0u64, 0u64, 0u64);
            for (_, row) in self
                .cases
                .iter()
                .filter(|(case, _)| usize::from(case.pair) == i)
            {
                count += row.commands;
                ticks += row.ticks;
                longest = longest.max(row.longest);
            }
            let (n, t, l) = landed(pair.label);
            error += count.abs_diff(n).max(u64::from((ticks, longest) != (t, l)));
        }
        error
    }

    pub(crate) fn publish(
        &self,
        queue: usize,
        hz: u64,
        frames: f64,
        landed: impl Fn(&str) -> (u64, u64, u64),
    ) {
        let error = self.residual(landed);
        if error != 0 || (queue != crate::queues::GRAPHICS && !self.cases.is_empty()) {
            crate::cardzones::miss_draws(error.max(1), "padding watch timing mismatch");
            return;
        }
        if self.cases.is_empty() {
            return;
        }
        for (case, row) in &self.cases {
            let pair = &PAIRS[usize::from(case.pair)];
            let (ms_ready, ps_ready, all_ready) = case.ready();
            tracing::info!(
                "padding watch cost queue {queue} hz {hz} frames {frames:.0} mesh {} pixel {} path {:?} \
                 ms {:?} ms_stable {} ms_promoted {} ps {:?} ps_stable {} ps_promoted {} \
                 ms_ready {} ps_ready {} all_ready {} commands {} groups {} max_records {} ticks {} longest {}",
                pair.mesh,
                pair.pixel,
                case.path,
                case.ms.kind,
                u8::from(case.ms.stable),
                u8::from(case.ms.promoted),
                case.ps.kind,
                u8::from(case.ps.stable),
                u8::from(case.ps.promoted),
                u8::from(ms_ready),
                u8::from(ps_ready),
                u8::from(all_ready),
                row.commands,
                row.groups,
                row.max_records,
                row.ticks,
                row.longest,
            );
        }
        REPORTS.fetch_add(self.commands(), Relaxed);
    }
}

// Cumulative recording-side totals. In-flight work crosses reporting windows,
// so do not subtract these per-window counts from the landed cost lines.
#[derive(Clone, Copy)]
pub(crate) enum Edge {
    QualifiedPSO,
    RefusedPSO,
    DirectMasked,
    DirectDropped,
    DirectOutside,
    IndirectMasked,
    IndirectDropped,
    IndirectOutside,
    NoRecords,
    MeshXIndirectDropped,
    Unclassified,
    DirectAxesIgnored,
    IssuedDirect,
    IssuedIndirect,
    TaggedDirect,
    TaggedIndirect,
    UnknownMetadata,
}

const N: usize = Edge::UnknownMetadata as usize + 1;
static EDGES: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static REPORTS: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(crate) fn edge(e: Edge) {
    if crate::cardzones::times() && enabled() {
        EDGES[e as usize].fetch_add(1, Relaxed);
    }
}

pub(crate) fn coverage() {
    if !enabled() {
        return;
    }
    let get = |e: Edge| EDGES[e as usize].load(Relaxed);
    use Edge::*;
    tracing::info!(
        "padding watch cumulative qualified_pso {} refused_pso {} direct_masked {} direct_dropped {} direct_outside {} \
         indirect_masked {} indirect_dropped {} indirect_outside {} no_records {} mesh_x_indirect_dropped {} \
         unclassified {} direct_axes_ignored {} issued_direct {} issued_indirect {} tagged_direct {} tagged_indirect {} unknown_metadata {} reported {}",
        get(QualifiedPSO),
        get(RefusedPSO),
        get(DirectMasked),
        get(DirectDropped),
        get(DirectOutside),
        get(IndirectMasked),
        get(IndirectDropped),
        get(IndirectOutside),
        get(NoRecords),
        get(MeshXIndirectDropped),
        get(Unclassified),
        get(DirectAxesIgnored),
        get(IssuedDirect),
        get(IssuedIndirect),
        get(TaggedDirect),
        get(TaggedIndirect),
        get(UnknownMetadata),
        REPORTS.load(Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::super::SentSlot;
    use super::*;

    #[test]
    fn padding_watch_rejects_mixed_or_relaxed_requests() {
        assert!(authorized(Some("1"), Some("1"), true, true));
        for value in [
            None,
            Some(""),
            Some("0"),
            Some("yes"),
            Some("1 "),
            Some("variants:c"),
        ] {
            assert!(!authorized(value, Some("1"), true, true));
            assert!(!authorized(Some("1"), value, true, true));
        }
        assert!(!authorized(Some("1"), Some("1"), false, true));
        assert!(!authorized(Some("1"), Some("1"), true, false));
    }

    #[test]
    fn padding_watch_exact_pair_and_final_container_only() {
        let a = &PAIRS[0];
        assert_eq!(pair(a.mesh, a.pixel), Some(0));
        assert_eq!(pair(a.mesh, PAIRS[2].pixel), None);
        assert_eq!(pair(a.pixel, a.mesh), None);
        assert!(
            PAIRS
                .iter()
                .enumerate()
                .all(|(i, p)| pair(p.mesh, p.pixel) == Some(i as u8))
        );
        for p in &PAIRS {
            assert!(pin(p.mesh).is_some() && pin(p.pixel).is_some());
            assert!(p.label.starts_with("draws: mesh ") && p.label.ends_with(p.pixel));
        }
        let mut dx = [1u8; 48];
        dx[..4].copy_from_slice(b"DXBC");
        dx[24..28].copy_from_slice(&48u32.to_le_bytes());
        let digest = fingerprint(&dx).unwrap();
        for i in 0..dx.len() {
            let mut altered = dx;
            altered[i] ^= 1;
            assert_eq!(fingerprint(&altered) == Some(digest), (4..20).contains(&i));
            assert_eq!(fingerprint(&dx[..i]), None);
        }
    }

    fn word(index: u32, slot: u8, root: RootType) -> UserData {
        UserData {
            index,
            slot,
            root,
            dword: 0,
        }
    }

    #[test]
    fn padding_watch_requires_one_table_root_one_zero_and_exact_tail() {
        let users = [
            word(5, 0, RootType::Table),
            word(18, 0, RootType::Other(emit::USER_ZERO)),
        ];
        assert_eq!(indices(&users, Some(0)), Some((5, 18)));
        assert_eq!(indices(&users, Some(1)), None);
        for extra in [
            word(19, 1, RootType::Table),
            word(3, 0, RootType::Table),
            word(5, 1, RootType::Constants),
            word(9, 0, RootType::Other(emit::USER_ZERO)),
            word(u32::MAX, 1, RootType::Table),
        ] {
            assert_eq!(indices(&[users[0], users[1], extra], Some(0)), None);
        }
        let mut altered = users;
        altered[0].dword = 1;
        assert_eq!(indices(&altered, Some(0)), None);
        altered = users;
        altered[1].index = 17;
        assert_eq!(indices(&altered, Some(0)), None);
        altered[1].index = 18;
        altered[1].slot = 1;
        assert_eq!(indices(&altered, Some(0)), None);
    }

    const MS: Layout = Layout {
        slot: 0,
        entry: 48,
        base: 5,
        zero: 18,
        constants: 3,
        table: 6,
    };

    fn ready() -> (Sent, [u32; 20], Probe) {
        let mut sent = Sent::default();
        let mut words = [0u32; 20];
        words[5] = 64 * 8;
        sent.valid[0] = (1 << 3) | (1 << 6);
        sent.visited = 1 << 6;
        sent.slots[0][3] = SentSlot {
            kind: Some(Arg::Constants),
            value: 0,
            #[cfg(not(feature = "continuation"))]
            constant_index: 0,
        };
        sent.slots[0][6] = SentSlot {
            kind: Some(Arg::Table),
            value: 47,
            #[cfg(not(feature = "continuation"))]
            constant_index: 0,
        };
        sent.const_words_mut(0, 3).set_words(&words);
        (sent, words, Probe::new(MS))
    }

    #[test]
    fn padding_watch_rejects_ambiguous_missing_short_cached_and_wrapped_placements() {
        for (slot, offset, mapped, len, expected) in [
            (1, 64, Some(512), 49, ResultKind::Missing),
            (0, 64, Some(512), 48, ResultKind::Short),
            (0, 64, None, 49, ResultKind::Placement),
            (0, 65, Some(520), 49, ResultKind::Placement),
            (0, (1 << 29) + 64, Some(512), 49, ResultKind::Placement),
            (0, u64::MAX, Some(512), 49, ResultKind::Placement),
            (0, 64, Some(512), 49, ResultKind::Own),
        ] {
            let (sent, values, mut p) = ready();
            p.placed(slot, offset, mapped, Some(&[0; 49][..len]), true);
            p.capture(3, &values, Some(47), &sent, false);
            assert_eq!(p.finish(&sent).kind, expected);
        }
        for reason in [ResultKind::Cached, ResultKind::Alias, ResultKind::Placement] {
            let (sent, values, mut p) = ready();
            if reason == ResultKind::Cached {
                p.cached(0);
            }
            if reason == ResultKind::Alias {
                p.placed(0, 64, Some(512), Some(&[2; 49]), false);
            }
            p.placed(
                0,
                64,
                Some(512),
                (reason != ResultKind::Placement).then_some(&[3; 49][..]),
                false,
            );
            p.capture(3, &values, Some(47), &sent, true);
            assert_eq!(p.finish(&sent).kind, reason);
        }
    }

    #[test]
    fn padding_watch_rechecks_final_binding_and_distinguishes_unchanged_roots_from_own_cache() {
        for case in 0..14 {
            let (mut sent, mut values, mut probe) = ready();
            probe.placed(0, 64, Some(512), Some(&[0xffff_ffff; 49]), false);
            if case == 1 {
                sent.valid[0] &= !(1 << 3);
            }
            if case == 2 {
                values[19] = 1;
            }
            if case == 3 {
                values[18] = 1;
            }
            if case == 4 {
                values[5] = 0;
            }
            if case == 5 {
                sent.const_words_mut(0, 3).words_mut()[8] = 42;
            }
            let param = if case == 6 { 4 } else { 3 };
            if case != 7 {
                probe.capture(param, &values, Some(47), &sent, true);
            }
            if case == 8 {
                probe.capture(3, &values, Some(47), &sent, true);
            }
            if case == 9 {
                sent.visited = 0;
            }
            if case == 10 {
                sent.slots[0][6].value = 48;
            }
            if case == 11 {
                sent.slots[0][3].kind = None;
            }
            if case == 12 {
                sent.dirty[0] = 1 << 6;
            }
            if case == 13 {
                sent.const_words_mut(0, 3).words_mut()[8] = 99;
            }
            // Differential emit, unchanged emit and a final overwrite are distinct.
            if case == 5 {
                sent.const_words_mut(0, 3).set_words(&values);
            }
            let result = probe.finish(&sent);
            if matches!(case, 0 | 5) {
                assert_eq!(result.kind, ResultKind::Table);
                assert_eq!(result.stable, case == 0);
                assert!(result.promoted);
            } else {
                assert_eq!(result.kind, ResultKind::Root);
            }
        }
    }

    #[test]
    fn padding_watch_distinguishes_both_stages_paths_and_unknown_work() {
        let (sent, values, mut p) = ready();
        p.placed(0, 64, Some(512), Some(&[0; 49]), true);
        p.capture(3, &values, Some(47), &sent, false);
        let hit = p.finish(&sent);
        let miss = Probe::new(MS).finish(&sent);
        let make = |path| Case {
            pair: 0,
            path,
            ms: hit,
            ps: miss,
        };
        let mut w = Window::default();
        let direct = make(Path::Direct);
        assert_eq!(direct.ready(), (true, false, false));
        for path in [Path::Clamped, Path::Zero, Path::Unknown, Path::NoRecords] {
            assert_eq!(make(path).ready(), (false, false, false));
        }
        let both = Case { ps: hit, ..direct };
        assert_eq!(both.ready(), (true, true, true));
        let solo = Case {
            pair: 2,
            ps: ABSENT,
            ..direct
        };
        assert_eq!(solo.ready(), (true, false, true));
        assert!(direct.route(Path::Indirect, 1).is_none());
        assert!(make(Path::Indirect).route(Path::Direct, 1).is_none());
        assert!(direct.valid(direct.name(), 1));
        assert!(!direct.valid(PAIRS[1].label, 1));
        assert!(!direct.valid(direct.name(), 0));
        assert!(!direct.valid(direct.name(), 65536));
        assert!(!make(Path::Counted).valid(direct.name(), 0));
        assert_eq!(Path::indirect(1, true, false), Path::Unknown);
        assert_eq!(Path::indirect(0, true, true), Path::NoRecords);
        assert_eq!(Path::indirect(8, true, true), Path::Counted);
        assert_eq!(Path::indirect(8, false, true), Path::Indirect);
        w.add(direct, 4, 22);
        w.add(direct, 8, 30);
        w.add(make(Path::Counted), 9, 12);
        assert_eq!(w.cases[&direct].groups, 12);
        assert_eq!(w.cases[&direct].longest, 30);
        assert_eq!(w.cases[&make(Path::Counted)].groups, 0);
        assert_eq!(w.cases[&make(Path::Counted)].max_records, 9);
        assert_eq!(w.commands(), 3);
        assert_eq!(
            w.residual(|label| if label == direct.name() {
                (3, 64, 30)
            } else {
                (0, 0, 0)
            }),
            0
        );
        assert!(
            w.residual(|label| if label == direct.name() {
                (3, 63, 30)
            } else {
                (0, 0, 0)
            }) > 0
        );
        assert!(
            w.residual(|label| if label == direct.name() {
                (3, 64, 29)
            } else {
                (0, 0, 0)
            }) > 0
        );
        assert_eq!(w.residual(|_| (0, 0, 0)), 3);
        assert_eq!(
            w.residual(|label| if label == direct.name() {
                (2, 64, 30)
            } else if label == PAIRS[1].label {
                (1, 1, 1)
            } else {
                (0, 0, 0)
            }),
            2
        );
    }
}
