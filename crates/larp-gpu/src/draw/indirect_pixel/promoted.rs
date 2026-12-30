//! G23. Signed pixel-stage alternatives for four exact PSOs. A local native
//! run uses a fixed literal, with no rotating arms or paired timestamps.
//! No indirect argument copy, content inspection, direct selection or fallback
//! PSO cache. An indirect sample measures a command, never a known group count.
use super::{A, B, Binding, Command, HostList, HostPipeline, Key, N, Outcome, PAIRS,
    Profile, Stage, State, Ticket, Words, classify, id, padding, pixel_shift, route, signature};
use crate::draw::{Quad, This};
use crate::pipeline::host::{
    FirstBind, variant_replay::{self, Compiled, PixelPromotion, selection::ARMS},
};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, AtomicU64, Ordering::{Acquire, Relaxed, Release}},
};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_ROOT_PARAMETER1, ID3D12PipelineState, ID3D12RootSignature,
};
use windows::core::{IUnknown, Interface};

const WORD: u32 = 0x4000_0000;
const KEYS: [u128; 4] = [
    0xcd69a57969dd796c8493cfd44573fc07,
    0x061183eb5bd70cfcf4a923440a2bbf69,
    0x349f8c25e8caec4abe8d3adcf0e80190,
    0xdf200ed450678f38c8583ab9cfe3dd5c,
];

#[derive(Clone, Copy)]
struct Pin {
    pixel: u64,
    // Explicit independent approvals for the corresponding watched() MS
    // images. An observed row alone never enables either A mesh.
    meshes: &'static [u64],
    size: usize,
    cost: u32,
    signature: u128, // candidate DXBC[4..20], big endian
    body: &'static str, // BLAKE3 excluding just the signature, as in padding::fingerprint
}

// Fill only after independent validation of final signed output on the
// reviewed adapter. An empty or incomplete approval always keeps stock.
const REVIEWED: &[Pin] = &[
    Pin {
        pixel: A,
        meshes: &[PAIRS[0].0, PAIRS[1].0],
        size: 78895,
        cost: 35,
        signature: 0xa4f949278d2777183f998af75e359e23,
        body: "53230caca73a16b04147d4218739824204264b3e627ddca294f044e0426aeb65",
    },
    Pin {
        pixel: B,
        meshes: &[PAIRS[2].0, PAIRS[3].0],
        size: 85673,
        cost: 36,
        signature: 0x52fe61952efdb846123bb859a39f98e9,
        body: "9d422914d7406a79cd7664f1ed01ff27aaf95eb87a4c7b8eba072aee17eab06c",
    },
];

fn approved(rows: &[Pin], index: usize, key: Key) -> Option<Pin> {
    if rows.len() > 2 || KEYS.get(index) != Some(&key.pso)
        || PAIRS.get(index) != Some(&(key.mesh, key.pixel)) || !route::watched(key)
    {
        return None;
    }
    let &pin = rows.iter().find(|pin| pin.pixel == key.pixel)?;
    if rows.iter().filter(|p| p.pixel == key.pixel || p.body == pin.body
        || p.signature == pin.signature).count() != 1
        || !matches!(key.pixel, A | B) || pin.meshes.len() > 2
        || !pin.meshes.contains(&key.mesh)
        || pin.meshes.iter().any(|&m| !PAIRS.contains(&(m, key.pixel)))
        || (pin.meshes.len() == 2 && pin.meshes[0] == pin.meshes[1])
        || !(32..=131_072).contains(&pin.size) || pin.cost != key.shape[3]
        || pin.signature == 0 || pin.signature == 0xa7cbc4e195c64da973e0a19cef0ecf54
        || pin.body.len() != 64 || pin.body == key.ps.to_hex().as_str()
        || !pin.body.bytes().any(|b| b != b'0')
        || !pin.body.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    Some(pin)
}

fn signed(size: usize, signature: u128, body: &str, code: &[u8]) -> bool {
    code.len() == size && code.get(4..20) == Some(signature.to_be_bytes().as_slice())
        && padding::fingerprint(code).is_some_and(|h| h.to_hex().as_str() == body)
}

