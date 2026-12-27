//! Observe the existing required-work winner and its nearest eligible rival.
//! Never select a job, change a rank or retain a recording. No operation timers.
use super::{Arc, Placed, Recording, VecDeque, commands, plain_op as p};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};

const LIMIT: usize = 16_384;
const WIDTH: usize = 14;
const PAIRED: u64 = 1 << 63;
const MAX_BATCH: usize = 64;
static LOG: OnceLock<Box<[Event]>> = OnceLock::new();
static NEXT: AtomicUsize = AtomicUsize::new(0);
static FLUSHED: AtomicUsize = AtomicUsize::new(0);
static REQUIRED: AtomicU64 = AtomicU64::new(0);
static GRAPHICS: AtomicU64 = AtomicU64::new(0);
static FRESH: AtomicU64 = AtomicU64::new(0);
static PAIRED_COUNT: AtomicU64 = AtomicU64::new(0);

struct Event {
    data: [AtomicU64; WIDTH],
    ready: AtomicBool,
}

fn mixed(name: &str) -> bool {
    let k = name.to_ascii_uppercase();
    k.starts_with("VODKA_TEST_")
        && !matches!(
            k.as_str(),
            "VODKA_TEST_JOINT"
                | "VODKA_TEST_FOLLOW_PRIMARY"
                | "VODKA_TEST_COMBINED"
                | "VODKA_TEST_JOINT_PLAN"
        )
}

pub(super) fn arm() {
    if !crate::joint::auditing()
        || !crate::joint::active()
        || super::trace_us() != 8_000
        || !super::largest_first()
        || cfg!(feature = "diagnostics")
        || larp_tracy::ON
        || ![
            ("VODKA_TEST_JOINT", "audit"),
            ("LARP_THIN_TRACE_MS", "8"),
            ("LARP_LOG_FRAME_INTERVALS", "1"),
            ("LARP_LOG_HITCH_DETAIL", "1"),
            ("LARP_HITCH_MS", "27"),
            ("VODKA_TEST_COMBINED", "active"),
            ("VODKA_TEST_FOLLOW_PRIMARY", "1"),
        ]
        .iter()
        .all(|(k, v)| std::env::var(k).as_deref() == Ok(*v))
        || std::env::vars_os().any(|(k, _)| mixed(&k.to_string_lossy()))
        || [
            "LARP_RECORD",
            "LARP_CARD_TIMES",
            "LARP_CAPTURE",
            "LARP_CAPTURE_SCENE",
            "LARP_GPU_TIMING",
            "LARP_CARD_CLOCK",
            "LARP_SHADER_PROFILES",
            "LARP_CAPTURE_FRAMES",
        ]
        .iter()
        .any(|k| std::env::var_os(k).is_some())
    {
        return;
    }
    let mut rows = Vec::new();
    if rows.try_reserve_exact(LIMIT).is_err() {
        return;
    }
    rows.resize_with(LIMIT, || Event {
        data: [const { AtomicU64::new(0) }; WIDTH],
        ready: AtomicBool::new(false),
    });
    if LOG.set(rows.into_boxed_slice()).is_ok() {
        tracing::info!(capacity = LIMIT, "worker cost v1 joint audit active");
    }
}

// Write once, no locks, no rollover. A producer can be preempted between
// claiming a slot and publishing it. The reporter stops at that first hole.
fn emit(values: [u64; WIDTH]) -> Option<u64> {
    let events = LOG.get()?;
    let id = NEXT.fetch_add(1, Relaxed);
    let slot = events.get(id)?;
    for (dst, value) in slot.data.iter().zip(values) {
        dst.store(value, Relaxed);
    }
    slot.ready.store(true, Release);
    Some(id as u64 + 1)
}

// Called once by the central reporter, outside READY and recording locks.
pub(crate) fn report(frame: u64) {
    use std::fmt::Write;
    let Some(events) = LOG.get() else { return };
    let mut at = FLUSHED.load(Acquire);
    let issued = NEXT.load(Relaxed);
    let stop = issued.min(LIMIT).min(at + 384);
    while at < stop {
        let start = at;
        let mut line = String::with_capacity(2048);
        while at < stop && at < start + 16 && events[at].ready.load(Acquire) {
            let _ = write!(line, "{}", at + 1);
            for field in &events[at].data {
                let _ = write!(line, ",{}", field.load(Relaxed));
            }
            line.push(';');
            at += 1;
        }
        if at == start {
            break;
        }
        tracing::info!(frame, data = %line, "worker cost v1 rows");
        FLUSHED.store(at, Release);
    }
    tracing::info!(
        frame,
        issued,
        flushed = at,
        dropped = issued.saturating_sub(LIMIT),
        required_pairs = REQUIRED.load(Relaxed),
        graphics_pairs = GRAPHICS.load(Relaxed),
        fresh_pairs = FRESH.load(Relaxed),
        paired = PAIRED_COUNT.load(Relaxed),
        "worker cost v1 coverage"
    );
}

