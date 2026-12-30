//! Private recording probe. No payloads, PSO handles, pointers or logging
//! in the interpreter. Only existing slow-submission reporters emit rows.
use super::{Chunk, thread_cycles};
use crate::list::thin::{self, OperationClock, plain_op as p};
use std::cell::Cell;
use std::fmt;
use std::sync::OnceLock;
use std::time::Instant;

const FLOOR_NS: u64 = 250_000;
const ROWS: usize = 3;
const EXAMPLES: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::list::thin) enum Mode { Wall, Cycles }

fn selected(us: u64, requested: Option<&str>) -> Option<Mode> {
    match (us, requested) {
        (1.., Some("wall")) => Some(Mode::Wall),
        (1.., Some("cycles")) => Some(Mode::Cycles),
        _ => None,
    }
}

fn another_trial(name: &str) -> bool {
    let key = name.to_ascii_uppercase();
    matches!(key.as_str(), "LARP_ONE_QUEUE" | "LARP_SUBMIT_AHEAD" | "LARP_ASYNC_COMPUTE"
        | "VODKA_SCOPED_BARRIERS" | "LARP_NATIVE_ASYNC_RECORDING" | "LARP_SUBRENDER_WORKERS"
        | "LARP_REFLEX_OVERLAP" | "LARP_REFLEX_CPU_SLEEP" | "LARP_ARENA_KEEP" | "LARP_FED_DIRECT"
        | "LARP_INFLATE_CACHE_MB" | "LARP_CARD_CLOCK" | "LARP_GPU_TIMING" | "LARP_SHADER_PROFILES")
        || (key.starts_with("VODKA_TEST_") && key != "VODKA_TEST_FOLLOW_PRIMARY" && key != "VODKA_TEST_THIN_CLOCK")
}

#[test]
fn operation_clock_rejects_cross_trial_measurements() {
    assert!(!another_trial("VODKA_TEST_THIN_CLOCK"));
    assert!(!another_trial("vodka_test_follow_primary"));
    assert!(another_trial("Vodka_Test_Upload_Search"));
    assert!(another_trial("VODKA_TEST_CAP_RETRY"));
    assert!(another_trial("VODKA_TEST_RECLAIM_US"));
    assert!(another_trial("VODKA_TEST_ROOT_ROWS"));
    for key in ["larp_one_queue", "LARP_SUBMIT_AHEAD", "LARP_ASYNC_COMPUTE",
        "VODKA_SCOPED_BARRIERS", "LARP_NATIVE_ASYNC_RECORDING", "LARP_REFLEX_OVERLAP",
        "LARP_SUBRENDER_WORKERS", "VODKA_TEST_BATCH_WALL", "LARP_CARD_CLOCK"] {
        assert!(another_trial(key));
    }
    assert!(!another_trial("LARP_NO_MODS"));
}

pub(in crate::list::thin) fn mode() -> Option<Mode> {
    static MODE: OnceLock<Option<Mode>> = OnceLock::new();
    *MODE.get_or_init(|| {
        let joint = crate::joint::auditing();
        let request = if joint {
            String::from("wall")
        } else {
            std::env::var("VODKA_TEST_THIN_CLOCK").ok()?
        };
        if cfg!(feature = "diagnostics") || larp_tracy::ON || !crate::vendor::selected()
            || crate::gamedisplay::memory_enabled() || crate::rrraw::configured() || crate::rrraw::armed()
        {
            return None;
        }
        let ok = [
            ("VODKA_TEST_FOLLOW_PRIMARY", "1"),
            ("LARP_NO_MODS", "1"),
            ("LARP_WINDOW_MEMORY", "0"),
            ("LARP_RT", "hardware"),
            ("LARP_RESOLUTION", "3440x1440"),
            ("LARP_EVIDENCE_TELEMETRY", "1"),
            ("LARP_LOG_FRAME_INTERVALS", "1"),
            ("LARP_THIN_TRACE_MS", "8"),
            ("LARP_HITCH_MS", "27"),
            ("LARP_LOG_HITCH_DETAIL", "1"),
        ].iter().all(|(k, v)| std::env::var(k).as_deref() == Ok(*v))
            && (joint || !std::env::vars_os().any(|(name, _)| another_trial(&name.to_string_lossy())))
            && ["LARP_CARD_TIMES", "LARP_CAPTURE", "LARP_CAPTURE_FRAMES", "LARP_CAPTURE_SCENE",
                "LARP_SHADER_PROFILES", "LARP_CARD_CLOCK", "LARP_RECORD", "LARP_GPU_TIMING"]
                .iter().all(|k| std::env::var_os(k).is_none());
        if !ok {
            return None;
        }
        selected(thin::trace_us(), Some(&request))
    })
}

