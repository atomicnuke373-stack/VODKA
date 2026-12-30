//! G45. The private combined renderer may trim empty split records on
//! one verified scalar decal pipeline. Tickets never select a program.
//! No recorded group capacity is GPU work.
//!
//! # Private integration handoff
//!
//! Apply the three before/after deltas to proj26-e, then add this module.
//! Those before files include the merged work. Check both feature states
//! and run the compiler-trials GPU crate unit test filter decal26_.
//! The existing xjaudit arm alone reports cumulative decal26-v1 events.
//! Compare two independent normal warm audits on the same device and
//! driver. Require a unique complete identity tied to the signed control
//! and matching program, root, sampler placement, ABI and PSO digests.
//! Header and size checks are structural. They cannot certify a signature.
//!
//! Require stable, monotone snapshots with started == ended > 0 and all
//! counts reconciled. Reject bins follow Stop declaration order. Split
//! rows follow COUNTS order. Only native[0] and native[5] cover the expected
//! two calls at native dimensions. Never fold other or unknown into native.
//! The full-route screen requires native[0] + native[5] == ended, all
//! other bins zero and compatible intervals. Stale or missing evidence
//! precludes claiming coverage. Counts begin at resolved pipeline requests,
//! after any earlier skipped or unavailable program paths. They count CPU
//! recording attempts, including aborts, independent of command-list replay.
//!
//! Before a future arm require exact signed shader and driver pins, two
//! wave widths and six-target equality across motion and tile boundaries.
//! Only a separately approved timing arm can witness all bounded physical
//! records including trailing zeros, validate order and exclude replay.
//! Such a trial needs matched work and independent capture-free runs.
//! No changes to ABI, shader cache keys, launch modes, PSOs or defaults.
use super::{HostPipeline, Stage};
use crate::indirect::{PART, PART_BYTES, SPLIT};
use blake3::Hash;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering::{Acquire, Relaxed, Release}, fence},
};

const KEY: &str = "e4a9f58e3acfcf7b";
const _: () = assert!(PART == 65535 && PART_BYTES == 12 && SPLIT == 6);
const WORD: u32 = 8;
const CAPACITY: u64 = 77400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Stop {
    Direct, Threads, Setup, Unsplit, Early, Source, Code, Root, Mixed,
    Binding, Nonstock, Command, Scratch, Base, Cache, Shape,
}

type Root = (u32, u32); // parameter, declared dword count
#[derive(Clone, Copy)]
pub(crate) struct Profile(Result<Root, Stop>);

// The full PSO digest includes sampler placement per blobs::name. Keep
// serialized root and placement separate to reveal a per-run cache key.
#[derive(Clone, PartialEq, Eq)]
struct Receipt {
    source: Hash, abi: Hash, root: Hash, places: Hash, place_bytes: usize,
    pso: Hash, cs: Hash, normalized: Hash, bytes: usize, header: u128, user: Root,
}
static RECEIPT: OnceLock<Receipt> = OnceLock::new();

// The PSO name includes the signed compute bytes, root and sampler layout.
// Only the observed scalar program can opt into the existing list bound.
// Real view extents and lengths are still required on every command.
const NATIVE_PSO: &str = "d29a25b50e8f553764991fa84659c26e";

impl Profile {
    pub(crate) fn bounded(self) -> bool {
        self.0 == Ok((0, 12))
    }
}

fn root(
    declared: Option<Root>, base: Option<(u32, u32)>,
    words: impl Iterator<Item = (u32, bool)>,
) -> Result<Root, Stop> {
    let (param, n) = declared.ok_or(Stop::Root)?;
    if param >= 64 || n <= WORD || n > 64 || !n.is_multiple_of(4) || base != Some((param, WORD)) {
        return Err(Stop::Root);
    }
    let mut found = false;
    for (i, group) in words {
        if i >= n || (group && found) || group != (i == WORD) {
            return Err(Stop::Root);
        }
        found |= group;
    }
    found.then_some((param, n)).ok_or(Stop::Root)
}