fn labels(index: usize) -> [String; ARMS] {
    let (ms, ps) = PAIRS[index];
    let key = KEYS[index];
    std::array::from_fn(|i| format!(
        "draws: mesh {ms:016x} + pixel {ps:016x} pso {key:032x} indirect trial {i}"
    ))
}

#[derive(Default)]
struct Slot {
    labels: OnceLock<[String; ARMS]>,
    attempts: AtomicU64,
    tainted: AtomicBool,
    rejected: [AtomicU64; 4],
    issued: [AtomicU64; 2],
}
static SLOTS: [OnceLock<Slot>; 4] = [const { OnceLock::new() }; 4];

pub(super) struct Trial {
    base: ID3D12PipelineState,
    root: ID3D12RootSignature,
    next: Compiled,
    name: Arc<str>,
    mode: PixelPromotion,
    count_all: bool,
    labels: Option<&'static [String; ARMS]>,
    slot: &'static Slot,
    index: usize,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build(
    stages: &[Stage], ms: &[u8], ps: &[u8], name: &str, root_blob: &[u8],
    params: &[D3D12_ROOT_PARAMETER1], stock: &ID3D12PipelineState,
    root: &ID3D12RootSignature, ordinary: bool,
    make: impl FnOnce(&[u8]) -> Option<(ID3D12PipelineState, Arc<str>)>,
) -> Option<Profile> {
    let pso = id(name, 32)?;
    let i = KEYS.iter().position(|&k| k == pso)?;
    let mode = variant_replay::promoted_mode()?;
    let slot = SLOTS[i].get_or_init(Slot::default);
    let ordinal = slot.attempts.fetch_add(1, Relaxed);
    let result = (|| {
        if !ordinary || ordinal >= 64 || slot.tainted.load(Acquire) { return None; }
        let mut profile = super::profile(
            stages, ms, ps, name, root_blob, params, stock.as_raw() as usize,
            root.as_raw() as usize, ordinary,
        )?;
        let key = profile.row.key;
        let pin = approved(REVIEWED, i, key)?;
        let [m, p] = stages else { return None };
        if profile.row.alias.load(Acquire)
            || !profile.row.routes.approved(key.pixel, None, WORD)
            || m.translated().host.user_data_dwords() != N as u32
            || stages.iter().any(|s| {
                let t = s.translated();
                t.replaced || t.stores || t.stores_by_address || t.stores_images
            })
        {
            return None;
        }
        let mut original = p.translated().host.clone();
        original.dxil = ps.to_vec();
        let candidate = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            variant_replay::promoted_image(p, &original)
        })).ok()??;
        if original.root_dwords() != pin.cost || candidate.root_dwords() != pin.cost
            || candidate.user_data_dwords() != N as u32
            || !signed(pin.size, pin.signature, pin.body, &candidate.dxil)
            || crate::shader_cache::abi_digest(&original) != crate::shader_cache::abi_digest(&candidate)
        {
            return None;
        }
        original.dxil.clone_from(&candidate.dxil);
        if original != candidate { return None; }
        let (sibling, description) = make(&candidate.dxil)?;
        let unknown = sibling.cast::<IUnknown>().ok()?;
        if sibling.as_raw().is_null() || sibling.as_raw() == stock.as_raw()
            || unknown.as_raw() == stock.cast::<IUnknown>().ok()?.as_raw()
            || unknown.as_raw() == root.cast::<IUnknown>().ok()?.as_raw()
            || profile.row.alias.load(Acquire) || slot.tainted.load(Acquire)
        {
            return None;
        }
        let next = Compiled { pso: sibling, unknown, first: FirstBind::default() };
        profile.trial = Some(Arc::new(Trial {
            base: stock.clone(), root: root.clone(), next, name: description,
            mode, count_all: mode == PixelPromotion::Sample || native_coverage(),
            labels: (mode == PixelPromotion::Sample).then(|| slot.labels.get_or_init(|| labels(i))),
            slot, index: i,
        }));
        if ordinal == 0 {
            tracing::info!(pair=i, pso=%name, ?mode, digest=pin.body, cost=pin.cost, "pixel promoted v1 ready");
        }
        Some(profile)
    })();
    if result.is_none() {
        // A rejected duplicate invalidates future samples for that identity.
        slot.tainted.store(true, Release);
        if ordinal == 0 {
            tracing::warn!(pair=i, pso=%name, ?mode, "pixel promoted v1 setup rejected");
        }
        if mode == PixelPromotion::Sample {
            crate::cardzones::miss_draws(1, "pixel promoted setup rejected");
        }
    }
    result
}