// Each is a nested elapsed interval, including any preemption. Never add these
// to the opcode time. No lock is taken and no callback runs while borrowing TLS.
#[derive(Clone, Copy)]
pub(crate) enum Section { Resolve, Stripe, Bind, Table }

#[derive(Clone, Copy, Default)]
struct Parts {
    ns: [u64; 4],
    calls: [u32; 4],
}

impl Parts {
    fn include(&mut self, op: Self) {
        for i in 0..4 {
            self.calls[i] += op.calls[i];
            self.ns[i] += op.ns[i];
        }
    }
}

impl fmt::Display for Parts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (count, ns) in self.calls.iter().zip(self.ns) {
            write!(f, ",{count},{ns}")?;
        }
        Ok(())
    }
}

thread_local! {
    static CURRENT: Cell<Option<Parts>> = const { Cell::new(None) };
}

impl Section {
    #[inline]
    pub(crate) fn begin(self) -> Option<impl Drop> {
        // The unmeasured path in a trials binary is a thread-local flag read.
        CURRENT.get().is_some().then(|| Span(self, Instant::now(), std::marker::PhantomData))
    }
}

struct Span(Section, Instant, std::marker::PhantomData<*mut ()>);
impl Drop for Span {
    fn drop(&mut self) {
        let ns = self.1.elapsed().as_nanos() as u64;
        if let Some(mut parts) = CURRENT.get() {
            let i = self.0 as usize;
            parts.calls[i] += 1;
            parts.ns[i] += ns;
            CURRENT.set(Some(parts));
        }
    }
}

// Nested translations keep separate per-command counters, even on unwind.
struct Restore(Option<Parts>);
impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.set(self.0);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Kind {
    Draw, Indexed, Mesh, Indirect, Dispatch, SetPipeline, Table, View, Constants,
    Targets, Barrier, Copy, Upload, Clear, Reset, Close, Sync, Query, Evaluate,
    State, Discarded, #[default] Unknown,
}

fn kind(op: u64, discarded: bool) -> Kind {
    use Kind::*;
    if discarded { return Discarded }
    match op {
        p::DRAW => Draw,
        p::DRAW_INDEXED => Indexed,
        p::DISPATCH_MESH | p::DISPATCH_MESH_X => Mesh,
        p::EXECUTE_INDIRECT => Indirect,
        p::DISPATCH | p::DISPATCH_X => Dispatch,
        p::SET_PIPELINE => SetPipeline,
        thin::TABLE => Table,
        thin::ROOT_VIEW | p::GRAPHICS_VIEW | p::COMPUTE_VIEW => View,
        thin::COMPUTE_CONSTANTS | thin::GRAPHICS_CONSTANTS | p::GRAPHICS_CONSTANT | p::COMPUTE_CONSTANT => Constants,
        thin::TARGETS => Targets,
        thin::BARRIER | thin::BARRIER_GROUPS => Barrier,
        thin::COPY_TEXTURE | thin::COPY_TEXTURE_SNAPSHOT | p::COPY_MEMORY | p::COPY_BUFFER
        | p::COPY_RESOURCE | p::COPY_RESOURCE_X | p::RESOLVE => Copy,
        thin::UPLOAD => Upload,
        thin::CLEAR_RTV | thin::CLEAR_DSV => Clear,
        thin::RESET => Reset,
        thin::CLOSE => Close,
        p::SYNC_CACHE | p::SYNC_WAIT | p::WAIT_VALUE | p::WAIT_VALUE64 | p::WRITE32 | p::WRITE64 => Sync,
        p::BEGIN_QUERY | p::END_QUERY | p::RESOLVE_QUERIES => Query,
        thin::RR_EVALUATE => Evaluate,
        thin::HEAPS | thin::VERTEX_BUFFERS | thin::INDEX_BUFFER | thin::VIEWPORTS
        | thin::SCISSORS | thin::BLEND_FACTOR | p::TOPOLOGY | p::STENCIL_REF
        | p::DEPTH_BOUNDS | p::QUAD_MASK => State,
        _ => Unknown,
    }
}

