//! Private, direct-compute-only, recording-side screen. No alternate
//! pipeline, descriptor, data read, GPU command, fence or timestamp.
//! A geometric fit is never a proof of a retained immutable allocation.
use super::{Arg, PromotedHit, PromotedNull, PromotedStageArg, Sent, UploadBlock, bias};
use crate::pipeline::host::Stage;
use larp_shader::{HwStage, emit};
use std::cell::Cell;
use std::sync::{Mutex, OnceLock};

const CAP: u64 = 65_536;
const MAX_BLOCKS: usize = 64;
static ACTIVE: OnceLock<bool> = OnceLock::new();

fn request(value: Option<&str>, safe: bool, isolated: bool) -> bool {
    value == Some("observe") && safe && isolated
}

fn another_trial(name: &str) -> bool {
    let key = name.to_ascii_uppercase();
    matches!(key.as_str(), "LARP_ONE_QUEUE" | "LARP_SUBMIT_AHEAD" | "LARP_ASYNC_COMPUTE"
        | "VODKA_SCOPED_BARRIERS" | "LARP_NATIVE_ASYNC_RECORDING" | "LARP_SUBRENDER_WORKERS"
        | "LARP_REFLEX_OVERLAP" | "LARP_REFLEX_CPU_SLEEP" | "LARP_ARENA_KEEP" | "LARP_FED_DIRECT"
        | "LARP_INFLATE_CACHE_MB" | "LARP_CARD_CLOCK" | "LARP_GPU_TIMING" | "LARP_SHADER_PROFILES")
        || (key.starts_with("VODKA_TEST_") && key != "VODKA_TEST_FOLLOW_PRIMARY" && key != "VODKA_TEST_ROOT_ROWS")
}

#[test]
fn rows24_rejects_cross_trial_measurements() {
    assert!(!another_trial("VODKA_TEST_ROOT_ROWS"));
    assert!(!another_trial("vodka_test_follow_primary"));
    assert!(another_trial("Vodka_Test_Upload_Search"));
    assert!(another_trial("VODKA_TEST_CAP_RETRY"));
    assert!(another_trial("VODKA_TEST_RECLAIM_US"));
    assert!(another_trial("VODKA_TEST_THIN_CLOCK"));
    for key in ["larp_one_queue", "LARP_SUBMIT_AHEAD", "LARP_ASYNC_COMPUTE",
        "VODKA_SCOPED_BARRIERS", "LARP_NATIVE_ASYNC_RECORDING", "LARP_REFLEX_OVERLAP",
        "LARP_SUBRENDER_WORKERS", "VODKA_TEST_BATCH_WALL", "LARP_CARD_CLOCK"] {
        assert!(another_trial(key));
    }
    assert!(!another_trial("LARP_NO_MODS"));
}

fn enabled() -> bool {
    if cfg!(feature = "native-profile") {
        return false;
    }
    *ACTIVE.get_or_init(|| {
        if crate::joint::auditing() {
            // The combined gate pins the shared controls and permits the
            // verified shader table. Each observed stock CS is still hashed.
            let on = !crate::cardzones::times() && !crate::rrraw::armed()
                && crate::vendor::policy().compute_run_limit == 0;
            tracing::info!(on, "rows24 combined observer gate");
            return on;
        }
        let Some(flag) = std::env::var_os("VODKA_TEST_ROOT_ROWS") else { return false };
        let isolated = [
            "VODKA_TEST_PADDING_WATCH", "VODKA_TEST_SRV_BIAS", "VODKA_TEST_RESIDENCY_MAP",
            "VODKA_TEST_GEOMETRY_POOL", "VODKA_TEST_SLAB_INDEX", "VODKA_TEST_IDLE_WINDOW",
            "LARP_ALLOCATOR_RESETS", "LARP_RECORD", "LARP_INLINE_GRAPHICS_BIND", "LARP_MESH_DRAIN",
            "LARP_CARD_TIMES", "LARP_THIN_TRACE_MS", "LARP_HITCH_MS",
            "LARP_LOG_HITCH_DETAIL", "LARP_CAPTURE", "LARP_CAPTURE_FRAMES", "LARP_CAPTURE_SCENE",
        ].into_iter().all(|k| std::env::var_os(k).is_none())
            && std::env::var("VODKA_TEST_FOLLOW_PRIMARY").as_deref() == Ok("1")
            && !std::env::vars_os().any(|(name, _)| another_trial(&name.to_string_lossy()));
        let safe = !cfg!(feature = "diagnostics") && !larp_tracy::ON
            && !crate::cardzones::times() && crate::vendor::selected()
            && bias::supported() && crate::vendor::policy().compute_run_limit == 0;
        let on = request(flag.to_str(), safe, isolated);
        tracing::info!(on, "rows24 observer gate");
        on
    })
}