// Cold successful creation only. The ordinary translation and plan must
// already be published. Do not reload, build, or touch the sampler tracker.
pub(crate) fn profile(
    stages: &[Stage], cs: &[u8], name: &str, packet: &[u8], places: &[u8],
    base: Option<(u32, u32)>, ordinary: bool,
) -> Option<Profile> {
    if !stages.iter().any(|s| s.shader.hash == KEY) { return None; }
    if !crate::joint::rendering() { return Some(Profile(Err(Stop::Early))); }
    Some(Profile((|| {
        let [s] = stages else { return Err(Stop::Source) };
        let t = s.shader.translated.get().and_then(Option::as_ref).ok_or(Stop::Source)?;
        if !ordinary || s.quad || s.fallback || s.lean || s.shader.stage != "compute"
            || !s.matches_source_program(0xe4a9f58e3acfcf7b) || !t.replaced
            || t.host.stage != larp_shader::HwStage::Cs || t.threads != Some([64,1,1])
            || s.class_slots.is_some() || s.plan.inline.is_some() || s.plan.needs_inline_v2
            || !t.plan.get().is_some_and(|plan| Arc::ptr_eq(plan, &s.plan))
        {
            return Err(Stop::Source);
        }
        let group = larp_shader::RootType::Other(larp_shader::emit::USER_GROUP_BASE);
        let user = root(s.user_data, base, t.host.user_data.iter().map(|w| (w.index, w.root == group)))?;
        let raw = packet.strip_suffix(places).filter(|v| !v.is_empty()).ok_or(Stop::Code)?;
        if cs.len() < 32 || !cs.starts_with(b"DXBC")
            || u32::from_le_bytes(cs[24..28].try_into().unwrap()) as usize != cs.len()
        {
            return Err(Stop::Code);
        }
        let header = u128::from_be_bytes(cs[4..20].try_into().unwrap());
        let mut full = blake3::Hasher::new();
        for part in [b"compute".as_slice(), packet, cs, b"".as_slice()] {
            full.update(&(part.len() as u64).to_le_bytes()).update(part);
        }
        let pso = full.finalize();
        if name != &pso.to_hex()[..32] { return Err(Stop::Code); }
        let receipt = Receipt {
            source: blake3::hash(&s.shader.container),
            abi: Hash::from(crate::shader_cache::abi_digest(&t.host)),
            root: blake3::hash(raw), places: blake3::hash(places), place_bytes: places.len(),
            pso, cs: blake3::hash(cs), bytes: cs.len(), header, user,
            normalized: blake3::Hasher::new().update(&cs[..4]).update(&cs[20..]).finalize(),
        };
        if RECEIPT.get_or_init(|| receipt.clone()) != &receipt { return Err(Stop::Mixed); }
        // Structural check only. Both full signed bytes and validator evidence
        // must be independently compared before considering any real trial.
        if header == 0 || cs.len() != 35_236 || name != NATIVE_PSO { return Err(Stop::Code); }
        Ok(user)
    })()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placement {
    Unknown,
    Native,
    Other(u64),
}

pub(crate) struct Ticket {
    profile: Profile,
    layout: Placement,
    result: Result<(u32, bool), Stop>, // physical parts, held zero
}

#[derive(Clone, Copy)]
pub(crate) struct Command {
    pub(crate) live: bool,
    pub(crate) ordinary: bool,
    pub(crate) plain: bool,
    pub(crate) scratch: bool,
    pub(crate) offset: u64,
    pub(crate) stride: u32,
    pub(crate) bytes: u64,
    pub(crate) sig_stride: u32,
    pub(crate) parts: u32,
    pub(crate) base: (u32, u32),
    pub(crate) held: bool,
}

fn check(
    profile: Profile, layout: Placement, c: Command, zero: impl FnOnce(u32) -> bool,
) -> Result<(u32, bool), Stop> {
    let (param, len) = profile.0?;
    if !c.live { return Err(Stop::Binding); }
    if !c.ordinary { return Err(Stop::Nonstock); }
    if !c.plain || c.stride < 12 || !c.stride.is_multiple_of(4) || c.bytes != u64::from(c.stride)
        || u64::from(c.sig_stride) != PART_BYTES
    {
        return Err(Stop::Command);
    }
    if !c.scratch || !c.offset.is_multiple_of(4) || !(2..=SPLIT).contains(&c.parts)
        || c.offset.checked_add(u64::from(c.parts) * PART_BYTES).is_none()
    {
        return Err(Stop::Scratch);
    }
    if c.base != (param, WORD) { return Err(Stop::Base); }
    if c.held && !zero(len) { return Err(Stop::Cache); }
    let expected = match layout {
        Placement::Unknown => u64::from(SPLIT),
        Placement::Native => CAPACITY.div_ceil(u64::from(PART)),
        Placement::Other(n) => n.div_ceil(u64::from(PART)).min(u64::from(SPLIT)),
    };
    if expected != u64::from(c.parts) { return Err(Stop::Shape); }
    Ok((c.parts, c.held))
}

impl Ticket {
    // Consume only the already completed DecalResolve inspection. No new
    // descriptor loads, no replay of split_groups and no resource queries.
    pub(crate) fn layout(&mut self, size: (u32, u32), list: u64, masks: u64, groups: Option<u64>) {
        self.layout = placement(size, list, masks, groups);
    }

    pub(crate) fn issued(mut self, command: Command, zero: impl FnOnce(u32) -> bool) {
        self.result = check(self.profile, self.layout, command, zero);
    }

    pub(crate) fn unsplit(mut self) {
        self.result = Err(Stop::Unsplit);
    }
}

fn placement(size: (u32, u32), list: u64, masks: u64, groups: Option<u64>) -> Placement {
    match groups {
        Some(CAPACITY) if size == (3440, 1440) && list == CAPACITY * 4 && masks == CAPACITY * 16 =>
            Placement::Native,
        Some(n) => Placement::Other(n),
        None => Placement::Unknown,
    }
}

const STOPS: usize = Stop::Shape as usize + 1;
static STARTED: AtomicU64 = AtomicU64::new(0);
static ENDED: AtomicU64 = AtomicU64::new(0);
static REJECT: [AtomicU64; STOPS] = [const { AtomicU64::new(0) }; STOPS];
// Columns are 2..6 physical records with an explicit first zero, then
// 2..6 with a confirmed cached zero. A single outcome per logical attempt.
static COUNTS: [[AtomicU64; 10]; 3] = [const { [const { AtomicU64::new(0) }; 10] }; 3];

pub(crate) fn begin(p: &HostPipeline) -> Option<Ticket> {
    let profile = p.decal_route?;
    if !crate::joint::auditing() { return None; }
    STARTED.fetch_add(1, Relaxed);
    fence(Release);
    Some(Ticket { profile, layout: Placement::Unknown, result: Err(Stop::Setup) })
}

pub(crate) fn direct_attempt(p: &HostPipeline, threads: bool) {
    if let Some(mut ticket) = begin(p) {
        ticket.result = Err(if threads { Stop::Threads } else { Stop::Direct });
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let slot = match self.result {
            Err(stop) => &REJECT[stop as usize],
            Ok((parts, held)) => {
                let row = match self.layout {
                    Placement::Native => 0, Placement::Other(_) => 1, Placement::Unknown => 2,
                };
                &COUNTS[row][(parts - 2) as usize + 5 * usize::from(held)]
            }
        };
        slot.fetch_add(1, Relaxed);
        ENDED.fetch_add(1, Release);
    }
}

pub(crate) fn report(frame: u64) {
    if !crate::joint::auditing() { return; }
    // No worker logging. Bracket all counters, including aborted setup.
    let ended = ENDED.load(Acquire);
    let reject = REJECT.each_ref().map(|v| v.load(Relaxed));
    let [native, other, unknown] = COUNTS.each_ref().map(|row| row.each_ref().map(|v| v.load(Relaxed)));
    fence(Acquire);
    let started = STARTED.load(Relaxed);
    let sum = reject.iter().chain(&native).chain(&other).chain(&unknown)
        .try_fold(0u64, |acc, &n| acc.checked_add(n));
    let stable = ended == started && sum == Some(ended);
    if let Some(r) = RECEIPT.get() {
        tracing::info!(frame, program = KEY, source = %r.source, abi = %r.abi, root = %r.root,
            places = %r.places, place_bytes = r.place_bytes, pso = %r.pso, code = %r.cs,
            normalized = %r.normalized, header = %format_args!("{:032x}", r.header),
            bytes = r.bytes, param = r.user.0, dwords = r.user.1, "decal26-v1 identity");
    }
    tracing::info!(frame, program = KEY, started, ended, stable, ?native, ?other, ?unknown, ?reject,
        "decal26-v1 routes");
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: Profile = Profile(Ok((2, 12)));
    const PLAIN: Command = Command {
        live: true, ordinary: true, plain: true, scratch: true, offset: 128, stride: 16,
        bytes: 16, sig_stride: 12, parts: 2, base: (2, 8), held: false,
    };

    #[test]
    fn decal26_root_requires_unique_authored_group_word() {
        let probe = |words: &[(u32, bool)]| {
            root(Some((2, 12)), Some((2, 8)), words.iter().copied())
        };
        assert_eq!(probe(&[(1, false), (8, true)]), Ok((2, 12)));
        for bad in [&[][..], &[(6, true)], &[(8, false)], &[(8, true), (8, false)],
                    &[(8, true), (8, true)], &[(8, true), (1, true)], &[(8, true), (12, false)]] {
            assert_eq!(probe(bad), Err(Stop::Root));
        }
        for (decl, base) in [
            (None, Some((2, 8))), (Some((2, 12)), None), (Some((2, 12)), Some((2, 6))),
            (Some((2, 12)), Some((1, 8))), (Some((2, 8)), Some((2, 8))),
            (Some((2, 9)), Some((2, 8))), (Some((64, 12)), Some((64, 8))),
            (Some((2, 68)), Some((2, 8))),
        ] {
            assert_eq!(root(decl, base, [(8, true)].into_iter()), Err(Stop::Root));
        }
    }

    #[test]
    fn decal26_only_the_validated_root_can_request_shorter_dispatches() {
        assert!(Profile(Ok((0, 12))).bounded());
        assert!(!Profile(Ok((0, 11))).bounded());
        assert!(!Profile(Ok((1, 12))).bounded());
        for reason in [Stop::Early, Stop::Source, Stop::Code, Stop::Mixed, Stop::Root] {
            assert!(!Profile(Err(reason)).bounded());
        }
    }

    #[test]
    fn decal26_no_native_inference_from_record_count_or_capacity() {
        let list = CAPACITY * 4;
        let masks = CAPACITY * 16;
        let native = (3440, 1440);
        let groups = crate::indirect::decal_groups(native, list, masks);
        assert_eq!(groups, Some(CAPACITY));
        assert_eq!(placement(native, list, masks, groups), Placement::Native);
        assert_eq!(placement(native, list, masks, None), Placement::Unknown);
        assert_eq!(placement((1440, 3440), list, masks, groups), Placement::Other(CAPACITY));
        assert_ne!(placement(native, list - 4, masks, groups), Placement::Native);
        assert_ne!(placement(native, list, masks + 16, groups), Placement::Native);
        assert_eq!(check(OK, Placement::Unknown, PLAIN, |_| true), Err(Stop::Shape));
        let all = Command { parts: 6, ..PLAIN };
        assert_eq!(check(OK, Placement::Unknown, all, |_| true), Ok((6, false)));
        assert_eq!(check(OK, Placement::Native, all, |_| true), Err(Stop::Shape));
        for n in 2..=6 {
            let groups = u64::from(n - 1) * u64::from(PART) + 1;
            assert_eq!(check(OK, Placement::Other(groups), Command { parts: n, ..PLAIN }, |_| true),
                       Ok((n, false)));
        }
    }

    #[test]
    fn decal26_requires_actual_held_zero_and_exact_split() {
        let classify = |c: Command| check(OK, Placement::Native, c, |_| false);
        assert_eq!(check(OK, Placement::Native, PLAIN, |_| panic!("explicit zero")), Ok((2, false)));
        let cached = Command { held: true, ..PLAIN };
        assert_eq!(classify(cached), Err(Stop::Cache));
        assert_eq!(check(OK, Placement::Native, cached, |n| n == 12), Ok((2, true)));
        for stop in [Stop::Early, Stop::Source, Stop::Code, Stop::Root, Stop::Mixed] {
            assert_eq!(check(Profile(Err(stop)), Placement::Native, PLAIN, |_| true), Err(stop));
        }
        for (c, reason) in [
            (Command { live: false, ..PLAIN }, Stop::Binding),
            (Command { ordinary: false, ..PLAIN }, Stop::Nonstock),
            (Command { plain: false, ..PLAIN }, Stop::Command),
            (Command { scratch: false, ..PLAIN }, Stop::Scratch),
            (Command { parts: 1, ..PLAIN }, Stop::Scratch),
            (Command { parts: 7, ..PLAIN }, Stop::Scratch),
            (Command { offset: 3, ..PLAIN }, Stop::Scratch),
            (Command { offset: u64::MAX - 3, ..PLAIN }, Stop::Scratch),
            (Command { bytes: 32, ..PLAIN }, Stop::Command),
            (Command { stride: 8, bytes: 8, ..PLAIN }, Stop::Command),
            (Command { stride: 13, bytes: 13, ..PLAIN }, Stop::Command),
            (Command { sig_stride: 16, ..PLAIN }, Stop::Command),
            (Command { base: (2, 6), ..PLAIN }, Stop::Base),
            (Command { base: (3, 8), ..PLAIN }, Stop::Base),
        ] {
            assert_eq!(classify(c), Err(reason));
        }
    }
}
