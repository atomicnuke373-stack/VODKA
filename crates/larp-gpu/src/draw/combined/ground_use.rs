//! G38 recording audit only. No shader selection, GPU reads or candidate path.
//! Counts successful host API issue sites, never GPU execution or visible pixels.
use super::super::{HostViewKey, PERSISTENT_FAST, Quad};
use super::{Arg, At, Described, HostList, HostPipeline, Root, Sent, Source, Stage, State, This};
use crate::descriptor::{self, host::HostHeap, stage};
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering::Relaxed},
};
use windows::core::Interface;

const M: &str = "da22b2adfd4f76d3";
const P: &str = "d4f7cbbbf181e452";
const LIMIT: u32 = 1_000_000;
const FED: u32 = 606_783;
const CAP: usize = 4096;
const _: () = assert!(
    larp_shader::emit::SLOT_TABLES == 252
        && larp_shader::emit::CONSTANTS_IN_HEAP == 0x8000_0000
        && larp_shader::emit::BYTES_IN_HEAP == 0x8000_0000
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Read {
    Scope,
    Heap,
    Root,
    List,
    Base,
    Placement,
    Generation,
    Private,
    Encoding,
    Raw,
    Width,
    Crossed,
    Short,
    A,
    Ab,
}
const BINS: usize = Read::Ab as usize + 1;
type Check<T> = Result<T, Read>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Unknown,
    Raw,
    FedZero,
    FedOffset,
}
#[derive(Clone, Copy)]
struct Probe(Read, Kind);
impl From<Read> for Probe {
    fn from(r: Read) -> Self {
        Self(r, Kind::Unknown)
    }
}

// Scalar and proposed vector loads use the same starting word. Recover the
// exact input to each GetDimensions guard, not the length of a suballocation.
fn decode(word: u32) -> Check<(Kind, u32, u32)> {
    if word & 0x8000_0000 != 0 {
        let offset = u64::from(word & 0x7fff_ffff) * 16;
        if offset >= larp_shader::emit::CONSTANTS_REACH {
            return Err(Read::Encoding);
        }
        let kind = if offset == 0 {
            Kind::FedZero
        } else {
            Kind::FedOffset
        };
        Ok((kind, FED, offset as u32))
    } else if word == 0 || word == FED || word >= LIMIT {
        Err(Read::Encoding) // null, reserved, packed, or clamped by the shader
    } else {
        Ok((Kind::Raw, word, 0))
    }
}

fn width(bytes: u32, base: u32) -> Read {
    if bytes == 0 || bytes % 4 != 0 || base % 16 != 0 || base >= bytes {
        Read::Width
    } else if bytes - base >= 568 {
        Read::Ab
    } else if bytes - base >= 288 {
        Read::A
    } else {
        Read::Short
    }
}

// Directly bound RAW views use a list-owned dynamic range and retain the
// resource or slab lease until retirement. Unknown, stale or multiply owned
// views cannot be distinguished by their shape alone.
fn owned(ranges: &[(usize, u32, u32)], heap: usize, slot: u32) -> bool {
    if ranges.len() > CAP || heap == 0 || slot >= LIMIT {
        return false;
    }
    let mut found = false;
    for &(key, first, len) in ranges {
        if key != heap {
            continue;
        }
        let Some(end) = first.checked_add(len) else {
            return false;
        };
        if first <= slot && slot < end {
            if found {
                return false;
            }
            found = true;
        }
    }
    found
}

fn raw(s: &State, h: &HostHeap, slot: u32, chunk: Option<usize>) -> Option<u32> {
    let key = s.host_heaps[0];
    if !s.flags.host_view_cache
        || s.host_views.capacity() > CAP
        || !owned(&s.dynamic, key, slot)
        || h.slot_meta(slot) != (11, 0)
    {
        return None;
    }
    let mut hits = s
        .host_views
        .iter()
        .filter(|(k, i)| k.heap() == key && **i == slot);
    let (
        &HostViewKey::Raw {
            heap,
            resource,
            offset,
            len,
            write_shadow,
        },
        _,
    ) = hits.next()?
    else {
        return None;
    };
    if hits.next().is_some()
        || heap != key
        || resource == 0
        || offset % 4 != 0
        || len < 4
        || len % 4 != 0
        || offset.checked_add(len).is_none()
        || chunk.is_some_and(|c| c != resource || offset != 0 || write_shadow)
    {
        return None;
    }
    // raw_at_fast writes NumElements = (len/4).clamp(1,u32::MAX).
    u32::try_from(len).ok()
}