// All offsets are bytes relative to raw_root + byte_bias. Widths are
// DWORDs. Preserve repeated sites. The PSO-builder hashes its actual CS.
struct Site {
    ordinal: u8,
    reads: &'static [(u32, u32)],
}
const SITES: [Site; 6] = [
    Site { ordinal: 0, reads: &[(900,2),(1756,1),(1324,1),(1324,1),(1324,1),(1324,1),
                                (1224,1),(1772,2),(1760,2)] },
    Site { ordinal: 1, reads: &[(600,2),(600,2),(1024,2),(1996,3),(1012,1),(576,1),
                                (592,2),(576,1),(592,2)] },
    Site { ordinal: 2, reads: &[(8,1),(0,1),(8,1),(4,1)] },
    Site { ordinal: 5, reads: &[(40,3),(68,2),(16,4),(28,3),(8,2),(56,1),(52,1),(56,1),(56,1)] },
    Site { ordinal: 1, reads: &[(8,4),(24,4),(40,3),(76,2)] },
    Site { ordinal: 1, reads: &[(8,4),(24,4),(40,3)] },
];

struct Program {
    key: &'static str,
    code: &'static str,
    word: u32,
    roots: usize,
    start: usize,
    n: usize,
}
static PROGRAMS: [Program; 3] = [
    Program { key: "87df99711607dd60", word: 8, roots: 6, start: 0, n: 4,
              code: "71f228eccbbf604f5da5fd5ab1c6ed08fb641b8649cd7cef84ffbd680877a1da" },
    Program { key: "71883e40620a567a", word: 11, roots: 3, start: 4, n: 1,
              code: "9d5cc2db088a7855149d7f95b024cdd4e714ccd98b6e2cda1176160dada4d28e" },
    Program { key: "df11dcd012cd7382", word: 6, roots: 3, start: 5, n: 1,
              code: "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb" },
];

pub(super) fn fingerprint(bytes: &[u8]) -> Option<blake3::Hash> {
    if bytes.len() < 32 || !bytes.starts_with(b"DXBC")
        || u32::from_le_bytes(bytes[24..28].try_into().ok()?) as usize != bytes.len() {
        return None;
    }
    let mut h = blake3::Hasher::new();
    h.update(&bytes[..4]).update(&bytes[20..]);
    Some(h.finalize())
}

macro_rules! axis {
    ($name:ident, $($entry:ident),+ $(,)?) => {
        #[repr(usize)]
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub(super) enum $name { $($entry),+ }
        impl $name { const NAMES: &'static [&'static str] = &[$(stringify!($entry)),+]; }
    };
}

axis!(Origin, Missing, AddressReplay, ContentReplay, ListCache, FedCpuCache, FedGpuCache,
      Constant, ConstGpuPad, ConstCpuPad, FedDirect, FedCpuPad, FedGpuPad, Upload, UploadPad,
      Shadow, ShadowDeferred, ShadowPiece, ShadowGpuPad, NullDescribed, NullUnavailable);
axis!(Stop, Stage, Control, Collision, Layout, Bound, BindFailed, OtherMode, BindingChanged,
      Clamped, Empty, Split, WorkOverflow, MissingConstants, DuplicateConstants, BadConstants,
      UnknownConstants, ChangedConstants, MissingRoot, DuplicateRoot, WrongRoute, UnknownRoot,
      ChangedRoot, BadBias, Address, Limit, TooFewReads, ExtraRows, Null, ZeroBuffer, ReplayNoProof,
      NoUploadProof, Padded, UnknownAllocation, OutsideAllocation, IncompleteRow, DeferredFill);
axis!(Extent, Unknown, NoOwnerProof, ScanLimit, NoBlock, MultipleBlocks, SnapshotMismatch,
      ShortPrefix, ShortTail, PartialRow, DeferredWindow);

#[derive(Clone, Copy, Default)]
struct Location {
    param: u32,
    bound: u32,
}

pub(crate) struct Profile {
    program: &'static Program,
    error: Option<Stop>,
    user: [u32; 3],
    slots: [Location; 4],
}

pub(crate) fn plan(
    stages: &[Stage], cs: &[u8], group_base: Option<(u32, u32)>, input: &[u8], ordinary: bool,
) -> Option<Box<Profile>> {
    if !enabled() { return None; }
    let [stage] = stages else { return None };
    let program = PROGRAMS.iter().find(|k| k.key == stage.shader.hash.as_str())?;
    let mut profile = Profile { program, error: None, user: [0; 3], slots: Default::default() };
    profile.error = profile.check(stage, cs, group_base, input, ordinary).err();
    Some(Box::new(profile))
}