// The command references exactly the refreshed argument span, including
// nonzero suballocation offsets. Only the existing bounds metadata is read.
pub(in crate::draw) fn covered((base, len): (u64, u64), at: u64, bytes: u64) -> bool {
    bytes != 0 && at >= base && base.checked_add(len)
        .is_some_and(|end| at.checked_add(bytes).is_some_and(|last| last <= end))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Decline { Route, Binding, Values, Owners }

fn native_coverage() -> bool {
    #[cfg(feature = "local-performance")]
    {
        crate::local_performance::combined::profiling()
            && variant_replay::promoted_mode() == Some(PixelPromotion::Native)
    }
    #[cfg(not(feature = "local-performance"))]
    { false }
}

// For ordinary play, only the first witness writes to the counter.
fn first_record(counter: &AtomicU64, count_all: bool) -> bool {
    if count_all {
        counter.fetch_add(1, Relaxed) == 0
    } else {
        counter.load(Relaxed) == 0 && counter.swap(1, Relaxed) == 0
    }
}

impl Trial {
    fn declined(&self, reason: Decline) {
        if first_record(&self.slot.rejected[reason as usize], self.count_all)
            && self.mode != PixelPromotion::Sample
        {
            tracing::info!(pair=self.index, ?reason, "pixel promoted v1 native kept stock");
        }
    }
}

fn eligible(
    cmd: Command, before: Binding, now: Binding, kept: u64,
    words: &Words, sent: Option<&[u32; N]>, owners: bool,
) -> Result<(), Decline> {
    if !cmd.ordinary() || cmd.maximum != 1 || cmd.counter.is_some() {
        return Err(Decline::Route);
    }
    let value = words.verified(sent);
    match classify(cmd, before, now, kept, value.map(|v| v == 0)) {
        Outcome::SingleShift if value == Some(WORD) => {}
        Outcome::Words | Outcome::SingleShift | Outcome::SingleZero => return Err(Decline::Values),
        _ => return Err(Decline::Binding),
    }
    if !owners { return Err(Decline::Owners); }
    Ok(())
}

fn epochs_match(sent: (u64, u64, u64, u64), current: (u64, u64, u64, u64)) -> bool {
    sent.0 != 0 && sent == current
}

fn reservation<T>(
    mode: PixelPromotion, sample: impl FnOnce() -> Option<(bool, T)>,
) -> Option<(bool, Option<T>)> {
    match mode {
        PixelPromotion::Sample => sample().map(|(switch, span)| (switch, Some(span))),
        #[cfg(feature = "local-performance")]
        PixelPromotion::Native => Some((true, None)),
    }
}

impl Profile {
    pub(in crate::draw) fn measuring_promoted(&self) -> bool {
        self.trial.is_some()
    }

    fn check_promoted(
        &self, trial: &Trial, ticket: Option<&Ticket>, s: &State, list: &HostList,
        p: &HostPipeline, cmd: Command,
    ) -> Result<(), Decline> {
        let t = ticket.ok_or(Decline::Binding)?;
        let current = Binding {
            list: list.id(), title: s.pipeline, root: s.host_roots[0], pso: s.host_pipeline,
            sig: signature(s).ok_or(Decline::Binding)?,
        };
        if variant_replay::promoted_mode() != Some(trial.mode) || !std::ptr::eq(self.row, t.row)
            || self.pso != t.binding.pso || self.root != t.binding.root
            || s.pipeline == 0
            || !crate::pipeline::peek_host_pipeline(s.pipeline as This).is_some_and(|x| std::ptr::eq(x, p))
            || !p.indirect_pixel.as_ref().is_some_and(|x| std::ptr::eq(x, self))
            || !p.mesh || p.compute || p.quad_stage || p.samples != 1 || p.indirect.writes_buffers
            || p.bind_trace.is_some() || p.raw.is_some() || p.trial.is_some() || p.bias.is_some()
            || p.draw_trial.is_some() || p.pixel_trial.is_some() || p.mesh_exports.is_some()
            || p.padding.is_some() || p.pso_unk.is_none() || p.root_unk.is_none()
            || p.pso.as_raw() != trial.base.as_raw() || p.root.as_raw() != trial.root.as_raw()
            || p.pso.as_raw() as usize != current.pso || p.root.as_raw() as usize != current.root
            || !s.held_object(current.pso) || !s.held_object(current.root)
            || s.quad_hidden || s.quad_mask.is_some_and(|v| !matches!(State::quad_class_of(v,p), Quad::Whole))
            || s.pending_replay || s.dirty_targets || list.queries().open() || list.twin_watch.watching()
            || !epochs_match(s.sent.epochs[0], (
                current.list, list.indirect_epoch(), list.texture_writes(), list.rt_write_epoch(),
            ))
        {
            return Err(Decline::Binding);
        }
        let sent = pixel_shift::final_words(&s.sent, self.row.key.param, current.list);
        let owners = !self.row.alias.load(Acquire) && !trial.slot.tainted.load(Acquire)
            && self.row.routes.approved(self.row.key.pixel, Some(&s.sent), WORD);
        eligible(cmd, t.binding, current, s.kept_list, &t.words, sent, owners)
    }

    pub(in crate::draw) fn prepare_promoted<'a>(
        &'a self, ticket: Option<&Ticket>, s: &mut State, list: &'a HostList,
        p: &HostPipeline, cmd: Command,
    ) -> Option<Prepared<'a>> {
        let trial = self.trial.as_deref()?;
        if let Err(reason) = self.check_promoted(trial, ticket, s, list, p, cmd) {
            trial.declined(reason);
            return None;
        }
        let (switch, span) = reservation(trial.mode, || {
            let (i, switch) = variant_replay::pixel_pick(self.row.key.mesh, crate::frame::current());
            // Zero marks unavailable group metadata, never MaxCommandCount as work.
            let span = crate::cardzones::begin_draw_sample(list, trial.labels?[i].as_str(), 0)?;
            Some((switch, span))
        })?;
        if switch {
            let id = trial.next.pso.as_raw() as usize;
            s.retain_variant(list, id, &trial.name, &trial.next.unknown);
            if trial.mode != PixelPromotion::Sample && !s.held_object(id) {
                trial.declined(Decline::Binding);
                return None;
            }
        }
        Some(Prepared { row: self.row, trial, list, span, switch })
    }
}