fn applied(sent: &Sent, param: u32, count: u32) -> Check<&[u32]> {
    let bit = 1u64.checked_shl(param).ok_or(Read::Root)?;
    if count == 0
        || count > 64
        || sent.valid[0] & bit == 0
        || sent.dirty[0] & bit != 0
        || sent.slots[0].get(param as usize).ok_or(Read::Root)?.kind != Some(Arg::Constants)
        || sent.const_params[0].len() > 64
    {
        return Err(Read::Root);
    }
    let mut rows = sent.const_params[0].iter().filter(|(id, _)| *id == param);
    let words = rows.next().ok_or(Read::Root)?.1.words();
    if rows.next().is_some() || words.len() != count as usize {
        return Err(Read::Root);
    }
    Ok(words)
}

// Root t252 points to the scratch chunk, not to the table's first dword.
// Its final bound handle must identify the retained view of that exact chunk.
fn roots<'a>(s: &'a State, h: &HostHeap, ps: &Stage) -> Check<(&'a [u32], usize, u32)> {
    let (user, count) = ps.user_data.ok_or(Read::Root)?;
    if !ps.plan.lists || ps.root_srvs.len() > 64 {
        return Err(Read::Root);
    }
    let mut slots = ps
        .root_srvs
        .iter()
        .filter(|v| v.0 == larp_shader::emit::SLOT_TABLES);
    let &(_, param) = slots.next().ok_or(Read::Root)?;
    let bit = 1u64.checked_shl(param).ok_or(Read::Root)?;
    let view = s.sent.slots[0].get(param as usize).ok_or(Read::Root)?;
    if slots.next().is_some()
        || param == user
        || s.sent.visited & s.sent.valid[0] & bit == 0
        || s.sent.dirty[0] & bit != 0
        || view.kind != Some(Arg::Table)
    {
        return Err(Read::Root);
    }
    let words = applied(&s.sent, user, count)?;
    let (key, chunk, index) = s.last_list_view;
    if key != s.host_heaps[0]
        || chunk == 0
        || index >= LIMIT
        || index == FED
        || s.list_views.get(&(key, chunk)) != Some(&index)
        || view.value == 0
        || h.gpu_handle(index).ptr != view.value
    {
        return Err(Read::List);
    }
    let bytes = raw(s, h, index, Some(chunk)).ok_or(Read::List)?;
    Ok((words, chunk, bytes))
}

fn covers(base: u32, offset: u64, len: usize, bytes: u32) -> bool {
    // The exact shader expression is (((base >> 5) + 1) & 0x3fffffff) * 4.
    // Only accept an untruncated, aligned start of a recorded table.
    let Some(end) = (len as u64)
        .checked_mul(4)
        .and_then(|n| offset.checked_add(n))
    else {
        return false;
    };
    len >= 2
        && base % 32 == 0
        && bytes % 4 == 0
        && offset == u64::from(base) / 8
        && end <= u64::from(bytes)
        && u64::from(((base >> 5) + 1) * 4) == offset + 4
}

fn placed(s: &State, ps: &Stage, chunk: usize, bytes: u32, base: u32) -> Check<u32> {
    let scratch = s.scratch.tables.as_deref().ok_or(Read::Placement)?;
    if scratch.starts.len() > 256 || ps.plan.tables.len() > 256 || base % 32 != 0 {
        return Err(Read::Base);
    }
    let mut places = scratch
        .starts
        .iter()
        .filter(|p| p.chunk == chunk && p.offset == u64::from(base) / 8);
    let p = places.next().ok_or(Read::Placement)?;
    if places.next().is_some()
        || !covers(base, p.offset, p.len, bytes)
        || s.scratch.made.get(p.slot) != Some(base)
        || ps.plan.tables.iter().filter(|t| t.slot == p.slot).count() != 1
    {
        return Err(Read::Placement);
    }
    let index = usize::from(p.slot);
    let &Root::Table(handle) = s.roots_ref(false).get(index).ok_or(Read::Placement)? else {
        return Err(Read::Placement);
    };
    let table = s.table_slots[0].get(index).ok_or(Read::Placement)?;
    if handle == 0 || table.table != handle {
        return Err(Read::Generation);
    }
    // A private placement can carry a cached Source::Table pointer, but the
    // built image is then a different list. Never infer it from the pointer.
    let Source::Table(at) = p.source else {
        return Err(Read::Private);
    };
    let b = match (table.described, at) {
        (Described::Transient(layout), At::Slot(id))
            if id == p.slot && layout != 0 && layout == table.built.layout =>
        {
            &table.built
        }
        (Described::Persistent(i), At::Persistent(id)) if i == id => {
            let b = if (i as usize) < PERSISTENT_FAST {
                s.persistent_fast.get(i as usize).and_then(|v| v.as_deref())
            } else {
                s.persistent.get(&i).map(|v| v.as_ref())
            }
            .ok_or(Read::Generation)?;
            if b.writes != crate::tablefill::writes(i) {
                return Err(Read::Generation);
            }
            b
        }
        _ => return Err(Read::Generation),
    };
    if !b.made
        || b.prior
        || b.part != s.part
        || b.list != s.kept_list
        || b.live != s.live.serial()
        || b.heap != s.host_heaps[0]
        || b.count < 2
    {
        return Err(Read::Generation);
    }
    if p.chunk != b.chunk || p.offset != b.offset || p.len != b.words.len() {
        return Err(Read::Private);
    }
    b.words.get(1).copied().ok_or(Read::Placement)
}