// Only mark sealed, unique, independent graphics work *after* placement.
// Jobs already taken before here are intentionally outside this population.
pub(super) fn seal(slots: &[Option<Arc<Recording>>], placed: &Placed, wall_id: Option<u64>) {
    if LOG.get().is_none() || !(2..=MAX_BATCH).contains(&slots.len()) || !placed.waits.is_empty() {
        return;
    }
    // Only an exact placement in the same measured batch can be linked.
    // Do not mint a similar-looking sequential group for eligible jobs.
    let Some(group) = wall_id else { return };
    if group == 0 || group >= (PAIRED >> 8) {
        return;
    }
    for (i, slot) in slots.iter().enumerate() {
        let Some(r) = slot else { continue };
        if placed.follows(i)
            || !independent(r)
            || slots
                .iter()
                .flatten()
                .filter(|x| Arc::ptr_eq(x, r))
                .take(2)
                .count()
                != 1
        {
            continue;
        }
        let tag = (group << 8) | (i as u64 + 1);
        let _ = r.cost_tag.compare_exchange(0, tag, Release, Relaxed);
    }
}

fn independent(r: &Recording) -> bool {
    r.kind == 0
        && r.translated.load(Acquire) == 0
        && r.owner.load(Acquire) == 0
        && r.back_ptr.load(Acquire) == 0
        && !r.done()
        && !r.abandoned.load(Acquire)
        && !r.solo.load(Relaxed)
        && !r.cut.load(Acquire)
        && r.waiters.load(Acquire) == 0
        && !r.continues.load(Acquire)
        && !r.appended.load(Acquire)
        && r.chain_words.load(Relaxed) == 0
}

#[derive(Clone, Copy, Default)]
struct Seen {
    index: usize,
    key: (bool, u64),
}

#[derive(Default)]
pub(super) struct Choice {
    n: usize,
    first: Seen,
    next: Seen,
}

impl Choice {
    pub(super) fn begin(len: usize, by_size: bool) -> Option<Self> {
        (by_size && len > 1 && LOG.get().is_some() && NEXT.load(Relaxed) < LIMIT)
            .then(Self::default)
    }

    // Exact keys already read by the stock comparison. Strictly larger
    // replacement keeps FIFO for equal keys, including displaced leaders.
    pub(super) fn seen(&mut self, index: usize, key: (bool, u64)) {
        let row = Seen { index, key };
        if self.n == 0 || key > self.first.key {
            self.next = self.first;
            self.first = row;
        } else if self.n == 1 || key > self.next.key {
            self.next = row;
        }
        self.n += 1;
    }

    pub(super) fn finish(self, ready: &VecDeque<Arc<Recording>>, winner: usize) {
        if self.n < 2 || winner != self.first.index {
            return;
        }
        REQUIRED.fetch_add(1, Relaxed);
        if self.first.key.0 || self.next.key.0 {
            return;
        }
        GRAPHICS.fetch_add(1, Relaxed);
        let (a, b) = (&ready[winner], &ready[self.next.index]);
        let (x, y) = (a.cost_tag.load(Acquire), b.cost_tag.load(Acquire));
        if !same_group(x, y)
            || !independent(a)
            || !independent(b)
            || self.first.key.1 != a.handed_words.load(Acquire)
            || self.next.key.1 != b.handed_words.load(Acquire)
            || self.next.key.1 == 0
        {
            return;
        }
        let n = FRESH.fetch_add(1, Relaxed);
        if !sample(n) {
            return;
        }
        // Queue ownership is unchanged. The other publisher only ever tags
        // a zero slot. These two nonzero tags cannot be replaced concurrently.
        let Some(id) = emit([
            0,
            FLUSHED.load(Acquire) as u64,
            x >> 8,
            x & 255,
            y & 255,
            self.first.key.1,
            self.next.key.1,
            winner as u64,
            self.next.index as u64,
            self.n as u64,
            ready.len() as u64,
            0,
            0,
            0,
        ]) else {
            return;
        };
        a.cost_tag.store(PAIRED | (id << 1), Release);
        b.cost_tag.store(PAIRED | (id << 1) | 1, Release);
        PAIRED_COUNT.fetch_add(1, Relaxed);
    }
}

fn same_group(x: u64, y: u64) -> bool {
    x & PAIRED == 0 && y & PAIRED == 0 && x >> 8 != 0 && x >> 8 == y >> 8 && x != y
}

// Deterministic sparse sampling. Counters describe the observed denominator,
// including pairs excluded because either side was previously selected.
fn sample(n: u64) -> bool {
    n.wrapping_mul(0x9e3779b97f4a7c15) >> 60 == 0
}