#[must_use]
pub(in crate::draw) struct Prepared<'a> {
    row: &'static super::Row,
    list: &'a HostList,
    trial: &'a Trial,
    span: Option<crate::cardzones::DrawSpan<'a>>,
    switch: bool,
}

fn can_enter(tracked: usize, base: usize, tainted: bool, alias: bool, enabled: bool) -> bool {
    tracked == base && base != 0 && !tainted && !alias && enabled
}

impl<'a> Prepared<'a> {
    pub(in crate::draw) fn enter(self, tracked: &'a mut usize) -> Option<Issue<'a>> {
        // Recheck after retention. If another setup rejected this identity
        // meanwhile, leave stock bound and invalidate this timed window.
        if !can_enter(*tracked, self.trial.base.as_raw() as usize,
            self.trial.slot.tainted.load(Acquire), self.row.alias.load(Acquire),
            self.row.routes.enabled()) {
            if self.span.is_some() {
                crate::cardzones::miss_draws(1, "pixel promoted approval changed after reservation");
            } else {
                self.trial.declined(Decline::Binding);
            }
            return None;
        }
        let restore = if self.switch {
            let next = &self.trial.next;
            let id = next.pso.as_raw() as usize;
            // SAFETY: the open list retained this exact same-root sibling
            // and the original MS, signature and arguments remain unchanged.
            next.first.run(id, || unsafe { self.list.list.SetPipelineState(&next.pso) });
            *tracked = id;
            Some(Restore { tracked, target: RestoreTarget::Stock(&self.trial.base, self.list) })
        } else { None };
        Some(Issue { restore, span: self.span, trial: self.trial })
    }
}

fn restore_base(tracked: &mut usize, base: usize, bind: impl FnOnce()) {
    bind();
    *tracked = base;
}

struct Restore<'a> {
    tracked: &'a mut usize,
    target: RestoreTarget<'a>,
}