#[derive(Clone, Copy, Default)]
struct Bin { kind: Kind, count: u32, ns: u64 }

#[derive(Clone, Copy)]
struct Sample {
    index: u32,
    kind: Kind,
    start: Instant,
    ns: u64,
    cycles: Option<u64>,
    parts: Parts,
}

#[derive(Clone, Default)]
pub(in crate::list::thin) struct Detail {
    bins: [Bin; Kind::Unknown as usize + 1],
    parts: Parts,
    calls: u32,
    ns: u64,
    queries: u32,
    slow: u32,
    no_cycles: u32,
    top: [Option<Sample>; EXAMPLES],
}

impl Detail {
    fn add(&mut self, kind: Kind, start: Instant, ns: u64, cycles: Option<u64>, parts: Parts) {
        let bin = &mut self.bins[kind as usize];
        bin.kind = kind;
        bin.count += 1;
        bin.ns += ns;
        self.parts.include(parts);
        self.ns += ns;
        let index = self.calls;
        self.calls += 1;
        if ns < FLOOR_NS { return }
        self.slow += 1;
        self.no_cycles += u32::from(cycles.is_none());
        let mut candidate = Some(Sample { index, kind, start, ns, cycles, parts });
        for slot in &mut self.top {
            if candidate.as_ref().is_some_and(|s| slot.is_none_or(|prior| prior.ns < s.ns || (prior.ns == s.ns && prior.index > s.index))) {
                std::mem::swap(&mut candidate, slot);
            }
        }
    }
}

struct Clock {
    mode: Mode,
    active: Option<(Kind, Option<u64>, Instant)>,
    detail: Detail,
}

impl OperationClock for Clock {
    #[inline]
    fn begin(&mut self, op: u64, discarded: bool) {
        debug_assert!(self.active.is_none());
        let kind = kind(op, discarded);
        CURRENT.set(Some(Parts::default()));
        let before = (self.mode == Mode::Cycles).then(|| {
            self.detail.queries += 1;
            thread_cycles()
        }).flatten();
        self.active = Some((kind, before, Instant::now()));
    }

    #[inline]
    fn end(&mut self) {
        let (kind, before, start) = self.active.take().expect("paired opcode");
        let ns = start.elapsed().as_nanos() as u64;
        // Cycle endpoints surround the wall endpoints. Fast calls never
        // require a second query. An unavailable or reversed reading is absent.
        let cycles = before.filter(|_| ns >= FLOOR_NS).and_then(|n| {
            self.detail.queries += 1;
            thread_cycles()?.checked_sub(n)
        });
        self.detail.add(kind, start, ns, cycles, CURRENT.take().unwrap_or_default());
    }
}

#[inline(never)]
pub(in crate::list::thin) fn measure(
    mode: Mode, list: thin::This, stream: &[u64], recording: &thin::Recording,
) -> ((u64, bool), Detail) {
    let _restore = Restore(CURRENT.take());
    let mut clock = Clock { mode, active: None, detail: Detail::default() };
    let result = thin::translate_observed(list, stream, recording, &mut clock);
    debug_assert!(clock.active.is_none());
    (result, clock.detail)
}

#[derive(Clone)]
struct Row { index: usize, chunk: Chunk, detail: Detail }

#[derive(Clone, Default)]
pub(in crate::list::thin) struct Record {
    pub(in crate::list::thin) held: bool,
    // Zero-based run index, length and whether planned onto an open tail.
    pub(in crate::list::thin) placement: Option<(usize, usize, bool)>,
    chunks: usize,
    calls: u64,
    wall_ns: u64,
    op_ns: u64,
    queries: u64,
    slow: u64,
    no_cycles: u64,
    invalid: usize,
    eligible: usize,
    rows: [Option<Row>; ROWS],
}

