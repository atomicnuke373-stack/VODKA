//! Direct PS specialization. Only the final, complete b0 qualifies. A
//! private list or promoted-cache hit is neither proof nor a disqualifier.
use super::{Arg, Sent, State, padding};
use crate::host::HostList;
use crate::pipeline::host::{
    Stage,
    variant_replay::{self, Compiled, plan::Direct},
};
use larp_shader::{
    HwStage, RootType,
    emit::{self, UserData},
};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering::Relaxed},
};
use windows::Win32::Graphics::Direct3D12::ID3D12PipelineState;
use windows::core::Interface;

const N: usize = 20;
const ZERO: usize = 17;
const SHIFTS: usize = 18;
type Key = (u64, u64, u128);

pub(super) fn fields(users: &[UserData]) -> bool {
    let mut seen = 0u32;
    let (mut zero, mut shifts) = (false, false);
    for u in users {
        if u.index >= 19 || seen & (1 << u.index) != 0 {
            return false;
        }
        seen |= 1 << u.index;
        match u.root {
            RootType::Other(emit::USER_ZERO) => {
                if zero || u.index != ZERO as u32 || u.slot != 0 || u.dword != 0 {
                    return false;
                }
                zero = true;
            }
            RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS) => {
                if shifts || u.index != SHIFTS as u32 || u.slot != 0 || u.dword != 0 {
                    return false;
                }
                shifts = true;
            }
            _ => {}
        }
    }
    zero && shifts
}

pub(crate) struct Layout {
    key: Key,
    param: u32,
}

pub(crate) fn layout(stages: &[Stage], ms: &[u8], ps: &[u8], name: &str) -> Option<Layout> {
    let [m, p] = stages else { return None };
    if !matches!(
        m.shader.hash.as_str(),
        "fd08d25a8c755b78" | "18bbb989c875c8fb"
    ) || p.shader.hash != "2af15279e972b948"
        || name.len() != 32
        || !name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let key = (
        u64::from_str_radix(&m.shader.hash, 16).ok()?,
        u64::from_str_radix(&p.shader.hash, 16).ok()?,
        u128::from_str_radix(name, 16).ok()?,
    );
    let mut reserved = 0u64;
    for (s, bytes, id, expected, kind) in [
        (m, ms, key.0, "mesh", HwStage::Ms),
        (p, ps, key.1, "pixel", HwStage::Ps),
    ] {
        let (len, cost, digest) = padding::pin(&s.shader.hash)?;
        let t = s.translated();
        let h = &t.host;
        let (param, n) = s.user_data?;
        let bit = 1u64.checked_shl(param)?;
        if key.2 == 0
            || s.shader.stage != expected
            || h.stage != kind
            || s.quad
            || s.lean
            || s.fallback
            || t.replaced
            || s.walks_listed
            || s.heap_structures
            || s.plan.needs_inline_v2
            || s.plan.inline.is_some()
            || s.class_slots.is_some()
            || !s.matches_source_program(id)
            || n != N as u32
            || h.user_data_dwords() != N as u32
            || h.root_dwords() != cost
            || reserved & bit != 0
            || bytes.len() != len
            || !padding::matched_srvs(s)
            || padding::fingerprint(bytes)?.to_hex().as_str() != digest
        {
            return None;
        }
        reserved |= bit;
    }
    // Even t252 must not alias a constants parameter. No immutable CPU
    // descriptor image, placement, private list or root-table read is needed.
    if !stages.iter().all(|s| {
        padding::outside_roots(s, reserved)
            && s.root_srvs
                .iter()
                .all(|&(_, p)| p < 64 && reserved & (1u64 << p) == 0)
    }) || !p.translated().host.packed_shifts
        || !fields(&p.translated().host.user_data)
    {
        return None;
    }
    Some(Layout {
        key,
        param: p.user_data?.0,
    })
}

pub(super) fn final_words(sent: &Sent, param: u32, list: u64) -> Option<&[u32; N]> {
    let bit = 1u64.checked_shl(param)?;
    if sent.epochs[0].0 != list
        || sent.valid[0] & bit == 0
        || sent.dirty[0] & bit != 0
        || sent.slots[0][param as usize].kind != Some(Arg::Constants)
    {
        return None;
    }
    let mut hits = sent.const_params[0]
        .iter()
        .filter(|(slot, _)| *slot == param);
    let values = hits.next()?.1.words();
    if hits.next().is_some() {
        return None;
    }
    values.try_into().ok()
}