fn classify(s: &State, h: &HostHeap, ps: &Stage, chunk: usize, bytes: u32, base: u32) -> Probe {
    let (kind, slot, offset) = match placed(s, ps, chunk, bytes, base).and_then(decode) {
        Ok(v) => v,
        Err(miss) => return miss.into(),
    };
    let span = if slot == FED {
        h.ground_published_bytes()
    } else {
        raw(s, h, slot, None)
    };
    Probe(span.map_or(Read::Raw, |n| width(n, offset)), kind)
}

fn stamp() -> [u64; 4] {
    [
        crate::frame::current(),
        stage::moved(),
        stage::seq(),
        stage::published(),
    ]
}

fn widths(s: &State, list: &HostList, ps: &Stage) -> Check<[Probe; 2]> {
    let key = s.host_heaps[0];
    let live = s.live.serial();
    if key == 0
        || key != s.heaps[0]
        || key != s.last_staged_heap.0
        || live == 0
        || live != s.seen.live
        || list.id() != s.seen.list
        || list.id() != s.raw_list
        || s.sent.epochs[0].0 != list.id()
    {
        return Err(Read::Scope);
    }
    let start = stamp();
    let region = s.last_staged_heap.1.ok_or(Read::Heap)?;
    let h = descriptor::joint_staged_heap(region).ok_or(Read::Heap)?;
    let (ud, chunk, bytes) = roots(s, &h, ps)?;
    // WaveReadLaneFirst(asuint(SV_Position.w)) >> 31 selects ud[2 or 3].z.
    // The shader comment is not a proof of a zero sign for every wave.
    let out = [10usize, 14].map(|i| match ud.get(i) {
        None => Read::Base.into(),
        Some(&base) => classify(s, &h, ps, chunk, bytes, base),
    });
    if start != stamp() {
        return Err(Read::Crossed);
    }
    Ok(out)
}

// Routes are direct, zero, cut, then indirect one, many, counted, zero,
// rewritten. Classes are verified stock, verified other, unresolved binding.
const N: usize = 8;
#[derive(Default, Clone, Copy)]
struct Totals {
    pinned: u64,
    other: u64,
    yes: [u64; N],
    no: [u64; N],
    unknown: [u64; N],
    reasons: [u64; 4],
    first: [u64; BINS],
    second: [u64; BINS],
    kinds: [u64; 8],
    first_a: [u64; N],
    first_ab: [u64; N],
    both_a: [u64; N],
    both_ab: [u64; N],
}
static TOTAL: Mutex<Option<Totals>> = Mutex::new(None);
static LOST: AtomicU64 = AtomicU64::new(0);
static UNCLASSIFIED: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
enum Refused {
    Binding,
    Marker,
    Mask,
    State,
}
#[derive(Clone, Copy)]
enum Observation {
    Pinned(u8, [Probe; 2]),
    Other(u8),
    Unresolved(Refused),
}

impl Totals {
    fn add(&mut self, route: usize, event: Observation) {
        match event {
            Observation::Unresolved(why) => {
                self.unknown[route] += 1;
                self.reasons[why as usize] += 1;
            }
            Observation::Other(n) => {
                self.other |= 1u64 << n;
                self.no[route] += 1;
            }
            Observation::Pinned(n, probes) => {
                self.pinned |= 1u64 << n;
                self.yes[route] += 1;
                if !audit_width(route) {
                    return;
                }
                let [Probe(a, k), Probe(b, l)] = probes;
                self.first[a as usize] += 1;
                self.second[b as usize] += 1;
                self.kinds[k as usize] += 1;
                self.kinds[4 + l as usize] += 1;
                let ok = |r| matches!(r, Read::A | Read::Ab);
                self.first_a[route] += u64::from(ok(a));
                self.first_ab[route] += u64::from(a == Read::Ab);
                self.both_a[route] += u64::from(ok(a) && ok(b));
                self.both_ab[route] += u64::from(a == Read::Ab && b == Read::Ab);
            }
        }
    }
}