impl Record {
    pub(in crate::list::thin) fn record(&mut self, chunk: Chunk, detail: Detail) {
        let index = self.chunks;
        self.chunks += 1;
        let ns = chunk.duration.as_nanos() as u64;
        self.invalid += usize::from(detail.ns > ns || u64::from(detail.calls) != chunk.calls);
        self.calls += u64::from(detail.calls);
        self.wall_ns += ns;
        self.op_ns += detail.ns;
        self.queries += u64::from(detail.queries);
        self.slow += u64::from(detail.slow);
        self.no_cycles += u64::from(detail.no_cycles);
        if ns < FLOOR_NS { return }
        self.eligible += 1;
        let mut candidate = Some(Row { index, chunk, detail });
        for slot in &mut self.rows {
            if candidate.as_ref().is_some_and(|r| slot.as_ref().is_none_or(|prior| prior.chunk.duration < r.chunk.duration || (prior.chunk.duration == r.chunk.duration && prior.index > r.index))) {
                std::mem::swap(&mut candidate, slot);
            }
        }
    }

    fn omitted(&self) -> (usize, u64) {
        let kept = self.rows.iter().flatten();
        let shown = kept.clone().map(|row| row.detail.top.iter().flatten().count() as u64).sum::<u64>();
        (self.eligible - kept.count(), self.slow - shown)
    }

    // Local totals span the entire recording. Include even sub-floor chunks
    // in the omitted count. Only the rows have individual time coordinates.
    #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
    fn local_omitted(&self) -> (usize, usize, u64) {
        let (omitted, slow) = self.omitted();
        let below = self.chunks - self.eligible;
        (below, below + omitted, slow)
    }

    #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn local_commands(
        &self, entered: Instant, charge_us: u64, tid: u32, leg: &'static str, slot: u64, words: u64,
        dropped: usize, retained: usize, window_ns: u64, elapsed_ns: u64,
    ) {
        let (position, run, attached) = self.placement.unwrap_or_default();
        let (below_floor, omitted_chunks, omitted_slow) = self.local_omitted();
        // Absolute chunk i corresponds to retained timeline[i - dropped].
        // Offsets are signed from batch entry, including earlier chunks.
        tracing::info!(
            charge_us, tid, leg, slot, words, position, run, attached, dropped, window_ns, elapsed_ns,
            retained, floor_ns = FLOOR_NS, measured_chunks = self.chunks, measured_calls = self.calls,
            chunk_ns = self.wall_ns, operation_ns = self.op_ns, extra_queries = self.queries,
            invalid_chunks = self.invalid, eligible = self.eligible, below_floor, omitted_chunks,
            slow_ops = self.slow, omitted_slow, rows = %Rows(self, entered),
            "local list commands v1"
        );
    }

    pub(super) fn report(&self, submit: Instant, overflow: usize, wall_id: Option<u64>) {
        if self.chunks == 0 { return }
        let Some(mode) = mode() else { return };
        let (omitted_chunks, omitted_slow) = self.omitted();
        tracing::info!(
            wall_id, ?mode, floor_ns = FLOOR_NS, held = self.held, placement = ?self.placement,
            measured_chunks = self.chunks, measured_calls = self.calls, chunk_ns = self.wall_ns,
            operation_ns = self.op_ns, extra_queries = self.queries, invalid_chunks = self.invalid,
            eligible = self.eligible, omitted_chunks, slow_ops = self.slow, omitted_slow,
            slow_without_cycles = self.no_cycles, history_first = overflow, rows = %Rows(self, submit),
            "deferred lists: operation clock lifetime"
        );
    }
}