#[derive(Debug, PartialEq, Eq)]
enum Proof {
    Unknown,
    Shifted,
    Zero,
}

#[derive(Default)]
struct Capture {
    values: Option<[u32; N]>,
    invalid: bool,
    promoted: bool,
    unchanged: bool,
}

impl Capture {
    fn observe(&mut self, data: &[u32], packed: u32, cached: bool, unchanged: bool) {
        if self.values.is_some() || data.len() != N || data[SHIFTS] != packed {
            self.invalid = true;
            return;
        }
        self.values = data.try_into().ok();
        self.promoted = cached;
        self.unchanged = unchanged;
    }

    fn verify(&self, sent: &Sent, param: u32, list: u64) -> Proof {
        let Some(values) = self.values.as_ref() else {
            return Proof::Unknown;
        };
        if self.invalid
            || values[ZERO] != 0
            || values[19] != 0
            || final_words(sent, param, list) != Some(values)
        {
            Proof::Unknown
        } else if values[SHIFTS] != 0 {
            Proof::Shifted
        } else {
            Proof::Zero
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Binding {
    list: u64,
    root: usize,
    base: usize,
    title: usize,
}

impl Binding {
    fn matches(self, current: Self, kept: u64, groups: u32) -> bool {
        self == current
            && self.root != 0
            && self.base != 0
            && self.title != 0
            && self.list != 0
            && self.list == kept
            && (1..=65_535).contains(&groups)
    }
}

fn decide<T>(
    evidence: Proof,
    measure: bool,
    reserve: impl FnOnce() -> Option<(bool, T)>,
) -> Option<(bool, Option<T>)> {
    if evidence != Proof::Zero {
        return None;
    }
    if !measure {
        return Some((true, None));
    }
    let (choice, span) = reserve()?;
    Some((choice, Some(span)))
}

fn restore_base(bound: &mut usize, base: usize, bind: impl FnOnce()) {
    bind();
    *bound = base;
}

pub(crate) struct Trial {
    profile: Layout,
    root: usize,
    base: ID3D12PipelineState,
    shifted: Option<(&'static Direct, Compiled, Arc<str>)>,
    measure: bool,
    counts: Option<&'static Counts>,
}

impl Trial {
    pub(crate) fn new(
        profile: Layout,
        root: usize,
        base: &ID3D12PipelineState,
        shifted: Option<(&'static Direct, Compiled, Arc<str>)>,
        measure: bool,
        geometry: bool,
    ) -> Arc<Self> {
        let counts = if measure || crate::joint::auditing() {
            counts(profile.key, geometry)
        } else {
            None
        };
        Arc::new(Self {
            profile,
            root,
            base: base.clone(),
            shifted,
            measure,
            counts,
        })
    }

    pub(super) fn begin(
        self: &Arc<Self>,
        title: usize,
        list: u64,
        root: usize,
        base: usize,
    ) -> Option<Ticket> {
        if self.root != root || self.base.as_raw() as usize != base {
            return None;
        }
        Some(Ticket {
            expected: Binding {
                title,
                list,
                root,
                base,
            },
            capture: Capture::default(),
            trial: Arc::clone(self),
        })
    }
}

pub(super) struct Ticket {
    expected: Binding,
    capture: Capture,
    trial: Arc<Trial>,
}

impl Ticket {
    pub(super) fn same(&self, stage: usize, param: u32, data: &[u32], sent: &Sent) -> bool {
        stage == 1
            && self.trial.profile.param == param
            && final_words(sent, param, self.expected.list).is_some_and(|v| v.as_slice() == data)
    }

    // Sent::constants does not update the view-only visited mask. This
    // command-local observation is required even on a no-change return.
    pub(super) fn capture(
        &mut self,
        stage: usize,
        param: u32,
        data: &[u32],
        packed: u32,
        cached: bool,
        same: bool,
    ) {
        if stage == 1 && param == self.trial.profile.param {
            self.capture.observe(data, packed, cached, same);
        } else if stage == 1 || param == self.trial.profile.param {
            self.capture.invalid = true;
        }
    }

    pub(super) fn enter<'a>(
        self,
        state: &'a mut State,
        list: &'a HostList,
        groups: u32,
    ) -> Option<Issue<'a>> {
        let current = Binding {
            title: state.pipeline,
            list: list.id(),
            root: state.host_roots[0],
            base: state.host_pipeline,
        };
        let evidence = if self.expected.matches(current, state.kept_list, groups)
            && !state.quad_hidden
            && crate::joint::active()
            && !crate::rrraw::configured()
            && !crate::rrraw::armed()
        {
            self.capture
                .verify(&state.sent, self.trial.profile.param, current.list)
        } else {
            Proof::Unknown
        };
        let counts = self.trial.counts;
        if let Some(c) = counts {
            c.observed(&evidence, groups, &self.capture);
        }
        let &(row, ref next, ref name) = self.trial.shifted.as_ref()?;
        let mesh = self.trial.profile.key.0;
        let (switch, span) = decide(evidence, self.trial.measure, || {
            if !variant_replay::pixel_measuring() || !crate::cardzones::times() {
                crate::cardzones::miss_draws(1, "pixel shift timing mode changed");
                return None;
            }
            let (i, choice) = variant_replay::pixel_pick(mesh, crate::frame::current());
            let label = row.pixel_labels()[i].as_str();
            // Failure to reserve both stamps leaves the original PSO bound.
            let span = crate::cardzones::begin_draw_sample(list, label, groups)?;
            Some((choice, span))
        })?;
        let restore = if switch {
            let id = next.pso.as_raw() as usize;
            if state.noted_pipelines.insert(id) {
                list.used_pipeline(name);
            }
            state.keep_unk(list, id, Some(&next.unknown));
            // SAFETY: this is an open list with the identical verified root
            // and the selected mesh, graphics state and complete PS image.
            next.first
                .run(id, || unsafe { list.list.SetPipelineState(&next.pso) });
            state.host_pipeline = id;
            Some(Restore {
                list,
                state,
                trial: self.trial,
            })
        } else {
            None
        };
        Some(Issue {
            restore,
            span,
            row,
            counts,
        })
    }
}

struct Restore<'a> {
    list: &'a HostList,
    state: &'a mut State,
    trial: Arc<Trial>,
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        let base = &self.trial.base;
        let list = self.list;
        // SAFETY: the same open list already bound and retained this exact
        // primary or G20 PSO before the late switch. No roots are rewritten.
        restore_base(
            &mut self.state.host_pipeline,
            base.as_raw() as usize,
            || unsafe {
                list.list.SetPipelineState(base);
            },
        );
    }
}

// Field order also restores the base before the closing timestamp on unwind.
pub(super) struct Issue<'a> {
    restore: Option<Restore<'a>>,
    span: Option<crate::cardzones::DrawSpan<'a>>,
    row: &'static Direct,
    counts: Option<&'static Counts>,
}