// This audit never runs while scoring. Classify and copy the small event before
// taking this leaf lock. The only work under the lock is integer accounting.
// Dropping concurrent events biases the observations during busy scenes.
fn record_into(total: &Mutex<Option<Totals>>, route: usize, event: Observation) -> bool {
    let Ok(mut state) = total.lock() else {
        return false;
    };
    state.get_or_insert_with(Totals::default).add(route, event);
    true
}

fn record(route: usize, event: Observation) {
    if !record_into(&TOTAL, route, event) {
        LOST.fetch_add(1, Relaxed);
    }
}

fn audit_width(route: usize) -> bool {
    matches!(route, 0 | 3 | 4 | 5)
}
fn target(p: &HostPipeline) -> bool {
    matches!(p.stages.as_slice(),[m,ps] if m.shader.hash == M && ps.shader.hash == P)
}

fn binding(s: &State, list: &HostList, p: &HostPipeline) -> bool {
    p.mesh
        && !p.compute
        && p.raw.is_none()
        && p.bind_trace.is_none()
        && p.trial.is_none()
        && p.draw_trial.is_none()
        && p.pixel_trial.is_none()
        && p.bias.is_none()
        && p.padding.is_none()
        && !crate::rrraw::configured()
        && !crate::rrraw::armed()
        && s.kept_list == list.id()
        && s.sent.epochs[0].0 == list.id()
        && s.host_pipeline != 0
        && s.host_pipeline == p.pso.as_raw() as usize
        && s.host_roots[0] != 0
        && s.host_roots[0] == p.root.as_raw() as usize
}

#[cold]
#[inline(never)]
fn issue(s: &State, list: &HostList, original: &HostPipeline, route: usize) {
    if !target(original) {
        return;
    }
    let quad = crate::pipeline::host::peek_ground_quad(s.pipeline as This);
    let ordinary = binding(s, list, original);
    let alternate = quad.filter(|q| binding(s, list, q));
    let p = match (ordinary, alternate) {
        (true, None) => original,
        (false, Some(q)) if target(q) => q,
        _ => return record(route, Observation::Unresolved(Refused::Binding)),
    };
    let Some((n, pinned)) = p.ground_use else {
        return record(route, Observation::Unresolved(Refused::Marker));
    };
    if !pinned {
        return record(route, Observation::Other(n));
    }
    if !ordinary
        || s.quad_hidden
        || s.quad_mask
            .is_some_and(|mask| !matches!(State::quad_class_of(mask, p), Quad::Whole))
        || p.quad_stage
    {
        return record(route, Observation::Unresolved(Refused::Mask));
    }
    if p.samples != 1
        || s.pending_replay
        || s.dirty_targets
        || list.queries().open()
        || crate::meshdrain::on()
    {
        return record(route, Observation::Unresolved(Refused::State));
    }
    let probes = if audit_width(route) {
        widths(s, list, &p.stages[1]).unwrap_or_else(|why| [why.into(); 2])
    } else {
        [Read::Scope.into(); 2]
    };
    record(route, Observation::Pinned(n, probes));
}

pub(crate) fn direct(s: &State, list: &HostList, x: u32, requested: u32) {
    if let Some(p) = crate::pipeline::peek_host_pipeline(s.pipeline as This) {
        issue(
            s,
            list,
            p,
            if x != requested {
                2
            } else if x == 0 {
                1
            } else {
                0
            },
        );
    } else {
        // Could be any mesh. Never assign it to the ground pair.
        UNCLASSIFIED.fetch_add(1, Relaxed);
    }
}
fn indirect_route(max: u32, counted: bool, unchanged: bool) -> usize {
    if max == 0 {
        6
    } else if !unchanged {
        7
    } else if counted {
        5
    } else if max > 1 {
        4
    } else {
        3
    }
}
pub(crate) fn indirect(
    s: &State,
    list: &HostList,
    p: &HostPipeline,
    max: u32,
    counted: bool,
    unchanged: bool,
) {
    issue(s, list, p, indirect_route(max, counted, unchanged));
}