enum RestoreTarget<'a> {
    Stock(&'a ID3D12PipelineState, &'a HostList),
    #[cfg(test)]
    Injected(usize, &'a dyn Fn()),
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        match self.target {
            // SAFETY: the already-bound, retained normal PSO, on the same
            // open list. The signature contains only DispatchMesh arguments.
            RestoreTarget::Stock(base, list) => restore_base(self.tracked, base.as_raw() as usize,
                || unsafe { list.list.SetPipelineState(base) }),
            #[cfg(test)]
            RestoreTarget::Injected(base, bind) => restore_base(self.tracked, base, bind),
        }
    }
}

pub(in crate::draw) struct Issue<'a> {
    // This order restores stock before closing the timestamp on unwind too.
    restore: Option<Restore<'a>>,
    span: Option<crate::cardzones::DrawSpan<'a>>,
    trial: &'a Trial,
}

impl Issue<'_> {
    pub(in crate::draw) fn finish(self) {
        let changed = self.restore.is_some();
        drop(self.restore);
        drop(self.span);
        let mode = self.trial.mode;
        let issued = &self.trial.slot.issued[usize::from(changed)];
        if first_record(issued, self.trial.count_all) {
            tracing::info!(pair=self.trial.index, changed, ?mode, "pixel promoted v1 indirect issued");
        }
    }
}