impl Issue<'_> {
    pub(super) fn finish(self) {
        let changed = self.restore.is_some();
        drop(self.restore);
        drop(self.span);
        if let Some(c) = self.counts {
            c.add(if changed { 7 } else { 8 }, 1);
        }
        if changed {
            self.row.pixel_issued();
        }
    }
}

// A bounded census for audit and PS measurement. No user words, handles,
// device addresses, frame captures or per-draw logging. Different PSOs of
// the same shader pair and different mesh baselines stay distinct.
struct Counts {
    identity: OnceLock<(Key, bool)>,
    totals: [AtomicU64; 9],
}
impl Counts {
    const fn new() -> Self {
        Self {
            identity: OnceLock::new(),
            totals: [const { AtomicU64::new(0) }; 9],
        }
    }

    fn add(&self, i: usize, n: u64) {
        self.totals[i].fetch_add(n, Relaxed);
    }

    fn observed(&self, proof: &Proof, groups: u32, capture: &Capture) {
        self.add(0, u64::from(groups));
        self.add(
            match proof {
                Proof::Unknown => 1,
                Proof::Shifted => 2,
                Proof::Zero => 3,
            },
            1,
        );
        if *proof == Proof::Zero {
            self.add(4, u64::from(groups));
            if capture.promoted {
                self.add(5, 1);
            }
            if capture.unchanged {
                self.add(6, 1);
            }
        }
    }
}

static ROWS: [Counts; 128] = [const { Counts::new() }; 128];
static OVERFLOW: AtomicU64 = AtomicU64::new(0);

fn counts(key: Key, geometry: bool) -> Option<&'static Counts> {
    let identity = (key, geometry);
    let entry = ROWS
        .iter()
        .find(|r| *r.identity.get_or_init(|| identity) == identity);
    if entry.is_none() {
        OVERFLOW.fetch_add(1, Relaxed);
    }
    entry
}