pub(super) fn report(frame: u64) {
    let Ok(guard) = TOTAL.lock() else {
        tracing::info!("ground-use25-v1 busy");
        return;
    };
    let t = (*guard).unwrap_or_default();
    let lost = LOST.load(Relaxed);
    let unseen = UNCLASSIFIED.load(Relaxed);
    drop(guard);
    tracing::info!(
        "ground-use25-v1 frame={frame} lost={lost} unseen={unseen} pinned={:016x} other={:016x} yes={:?} no={:?} unknown={:?} reasons={:?} first={:?} second={:?} kinds={:?} first_a={:?} first_ab={:?} both_a={:?} both_ab={:?}",
        t.pinned,
        t.other,
        t.yes,
        t.no,
        t.unknown,
        t.reasons,
        t.first,
        t.second,
        t.kinds,
        t.first_a,
        t.first_ab,
        t.both_a,
        t.both_ab
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ground_use_concurrent_workers_keep_exact_counts() {
        use std::sync::Barrier;
        let total = Mutex::new(None);
        let barrier = Barrier::new(4);
        std::thread::scope(|scope| {
            for i in 0..4u8 {
                let start = &barrier;
                let state = &total;
                scope.spawn(move || {
                    let pair = [Probe(Read::Ab, Kind::FedOffset), Read::Base.into()];
                    start.wait();
                    for _ in 0..512 {
                        assert!(record_into(state, 3, Observation::Pinned(i, pair)));
                        assert!(record_into(state, 3, Observation::Other(i + 4)));
                    }
                });
            }
        });
        let t = total.into_inner().unwrap().unwrap();
        assert_eq!((t.pinned, t.other), (15, 240));
        assert_eq!((t.yes[3], t.no[3]), (2048, 2048));
        assert_eq!(t.first_ab[3], 2048);
        assert_eq!(t.second[Read::Base as usize], 2048);
        assert_eq!(t.both_a, [0; N]);
    }

    #[test]
    fn ground_use_incomplete_accounting_stays_rejected() {
        let state = Mutex::new(None);
        let poisoned = std::panic::catch_unwind(|| {
            let _guard = state.lock().unwrap();
            panic!("simulated audit failure");
        });
        assert!(poisoned.is_err());
        assert!(!record_into(&state, 0, Observation::Other(1)));
        assert!(state.is_poisoned());
    }

    #[test]
    fn ground_use_words_limits_and_guards() {
        assert_eq!(decode(0x80000001), Ok((Kind::FedOffset, FED, 16)));
        assert_eq!(decode(0x80000000), Ok((Kind::FedZero, FED, 0)));
        assert_eq!(decode(999999), Ok((Kind::Raw, 999999, 0)));
        for word in [0, FED, 1_000_000, 0x10000001, 0x88000000, 0xf0000001] {
            assert_eq!(decode(word), Err(Read::Encoding));
        }
        for (n, out) in [
            (284, Read::Short),
            (288, Read::A),
            (564, Read::A),
            (568, Read::Ab),
        ] {
            assert_eq!(width(n + 16, 16), out);
        }
        assert_eq!(width(576, 17), Read::Width);
        assert_eq!(width(576, 0xfffffff0), Read::Width);
        assert!(covers(32, 4, 2, 12));
        for (base, pos, len, bytes) in [
            (32, 4, 1, 12),
            (33, 4, 2, 12),
            (32, 4, 2, 8),
            (0, 1 << 29, 2, u32::MAX - 3),
        ] {
            assert!(!covers(base, pos, len, bytes));
        }
        assert!(owned(&[(4, 600, 4)], 4, 603));
        assert!(!owned(&[(4, 600, 4), (4, 603, 8)], 4, 603));
        assert!(!owned(&[(4, u32::MAX, 2)], 4, 603));
    }
    #[test]
    fn ground_use_unknown_second_is_never_unconditional() {
        let mut t = Totals::default();
        let event =
            Observation::Pinned(2, [Probe(Read::Ab, Kind::FedOffset), Read::Private.into()]);
        t.add(0, event);
        t.add(indirect_route(1, false, true), event);
        t.add(indirect_route(4, false, true), event);
        t.add(indirect_route(4, true, true), event);
        t.add(indirect_route(0, true, true), event);
        t.add(indirect_route(1, false, false), event);
        t.add(0, Observation::Other(3));
        t.add(0, Observation::Unresolved(Refused::Binding));
        assert_eq!(t.yes, [1, 0, 0, 1, 1, 1, 1, 1]);
        assert_eq!(t.first_ab, [1, 0, 0, 1, 1, 1, 0, 0]);
        assert_eq!(t.both_a, [0; N]);
        assert_eq!((t.pinned, t.other, t.no[0], t.unknown[0]), (4, 8, 1, 1));
        assert_eq!(t.second[Read::Private as usize], 4);
    }
}