// Recording coverage only. Landed timestamps have their own reconciliation.
pub(crate) fn report(frame: u64) {
    #[cfg(feature = "local-performance")]
    if !native_coverage() { return; }
    #[cfg(not(feature = "local-performance"))]
    if !crate::joint::measuring_pixel_promotion() { return; }
    for (pair, cell) in SLOTS.iter().enumerate() {
        let Some(s) = cell.get() else { continue };
        let issued = s.issued.each_ref().map(|n| n.load(Relaxed));
        let rejected = s.rejected.each_ref().map(|n| n.load(Relaxed));
        tracing::info!(frame, pair, attempts=s.attempts.load(Relaxed), tainted=s.tainted.load(Acquire),
            ?issued, ?rejected, "pixel promoted v1 coverage");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::{Arg, Sent};

    fn original(i: usize) -> Key {
        let (mesh, pixel) = PAIRS[i];
        let (ms, root) = [
            (22_946, "0ea2858110518fee888b8aa88f05e5e9e680e6dfad771341d90251db444b5292"),
            (26_450, "7b601459f830f8a9c1646cf099e30edc7b52336ece5d17813eba2c6cd2e2a08f"),
            (24_088, "43da33b3683fab6f2618cac8a081471a84fb93a81e956e78dc3a53c21fc13ced"),
            (27_660, "b1cb12c1f69972a782fb232cb56faa908672f33f31dc248b9a8939d95519329e"),
        ][i];
        let (cost, bytes, ps, blob) = if pixel == A {
            (35, 78_883, "f9b3b120ea52bdffcb8a79e98129f2460195b5119cd585d221a92588fb53772b",
                "74e05b94c78b865c824e394f4e1f36634757a8186020274153a42c8dadeee4dd")
        } else {
            (36, 85_661, "6ee9892ee5aaf2e2f7631e8869101eee7ed3eb5b542c233377c87804269d6e09",
                "63a3a88fa9d1de44a3bdfce0b0ef150dff08411e2e2e8ff3fa8f4af8913644b4")
        };
        Key {
            mesh, pixel, pso: KEYS[i], ms: blake3::Hash::from_hex(root).unwrap(),
            ps: blake3::Hash::from_hex(ps).unwrap(), root: blake3::Hash::from_hex(blob).unwrap(),
            param: 5, shape: [ms, 26, bytes, cost], mesh_pinned: pixel == B,
        }
    }

    fn sample(pixel: u64) -> Pin {
        const AM: &[u64] = &[PAIRS[0].0, PAIRS[1].0];
        const BM: &[u64] = &[PAIRS[2].0, PAIRS[3].0];
        Pin {
            pixel, meshes: if pixel == A { AM } else { BM }, size: 128,
            cost: if pixel == A { 35 } else { 36 }, signature: 17,
            body: "2345cdef2345cdef2345cdef2345cdef2345cdef2345cdef2345cdef2345cdef",
        }
    }

    #[test]
    fn pixel_promoted_requires_approved_mesh_pixel_pso_shape_and_root() {
        for i in 0..4 {
            let k = original(i);
            let good = sample(k.pixel);
            assert!(approved(&[good], i, k).is_some());
            assert!(approved(&[], i, k).is_none());
            assert!(approved(&[good, good], i, k).is_none());
            assert!(approved(&[good], i ^ 1, k).is_none());
            for denied in [
                Pin { cost: good.cost + 1, ..good },
                Pin { signature: 0, ..good },
                Pin { signature: 0xa7cbc4e195c64da973e0a19cef0ecf54, ..good },
                Pin { meshes: &[], ..good },
                Pin { size: 31, ..good },
                Pin { body: "unknown", ..good },
            ] {
                assert!(approved(&[denied], i, k).is_none());
            }
            for changed in [
                Key { pso: k.pso ^ 1, ..k }, Key { mesh: k.mesh ^ 1, ..k },
                Key { param: 6, ..k }, Key { ms: k.ps, ..k }, Key { ps: k.ms, ..k },
                Key { root: k.ps, ..k }, Key { shape: [1,26,k.shape[2],k.shape[3]], ..k },
            ] {
                assert!(approved(&[good], i, changed).is_none());
            }
        }
    }

    #[test]
    fn pixel_promoted_signed_check_covers_the_validator_signature_and_every_other_byte() {
        let mut bytes = [0u8; 128];
        bytes[..4].copy_from_slice(b"DXBC");
        bytes[4..20].copy_from_slice(&17u128.to_be_bytes());
        bytes[24..28].copy_from_slice(&128u32.to_le_bytes());
        let digest = padding::fingerprint(&bytes).unwrap().to_hex();
        let valid = |code: &[u8]| signed(128, 17, digest.as_str(), code);
        assert!(valid(&bytes));
        for i in 0..bytes.len() {
            let mut edited = bytes;
            edited[i] ^= 1;
            assert!(!valid(&edited));
        }
        assert!(!valid(&bytes[..127]));
    }

    fn command() -> (Binding, Command) {
        let sig = (10, 16, 100);
        (Binding { list: 20, title: 33, root: 4, pso: 11, sig },
         Command { original: (10,16), executed: (10,16), signature: sig,
             expected_args: (88,12), args: (88,12), expected_counter: None, counter: None,
             maximum: 1, bytes: 16, plain: true })
    }

    fn values(word: u32) -> (Words, [u32; N]) {
        let mut x = [0; N];
        x[18] = word;
        let mut capture = Words::default();
        capture.record(&x, word);
        (capture, x)
    }

    #[cfg(feature = "local-performance")]
    #[test]
    fn pixel_promoted_native_uses_only_the_four_signed_pairs_and_never_samples() {
        for i in 0..PAIRS.len() {
            let key = original(i);
            let pin = approved(REVIEWED, i, key).unwrap();
            assert_eq!(pin.pixel, key.pixel);
            assert_ne!(key.mesh, variant_replay::mesh_exports::MESH);
            assert!(approved(REVIEWED, i, Key {
                mesh: variant_replay::mesh_exports::MESH, ..key
            }).is_none());
            for j in 0..PAIRS.len() {
                assert_eq!(approved(REVIEWED, j, key).is_some(), i == j);
            }
        }
        let fixed = reservation::<()>(PixelPromotion::Native, || panic!("unexpected clock"));
        assert_eq!(fixed, Some((true, None)));
        assert_eq!(reservation::<()>(PixelPromotion::Sample, || None), None);
        for switch in [false, true] {
            assert_eq!(reservation(PixelPromotion::Sample, || Some((switch, 19))),
                Some((switch, Some(19))));
        }
    }

    #[cfg(feature = "local-performance")]
    #[test]
    fn pixel_promoted_native_rechecks_after_retention_and_restores_only_changed_draws() {
        let (before, cmd) = command();
        let (words, sent) = values(WORD);
        let base = before.pso;
        let (mut gpu, mut tracked) = (base, base);
        let mut binds = Vec::new();
        for (current, tainted, alias, enabled) in [
            (base + 1, false, false, true), (base, true, false, true),
            (base, false, true, true), (base, false, false, false),
            (base, false, false, true),
        ] {
            assert_eq!((gpu, tracked), (base, base));
            assert!(eligible(cmd, before, before, before.list, &words, Some(&sent), true).is_ok());
            let (switch, span) = reservation::<()>(PixelPromotion::Native, || unreachable!()).unwrap();
            if can_enter(current, base, tainted, alias, enabled) && switch {
                assert!(span.is_none());
                tracked = base + 5;
                gpu = tracked;
                binds.push(gpu);
                restore_base(&mut tracked, base, || {
                    gpu = base;
                    binds.push(gpu);
                });
            }
        }
        assert_eq!(binds, [base + 5, base]);
        assert_eq!((gpu, tracked), (base, base));
        assert!(!can_enter(0, 0, false, false, true));
    }

    #[test]
    fn pixel_promoted_actual_guard_restores_once_during_unwind() {
        use std::cell::Cell;
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let calls = Cell::new(0);
        let gpu = Cell::new(17);
        let mut tracked = 17;
        let bind = || {
            calls.set(calls.get() + 1);
            gpu.set(3);
        };
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _guard = Restore {
                tracked: &mut tracked,
                target: RestoreTarget::Injected(3, &bind),
            };
            panic!("injected interruption after changing PSO");
        }));
        assert!(result.is_err());
        assert_eq!((gpu.get(), tracked, calls.get()), (3, 3, 1));
    }

    #[test]
    fn pixel_promoted_coverage_counts_each_issue_only_when_recording() {
        for count_all in [false, true] {
            let slot = Slot::default();
            for i in 0..12 {
                assert_eq!(first_record(&slot.issued[1], count_all), i == 0);
                assert_eq!(first_record(&slot.rejected[Decline::Binding as usize], count_all), i == 0);
            }
            let n = if count_all { 12 } else { 1 };
            assert_eq!(slot.issued.each_ref().map(|v| v.load(Relaxed)), [0, n]);
            assert_eq!(slot.rejected.each_ref().map(|v| v.load(Relaxed)), [0, n, 0, 0]);
        }
    }

    #[test]
    fn pixel_promoted_consumes_only_the_unique_exact_final_graphics_constants() {
        let (b, c) = command();
        let (mut w, x) = values(WORD);
        let mut s = Sent::default();
        s.begin(false, (20,0,0,0));
        s.valid[0] |= 1 << 5;
        s.slots[0][5].kind = Some(Arg::Constants);
        s.const_words_mut(0,5).set_words(&x);
        let check = |s: &Sent| eligible(c,b,b,20,&w,pixel_shift::final_words(s,5,20),true);
        assert_eq!(check(&s), Ok(()));
        for i in 0..N {
            s.const_words_mut(0,5).words_mut()[i] ^= 1;
            assert_eq!(check(&s), Err(Decline::Values));
            s.const_words_mut(0,5).set_words(&x);
        }
        s.dirty[0] |= 1 << 5;
        assert_eq!(check(&s), Err(Decline::Values));
        s.dirty[0] = 0;
        s.epochs[0].0 += 1;
        assert_eq!(check(&s), Err(Decline::Values));
        for i in 0..32 {
            let (other, current) = values(WORD ^ (1 << i));
            assert_eq!(eligible(c,b,b,20,&other,Some(&current),true), Err(Decline::Values));
        }
        for i in [17, 19] {
            let mut bad = x;
            bad[i] = 1;
            let mut other = Words::default();
            other.record(&bad, WORD);
            assert_eq!(eligible(c,b,b,20,&other,Some(&bad),true), Err(Decline::Values));
        }
        w.record(&x, WORD);
        assert_eq!(eligible(c,b,b,20,&w,Some(&x),true), Err(Decline::Values));
    }

    #[test]
    fn pixel_promoted_requires_a_single_uncounted_original_command_and_live_owners() {
        let (b, c) = command();
        let (w, x) = values(WORD);
        let ok = |cmd, now, kept, owners| eligible(cmd, b, now, kept, &w, Some(&x), owners).is_ok();
        assert!(ok(c,b,20,true));
        assert!(!ok(c,b,20,false));
        assert!(!ok(c,b,21,true));
        for now in [
            Binding { list: 19, ..b }, Binding { pso: b.pso + 1, ..b },
            Binding { root: b.root + 1, ..b }, Binding { title: b.title + 1, ..b },
            Binding { sig: (10,16,101), ..b }, Binding { sig: (10,12,100), ..b },
        ] {
            assert!(!ok(c,now,20,true));
        }
        for cmd in [
            Command { plain: false, ..c }, Command { signature: (10,16,0), ..c },
            Command { signature: (10,16,1), ..c }, Command { signature: (10,12,100), ..c },
            Command { args: (89,12), ..c }, Command { args: (88,16), ..c },
            Command { executed: (10,12), ..c }, Command { executed: (2,16), ..c },
            Command { maximum: 0, bytes: 0, ..c }, Command { maximum: 2, bytes: 32, ..c },
            Command { counter: Some((2,4)), expected_counter: Some((2,4)), ..c },
        ] {
            assert!(!ok(cmd,b,20,true));
        }
        assert!(covered((32,28),44,16));
        assert!(!covered((32,27),44,16));
        assert!(!covered((32,40),31,16));
        assert!(!covered((32,40),44,0));
        assert!(!covered((1,u64::MAX),1,16));
        assert!(!covered((1,u64::MAX-1),u64::MAX-1,16));
        let epochs = (20, 7, 11, 13);
        assert!(epochs_match(epochs, epochs));
        for changed in [(21,7,11,13),(20,8,11,13),(20,7,12,13),(20,7,11,14)] {
            assert!(!epochs_match(epochs,changed));
        }
    }

    #[test]
    fn pixel_promoted_labels_are_indirect_only_and_restore_both_psos_before_next_draw() {
        for i in 0..4 {
            let rows = labels(i);
            let (ms, ps) = PAIRS[i];
            let (mut gpu, mut bound) = (3,3);
            let mut hits = [0; ARMS];
            for frame in 0..7 {
                assert_eq!((gpu,bound), (3,3));
                let (index, changed) = variant_replay::pixel_pick(ms, frame);
                let ((mesh,pixel,key,path), arm) =
                    variant_replay::selection::parse_draw_arm(&rows[index]).unwrap();
                assert_eq!(path,"indirect");
                assert_eq!(mesh,format!("{ms:016x}"));
                assert_eq!(pixel,format!("{ps:016x}"));
                assert_eq!(key,format!("{:032x}",KEYS[i]));
                assert_eq!(arm,index);
                hits[index] += 1;
                assert_eq!(changed,(2..=4).contains(&index));
                if changed {
                    gpu = 11;
                    bound = gpu;
                    assert_eq!((gpu,bound),(11,11));
                    restore_base(&mut bound,3,|| gpu = 3);
                }
            }
            assert_eq!(hits,[1; ARMS]);
            assert_eq!((gpu,bound),(3,3));
        }
    }
}