pub(crate) fn report(frame: u64) {
    if !crate::joint::auditing() && !variant_replay::pixel_measuring() {
        return;
    }
    let overflow = OVERFLOW.load(Relaxed);
    if overflow != 0 {
        tracing::warn!(frame, overflow, "pixel shift census overflow");
    }
    for row in &ROWS {
        let Some(&((mesh, pixel, pso), geometry)) = row.identity.get() else {
            continue;
        };
        let [
            groups,
            unknown,
            shifted,
            zero,
            zero_groups,
            promoted,
            unchanged,
            changed,
            control,
        ] = row.totals.each_ref().map(|n| n.load(Relaxed));
        tracing::info!(
            frame,
            mesh = format_args!("{mesh:016x}"),
            pixel = format_args!("{pixel:016x}"),
            pso = format_args!("{pso:032x}"),
            geometry,
            groups,
            unknown,
            shifted,
            zero,
            zero_groups,
            promoted,
            unchanged,
            changed,
            control,
            "pixel shift census v1"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PARAM: u32 = 4;
    const LIST: u64 = 72;

    fn fixture(data: &[u32], compute: bool) -> Sent {
        let mut sent = Sent::default();
        let bp = usize::from(compute);
        sent.begin(compute, (LIST, 0, 0, 0));
        sent.valid[bp] |= 1 << PARAM;
        sent.slots[bp][PARAM as usize].kind = Some(Arg::Constants);
        sent.const_words_mut(bp, PARAM).set_words(data);
        sent
    }

    #[test]
    fn ps_layout_requires_both_unique_fields_at_exact_locations() {
        let word = |index, root| UserData {
            index,
            root,
            slot: 0,
            dword: 0,
        };
        let users = || {
            [
                word(0, RootType::Table),
                word(17, RootType::Other(emit::USER_ZERO)),
                word(18, RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS)),
            ]
        };
        assert!(fields(&users()));
        assert!(!fields(&users()[..2]));
        assert!(!fields(&users()[2..]));
        for i in [1, 2] {
            let mut a = users();
            a[i].slot = 1;
            assert!(!fields(&a));
            let mut a = users();
            a[i].dword = 1;
            assert!(!fields(&a));
            for wrong in [0, 2, 19, 33] {
                let mut a = users();
                a[i].index = wrong;
                assert!(!fields(&a));
            }
            let mut a = users();
            a[0].index = a[i].index;
            assert!(!fields(&a));
            let mut a = users();
            a[0].root = a[i].root;
            assert!(!fields(&a));
        }
    }

    #[test]
    fn absent_table_and_elided_b0_still_require_the_full_landed_image() {
        let mut data = [0; N];
        data[5] = 0x77;
        for promoted in [true, false] {
            for unchanged in [true, false] {
                let mut c = Capture::default();
                let mut s = fixture(&data, false);
                assert_eq!(s.visited, 0);
                assert_eq!(c.verify(&s, PARAM, LIST), Proof::Unknown);
                c.observe(&data, 0, promoted, unchanged);
                assert_eq!(c.verify(&s, PARAM, LIST), Proof::Zero);
                assert_eq!(c.promoted, promoted);
                assert_eq!(c.unchanged, unchanged);
                assert_eq!(c.verify(&s, PARAM, LIST + 1), Proof::Unknown);
                assert_eq!(c.verify(&s, PARAM + 1, LIST), Proof::Unknown);
                assert_eq!(c.verify(&s, 64, LIST), Proof::Unknown);
                s.const_words_mut(0, PARAM).words_mut()[5] ^= 1;
                assert_eq!(c.verify(&s, PARAM, LIST), Proof::Unknown);
                s.const_words_mut(0, PARAM).set_words(&data);
                assert_eq!(c.verify(&s, PARAM, LIST), Proof::Zero);
                c.observe(&data, 0, promoted, unchanged);
                assert_eq!(c.verify(&s, PARAM, LIST), Proof::Unknown);
            }
        }
    }

    #[test]
    fn wrong_bindpoint_reset_dirty_or_ambiguous_constants_cannot_prove_zero() {
        let data = [0; N];
        let mut c = Capture::default();
        c.observe(&data, 0, false, false);
        let denied = |s: &Sent| assert_eq!(c.verify(s, PARAM, LIST), Proof::Unknown);
        denied(&fixture(&data, true));
        denied(&fixture(&data[..19], false));
        denied(&fixture(&[0; 21], false));
        let mut s = fixture(&data, false);
        s.forget(false, PARAM);
        denied(&s);
        let mut s = fixture(&data, false);
        s.dirty[0] |= 1 << PARAM;
        denied(&s);
        let mut s = fixture(&data, false);
        s.slots[0][PARAM as usize].kind = Some(Arg::Table);
        denied(&s);
        let mut s = fixture(&data, false);
        s.const_params[0].push((PARAM, Default::default()));
        denied(&s);
        let mut s = fixture(&data, false);
        s.begin(false, (LIST, 0, 0, 0));
        denied(&s);
    }

    #[test]
    fn every_shift_bit_or_ambiguous_user_zero_keeps_the_base() {
        for bits in (0..32).map(|i| 1u32 << i).chain([u32::MAX]) {
            for index in [SHIFTS, ZERO, 19] {
                let mut data = [0; N];
                data[index] = bits;
                let mut c = Capture::default();
                c.observe(&data, data[SHIFTS], true, true);
                let s = fixture(&data, false);
                assert_eq!(
                    c.verify(&s, PARAM, LIST),
                    if index == SHIFTS {
                        Proof::Shifted
                    } else {
                        Proof::Unknown
                    }
                );
            }
        }
        for width in [0, 18, 19, 20, 21] {
            let data = [0; 21];
            let mut c = Capture::default();
            c.observe(&data[..width], 4, true, true);
            assert_eq!(
                c.verify(&fixture(&data[..N], false), PARAM, LIST),
                Proof::Unknown
            );
        }
    }

    #[test]
    fn bad_command_identity_and_missing_stamps_never_switch() {
        let a = Binding {
            list: LIST,
            root: 13,
            base: 12,
            title: 11,
        };
        assert!(a.matches(a, LIST, 1));
        assert!(a.matches(a, LIST, 65_535));
        for b in [
            Binding {
                list: LIST + 1,
                ..a
            },
            Binding { root: 23, ..a },
            Binding { base: 22, ..a },
            Binding { title: 21, ..a },
        ] {
            assert!(!a.matches(b, LIST, 1));
        }
        assert!(!a.matches(a, LIST + 1, 1));
        assert!(!a.matches(a, LIST, 0));
        assert!(!a.matches(a, LIST, 65_536));
        for measure in [false, true] {
            for evidence in [Proof::Unknown, Proof::Shifted] {
                assert_eq!(decide::<()>(evidence, measure, || panic!()), None);
            }
        }
        assert_eq!(decide::<()>(Proof::Zero, true, || None), None);
        for chosen in [false, true] {
            assert_eq!(
                decide(Proof::Zero, true, || Some((chosen, 19))),
                Some((chosen, Some(19)))
            );
        }
        assert_eq!(
            decide::<()>(Proof::Zero, false, || panic!()),
            Some((true, None))
        );
    }

    #[test]
    fn restore_precedes_next_direct_or_indirect_even_for_same_title_pipeline() {
        // A command-stream model. The primary and frozen G20 identities
        // can both be valid direct bases. Indirect always chooses primary.
        for direct in [11usize, 22] {
            let (mut device, mut tracked) = (direct, direct);
            let mut commands = Vec::new();
            for (is_direct, zero) in [
                (true, true),
                (true, false),
                (true, true),
                (false, true),
                (true, false),
            ] {
                let base = if is_direct { direct } else { 11 };
                if tracked != base {
                    device = base;
                    tracked = base;
                }
                let switch = is_direct
                    && decide::<()>(
                        if zero { Proof::Zero } else { Proof::Shifted },
                        false,
                        || panic!(),
                    )
                    .is_some();
                if switch {
                    device = 33;
                    tracked = device;
                }
                commands.push(device);
                if switch {
                    restore_base(&mut tracked, base, || device = base);
                }
                assert_eq!((tracked, device), (base, base));
            }
            assert_eq!(commands, vec![33, direct, 33, 11, direct]);
        }
    }

    #[test]
    fn census_separates_unknown_shifted_and_zero_without_double_counting() {
        let c = Counts::new();
        let mut capture = Capture::default();
        capture.observe(&[0; N], 0, true, true);
        c.observed(&Proof::Unknown, 9, &capture);
        c.observed(&Proof::Shifted, 5, &capture);
        c.observed(&Proof::Zero, 15, &capture);
        assert_eq!(
            c.totals.each_ref().map(|x| x.load(Relaxed)),
            [29, 1, 1, 1, 15, 1, 1, 0, 0]
        );
    }
}
