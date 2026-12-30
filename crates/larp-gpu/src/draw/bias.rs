//! Private diagnostic for the packed promoted SRV shifts actually sent to
//! direct and indirect compute. No shader changes, uploaded reads or PSO switches.
//! The only dynamic datum inspected is the CPU copy of one final root word.
use super::PromotedHit;
use crate::pipeline::host::Stage;
use larp_shader::{
    HwStage, RootType,
    emit::{self, UserData},
};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicU64, Ordering::Relaxed},
};

// Ordinary compute programs where the offline survey saw raw reads in
// t128..t143, space1. This list grants no permission to specialize a shader.
const TARGETS: &[&str] = &[
    "03e3e26783a5799b",
    "0a5ecfee6b79e13b",
    "0c028454b58543f0",
    "117143a278e9a631",
    "17e736204a05a105",
    "230256e20bfd61ab",
    "231d2daa66789312",
    "2bf91065944bcff4",
    "2da4beb386509b77",
    "2f03a2df10503cef",
    "2fe078146e7045ff",
    "34992f2b65a789a5",
    "39f0e9aeb156a61c",
    "3a6594961b9247e7",
    "3b471c122be79b3e",
    "3b9d6c2ddaae83d8",
    "3d002bca51069e01",
    "488b12f581b37bfc",
    "4e65e4280be47b4b",
    "5002dc855d7c1bdd",
    "577248728544d74b",
    "5a51983c7d66607b",
    "5cf00dc39042edaf",
    "63381c3250b287fa",
    "660814153af43185",
    "68029c67dca01425",
    "6bb493a39685ddcc",
    "7168dd781ca7efb9",
    "71883e40620a567a",
    "731a39171b568298",
    "764ca63daec9c616",
    "84cab312955c0693",
    "87bf9e3f2bf2f052",
    "87df99711607dd60",
    "8bbcbda6008eaa37",
    "8cb27ccf2d50c606",
    "922e1d0ee1e19a85",
    "93cbd0fbe56c13e3",
    "982f3cccd5c04294",
    "9938c251a313fe28",
    "9a6eb0b35e956927",
    "9f017d9011377efa",
    "a3d1a26ad0c8c2cd",
    "a47d0bb7c7e1e8ca",
    "a5399b214713f180",
    "a53a7977fe762268",
    "a5dcdb5ab74beaeb",
    "a64f464c720ebaed",
    "a73284b60aa303ed",
    "aa107f09071811ca",
    "b2b1ea29bc3987db",
    "b48d48f8304e5bd3",
    "b80cd30e37e3fa05",
    "ba8d7e9186d13c60",
    "bad01f53f53248e5",
    "be6ce5d849d51127",
    "c7feccae4e01e454",
    "cb6adcc6da2613ff",
    "cf7a9d328289d2a8",
    "d0130073bb6f7a7d",
    "d2c52fcd936985b4",
    "d9978c76c746d809",
    "dd411d22d78b3625",
    "df11dcd012cd7382",
    "e82463dae16a79ee",
    "f1eff11f31566a6e",
    "f753697c1c03772b",
    "f802d53d26885280",
    "fd46520032208bed",
    "ffdb43445541c981",
];

static ENABLED: OnceLock<bool> = OnceLock::new();

fn enabled() -> bool {
    if cfg!(feature = "native-profile") {
        return false;
    }
    *ENABLED.get_or_init(|| {
        std::env::var("VODKA_TEST_SRV_BIAS").as_deref() == Ok("observe")
            && supported()
            && !crate::cardzones::times()
    })
}

