//! G23. A timing-only replacement of the pixel stage for four exact PSOs.
//! No indirect argument copy, content inspection, direct selection or fallback
//! PSO cache. An indirect sample measures a command, never a known group count.
use super::{A, B, Binding, Command, HostList, HostPipeline, Key, N, Outcome, PAIRS,
    Profile, Stage, State, Ticket, Words, classify, id, padding, pixel_shift, route, signature};
use crate::draw::{Quad, This};
use crate::pipeline::host::{
    FirstBind, variant_replay::{self, Compiled, selection::ARMS},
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
    labels: &'static [String; ARMS],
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
    if !variant_replay::promoted_sampling() { return None; }
    let pso = id(name, 32)?;
    let i = KEYS.iter().position(|&k| k == pso)?;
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
            labels: slot.labels.get_or_init(|| labels(i)), slot, index: i,
        }));
        if ordinal == 0 {
            tracing::info!(pair=i, pso=%name, digest=pin.body, cost=pin.cost, "pixel promoted v1 ready");
        }
        Some(profile)
    })();
    if result.is_none() {
        // A rejected duplicate invalidates future samples for that identity.
        slot.tainted.store(true, Release);
        if ordinal == 0 {
            tracing::warn!(pair=i, pso=%name, "pixel promoted v1 setup rejected");
        }
        crate::cardzones::miss_draws(1, "pixel promoted setup rejected");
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
        if !variant_replay::promoted_sampling() || !std::ptr::eq(self.row, t.row)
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
            || !s.kept_ptrs.contains(&current.pso) || !s.kept_ptrs.contains(&current.root)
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
            trial.slot.rejected[reason as usize].fetch_add(1, Relaxed);
            return None;
        }
        let (i, switch) = variant_replay::pixel_pick(self.row.key.mesh, crate::frame::current());
        // Failure to reserve BOTH timestamps is counted by cardzones. Zero
        // marks unavailable group metadata, never MaxCommandCount as work.
        let span = crate::cardzones::begin_draw_sample(list, trial.labels[i].as_str(), 0)?;
        if switch {
            let id = trial.next.pso.as_raw() as usize;
            if s.noted_pipelines.insert(id) { list.used_pipeline(&trial.name); }
            s.keep_unk(list, id, Some(&trial.next.unknown));
        }
        Some(Prepared { row: self.row, trial, list, span, switch })
    }
}

#[must_use]
pub(in crate::draw) struct Prepared<'a> {
    row: &'static super::Row,
    list: &'a HostList,
    trial: &'a Trial,
    span: crate::cardzones::DrawSpan<'a>,
    switch: bool,
}

impl<'a> Prepared<'a> {
    pub(in crate::draw) fn enter(self, tracked: &'a mut usize) -> Option<Issue<'a>> {
        // Recheck after retention. If another setup rejected this identity
        // meanwhile, leave stock bound and invalidate this timed window.
        if *tracked != self.trial.base.as_raw() as usize || self.trial.slot.tainted.load(Acquire)
            || self.row.alias.load(Acquire) || !self.row.routes.enabled()
        {
            crate::cardzones::miss_draws(1, "pixel promoted approval changed after reservation");
            return None;
        }
        let restore = if self.switch {
            let next = &self.trial.next;
            let id = next.pso.as_raw() as usize;
            // SAFETY: the open list retained this exact same-root sibling
            // and the original MS, signature and arguments remain unchanged.
            next.first.run(id, || unsafe { self.list.list.SetPipelineState(&next.pso) });
            *tracked = id;
            Some(Restore { tracked, base: &self.trial.base, list: self.list })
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
    base: &'a ID3D12PipelineState,
    list: &'a HostList,
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        // SAFETY: the already-bound, retained normal PSO, on the same
        // open list. The signature contains only DispatchMesh arguments.
        restore_base(self.tracked, self.base.as_raw() as usize, || unsafe {
            self.list.list.SetPipelineState(self.base);
        });
    }
}

pub(in crate::draw) struct Issue<'a> {
    // This order restores stock before closing the timestamp on unwind too.
    restore: Option<Restore<'a>>,
    span: crate::cardzones::DrawSpan<'a>,
    trial: &'a Trial,
}

impl Issue<'_> {
    pub(in crate::draw) fn finish(self) {
        let changed = self.restore.is_some();
        drop(self.restore);
        drop(self.span);
        if self.trial.slot.issued[usize::from(changed)].fetch_add(1, Relaxed) == 0 {
            tracing::info!(pair=self.trial.index, changed, "pixel promoted v1 indirect issued");
        }
    }
}

// Recording coverage only. Landed timestamps have their own reconciliation.
pub(crate) fn report(frame: u64) {
    if !crate::joint::pixel_promoted() { return; }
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