struct Rows<'a>(&'a Record, Instant);
impl fmt::Display for Rows<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for row in self.0.rows.iter().flatten() {
            let c = &row.chunk;
            let d = &row.detail;
            let offset = c.start.saturating_duration_since(self.1).as_nanos() as i128
                - self.1.saturating_duration_since(c.start).as_nanos() as i128;
            write!(f, "[{},{offset},{},{},{},{},{},", row.index, c.duration.as_nanos(),
                c.calls, u8::from(c.worker), d.ns, d.slow)?;
            match c.cycles {
                Some(n) => write!(f, "{n}")?,
                None => f.write_str("-")?,
            }
            write!(f, "{}|", d.parts)?;
            for bin in d.bins.iter().filter(|b| b.count != 0) {
                write!(f, "{:?},{},{};", bin.kind, bin.count, bin.ns)?;
            }
            f.write_str("|")?;
            for s in d.top.iter().flatten() {
                let delta = s.start.saturating_duration_since(c.start).as_nanos();
                write!(f, "{},{:?},{delta},{},", s.index, s.kind, s.ns)?;
                match s.cycles {
                    Some(n) => write!(f, "{n}")?,
                    None => f.write_str("-")?,
                }
                write!(f, "{};", s.parts)?;
            }
            f.write_str("]")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn operation_clock_needs_both_switches() {
        for raw in [None, Some("1"), Some("wall"), Some("cycles")] {
            assert_eq!(selected(0, raw), None);
        }
        assert_eq!(selected(8_000, None), None);
        assert_eq!(selected(8_000, Some("true")), None);
        assert_eq!(selected(8_000, Some("wall")), Some(Mode::Wall));
        assert_eq!(selected(8_000, Some("cycles")), Some(Mode::Cycles));
    }

    #[test]
    fn nested_measurement_restores_sections_and_other_threads_see_none() {
        assert!(Section::Resolve.begin().is_none());
        let _outer = Restore(CURRENT.replace(Some(Parts::default())));
        drop(Section::Stripe.begin());
        {
            let _inner = Restore(CURRENT.replace(Some(Parts::default())));
            drop(Section::Bind.begin());
            assert_eq!(CURRENT.get().unwrap().calls, [0, 0, 1, 0]);
        }
        assert_eq!(CURRENT.get().unwrap().calls, [0, 1, 0, 0]);
        std::thread::spawn(|| assert!(Section::Bind.begin().is_none())).join().unwrap();
        let _ = std::panic::catch_unwind(|| {
            let _restore = Restore(CURRENT.take());
            panic!("fixture");
        });
        assert_eq!(CURRENT.get().unwrap().calls, [0, 1, 0, 0]);
    }

    fn sample(now: Instant, ns: u64, calls: u64) -> Chunk {
        Chunk {
            #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
            allocations: Default::default(),
            #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
            cpus: [1, 2],
            start: now, duration: Duration::from_nanos(ns), worker: true,
            upload: None, calls, closed: false, tid: 0, cycles: None,
        }
    }

    #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
    #[test]
    fn local_command_time_tracks_signed_offsets_nested_sections_and_unshown_chunks() {
        let base = Instant::now();
        let entered = base + Duration::from_micros(600);
        let mut record = Record::default();
        let parts = Parts { calls: [1, 2, 3, 4], ns: [100, 200, 300, 400] };
        for i in 0..18 {
            let start = base + Duration::from_millis(i);
            let ns = match i {
                0 => 900_000,
                8 => 800_000,
                16 => 700_000,
                17 => 500_000,
                _ => 200_000,
            };
            let mut detail = Detail::default();
            detail.add(Kind::Indirect, start + Duration::from_nanos(100), ns - 90_000, None, parts);
            for j in 0..86 {
                let at = start + Duration::from_nanos(ns - 89_000 + j * 1_000);
                detail.add(Kind::View, at, 1_000, None, Parts::default());
            }
            record.record(sample(start, ns, 87), detail);
        }
        assert_eq!((record.chunks, record.calls, record.invalid, record.queries), (18, 18 * 87, 0, 0));
        assert_eq!(record.wall_ns - record.op_ns, 18 * 4_000);
        assert_eq!((record.eligible, record.slow), (4, 4));
        assert_eq!(record.local_omitted(), (14, 15, 1));
        let rows = Rows(&record, entered).to_string();
        assert!(rows.starts_with(concat!(
            "[0,-600000,900000,87,1,896000,1,-,1,100,2,200,3,300,4,400|",
            "Indirect,1,810000;View,86,86000;|0,Indirect,100,810000,-,1,100,2,200,3,300,4,400;]"
        )));
        assert!(rows.contains("[8,7400000,"));
        assert!(rows.contains("[16,15400000,"));
        assert_eq!(rows.matches('[').count(), 3);
    }