pub(super) fn supported() -> bool {
    [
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
            "VODKA_TEST_DRAW_ARMS",
            "VODKA_TEST_COMBINED",
            "VODKA_TEST_INSTANCE_TIMES",
            "VODKA_TEST_NATIVE_BANDS",
            "VODKA_TEST_OBJECT_UPLOADS",
            "VODKA_TEST_MESH_WORDS",
            "LARP_SHADER_PROFILES",
            "VODKA_TEST_RT_DECODE_PACK",
            "VODKA_TEST_RT_DECODE_COUNTS",
            "VODKA_TEST_DISPATCH_UAV",
            "VODKA_TEST_CLASS_SLOTS",
            "VODKA_TEST_PRIVATE_TILES",
            "VODKA_TEST_TEXTURE_DONOR",
            "VODKA_TEST_MEMORY_COUNTS",
            "LARP_INLINE_COMPUTE_V2",
            "LARP_INLINE_COMPUTE",
            "LARP_ALIAS_OWN",
        ]
        .iter()
        .all(|k| std::env::var_os(k).is_none())
        && !crate::gamedisplay::memory_enabled()
        && !crate::rrraw::configured()
        && !crate::rrraw::armed()
        && crate::vendor::supports_band_trial()
        && emit::supports_mesh_timing()
}

// A dispatch ticket never enters the cached pipeline or command list. The
// proof is local to a single successful direct call. No host memory is read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Word {
    param: u32,
    dwords: u32,
    index: u32,
}

impl Word {
    #[cfg(test)]
    pub(crate) fn test_shift_word() -> Self {
        Self {
            param: 4,
            dwords: 8,
            index: 6,
        }
    }

    fn validate(s: &Layout, index: u32, rewritten: u32) -> Option<Self> {
        if index != s.index || s.roots == 0 || !(1..=65536).contains(&rewritten) {
            return None;
        }
        Some(Self {
            param: s.param,
            dwords: s.dwords,
            index,
        })
    }
}

pub(crate) fn specialization(
    stage: &Stage,
    group: Option<(u32, u32)>,
    index: u32,
    rewritten: u32,
    planned: bool,
) -> Option<Word> {
    let enabled = if planned {
        crate::joint::rendering() && !requested_timing() && !stage.plan.needs_inline_v2
    } else {
        timing()
    };
    if !enabled
        || stage.quad
        || stage.lean
        || stage.fallback
        || stage.plan.inline.is_some()
        || stage.shader.stage != "compute"
        || stage.translated().host.stage != HwStage::Cs
        || stage.translated().replaced
        || TARGETS.binary_search(&stage.shader.hash.as_str()).is_err()
    {
        return None;
    }
    Word::validate(&stage_layout(stage, group)?, index, rewritten)
}

pub(crate) fn requested_timing() -> bool {
    if cfg!(feature = "native-profile") {
        return false;
    }
    static REQUESTED: OnceLock<bool> = OnceLock::new();
    *REQUESTED.get_or_init(|| std::env::var("VODKA_TEST_SRV_BIAS").as_deref() == Ok("sample"))
}