impl Profile {
    fn check(&mut self, stage: &Stage, cs: &[u8], base: Option<(u32, u32)>, input: &[u8], ordinary: bool)
        -> Result<(), Stop>
    {
        let k = self.program;
        if !ordinary || stage.shader.stage != "compute" || stage.quad || stage.lean || stage.fallback
            || stage.plan.inline.is_some() || stage.plan.needs_inline_v2
            || input.is_empty()
            || emit::key::program_id(input) != u64::from_str_radix(k.key, 16).map_err(|_| Stop::Stage)?
            || stage.translated().host.stage != HwStage::Cs || stage.translated().replaced {
            return Err(Stop::Stage);
        }
        if fingerprint(cs).is_none_or(|v| v.to_hex().as_str() != k.code) {
            return Err(Stop::Control);
        }
        let host = &stage.translated().host;
        if host.root_cbvs.contains(&144) || host.promoted_cbvs.iter().any(|&(r, _, _)| r == 144) {
            return Err(Stop::Collision);
        }
        self.user = bias::rows_layout(stage, base).ok_or(Stop::Layout)?;
        if self.user[2] != k.word || stage.promoted_srvs.len() != k.roots { return Err(Stop::Layout); }
        for (i, s) in SITES[k.start..k.start + k.n].iter().enumerate() {
            let &(_, _, _, bound, param) = stage.promoted_srvs.iter()
                .find(|&&(ord, ..)| ord == s.ordinal).ok_or(Stop::Layout)?;
            if !bound.is_multiple_of(4)
                || s.reads.iter().any(|&(offset, width)| offset + 4 * width > bound) {
                return Err(Stop::Bound);
            }
            self.slots[i] = Location { param, bound };
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Image {
    raw: u64,
    fresh_bias: Option<u32>,
}

// These partial observations are stack-local to one call. No address,
// raw word, descriptor, allocation identifier or object enters the ledger.
pub(super) struct Probe {
    source: Cell<Origin>,
    upload: Cell<Option<(u64, u64)>>,
    image: Cell<Result<Image, Stop>>,
}

impl Probe {
    fn new() -> Self {
        Self { source: Cell::new(Origin::Missing), upload: Cell::new(None),
               image: Cell::new(Err(Stop::MissingRoot)) }
    }
    pub(super) fn source(&self, kind: Origin) { self.source.set(kind); }
    pub(super) fn null(&self, why: PromotedNull) {
        self.source(match why {
            PromotedNull::Described => Origin::NullDescribed,
            PromotedNull::Missed => Origin::NullUnavailable,
        });
    }
    pub(super) fn upload(&self, len: u64, left: u64) {
        self.source(Origin::Upload);
        self.upload.set(Some((len, left)));
    }
    pub(super) fn sent(&self, raw: u64, fresh_bias: Option<u32>) {
        self.image.set(if matches!(self.image.get(), Err(Stop::MissingRoot)) {
            Ok(Image { raw, fresh_bias })
        } else { Err(Stop::DuplicateRoot) });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Route { Fresh, Address, Content }
fn route(hit: Option<PromotedHit>) -> Route {
    match hit {
        Some(PromotedHit::Address(_)) => Route::Address,
        Some(PromotedHit::Content(_)) => Route::Content,
        None => Route::Fresh,
    }
}

pub(super) struct Ticket<'a> {
    profile: &'a Profile,
    started: bias::Binding,
    probes: [Probe; 4],
    captured: Cell<Result<(u32, Route), Stop>>,
}

impl<'a> Ticket<'a> {
    pub(super) fn new(profile: &'a Profile, started: bias::Binding) -> Self {
        Self { profile, started, probes: std::array::from_fn(|_| Probe::new()),
               captured: Cell::new(Err(Stop::MissingConstants)) }
    }
    fn slot(&self, param: u32) -> Option<usize> {
        let p = self.profile;
        if p.error.is_some() { return None; }
        p.slots[..p.program.n].iter().position(|s| s.param == param)
    }
    pub(super) fn fresh(&self, ordinal: u8, param: u32) -> Option<&Probe> {
        let i = self.slot(param)?;
        (SITES[self.profile.program.start + i].ordinal == ordinal).then_some(&self.probes[i])
    }
    pub(super) fn replay(&self, hit: PromotedHit, arg: &PromotedStageArg) {
        let Some(i) = self.slot(arg.param) else { return };
        let probe = &self.probes[i];
        if arg.kind != Arg::Srv {
            probe.image.set(Err(Stop::WrongRoute));
            return;
        }
        probe.source(match hit {
            PromotedHit::Address(_) => Origin::AddressReplay,
            PromotedHit::Content(_) => Origin::ContentReplay,
        });
        probe.sent(arg.value, None);
    }
    pub(super) fn constants(&self, param: u32, values: &[u32], packed: u32, hit: Option<PromotedHit>) {
        let [dest, len, index] = self.profile.user;
        let r = if !matches!(self.captured.get(), Err(Stop::MissingConstants)) {
            Err(Stop::DuplicateConstants)
        } else if param != dest || values.len() != len as usize
            || values.get(index as usize) != Some(&packed) {
            Err(Stop::BadConstants)
        } else {
            Ok((packed, route(hit)))
        };
        self.captured.set(r);
    }
    fn word(&self, sent: &Sent) -> Result<(u32, Route), Stop> {
        let (packed, path) = self.captured.get()?;
        let [param, len, idx] = self.profile.user;
        let mask = 1u64.checked_shl(param).ok_or(Stop::UnknownConstants)?;
        let mut matching = sent.const_params[1].iter().filter(|(p, _)| *p == param);
        let words = matching.next().ok_or(Stop::UnknownConstants)?.1.words();
        if sent.valid[1] & mask == 0 || sent.slots[1][param as usize].kind != Some(Arg::Constants)
            || matching.next().is_some() || words.len() != len as usize {
            return Err(Stop::UnknownConstants);
        }
        if words.get(idx as usize) != Some(&packed) { return Err(Stop::ChangedConstants); }
        Ok((packed, path))
    }
    fn footprint(&self, sent: &Sent, i: usize, packed: u32, via: Route,
                 published_zero: impl FnOnce(u64) -> bool) -> Result<Footprint, Stop> {
        let s = &SITES[self.profile.program.start + i];
        let Location { param, bound } = self.profile.slots[i];
        let src = &self.probes[i];
        let img = src.image.get()?;
        let mask = 1u64.checked_shl(param).ok_or(Stop::UnknownRoot)?;
        let slot = sent.slots[1][param as usize];
        if sent.valid[1] & mask == 0 || sent.visited & mask == 0 || sent.dirty[1] & mask != 0
            || slot.kind != Some(Arg::Srv) { return Err(Stop::UnknownRoot); }
        if img.raw != slot.value { return Err(Stop::ChangedRoot); }
        let bias = ((packed >> (2 * s.ordinal)) & 3) * 4;
        match (src.source.get(), via, img.fresh_bias) {
            (Origin::AddressReplay, Route::Address, None)
            | (Origin::ContentReplay, Route::Content, None) => {}
            (Origin::AddressReplay | Origin::ContentReplay | Origin::Missing, _, _) => return Err(Stop::WrongRoute),
            (_, Route::Fresh, Some(b)) if b != bias => return Err(Stop::BadBias),
            (_, Route::Fresh, Some(_)) => {}
            _ => return Err(Stop::WrongRoute),
        }
        // A constant resolver failure or a cached null can look like an
        // aligned live address. Keep the original source, but never allow
        // those roots into any geometry, residue or cost bucket.
        if img.raw == 0 || matches!(src.source.get(), Origin::NullDescribed | Origin::NullUnavailable) {
            return Err(Stop::Null);
        }
        if published_zero(img.raw) { return Err(Stop::ZeroBuffer); }
        geometry(s, img.raw, bias, bound)
    }
    pub(super) fn failed(self) {
        self.each(|_| Visit::denied(Stop::BindFailed, 0));
    }
    fn each(&self, mut one: impl FnMut(usize) -> Visit) {
        let p = self.profile.program;
        let Ok(mut books) = BOOKS.lock() else { return };
        for i in 0..p.n {
            books[p.start+i].add(one(i).with_origin(&self.probes[i]));
        }
    }
    pub(super) fn finish(self, current: bias::Binding, ordinary: bool, sent: &Sent,
                         groups: [u32; 3], clamped: bool, blocks: &[UploadBlock]) {
        let work = work(groups, clamped);
        let group_count = work.unwrap_or(0);
        let common = work.and_then(|_| {
            if let Some(reason) = self.profile.error { return Err(reason); }
            if !ordinary { return Err(Stop::OtherMode); }
            if self.started != current || current.root == 0 || current.stock == 0
                || sent.epochs[1].0 != current.list { return Err(Stop::BindingChanged); }
            self.word(sent)
        });
        self.each(|i| {
            let shape = common.and_then(|(word, via)| {
                self.footprint(sent, i, word, via, crate::shadow::is_published_zero_root)
            });
            let f = match shape {
                Ok(f) => f,
                Err(r) => return Visit::denied(r, group_count),
            };
            let src = &self.probes[i];
            let e = if src.source.get() == Origin::Upload {
                extent(&f, src.upload.get(), blocks.len(), blocks.iter().filter_map(|b| {
                    b.copy.as_ref().map(|(_, _, gpu)| (*gpu, b.len))
                }))
            } else if replay_source(src.source.get()) {
                Extent::Unknown
            } else { Extent::NoOwnerProof };
            assess(f, src.source.get(), e, group_count)
        });
    }
}

fn work(groups: [u32; 3], clamped: bool) -> Result<u64, Stop> {
    if clamped { return Err(Stop::Clamped); }
    if groups.contains(&0) { return Err(Stop::Empty); }
    if groups.iter().any(|&n| n > crate::indirect::PART) { return Err(Stop::Split); }
    // Mirror the private direct-dispatch timing limit.
    groups.into_iter().try_fold(1u32, u32::checked_mul).map(u64::from).ok_or(Stop::WorkOverflow)
}

#[derive(Clone, Copy, Debug)]
struct Footprint {
    base: u64,
    guest: u64,
    end: u64,
    low: u64,
    high: u64,
    residue: u8,
    raw: u32,
    rows: u32,
}

fn geometry(s: &Site, root: u64, bias: u32, limit: u32) -> Result<Footprint, Stop> {
    if root & 15 != 0 || root < 256 { return Err(Stop::Address); }
    if !matches!(bias, 0 | 4 | 8 | 12) { return Err(Stop::BadBias); }
    if !(16..=65536).contains(&limit) || limit % 4 != 0 || s.reads.is_empty() || s.ordinal >= 16 {
        return Err(Stop::Bound);
    }
    let base = root & !255;
    let guest = root.checked_add(u64::from(bias)).ok_or(Stop::Address)?;
    let end = base.checked_add(CAP).ok_or(Stop::Address)?;
    if guest.checked_add(u64::from(limit)).ok_or(Stop::Address)? > end { return Err(Stop::Limit); }
    let mut low = end;
    let mut high = base;
    let mut rows = 0;
    for &(offset, width) in s.reads {
        if !(1..=4).contains(&width) || offset % 4 != 0
            || offset.checked_add(4 * width).is_none_or(|x| x > limit) {
            return Err(Stop::Bound);
        }
        // Addition is bounded by guest + limit <= end. Round the last
        // included byte down rather than adding 15 near the address limit.
        let start = guest + u64::from(offset);
        let first = start & !15;
        let last = (start + u64::from(4 * width) - 1) & !15;
        low = low.min(first);
        high = high.max(last + 16);
        rows += 1 + u32::from(last != first);
    }
    Ok(Footprint { base, guest, end, low, high, residue: (guest - base) as u8,
                   raw: s.reads.len() as u32, rows })
}

// Only a fresh upload resolution has both the actual block tail and the
// live view length. A numeric overlap on replay is NOT a fresh witness.
fn extent(f: &Footprint, upload: Option<(u64, u64)>, count: usize,
          windows: impl Iterator<Item = (u64, u64)>) -> Extent {
    let Some((view, left)) = upload else { return Extent::Unknown };
    if count > MAX_BLOCKS { return Extent::ScanLimit; }
    let mut found = None;
    for (start, len) in windows {
        let Some(end) = start.checked_add(len) else { return Extent::SnapshotMismatch };
        if start == 0 { return Extent::SnapshotMismatch; }
        if start < f.end && f.base < end && found.replace((start, end)).is_some() {
            return Extent::MultipleBlocks;
        }
    }
    let Some((start, end)) = found else { return Extent::NoBlock };
    if f.guest < start || f.guest >= end || f.guest.checked_add(left) != Some(end) {
        return Extent::SnapshotMismatch;
    }
    if start > f.base { return Extent::ShortPrefix; }
    if end < f.end { return Extent::ShortTail; }
    if f.low < f.guest || f.guest.checked_add(view).is_none_or(|e| e < f.high) {
        return Extent::PartialRow;
    }
    // upload_view_left uses scratch_view + defer_fill on this path. The
    // scratch extent alone proves no frozen bytes, residency or ownership.
    Extent::DeferredWindow
}

fn replay_source(s: Origin) -> bool {
    matches!(s, Origin::AddressReplay | Origin::ContentReplay | Origin::ListCache
             | Origin::FedCpuCache | Origin::FedGpuCache)
}

struct Visit {
    origin: Origin,
    stop: Stop,
    span: Extent,
    work: u64,
    residue: Option<u8>,
    cost_ok: bool,
}

impl Visit {
    fn with_origin(mut self, probe: &Probe) -> Self {
        self.origin = probe.source.get();
        self
    }
    fn denied(stop: Stop, work: u64) -> Self {
        Self { origin: Origin::Missing, stop, span: Extent::Unknown, work,
               residue: None, cost_ok: false }
    }
}

fn assess(f: Footprint, src: Origin, span: Extent, work: u64) -> Visit {
    if matches!(src, Origin::NullDescribed | Origin::NullUnavailable | Origin::Missing) {
        return Visit { origin: src, ..Visit::denied(Stop::Null, work) };
    }
    let worth = f.raw >= 4 && f.rows >= f.raw && 4 * f.rows <= 5 * f.raw;
    let stop = if f.raw < 4 { Stop::TooFewReads }
        else if !worth { Stop::ExtraRows }
        else if replay_source(src) { Stop::ReplayNoProof }
        else if src == Origin::Upload {
            match span {
                Extent::ShortPrefix | Extent::ShortTail => Stop::OutsideAllocation,
                Extent::PartialRow => Stop::IncompleteRow,
                Extent::DeferredWindow => Stop::DeferredFill,
                _ => Stop::UnknownAllocation,
            }
        } else if matches!(src, Origin::Constant | Origin::Shadow | Origin::FedDirect) {
            Stop::NoUploadProof
        } else {
            Stop::Padded
        };
    Visit { origin: src, stop, span, work, residue: Some(f.residue), cost_ok: worth }
}

// One coherent snapshot across registers. Cumulative only. Group
// weight is nominal submitted work, not GPU time or an estimate of FPS.
#[derive(Clone)]
struct Book {
    stop: [u64; Stop::NAMES.len()],
    source: [u64; Origin::NAMES.len()],
    span: [u64; Extent::NAMES.len()],
    groups: u64,
    // Per dword residue: matched count/work, worth count/work, deferred count/work.
    residues: [[u64; 6]; 64],
    overflow: bool,
}

impl Book {
    const fn new() -> Self {
        Self { stop: [0; Stop::NAMES.len()], source: [0; Origin::NAMES.len()],
               span: [0; Extent::NAMES.len()], groups: 0, residues: [[0; 6]; 64], overflow: false }
    }
    fn add(&mut self, v: Visit) {
        let mut add = |slot: &mut u64, n: u64| {
            if let Some(next) = slot.checked_add(n) { *slot = next; } else { self.overflow = true; }
        };
        add(&mut self.stop[v.stop as usize], 1);
        add(&mut self.source[v.origin as usize], 1);
        add(&mut self.span[v.span as usize], 1);
        add(&mut self.groups, v.work);
        if let Some(residue) = v.residue {
            let row = &mut self.residues[usize::from(residue / 4)];
            add(&mut row[0], 1);
            add(&mut row[1], v.work);
            if v.cost_ok {
                add(&mut row[2], 1);
                add(&mut row[3], v.work);
                if v.stop == Stop::DeferredFill {
                    add(&mut row[4], 1);
                    add(&mut row[5], v.work);
                }
            }
        }
    }
}

static BOOKS: Mutex<[Book; SITES.len()]> = Mutex::new([const { Book::new() }; SITES.len()]);

fn sparse(names: &[&'static str], cells: &[u64]) -> String {
    names.iter().zip(cells).filter_map(|(name, &n)| (n != 0).then(|| format!("{name}={n}")))
        .collect::<Vec<_>>().join(",")
}

pub(super) fn report() {
    if ACTIVE.get() != Some(&true) { return; }
    let books = match BOOKS.lock() {
        Ok(b) if b.iter().all(|entry| !entry.overflow) => b.to_vec(),
        _ => { tracing::warn!("rows24 invalid ledger"); return; }
    };
    for k in &PROGRAMS {
        for i in k.start..k.start + k.n {
            let book = &books[i];
            let rows = book.residues.iter().enumerate().filter_map(|(index, v)| {
                (v[0] != 0).then(|| format!("{}={}/{}/{}/{}/{}/{}", index * 4,
                    v[0], v[1], v[2], v[3], v[4], v[5]))
            }).collect::<Vec<_>>().join(",");
            tracing::info!(
                "rows24 v2 program={} reg={} groups={} stop=[{}] source=[{}] span=[{}] buckets=[{}]",
                k.key, 128 + SITES[i].ordinal, book.groups, sparse(Stop::NAMES, &book.stop),
                sparse(Origin::NAMES, &book.source), sparse(Extent::NAMES, &book.span), rows
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BINDING: bias::Binding = bias::Binding { list: 3, root: 4, stock: 5 };

    fn fixture() -> (Profile, Sent, [u32; 12]) {
        let mut p = Profile { program: &PROGRAMS[0], error: None, user: [1, 12, 8],
                              slots: Default::default() };
        for (i, slot) in p.slots.iter_mut().enumerate() {
            *slot = Location { param: 2 + i as u32, bound: 2048 };
        }
        let mut sent = Sent::default();
        sent.begin(true, (3, 0, 0, 0));
        let mut w = [0u32; 12];
        w[8] = 2 | (1 << 2) | (3 << 10);
        sent.const_words_mut(1, 1).set_words(&w);
        sent.slots[1][1].kind = Some(Arg::Constants);
        sent.valid[1] |= 1 << 1;
        assert!(sent.update(true, 2, Arg::Srv, 0x10070));
        (p, sent, w)
    }

    #[test]
    fn rows24_exact_flag_and_unsigned_container() {
        assert!(request(Some("observe"), true, true));
        for v in [None, Some("1"), Some("observe "), Some("timing")] {
            assert!(!request(v, true, true));
        }
        assert!(!request(Some("observe"), false, true));
        assert!(!request(Some("observe"), true, false));
        let mut b = [0u8; 32];
        b[..4].copy_from_slice(b"DXBC");
        b[24..28].copy_from_slice(&32u32.to_le_bytes());
        let ok = fingerprint(&b).unwrap();
        for i in 0..32 {
            b[i] ^= 1;
            assert_eq!(fingerprint(&b) == Some(ok), (4..20).contains(&i));
            b[i] ^= 1;
        }
        assert!(fingerprint(&b[..31]).is_none());
    }

    #[test]
    fn rows24_exact_offsets_and_cost_rejections_for_all_residues() {
        let expected = [[10,9,10,10], [10,11,9,13], [4,4,4,4], [11,12,11,11],
                        [8,7,4,6], [6,6,3,5]];
        for (i, s) in SITES.iter().enumerate() {
            for residue in (0u32..256).step_by(4) {
                let root = 0x10000 + u64::from(residue & !15);
                let f = geometry(s, root, residue & 15, 2048).unwrap();
                assert_eq!(u32::from(f.residue), residue);
                assert_eq!(f.rows, expected[i][(residue as usize / 4) % 4]);
                for &(offset, width) in s.reads {
                    for lane in 0..width {
                        let byte = f.guest + u64::from(offset + 4 * lane);
                        assert!(f.low <= byte && byte + 4 <= f.high);
                        assert_eq!(byte, f.base + u64::from(residue + offset + 4 * lane));
                    }
                }
                let v = assess(f, Origin::Upload, Extent::DeferredWindow, 9);
                if i == 4 { assert_eq!(v.cost_ok, residue % 16 == 8); }
                if i == 5 { assert_eq!(v.stop, Stop::TooFewReads); assert!(!v.cost_ok); }
                if v.cost_ok { assert_eq!(v.stop, Stop::DeferredFill); }
            }
        }
    }

    #[test]
    fn rows24_declines_overflow_short_views_and_unaligned_data() {
        let s = &SITES[0];
        for (raw, bias, bytes, stop) in [
            (0, 0, 2048, Stop::Address), (0x10003, 0, 2048, Stop::Address),
            (0x10000, 16, 2048, Stop::BadBias), (0x10000, 3, 2048, Stop::BadBias),
            (0x10000, 0, 1776, Stop::Bound), (0x10000, 0, 1781, Stop::Bound),
            (0x10000, 4, 65536, Stop::Limit), (u64::MAX & !15, 0, 2048, Stop::Address),
        ] {
            assert_eq!(geometry(s, raw, bias, bytes).unwrap_err(), stop);
        }
        assert_eq!(work([1,2,3], false), Ok(6));
        assert_eq!(work([0,2,3], false), Err(Stop::Empty));
        assert_eq!(work([1,2,3], true), Err(Stop::Clamped));
        assert_eq!(work([65536,1,1], false), Err(Stop::Split));
        assert_eq!(work([65535,65535,2], false), Err(Stop::WorkOverflow));
    }

    #[test]
    fn rows24_proves_neither_upload_ownership_nor_immutable_contents() {
        let f = geometry(&SITES[0], 0x10070, 8, 2048).unwrap();
        let start = 0x10000;
        let fit = (start, CAP);
        let tail = CAP - 120;
        let check = |list: &[(u64, u64)], n, snapshot| extent(&f, snapshot, n, list.iter().copied());
        let data = Some((2048, tail));
        assert_eq!(check(&[fit], 1, data), Extent::DeferredWindow);
        assert_eq!(check(&[], 0, data), Extent::NoBlock);
        assert_eq!(check(&[fit, fit], 2, data), Extent::MultipleBlocks);
        assert_eq!(check(&[fit], 65, data), Extent::ScanLimit);
        assert_eq!(check(&[fit], 1, None), Extent::Unknown);
        assert_eq!(check(&[fit], 1, Some((2048, tail + 1))), Extent::SnapshotMismatch);
        assert_eq!(check(&[(start + 16, CAP - 16)], 1, data), Extent::ShortPrefix);
        assert_eq!(check(&[(start, CAP-4)], 1, Some((2048,tail-4))), Extent::ShortTail);
        assert_eq!(check(&[fit], 1, Some((1780,tail))), Extent::PartialRow);
        let window = assess(f, Origin::Upload, Extent::DeferredWindow, 4);
        assert_eq!(window.stop, Stop::DeferredFill);
        for path in [Origin::AddressReplay, Origin::ContentReplay, Origin::ListCache] {
            assert_eq!(assess(f, path, Extent::Unknown, 4).stop, Stop::ReplayNoProof);
        }
    }

    #[test]
    fn rows24_requires_current_final_images_on_fresh_and_both_replays() {
        let (p, mut sent, words) = fixture();
        for hit in [None, Some(PromotedHit::Address((0,0))), Some(PromotedHit::Content(0))] {
            let t = Ticket::new(&p, BINDING);
            if let Some(hit) = hit {
                t.replay(hit, &PromotedStageArg { param: 2, kind: Arg::Srv, value: 0x10070 });
            } else {
                let probe = t.fresh(0, 2).unwrap();
                probe.upload(2048, CAP-120);
                probe.sent(0x10070, Some(8));
            }
            assert!(t.fresh(1, 2).is_none());
            assert_eq!(t.word(&sent).err(), Some(Stop::MissingConstants));
            t.constants(1, &words, words[8], hit);
            let (packed, via) = t.word(&sent).unwrap();
            assert_eq!(t.footprint(&sent, 0, packed, via, |_| false).unwrap().residue, 120);
            sent.visited = 0;
            assert_eq!(t.footprint(&sent, 0, packed, via, |_| false).unwrap_err(), Stop::UnknownRoot);
            assert!(!sent.update(true, 2, Arg::Srv, 0x10070));
            assert_eq!(t.footprint(&sent, 0, packed, via, |_| false).unwrap().residue, 120);
            sent.dirty[1] |= 4;
            assert_eq!(t.footprint(&sent, 0, packed, via, |_| false).unwrap_err(), Stop::UnknownRoot);
            sent.dirty[1] &= !4;
            sent.slots[1][2].value += 16;
            assert_eq!(t.footprint(&sent, 0, packed, via, |_| false).unwrap_err(), Stop::ChangedRoot);
            sent.slots[1][2].value -= 16;
            sent.const_words_mut(1, 1).words_mut()[8] ^= 1 << 10;
            assert_eq!(t.word(&sent).err(), Some(Stop::ChangedConstants));
            sent.const_words_mut(1, 1).set_words(&words);
            t.constants(1, &words, words[8], hit);
            assert_eq!(t.word(&sent).err(), Some(Stop::DuplicateConstants));
        }
    }

    #[test]
    fn rows24_route_mismatch_duplicate_and_unknown_inputs_fail_closed() {
        let (p, sent, w) = fixture();
        let t = Ticket::new(&p, BINDING);
        let f = || t.footprint(&sent, 0, w[8], Route::Fresh, |_| false);
        assert_eq!(f().unwrap_err(), Stop::MissingRoot);
        let probe = t.fresh(0, 2).unwrap();
        probe.source(Origin::FedDirect);
        probe.sent(0x10070, Some(4));
        assert_eq!(f().unwrap_err(), Stop::BadBias);
        assert_eq!(t.footprint(&sent, 0, w[8], Route::Address, |_| false).unwrap_err(), Stop::WrongRoute);
        probe.sent(0x10070, Some(8));
        assert_eq!(f().unwrap_err(), Stop::DuplicateRoot);
        t.constants(1, &w, 0, None);
        assert_eq!(t.word(&sent).err(), Some(Stop::BadConstants));
    }

    #[test]
    fn rows24_rejects_zero_backing_on_fresh_and_replay_without_losing_origin() {
        let (p, mut sent, mut words) = fixture();
        words[8] &= !3;
        sent.const_words_mut(1, 1).set_words(&words);
        let zero = 0x20000;
        for (origin, hit, raw, reason) in [
            (Origin::Constant, None, zero, Stop::ZeroBuffer),
            (Origin::ListCache, None, zero, Stop::ZeroBuffer),
            (Origin::AddressReplay, Some(PromotedHit::Address((0,0))), zero, Stop::ZeroBuffer),
            (Origin::ContentReplay, Some(PromotedHit::Content(0)), zero, Stop::ZeroBuffer),
            (Origin::NullDescribed, None, zero, Stop::Null),
            (Origin::NullUnavailable, None, zero, Stop::Null),
            (Origin::Constant, None, 0, Stop::Null),
        ] {
            let t = Ticket::new(&p, BINDING);
            sent.slots[1][2].value = raw;
            if let Some(h) = hit {
                t.replay(h, &PromotedStageArg { param: 2, kind: Arg::Srv, value: raw });
            } else {
                let probe = t.fresh(0, 2).unwrap();
                probe.source(origin);
                probe.sent(raw, Some(0));
            }
            t.constants(1, &words, words[8], hit);
            let (packed, via) = t.word(&sent).unwrap();
            let check = t.footprint(&sent, 0, packed, via, |v| v == zero);
            assert_eq!(check.unwrap_err(), reason);
            let mut book = Book::new();
            book.add(Visit::denied(reason, 7).with_origin(&t.probes[0]));
            assert_eq!(book.source[origin as usize], 1);
            assert_eq!(book.stop[reason as usize], 1);
            assert_eq!(book.groups, 7);
            assert_eq!(book.residues, [[0; 6]; 64]);
            // An equally aligned root with no matching zero allocation
            // stays eligible for the arithmetic screen only.
            if reason == Stop::ZeroBuffer {
                let f = t.footprint(&sent, 0, packed, via, |v| v == zero + CAP).unwrap();
                let actual = assess(f, origin, Extent::Unknown, 7);
                assert_eq!(actual.residue, Some(0));
                assert!(actual.cost_ok);
            }
        }
    }

    #[test]
    fn rows24_reconciles_denominators_and_nested_screen_counts() {
        let mut book = Book::new();
        let f = geometry(&SITES[0], 0x10070, 8, 2048).unwrap();
        book.add(assess(f, Origin::Upload, Extent::DeferredWindow, 5));
        book.add(assess(f, Origin::AddressReplay, Extent::Unknown, 7));
        book.add(assess(f, Origin::NullDescribed, Extent::NoOwnerProof, 8));
        book.add(Visit::denied(Stop::BindFailed, 0));
        assert_eq!(book.groups, 20);
        assert_eq!(book.residues[30], [2,12,2,12,1,5]);
        for axis in [&book.stop[..], &book.source, &book.span] {
            assert_eq!(axis.iter().sum::<u64>(), 4);
        }
        assert!(!book.overflow);
        book.groups = u64::MAX;
        book.add(Visit::denied(Stop::ChangedRoot, 1));
        assert!(book.overflow);
    }
}