#[derive(Default)]
pub(super) struct Watch {
    ticket: u64,
    slot: u64,
    words: u64,
    calls: u64,
    draws: u64,
    pipeline: u64,
    binding: u64,
    dispatch: u64,
    ns: u64,
    cycles: u64,
    chunks: u64,
    invalid: bool,
}
impl Watch {
    pub(super) fn begin(r: &Recording, slot: Option<usize>) -> Option<Self> {
        let tag = r.cost_tag.load(Acquire);
        if tag & PAIRED == 0 || r.translated.load(Acquire) != 0 {
            return None;
        }
        Some(Self {
            ticket: tag & !PAIRED,
            slot: slot.map_or(0, |k| k as u64 + 1),
            ..Default::default()
        })
    }

    // Count only immutable stream headers of the two selected recordings.
    // The translation clock is already closed and no recording lock is held.
    // Payload words may be stale addresses and are never dereferenced.
    pub(super) fn chunk(&mut self, words: &[u64], calls: u64, ns: u64, cycles: Option<u64>) {
        self.chunks += 1;
        self.words += words.len() as u64;
        self.ns += ns;
        self.cycles += cycles.unwrap_or(0);
        let before = self.calls;
        for (op, _) in commands(words) {
            self.calls += 1;
            match op {
                p::DRAW
                | p::DRAW_INDEXED
                | p::EXECUTE_INDIRECT
                | p::DISPATCH_MESH
                | p::DISPATCH_MESH_X => self.draws += 1,
                p::SET_PIPELINE => self.pipeline += 1,
                p::DISPATCH | p::DISPATCH_X => self.dispatch += 1,
                super::TABLE | super::ROOT_VIEW | p::GRAPHICS_VIEW | p::COMPUTE_VIEW => {
                    self.binding += 1
                }
                _ => {}
            }
        }
        self.invalid |= self.calls - before != calls || ns == 0 || cycles.unwrap_or(0) == 0;
    }

    pub(super) fn done(self, r: &Recording, chained: bool) {
        let bad = self.invalid
            || chained
            || self.slot == 0
            || self.chunks == 0
            || r.abandoned.load(Acquire)
            || r.appended.load(Acquire)
            || r.solo.load(Relaxed)
            || r.cut.load(Acquire)
            || r.continues.load(Acquire)
            || self.words != r.handed_words.load(Acquire)
            || self.chunks != r.handed.load(Acquire);
        let _ = emit([
            1,
            self.ticket >> 1,
            self.ticket & 1,
            self.slot,
            self.words,
            self.chunks,
            self.calls,
            self.draws,
            self.pipeline,
            self.binding,
            self.dispatch,
            self.ns,
            self.cycles,
            u64::from(bad),
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cost27_top_pair_stays_in_stock_priority_and_fifo_order() {
        for packed in 0u32..4096 {
            let mut order = Vec::new();
            let mut choice = Choice::default();
            for index in 0..4 {
                let cell = (packed >> (index * 3)) & 7;
                let key = (cell >= 4, u64::from(cell & 3));
                choice.seen(index, key);
                order.push((index, key));
            }
            order.sort_by_key(|r| std::cmp::Reverse(r.1));
            assert_eq!(
                (choice.first.index, choice.next.index),
                (order[0].0, order[1].0)
            );
        }
    }

    #[test]
    fn cost27_excludes_unsealed_duplicate_mixed_or_consumed() {
        assert!(same_group(257, 258));
        for pair in [
            (257, 257),
            (257, 514),
            (0, 1),
            (257 | PAIRED, 258),
            (257, 258 | PAIRED),
        ] {
            assert!(!same_group(pair.0, pair.1));
        }
        for name in [
            "VODKA_TEST_THIN_CLOCK",
            "vodka_test_root_rows",
            "VODKA_TEST_UPLOAD_SEARCH",
        ] {
            assert!(mixed(name));
        }
        for name in [
            "VODKA_TEST_JOINT",
            "VODKA_TEST_COMBINED",
            "VODKA_TEST_FOLLOW_PRIMARY",
        ] {
            assert!(!mixed(name));
        }
    }

    #[test]
    fn cost27_counts_headers_without_reading_payloads_as_operations() {
        let mut w = Watch::default();
        let chunk = [
            p::SET_PIPELINE | (1 << 16),
            p::DRAW,
            p::DRAW_INDEXED | (2 << 16),
            p::SET_PIPELINE,
            p::DISPATCH,
            p::GRAPHICS_VIEW,
            p::DISPATCH,
        ];
        w.chunk(&chunk, 4, 7_000, Some(22_800));
        assert_eq!(
            (w.words, w.calls, w.draws, w.pipeline, w.binding, w.dispatch),
            (7, 4, 1, 1, 1, 1)
        );
        assert!(!w.invalid);
        w.chunk(&chunk, 4, 7_000, None);
        assert!(w.invalid);
        let mut w = Watch::default();
        w.chunk(&chunk, 5, 7_000, Some(1));
        assert!(w.invalid);
    }
}