pub(crate) fn timing() -> bool {
    static TIMING: OnceLock<bool> = OnceLock::new();
    *TIMING.get_or_init(|| {
        requested_timing()
            && std::env::var("LARP_CARD_TIMES").is_ok_and(|v| {
                v.strip_prefix("variants:")
                    .is_some_and(|path| std::path::Path::new(path).is_absolute())
            })
            && std::env::var_os("LARP_RECORD").is_none()
            && !larp_tracy::ON
            && supported()
            && crate::cardzones::times()
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Binding {
    pub(super) list: u64,
    pub(super) root: usize,
    pub(super) stock: usize,
}

pub(crate) struct Dispatch {
    word: Word,
    binding: Binding,
    seen: Option<bool>,
}

pub(crate) struct Ready {
    word: Word,
    groups: u32,
}

impl Ready {
    pub(super) fn groups(&self) -> u32 {
        self.groups
    }
    pub(crate) fn confirms(self, expected: Option<Word>) -> bool {
        expected == Some(self.word)
    }
}

impl Dispatch {
    pub(super) fn dwords(&self) -> u32 {
        self.word.dwords
    }

    pub(crate) fn new(word: Word, binding: Binding) -> Self {
        Self {
            word,
            binding,
            seen: None,
        }
    }

    // Inspect only after Sent::constants, including differential writes,
    // unchanged contents, promoted address hits and promoted content hits.
    pub(super) fn capture(&mut self, param: u32, values: &[u32], packed: u32) {
        self.seen = Some(
            self.seen.is_none()
                && param == self.word.param
                && values.len() == self.word.dwords as usize
                && packed == 0
                && values.get(self.word.index as usize) == Some(&0),
        );
    }

    pub(super) fn finish(
        self,
        current: Binding,
        known_zero: impl FnOnce(u32, u32) -> bool,
        groups: [u32; 3],
        clamped: bool,
        allowed: bool,
    ) -> Option<Ready> {
        if !allowed
            || clamped
            || self.seen != Some(true)
            || current != self.binding
            || current.root == 0
            || current.stock == 0
            || !known_zero(self.word.param, self.word.index)
            || groups
                .iter()
                .any(|v| !(1..=crate::indirect::PART).contains(v))
        {
            return None;
        }
        let groups = groups.into_iter().try_fold(1u32, u32::checked_mul)?;
        Some(Ready {
            word: self.word,
            groups,
        })
    }
}

// (packed pair ordinal, source table slot, entry, minimum live bytes, root parameter)
type Bound = (u8, u8, u32, u32, u32);

#[derive(Debug, Eq, PartialEq)]
struct Layout {
    param: u32,
    dwords: u32,
    index: u32,
    roots: u32,
    tables: u32,
    // Compare the full static binding identity when interning profiles.
    // Never report the host's bindings, live arguments or packed word.
    bindings: Box<[Bound]>,
    user: Box<[UserData]>,
}

fn pair(ordinal: u8) -> Option<u32> {
    3u32.checked_shl(2 * u32::from(ordinal))
}

fn layout(
    root: Option<(u32, u32)>,
    group_base: Option<(u32, u32)>,
    user: &[UserData],
    slots: &[(u8, u8, u32, u32)],
    bound: &[Bound],
    views: impl Iterator<Item = (u8, bool)>,
) -> Option<Layout> {
    let (param, dwords) = root?;
    if param >= 64
        || !(1..=64).contains(&dwords)
        || !dwords.is_multiple_of(4)
        || slots.len() != bound.len()
        || !(1..=16).contains(&slots.len())
    {
        return None;
    }
    let mut index = None;
    let mut group = None;
    let mut used = 0u64;
    for u in user {
        let bit = 1u64.checked_shl(u.index)?;
        if u.index >= dwords || used & bit != 0 {
            return None;
        }
        used |= bit;
        if u.root == RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS)
            && (u.slot != 0 || u.dword != 0 || index.replace(u.index).is_some())
        {
            return None;
        }
        if u.root == RootType::Other(emit::USER_GROUP_BASE)
            && group.replace((param, u.index)).is_some()
        {
            return None;
        }
    }
    let index = index?;
    if group != group_base || (64 - used.leading_zeros()).next_multiple_of(4) != dwords {
        return None;
    }
    let mut params = 1u64 << param;
    let mut roots = 0;
    for (i, &(ordinal, slot, entry, bytes, dest)) in bound.iter().enumerate() {
        let mask = pair(ordinal)?;
        let dest_bit = 1u64.checked_shl(dest)?;
        let reg = emit::PROMOTED_SRV_BASE.checked_add(ordinal)?;
        if roots & mask != 0
            || params & dest_bit != 0
            || !(16..=65_536).contains(&bytes)
            || !slots.contains(&(reg, slot, entry, bytes))
            || bound[..i]
                .iter()
                .any(|&(_, s, e, _, _)| (s, e) == (slot, entry))
        {
            return None;
        }
        roots |= mask;
        params |= dest_bit;
    }
    let mut tables = 0;
    for (ordinal, raw) in views {
        if raw {
            let mask = pair(ordinal)?;
            if (roots | tables) & mask != 0 {
                return None;
            }
            tables |= mask;
        } else if ordinal != u8::MAX {
            return None;
        }
    }
    Some(Layout {
        param,
        dwords,
        index,
        roots,
        tables,
        bindings: bound.into(),
        user: user.into(),
    })
}

fn stage_layout(stage: &Stage, group_base: Option<(u32, u32)>) -> Option<Layout> {
    let host = &stage.translated().host;
    let srvs = stage
        .promoted_table_srvs
        .iter()
        .map(|&(i, _, _, shape, _)| (i, shape == 11));
    let uavs = stage
        .promoted_table_uavs
        .iter()
        .map(|&(i, _, _, shape, _)| (i, shape & 0x3f == 11));
    let srv_bundle = stage
        .promoted_bundle
        .iter()
        .flat_map(|b| &b.entries)
        .map(|&(_, i, _, _, shape)| (i, shape == 11));
    let uav_bundle = stage
        .promoted_uav_bundle
        .iter()
        .flat_map(|b| &b.entries)
        .map(|&(_, i, _, _, shape)| (i, shape & 0x3f == 11));
    layout(
        stage.user_data,
        group_base,
        &host.user_data,
        &host.promoted_srvs,
        &stage.promoted_srvs,
        srvs.chain(srv_bundle).chain(uavs).chain(uav_bundle),
    )
}

// Reuse the checked packed-pair layout without enabling bias telemetry.
pub(super) fn rows_layout(stage: &Stage, base: Option<(u32, u32)>) -> Option<[u32; 3]> {
    let l = stage_layout(stage, base)?;
    Some([l.param, l.dwords, l.index])
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Route {
    Direct,
    Indirect,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Source {
    Fresh,
    Address,
    Content,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Class {
    AllZero,
    RootsZeroOnly,
    Shifted,
    Unknown,
}

fn classify(plan: Option<&Layout>, param: u32, values: &[u32], packed: u32) -> Class {
    let Some(plan) = plan else {
        return Class::Unknown;
    };
    if param != plan.param
        || values.len() != plan.dwords as usize
        || values.get(plan.index as usize) != Some(&packed)
        || packed & !(plan.roots | plan.tables) != 0
    {
        return Class::Unknown;
    }
    if packed == 0 {
        Class::AllZero
    } else if packed & plan.roots == 0 {
        Class::RootsZeroOnly
    } else {
        Class::Shifted
    }
}

#[derive(Default)]
struct Counts {
    // One relaxed increment per successful bind. Snapshots are cumulative.
    buckets: [[AtomicU64; 4]; 3],
    missing: AtomicU64,
}

impl Counts {
    fn read(&self) -> ([[u64; 4]; 3], u64) {
        (
            self.buckets
                .each_ref()
                .map(|r| r.each_ref().map(|x| x.load(Relaxed))),
            self.missing.load(Relaxed),
        )
    }
}

pub(crate) struct Profile {
    program: &'static str,
    id: usize,
    layout: Option<Layout>,
    counts: [Counts; 2],
}

static PROFILES: Mutex<Vec<Arc<Profile>>> = Mutex::new(Vec::new());

pub(crate) fn plan(stages: &[Stage], group_base: Option<(u32, u32)>) -> Option<Arc<Profile>> {
    if !enabled() {
        return None;
    }
    let [stage] = stages else { return None };
    let program = TARGETS[TARGETS.binary_search(&stage.shader.hash.as_str()).ok()?];
    if stage.shader.stage != "compute"
        || stage.quad
        || stage.fallback
        || stage.lean
        || stage.plan.inline.is_some()
        || stage.translated().host.stage != HwStage::Cs
        || stage.translated().replaced
    {
        return None;
    }
    let layout = stage_layout(stage, group_base);
    let mut all = PROFILES.lock().ok()?;
    if let Some(profile) = all
        .iter()
        .find(|p| p.program == program && p.layout == layout)
    {
        return Some(profile.clone());
    }
    if all.len() >= 2 * TARGETS.len() {
        drop(all);
        static LIMIT: std::sync::Once = std::sync::Once::new();
        LIMIT.call_once(|| tracing::warn!("root SRV bias diagnostic profile limit reached"));
        return None;
    }
    let profile = Arc::new(Profile {
        program,
        id: all.len(),
        layout,
        counts: Default::default(),
    });
    all.push(profile.clone());
    Some(profile)
}

// A bind can still fail after setting constants. Retain just its class until
// the existing final success point, discarding incomplete binds automatically.
pub(super) struct Sample<'a> {
    profile: &'a Profile,
    route: Route,
    result: Option<(Source, Class)>,
}

impl<'a> Sample<'a> {
    pub(super) fn new(profile: &'a Profile, route: Route) -> Self {
        Self {
            profile,
            route,
            result: None,
        }
    }

    pub(super) fn capture(
        &mut self,
        param: u32,
        values: &[u32],
        packed: u32,
        hit: Option<PromotedHit>,
    ) {
        if let Some((_, prior)) = &mut self.result {
            *prior = Class::Unknown;
            return;
        }
        let source = match hit {
            None => Source::Fresh,
            Some(PromotedHit::Address(_)) => Source::Address,
            Some(PromotedHit::Content(_)) => Source::Content,
        };
        self.result = Some((
            source,
            classify(self.profile.layout.as_ref(), param, values, packed),
        ));
    }

    pub(super) fn finish(self) {
        let counts = &self.profile.counts[self.route as usize];
        let counter = match self.result {
            Some((source, class)) => &counts.buckets[source as usize][class as usize],
            None => &counts.missing,
        };
        counter.fetch_add(1, Relaxed);
    }
}

// Runs on the existing periodic report path even with card timing disabled.
pub(crate) fn report() {
    super::root_observer::report();
    crate::pipeline::host::variant_replay::alignment::report();
    if ENABLED.get() != Some(&true) {
        return;
    }
    let Ok(all) = PROFILES.lock().map(|entries| entries.clone()) else {
        return;
    };
    for p in all {
        for route in [Route::Direct, Route::Indirect] {
            let ([fresh, address, content], missing) = p.counts[route as usize].read();
            let binds = fresh.into_iter().chain(address).chain(content).sum::<u64>() + missing;
            if binds == 0 {
                continue;
            }
            tracing::info!(
                program = p.program,
                profile = p.id as u64,
                ?route,
                valid = p.layout.is_some(),
                binds,
                ?fresh,
                ?address,
                ?content,
                missing,
                "root SRV bias diagnostic"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user() -> [UserData; 2] {
        [
            UserData {
                index: 1,
                slot: 0,
                root: RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS),
                dword: 0,
            },
            UserData {
                index: 3,
                slot: 0,
                root: RootType::Other(emit::USER_GROUP_BASE),
                dword: 0,
            },
        ]
    }

    const SLOTS: [(u8, u8, u32, u32); 2] = [(128, 4, 6, 32), (130, 5, 8, 64)];
    const ROOTS: [Bound; 2] = [(2, 5, 8, 64, 2), (0, 4, 6, 32, 1)];

    fn shape() -> Layout {
        layout(
            Some((0, 4)),
            Some((0, 3)),
            &user(),
            &SLOTS,
            &ROOTS,
            [(u8::MAX, false), (15, true)].into_iter(),
        )
        .unwrap()
    }

    fn profile() -> Profile {
        Profile {
            program: TARGETS[0],
            id: 0,
            layout: Some(shape()),
            counts: Default::default(),
        }
    }

    fn late(shape: &Layout) -> Dispatch {
        Dispatch::new(
            Word::validate(shape, 1, 3).unwrap(),
            Binding {
                list: 42,
                root: 100,
                stock: 50,
            },
        )
    }

    fn capture(d: &mut Dispatch) {
        d.capture(0, &[9, 0, 8, 0], 0);
    }

    #[test]
    fn late_only_allows_the_programs_actual_word_after_rewriting() {
        let s = shape();
        assert!(Word::validate(&s, 1, 1).is_some());
        for index in [0, 2, 3, 4, 32, u32::MAX] {
            assert!(Word::validate(&s, index, 1).is_none());
        }
        assert!(Word::validate(&s, 1, 0).is_none());
        assert!(Word::validate(&s, 1, u32::MAX).is_none());
        let mut s = s;
        s.roots = 0;
        assert!(Word::validate(&s, 1, 1).is_none());
    }

    #[test]
    fn late_requires_a_fresh_single_all_zero_send_and_the_same_live_root_image() {
        let who = Binding {
            list: 42,
            root: 100,
            stock: 50,
        };
        let s = shape();
        let mut token = late(&s);
        assert_eq!(token.dwords(), 4);
        capture(&mut token);
        let ready = token
            .finish(who, |p, i| (p, i) == (0, 1), [4, 6, 3], false, true)
            .unwrap();
        assert_eq!(ready.groups(), 72);
        for invalid in [
            Binding { list: 43, ..who },
            Binding { root: 101, ..who },
            Binding { stock: 51, ..who },
        ] {
            let mut d = late(&s);
            capture(&mut d);
            assert!(
                d.finish(invalid, |_, _| true, [2, 4, 5], false, true)
                    .is_none()
            );
        }
        for mode in 0..10 {
            let mut d = late(&s);
            match mode {
                0 => {}
                1 => {
                    capture(&mut d);
                    capture(&mut d);
                }
                2 => d.capture(1, &[9, 0, 8, 0], 0),
                3 => d.capture(0, &[9, 0, 8], 0),
                4 => d.capture(0, &[9, 0, 8, 0], 1),
                5 => d.capture(0, &[9, 1, 8, 0], 0),
                6 => d.capture(0, &[9, 1 << 30, 8, 0], 1 << 30),
                7 => d.capture(0, &[9, 1, 8, 0], 1),
                8 => {
                    d.capture(0, &[], 0);
                    capture(&mut d);
                }
                _ => capture(&mut d),
            }
            assert!(
                d.finish(who, |_, _| mode != 9, [2, 4, 5], false, true)
                    .is_none()
            );
        }
    }

    #[test]
    fn late_rejects_clamps_empty_work_unavailable_modes_and_group_count_overflow() {
        let s = shape();
        let who = Binding {
            list: 42,
            root: 100,
            stock: 50,
        };
        for (groups, clamped, allowed) in [
            ([0, 1, 1], false, true),
            ([4, 5, 0], false, true),
            ([4, 0, 3], false, true),
            ([65535, 65535, 2], false, true),
            ([65536, 1, 1], false, true),
            ([16, 256, 2], true, true),
            ([4, 5, 6], false, false),
        ] {
            let mut d = late(&s);
            capture(&mut d);
            assert!(
                d.finish(who, |_, _| true, groups, clamped, allowed)
                    .is_none()
            );
        }
    }

    #[test]
    fn bias_probe_accepts_only_the_surveyed_ordinary_programs() {
        assert_eq!(TARGETS.len(), 70);
        assert!(TARGETS.windows(2).all(|w| w[0] < w[1]));
        assert!(
            TARGETS
                .iter()
                .all(|s| s.len() == 16 && u64::from_str_radix(s, 16).is_ok())
        );
        assert!(TARGETS.binary_search(&"87df99711607dd60").is_ok());
        assert!(TARGETS.binary_search(&"2dc364df5d3278b8").is_err());
    }

    #[test]
    fn bias_probe_requires_a_unique_exact_word_and_disjoint_split_base() {
        let verify = |u: &[UserData], n, group| {
            layout(Some((0, n)), group, u, &SLOTS, &ROOTS, std::iter::empty()).is_some()
        };
        let group = Some((0, 3));
        assert!(verify(&user(), 4, group));
        assert!(!verify(&user(), 4, Some((0, 1))));
        assert!(!verify(&user(), 8, group));
        assert!(!verify(&user()[1..], 4, group));
        let changes: [fn(&mut [UserData; 2]); 5] = [
            |u| u[0].slot = 1,
            |u| u[0].dword = 1,
            |u| u[0].index = 3,
            |u| u[0].index = 65,
            |u| u[1].root = u[0].root,
        ];
        for change in changes {
            let mut u = user();
            change(&mut u);
            assert!(!verify(&u, 4, group));
        }
        let mut u = user();
        u[1].root = u[0].root;
        assert!(!verify(&u, 4, None));
    }

    #[test]
    fn bias_probe_checks_live_reg_slot_entry_size_and_parameter_without_order_assumptions() {
        let verify = |r: &[Bound], views: &[(u8, bool)]| {
            layout(
                Some((0, 4)),
                Some((0, 3)),
                &user(),
                &SLOTS,
                r,
                views.iter().copied(),
            )
            .is_some()
        };
        assert!(verify(&ROOTS, &[(15, true), (u8::MAX, false)]));
        assert!(!verify(&ROOTS[..1], &[]));
        for bad in [
            (0, 5, 8, 64, 2),
            (16, 5, 8, 64, 2),
            (2, 6, 8, 64, 2),
            (2, 5, 9, 64, 2),
            (2, 5, 8, 32, 2),
            (2, 5, 8, 64, 0),
            (2, 5, 8, 64, 1),
            (2, 5, 8, 64, 64),
        ] {
            assert!(!verify(&[bad, ROOTS[1]], &[]));
        }
        for bad in [
            (0, true),
            (2, true),
            (16, true),
            (u8::MAX, true),
            (7, false),
        ] {
            assert!(!verify(&ROOTS, &[bad]));
        }
        assert!(!verify(&ROOTS, &[(15, true), (15, true)]));
    }

    #[test]
    fn bias_probe_never_promotes_table_only_or_stale_data_to_whole_word_zero() {
        let s = shape();
        assert_eq!(s.roots, 0x33);
        assert_eq!(s.tables, 3 << 30);
        let classify_word = |w| classify(Some(&s), 0, &[9, w, 9, 0], w);
        assert_eq!(classify_word(0), Class::AllZero);
        assert_eq!(classify_word(1 << 31), Class::RootsZeroOnly);
        assert_eq!(classify_word((1 << 31) | 0x20), Class::Shifted);
        assert_eq!(classify_word(2), Class::Shifted);
        assert_eq!(classify_word(4), Class::Unknown);
        assert_eq!(classify(None, 0, &[0; 4], 0), Class::Unknown);
        assert_eq!(classify(Some(&s), 0, &[0], 0), Class::Unknown);
        assert_eq!(classify(Some(&s), 1, &[0; 4], 0), Class::Unknown);
        assert_eq!(classify(Some(&s), 0, &[0, 1, 0, 0], 0), Class::Unknown);
        assert_eq!(classify(Some(&s), 0, &[0; 4], 1), Class::Unknown);
    }

    #[test]
    fn bias_probe_counts_success_only_and_splits_replay_paths_and_routes() {
        let p = profile();
        let mut failed = Sample::new(&p, Route::Direct);
        failed.capture(0, &[0; 4], 0, None);
        // A later binding failed, so finish() is never called.
        let mut fresh = Sample::new(&p, Route::Direct);
        fresh.capture(0, &[0; 4], 0, None);
        fresh.finish();

        let mut address = Sample::new(&p, Route::Direct);
        address.capture(0, &[0, 2, 0, 0], 2, Some(PromotedHit::Address((2, 3))));
        address.finish();
        let mut content = Sample::new(&p, Route::Indirect);
        content.capture(
            0,
            &[0, 1 << 30, 0, 0],
            1 << 30,
            Some(PromotedHit::Content(3)),
        );
        content.finish();
        let mut repeated = Sample::new(&p, Route::Indirect);
        repeated.capture(0, &[0; 4], 0, None);
        repeated.capture(0, &[0; 4], 0, None);
        repeated.finish();
        Sample::new(&p, Route::Indirect).finish();
        assert_eq!(
            p.counts[0].read(),
            ([[1, 0, 0, 0], [0, 0, 1, 0], [0; 4]], 0)
        );
        assert_eq!(
            p.counts[1].read(),
            ([[0, 0, 0, 1], [0; 4], [0, 1, 0, 0]], 1)
        );
    }
}