    #[test]
    fn ties_keep_the_first_indices_when_a_later_row_displaces_the_leader() {
        let now = Instant::now();
        for (order, expected) in [
            ([0, 2, 2, 1, 3], [4, 1, 2]),
            ([2, 2, 2, 2, 3], [4, 0, 1]),
            ([2, 2, 2, 2, 2], [0, 1, 2]),
        ] {
            let mut record = Record::default();
            let mut detail = Detail::default();
            for n in order {
                let mut one = Detail::default();
                let ns = FLOOR_NS + n;
                one.add(Kind::Indexed, now, ns, None, Parts::default());
                record.record(sample(now, ns, 1), one);
                detail.add(Kind::Indexed, now, ns, None, Parts::default());
            }
            assert_eq!(record.rows.each_ref().map(|r| r.as_ref().unwrap().index), expected);
            assert_eq!(detail.top.map(|v| v.unwrap().index as usize), expected);
            assert_eq!(record.omitted(), (2, 2));
            assert_eq!(record.invalid, 0);
        }
    }

    #[test]
    fn bounded_rows_keep_the_longest_and_report_missing_data() {
        let now = Instant::now();
        let mut record = Record::default();
        let mut detail = Detail::default();
        let table = Parts { ns: [0, 0, 0, 91], calls: [0, 0, 0, 1] };
        for n in [0, 2, 2, 1, 3] {
            detail.add(Kind::Indexed, now, FLOOR_NS + n, None, table);
        }
        detail.add(Kind::View, now, FLOOR_NS - 1, Some(19), Parts::default());
        assert_eq!(detail.top.map(|s| s.unwrap().index), [4, 1, 2]);
        assert_eq!((detail.slow, detail.no_cycles), (5, 5));
        assert_eq!(detail.parts.ns[3], 5 * 91);
        for n in [0, 9, 3, 9, 2] {
            record.record(sample(now, detail.ns + n, 6), detail.clone());
        }
        assert_eq!(record.omitted(), (2, 16));
        assert_eq!(record.rows.each_ref().map(|r| r.as_ref().unwrap().index), [1, 3, 2]);
        assert_eq!(record.invalid, 0);
        let output = Rows(&record, now + Duration::from_nanos(700)).to_string();
        assert!(output.starts_with("[1,-700,"));
        assert!(output.contains("Indexed,5,"));
        assert!(output.contains("4,Indexed,0,250003,-,0,0,0,0,0,0,1,91;"));
        assert!(!output.contains("0x"));
        record.record(sample(now, FLOOR_NS - 1, 2), Detail::default());
        assert_eq!((record.invalid, record.eligible), (1, 5));
    }

    #[test]
    fn interpreter_keeps_fast_and_outer_calls_and_owns_upload_once_even_when_abandoned() {
        use std::sync::atomic::Ordering::Relaxed;
        for abandoned in [false, true] {
            let owners = Arc::new(());
            let mut front = thin::Front::default();
            front.begin(0, std::ptr::null());
            let upload = Box::new(thin::Upload {
                block: vec![0; 64], place: 0, size: 64, _lifetime: Some(owners.clone()),
            });
            front.put([thin::UPLOAD, Box::into_raw(upload) as u64]);
            front.put([p::GRAPHICS_CONSTANT, 0, 7, 0]);
            front.put([p::SET_PIPELINE, 0]);
            front.put([thin::CLOSE]);
            let words = std::mem::take(&mut front.words);
            let mut back = thin::upload_tests::closed_list();
            let list: thin::This = (&raw mut *back).cast_const().cast();
            let rec = thin::Recording::new(0);
            rec.solo.store(true, Relaxed);
            rec.abandoned.store(abandoned, Relaxed);
            let (result, detail) = measure(Mode::Wall, list, &words, &rec);
            assert_eq!(result, (5, true));
            assert_eq!((detail.queries, detail.calls), (0, 5));
            assert_eq!(detail.bins[Kind::Reset as usize].count, 1);
            assert_eq!(detail.bins[Kind::Close as usize].count, 1);
            assert_eq!(detail.bins[Kind::Discarded as usize].count, if abandoned { 3 } else { 0 });
            assert_eq!(detail.bins[Kind::Upload as usize].count, u32::from(!abandoned));
            assert_eq!(detail.bins[Kind::SetPipeline as usize].count, u32::from(!abandoned));
            assert_eq!(Arc::strong_count(&owners), 1);
            assert!(CURRENT.get().is_none());
        }
    }
}
