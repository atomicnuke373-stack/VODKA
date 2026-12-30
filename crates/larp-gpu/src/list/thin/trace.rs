//! Optional LARP_THIN_TRACE_MS diagnostics. Only the last recording to finish
//! is summarized. Its lifetime can begin well before the submission.

use super::{Recording, held};
use smallvec::SmallVec;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
#[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
use crate::host::indirect_cost;

#[cfg(feature = "compiler-trials")]
pub(super) mod clock24;

// Recordings above 150 chunks were observed during movement. Only
// optional traces in the private build need the larger history.
#[cfg(feature = "compiler-trials")]
const CAPACITY: usize = 256;
#[cfg(not(feature = "compiler-trials"))]
const CAPACITY: usize = 64;

#[cfg(windows)]
fn thread_cycles() -> Option<u64> {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Threading::GetCurrentThread;

    // The windows-sys binding needs the separate WindowsProgramming feature.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> i32;
    }
    let mut cycles = 0;
    // SAFETY: the pseudo-handle is valid on this thread and the output is
    // writable for the duration of the synchronous query.
    let ok = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) };
    (ok != 0).then_some(cycles)
}

#[cfg(not(windows))]
fn thread_cycles() -> Option<u64> {
    None
}

#[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
fn processor() -> u32 {
    use windows_sys::Win32::System::{Kernel::PROCESSOR_NUMBER, Threading::GetCurrentProcessorNumberEx};
    let mut p = PROCESSOR_NUMBER::default();
    // SAFETY: p is writable and holds both the group and logical index.
    unsafe { GetCurrentProcessorNumberEx(&mut p) };
    (u32::from(p.Group) << 8) | u32::from(p.Number)
}

pub(super) struct Start {
    #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
    cpu: Option<u32>,
    #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
    allocations: Option<indirect_cost::Scope>,
    #[cfg(feature = "compiler-trials")]
    upload: Option<crate::draw::upload_search::Scope>,
    at: Instant,
    cycles: Option<u64>,
}

impl Start {
    pub(super) fn now() -> Self {
        #[cfg(feature = "compiler-trials")]
        let upload = crate::draw::upload_search::Scope::begin();
        #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
        let cpu = super::wait_trace::with_costs().then(processor);
        #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
        let allocations = cpu.map(|_| indirect_cost::Scope::begin());
        let cycles = thread_cycles();
        Self {
            #[cfg(feature = "compiler-trials")]
            upload,
            #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
            cpu,
            #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
            allocations,
            at: Instant::now(),
            cycles,
        }
    }

    pub(super) fn finish(self, calls: u64, closed: bool, worker: bool) -> Chunk {
        let duration = self.at.elapsed();
        let cycles = self.cycles.and_then(|before| thread_cycles()?.checked_sub(before));
        Chunk {
            #[cfg(feature = "compiler-trials")]
            upload: self.upload.and_then(crate::draw::upload_search::Scope::finish),
            #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
            cpus: self.cpu.map_or([u32::MAX; 2], |first| [first, processor()]),
            #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
            allocations: self.allocations.map(|scope| scope.finish(duration)).unwrap_or_default(),
            start: self.at, duration, calls, closed, worker, tid: crate::host::thread_id(), cycles,
        }
    }
}

#[cfg(feature = "compiler-trials")]
impl Chunk {
    pub(super) fn cost_sample(self) -> (u64, u64, Option<u64>) {
        (self.calls, self.duration.as_nanos() as u64, self.cycles)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Chunk {
    #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
    cpus: [u32; 2],
    #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
    allocations: indirect_cost::Sample,
    #[cfg(feature = "compiler-trials")]
    upload: Option<crate::draw::upload_search::Sample>,
    start: Instant,
    duration: Duration,
    calls: u64,
    closed: bool,
    worker: bool,
    tid: u32,
    cycles: Option<u64>,
}

// Only the first chunk after a resume owns this interval. Keep it in
// the optional trace alongside that chunk so they expire together.
#[derive(Clone, Copy)]
struct Dispatch {
    queued: Instant,
    resumed: Instant,
}

#[derive(Clone, Default)]
pub(super) struct RecordingTrace {
    #[cfg(feature = "compiler-trials")]
    pub(super) operations: clock24::Record,
    pub(super) queued: Option<Instant>,
    pub(super) handoffs: usize,
    finished: Option<Instant>,
    queue_us: u64,
    translate_us: u64,
    longest_chunk_us: u64,
    // Inline in the optional Arc. Overwrite the oldest entry so CLOSE and
    // the tail of a long recording are always available.
    history: SmallVec<[(Chunk, Option<Dispatch>); CAPACITY]>,
    pending: Option<Dispatch>,
    overflow: usize,
    dropped_until: Option<Instant>,
}

pub(super) fn last_done(slots: &[Option<Arc<Recording>>], submit: Instant) -> Option<Arc<RecordingTrace>> {
    slots.iter().flatten().filter_map(|r| {
        let inner = held(&r.inner);
        let t = inner.trace.as_ref()?;
        (t.finished? >= submit).then(|| Arc::clone(t))
    }).max_by_key(|t| t.finished)
}

/// A conservative upper bound on the exclusive tail of the last recording.
/// Only in the combined audit. Equal finish times and duplicate slots have
/// no unique tail. The decoder must also remove sends overlapping this span.
#[cfg(feature = "compiler-trials")]
#[derive(Debug, PartialEq)]
pub(super) struct LastSlot {
    slot: usize,
    unique: bool,
    position: Duration,
    gap: Duration,
}

#[cfg(feature = "compiler-trials")]
impl LastSlot {
    pub(super) fn report(&self, wall_id: u64) {
        tracing::info!(
            wall_id,
            slot = self.slot,
            gap_ns = self.gap.as_nanos() as u64,
            unique = u8::from(self.unique),
            position_ns = self.position.as_nanos() as u64,
            "worker cost v1 last"
        );
    }
}

#[cfg(feature = "compiler-trials")]
pub(super) fn latest(
    slots: &[Option<Arc<Recording>>],
    submit: Instant,
) -> Option<(Arc<RecordingTrace>, LastSlot)> {
    let mut best = None;
    let mut incomplete = false;
    let mut finish = submit;
    let mut prior = None;
    for (i, rec) in slots.iter().enumerate() {
        let Some(rec) = rec else { continue };
        let inner = held(&rec.inner);
        let Some((trace, end)) = inner.trace.as_ref().and_then(|t| t.finished.map(|f| (t, f))) else {
            incomplete = true;
            continue;
        };
        if end < submit {
            continue;
        }
        if end >= finish {
            if best.is_some() {
                prior = Some(finish);
            }
            finish = end;
            best = Some((i, rec, Arc::clone(trace)));
        } else {
            prior = Some(prior.map_or(end, |p| p.max(end)));
        }
    }
    let (i, rec, trace) = best?;
    let unique = !incomplete && prior != Some(finish)
        && !slots.iter().enumerate().any(|(j, other)| {
            j != i && other.as_ref().is_some_and(|r| Arc::ptr_eq(r, rec))
        });
    let detail = LastSlot {
        slot: i + 1,
        unique,
        position: finish.duration_since(submit),
        gap: if unique { finish.duration_since(prior.unwrap_or(submit)) } else { Duration::ZERO },
    };
    Some((trace, detail))
}

impl RecordingTrace {
    pub(super) fn resume(&mut self, now: Instant) {
        if let Some(queued) = self.queued.take() {
            self.pending = Some(Dispatch { queued, resumed: now });
            self.queue_us += now.saturating_duration_since(queued).as_micros() as u64;
        }
    }

    pub(super) fn chunk(&mut self, sample: Chunk) {
        let us = sample.duration.as_micros() as u64;
        self.translate_us += us;
        self.longest_chunk_us = self.longest_chunk_us.max(us);
        let entry = (sample, self.pending.take());
        if self.history.len() < CAPACITY {
            self.history.push(entry);
        } else {
            let (old, _) = std::mem::replace(&mut self.history[self.overflow % CAPACITY], entry);
            self.dropped_until = Some(old.start + old.duration);
            self.overflow += 1;
        }
        if sample.closed {
            // Includes the return to the recording lock after translating CLOSE.
            self.finished = Some(Instant::now());
        }
    }

    fn entries(&self) -> impl Iterator<Item = &(Chunk, Option<Dispatch>)> {
        let (newer, older) = self.history.split_at(self.overflow % CAPACITY);
        older.iter().chain(newer)
    }

    fn chunks(&self) -> impl Iterator<Item = &Chunk> {
        self.entries().map(|(chunk, _)| chunk)
    }

    fn window(&self, submit: Instant, finished: Instant) -> Window {
        // Only one translator owns this recording at a time. Its intervals
        // are ordered and disjoint. Clip before rounding to microseconds.
        let mut cursor = self.dropped_until.unwrap_or(submit).clamp(submit, finished);
        let mut w = Window { unknown: cursor - submit, ..Window::default() };
        for (c, dispatch) in self.entries() {
            if let Some(d) = dispatch {
                // Both are subsets of uncovered time. The first includes
                // dispatch and lock acquisition, even for an inline drain.
                // The second can include back-list creation and priority work.
                let start = c.start.clamp(cursor, finished);
                let resumed = d.resumed.clamp(cursor, start);
                let queued = d.queued.clamp(cursor, resumed);
                w.queue += resumed - queued;
                w.resume_to_start += start - resumed;
            }
            let start = c.start.max(cursor);
            let end = (c.start + c.duration).min(finished);
            if start >= end {
                continue;
            }
            let overlap = end - start;
            if w.translate.is_zero() {
                w.leading = start - cursor;
            } else {
                w.inter_chunk += start - cursor;
            }
            w.translate += overlap;
            if c.closed {
                // This chunk can contain earlier calls in addition to CLOSE.
                w.close_chunk += overlap;
            }
            // Thread cycles are counts, not elapsed time. There is no way
            // to assign them or individual calls to a fraction of a chunk.
            if overlap == c.duration {
                w.full_chunks += 1;
                w.full_calls += c.calls;
                if let Some(cycles) = c.cycles {
                    w.cycle_samples += 1;
                    w.full_cycles += cycles;
                }
            } else {
                w.partial_chunks += 1;
            }
            cursor = end;
        }
        w.trailing = finished - cursor;
        w
    }

    // Report one proved target, without guessing which recording was the
    // slowest from its completion time. Numbers in the timeline describe
    // whole chunks including those which straddled the batch entry.
    #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn local_cost(
        &self, entered: Instant, end: Instant, charge_us: u64, tid: u32, leg: &'static str, slot: u64, words: u64,
    ) {
        let Some(finished) = self.finished else { return };
        if finished < entered || finished > end || self.history.is_empty() {
            return;
        }
        let w = self.window(entered, finished);
        // A peak can include work by other recordings in the same run.
        // This timeline describes only the named recording. Report its
        // placement, even for the last recording with zero followers.
        let (position, run, attached) = self.operations.placement.unwrap_or_default();
        tracing::info!(
            charge_us, tid, leg, slot, words, position, run, attached, dropped = self.overflow,
            window_ns = (finished - entered).as_nanos() as u64,
            elapsed_ns = (end - entered).as_nanos() as u64,
            translate_ns = w.translate.as_nanos() as u64,
            close_ns = w.close_chunk.as_nanos() as u64,
            queue_ns = w.queue.as_nanos() as u64,
            resume_ns = w.resume_to_start.as_nanos() as u64,
            leading_ns = w.leading.as_nanos() as u64,
            between_ns = w.inter_chunk.as_nanos() as u64,
            trailing_ns = w.trailing.as_nanos() as u64,
            unknown_ns = w.unknown.as_nanos() as u64,
            complete = w.full_chunks, partial = w.partial_chunks,
            calls = w.full_calls, samples = w.cycle_samples,
            cycles = w.full_cycles, logical_cpus = %Processors(self), timeline = %Timeline(self, entered),
            "local list work v1"
        );
        // Join on the complete common key, not adjacency or log order.
        // Each field in allocations describes a whole retained timeline chunk.
        tracing::info!(
            charge_us, tid, leg, slot, words, position, run, attached, dropped = self.overflow,
            window_ns = (finished - entered).as_nanos() as u64,
            elapsed_ns = (end - entered).as_nanos() as u64,
            retained = self.history.len(),
            untracked = self.chunks().filter(|c| !c.allocations.tracked()).count(),
            allocations = %Allocations(self),
            "local list allocations v1"
        );
        if super::wait_trace::with_commands() {
            self.operations.local_commands(
                entered, charge_us, tid, leg, slot, words, self.overflow, self.history.len(),
                (finished - entered).as_nanos() as u64, (end - entered).as_nanos() as u64,
            );
        }
    }

    pub(super) fn report(&self, submit: Instant, wall_id: Option<u64>) {
        let Some(finished) = self.finished else { return };
        let w = self.window(submit, finished);
        #[cfg(feature = "compiler-trials")]
        upload_chunks::report(self, submit, finished, &w, wall_id);
        tracing::info!(
            wall_id, finished_after_submit_us = (finished - submit).as_micros() as u64,
            queue_us = self.queue_us,
            translate_us = self.translate_us,
            longest_chunk_us = self.longest_chunk_us,
            handoffs = self.handoffs,
            chunks = self.overflow + self.history.len(),
            "deferred lists: lifetime of the last recording to finish in this batch"
        );
        tracing::info!(
            wall_id, translate_overlap_us = w.translate.as_micros() as u64,
            close_chunk_overlap_us = w.close_chunk.as_micros() as u64,
            uncovered_us = (w.leading + w.inter_chunk + w.trailing).as_micros() as u64,
            queue_overlap_us = w.queue.as_micros() as u64,
            resume_to_start_us = w.resume_to_start.as_micros() as u64,
            leading_us = w.leading.as_micros() as u64,
            inter_chunk_us = w.inter_chunk.as_micros() as u64,
            trailing_us = w.trailing.as_micros() as u64,
            overflow_chunks = self.overflow,
            unknown_us = w.unknown.as_micros() as u64,
            full_chunks = w.full_chunks,
            partial_chunks = w.partial_chunks,
            full_calls = w.full_calls,
            full_cycles = w.full_cycles,
            cycle_samples = w.cycle_samples,
            timeline = %Timeline(self, submit),
            "deferred lists: last recording during submission (start_ns,duration_ns,calls,close,tid,worker,whole_chunk_cycles)"
        );
        #[cfg(feature = "compiler-trials")]
        self.operations.report(submit, self.overflow, wall_id);
    }
}

#[derive(Default)]
struct Window {
    translate: Duration,
    close_chunk: Duration,
    queue: Duration,
    resume_to_start: Duration,
    leading: Duration,
    inter_chunk: Duration,
    trailing: Duration,
    unknown: Duration,
    full_chunks: usize,
    partial_chunks: usize,
    full_calls: u64,
    full_cycles: u64,
    cycle_samples: usize,
}

// Endpoints only. The worker can migrate within a chunk even if the two
// observations agree. Keep the legacy timeline and its units unchanged.
#[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
struct Processors<'a>(&'a RecordingTrace);

#[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
impl fmt::Display for Processors<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, c) in self.0.chunks().enumerate() {
            if i > 0 { f.write_str(",")?; }
            write!(f, "{}-{}", c.cpus[0], c.cpus[1])?;
        }
        Ok(())
    }
}

// 0 = no allocations, ? = untracked. Otherwise card, mapped, first, grow,
// failed, budget_ns, argument_ns. Wall times include failed attempts.
#[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
struct Allocations<'a>(&'a RecordingTrace);

#[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
impl fmt::Display for Allocations<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, c) in self.0.chunks().enumerate() {
            if i > 0 { f.write_str(";")?; }
            write!(f, "{}", c.allocations)?;
        }
        Ok(())
    }
}

// Signed offsets from submission. Each row describes the *whole* chunk,
// even when it straddles the start of the window.
struct Timeline<'a>(&'a RecordingTrace, Instant);

impl fmt::Display for Timeline<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, c) in self.0.chunks().enumerate() {
            if i != 0 {
                f.write_str(";")?;
            }
            let offset = c.start.saturating_duration_since(self.1).as_nanos() as i128
                - self.1.saturating_duration_since(c.start).as_nanos() as i128;
            write!(f, "{offset},{},{},{},{},{},", c.duration.as_nanos(), c.calls,
                u8::from(c.closed), c.tid, u8::from(c.worker))?;
            match c.cycles {
                Some(n) => write!(f, "{n}")?,
                None => f.write_str("-")?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn us(n: u64) -> Duration {
        Duration::from_micros(n)
    }

    #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
    #[test]
    fn processor_endpoints_preserve_the_chunk_order_across_groups() {
        assert!(processor() & 0xff < 64);
        let mut t = RecordingTrace::default();
        let now = Instant::now();
        let mut first = sample(now, Duration::from_micros(2), false);
        first.cpus = [259, 257];
        t.chunk(first);
        t.chunk(sample(now + Duration::from_micros(3), Duration::from_micros(1), true));
        assert_eq!(Processors(&t).to_string(), "259-257,3-5");
    }

    #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
    #[test]
    fn indirect_costs_follow_retained_timeline_order_even_across_overflow() {
        let mut t = RecordingTrace::default();
        let now = Instant::now();
        for i in 0..=CAPACITY {
            let mut c = sample(now + us(i as u64), us(1), i == CAPACITY);
            if i == 0 || i == 2 || i == CAPACITY {
                c.allocations = indirect_cost::Scope::begin().finish(c.duration);
            }
            t.chunk(c);
        }
        let encoded = Allocations(&t).to_string();
        let rows: Vec<_> = encoded.split(';').collect();
        assert_eq!(t.overflow, 1);
        assert_eq!(rows.len(), CAPACITY);
        assert_eq!(rows.len(), Timeline(&t, now).to_string().split(';').count());
        assert_eq!(&rows[..3], &["?", "0", "?"]);
        assert_eq!(rows[CAPACITY - 1], "0");
        assert_eq!(t.chunks().filter(|c| !c.allocations.tracked()).count(), CAPACITY - 2);
    }

    fn sample(start: Instant, duration: Duration, closed: bool) -> Chunk {
        Chunk {
            #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
            allocations: Default::default(),
            #[cfg(feature = "compiler-trials")]
            upload: None,
            #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
            cpus: [3, 5],
            start, duration, calls: 7, closed, worker: true, tid: 23, cycles: Some(50),
        }
    }

    #[test]
    fn worker_then_inline_drain_record_the_actual_calls_and_close() {
        let mut front = super::super::Front::default();
        front.begin(0, std::ptr::null());
        let r = front.recording.clone().unwrap();
        // Enable tracing just for this fixture and reserve both drains locally.
        {
            let mut inner = held(&r.inner);
            inner.trace = Some(Arc::new(RecordingTrace {
                queued: Some(Instant::now()),
                ..Default::default()
            }));
            inner.scheduled = true;
        }
        front.hand_over();
        assert!(r.run(true).is_none());
        {
            let mut inner = held(&r.inner);
            inner.scheduled = true;
            inner.trace_mut().unwrap().queued = Some(Instant::now());
        }
        front.close();
        assert!(r.run(false).is_none());
        let snapshot = held(&r.inner).trace.clone().unwrap();
        let rows: Vec<_> = snapshot.chunks().map(|c| (c.calls, c.worker, c.closed)).collect();
        assert_eq!(rows, [(1, true, false), (1, false, true)]);
        for (chunk, dispatch) in snapshot.entries() {
            let d = dispatch.expect("first chunk of each drain");
            assert!(d.queued <= d.resumed && d.resumed <= chunk.start);
        }
        assert!(snapshot.finished.is_some());
    }

    #[test]
    fn queue_time_counts_only_scheduled_intervals() {
        let start = Instant::now();
        let mut t = RecordingTrace { queued: Some(start), ..Default::default() };
        t.resume(start + us(75));
        t.resume(start + us(100));
        t.chunk(sample(start + us(100), us(22), false));
        t.chunk(sample(start + us(130), us(49), false));
        t.queued = Some(start + us(200));
        t.resume(start + us(250));
        assert_eq!((t.queue_us, t.translate_us, t.longest_chunk_us), (125, 71, 49));
    }

    #[test]
    fn equal_lifetime_queue_and_leading_gap_can_hide_different_delays() {
        let base = Instant::now();
        let submit = base + us(50_000);
        let measure = |resume: Instant| {
            let mut t = RecordingTrace { queued: Some(resume - us(42_042)), ..Default::default() };
            t.resume(resume);
            t.chunk(sample(submit + us(20_497), us(103), false));
            let w = t.window(submit, submit + us(20_601));
            assert_eq!(t.queue_us, 42_042);
            assert_eq!((w.leading, w.translate, w.trailing), (us(20_497), us(103), us(1)));
            (w.queue, w.resume_to_start)
        };
        assert_eq!(measure(submit + us(20_490)), (us(20_490), us(7)));
        assert_eq!(measure(submit - us(1)), (us(0), us(20_497)));
    }

    #[test]
    fn dispatch_is_charged_once_and_only_inside_the_retained_window() {
        let base = Instant::now();
        let mut t = RecordingTrace::default();
        for i in 0..=CAPACITY {
            let at = base + us(i as u64 * 10);
            t.queued = Some(at);
            t.resume(at + us(4));
            t.chunk(sample(at + us(6), us(2), false));
        }
        let w = t.window(base, base + us(13));
        assert_eq!((w.unknown, w.queue, w.resume_to_start), (us(8), us(3), us(0)));
        let w = t.window(base + us(14), base + us(15));
        assert_eq!((w.queue, w.resume_to_start), (us(0), us(1)));

        let last = base + us(CAPACITY as u64 * 10);
        t.chunk(sample(last + us(12), us(1), false));
        let w = t.window(last - us(8), last + us(13));
        assert_eq!((w.queue, w.resume_to_start), (us(6), us(4)));
        assert_eq!((w.leading, w.inter_chunk, w.translate), (us(4), us(12), us(5)));
        let w = t.window(last + us(7), last + us(13));
        assert_eq!((w.queue, w.resume_to_start), (us(0), us(0)));
    }

    #[test]
    fn clip_both_boundaries_without_charging_whole_chunk_calls_or_cycles() {
        let base = Instant::now();
        let mut t = RecordingTrace::default();
        for (start, end) in [(0, 10), (10, 18), (20, 24), (27, 33), (35, 40), (40, 55)] {
            t.chunk(sample(base + us(start), us(end - start), false));
        }
        let w = t.window(base + us(15), base + us(30));
        assert_eq!(w.translate, us(10));
        assert_eq!((w.leading, w.inter_chunk, w.trailing), (us(0), us(5), us(0)));
        assert_eq!((w.full_chunks, w.partial_chunks, w.full_calls), (1, 2, 7));
        assert_eq!((w.cycle_samples, w.full_cycles), (1, 50));

        let w = t.window(base + us(18), base + us(27));
        assert_eq!((w.leading, w.translate, w.trailing), (us(2), us(4), us(3)));
        assert_eq!((w.inter_chunk, w.partial_chunks), (us(0), 0));
        let w = t.window(base + us(11), base + us(13));
        assert_eq!((w.translate, w.full_calls, w.full_cycles), (us(2), 0, 0));
        assert_eq!(w.partial_chunks, 1);
    }

    #[test]
    fn distinguish_close_chunk_from_finish_and_preserve_worker_identity() {
        let base = Instant::now();
        let mut t = RecordingTrace::default();
        t.chunk(sample(base, us(8), false));
        assert!(t.finished.is_none());
        t.chunk(Chunk {
            #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
            cpus: [3, 5],
            tid: 42, worker: false, cycles: None, calls: 3,
            ..sample(base + us(10), us(6), true)
        });
        assert!(t.finished.is_some());
        let submit = base + us(5);
        let w = t.window(submit, base + us(20));
        assert_eq!((w.translate, w.close_chunk, w.inter_chunk, w.trailing), (us(9), us(6), us(2), us(4)));
        assert_eq!((w.full_calls, w.cycle_samples, w.full_cycles), (3, 0, 0));
        assert_eq!(t.window(base + us(14), base + us(20)).close_chunk, us(2));
        assert_eq!(Timeline(&t, submit).to_string(), "-5000,8000,7,0,23,1,50;5000,6000,3,1,42,0,-");
    }

    #[test]
    fn overflow_keeps_the_tail_and_marks_only_the_unobserved_prefix_unknown() {
        let base = Instant::now();
        let mut t = RecordingTrace::default();
        let count = CAPACITY as u64 + 66;
        for i in 0..count {
            t.chunk(sample(base + us(i * 2), us(1), i + 1 == count));
        }
        assert_eq!(t.overflow, 66);
        assert_eq!(t.chunks().count(), CAPACITY);
        assert!(!t.history.spilled());
        assert_eq!(t.chunks().next().unwrap().start, base + us(132));
        assert!(t.chunks().last().unwrap().closed);
        assert_eq!(t.translate_us, count);
        let end = base + us(2 * count);
        let w = t.window(base + us(100), end);
        let kept = CAPACITY as u64;
        assert_eq!((w.unknown, w.leading, w.translate), (us(31), us(1), us(kept)));
        assert_eq!((w.inter_chunk, w.trailing, w.close_chunk), (us(kept - 1), us(1), us(1)));
        let w = t.window(end - us(4), end);
        assert_eq!((w.unknown, w.translate, w.inter_chunk), (us(0), us(2), us(1)));
    }

    #[cfg(feature = "compiler-trials")]
    #[test]
    fn joint_latest_keeps_slot_time_and_excludes_ties_or_repeats() {
        let base = Instant::now();
        let job = |offset| {
            let r = Arc::new(Recording::new(0));
            held(&r.inner).trace = Some(Arc::new(RecordingTrace {
                finished: Some(base + us(offset)),
                ..Default::default()
            }));
            Some(r)
        };
        let one = job(8);
        let first = [None, job(4), one.clone(), job(2), job(6)];
        let chosen = latest(&first, base + us(3)).unwrap();
        assert!(Arc::ptr_eq(&chosen.0, &last_done(&first, base + us(3)).unwrap()));
        assert_eq!(chosen.1, LastSlot { slot: 3, unique: true, position: us(5), gap: us(2) });
        assert_eq!(latest(&first, base + us(7)).unwrap().1.gap, us(1));
        assert!(latest(&first, base + us(9)).is_none());
        for other in [one.clone(), job(8)] {
            let duplicate = [one.clone(), None, other];
            let detail = latest(&duplicate, base).unwrap().1;
            assert_eq!(detail, LastSlot { slot: 3, unique: false, position: us(8), gap: us(0) });
        }
        let unknown = [job(8), Some(Arc::new(Recording::new(0)))];
        assert!(!latest(&unknown, base).unwrap().1.unique);
        let ordered = [job(8), job(8), job(2), job(10)];
        assert_eq!(latest(&ordered, base).unwrap().1, LastSlot {
            slot: 4, unique: true, position: us(10), gap: us(2)
        });
    }

    #[test]
    fn selection_shares_only_the_last_finished_snapshot() {
        let base = Instant::now();
        let job = |finished| {
            let r = Arc::new(Recording::new(0));
            held(&r.inner).trace = Some(Arc::new(RecordingTrace { finished, ..Default::default() }));
            r
        };
        let last = job(Some(base + us(9)));
        let slots = [None, Some(job(None)), Some(last.clone()), Some(job(Some(base + us(4))))];
        assert!(last_done(&slots, base + us(10)).is_none());
        assert_eq!(last_done(&slots, base).unwrap().finished, Some(base + us(9)));
        let snapshot = last_done(&slots, base + us(9)).unwrap();
        let mut inner = held(&last.inner);
        assert!(Arc::ptr_eq(&snapshot, inner.trace.as_ref().unwrap()));
        inner.trace_mut().unwrap().chunk(sample(base + us(10), us(2), false));
        assert!(snapshot.history.is_empty());
    }
}

#[cfg(feature = "compiler-trials")]
mod upload_chunks {
    use super::*;
    use std::fmt::Write;

    #[derive(Default)]
    struct Coverage {
        accepted: bool,
        missing: usize,
        invalid: usize,
        nested: usize,
        saturated: usize,
        mismatches: u64,
        whole: usize,
        calls: u64,
        rows: String,
    }

    // Counts have no duration with which to clip them. The ordinary trace
    // remains authoritative for time, and for full vs partial membership.
    fn coverage(t: &RecordingTrace, submit: Instant, end: Instant, w: &Window) -> Coverage {
        let mut result = Coverage::default();
        let mut previous = None;
        for (index, c) in t.chunks().enumerate() {
            let Some(stop) = c.start.checked_add(c.duration) else {
                result.invalid += 1;
                continue;
            };
            if c.duration.is_zero() || previous.is_some_and(|last| c.start < last) {
                result.invalid += 1;
            }
            previous = Some(stop);
            if stop <= submit || c.start >= end {
                continue;
            }
            if c.start < submit || stop > end {
                continue;
            }
            result.whole += 1;
            let Some(sum) = result.calls.checked_add(c.calls) else {
                result.invalid += 1;
                continue;
            };
            result.calls = sum;
            let Some(sample) = c.upload else {
                result.missing += 1;
                continue;
            };
            let [
                lookups,
                hits,
                outside,
                recent,
                reference,
                proposed,
                mismatch,
                peak,
            ] = sample.values;
            result.nested += usize::from(sample.nested);
            result.saturated += usize::from(sample.overflow);
            result.mismatches += u64::from(mismatch);
            if sample.overflow
                || sample.nested
                || mismatch != 0
                || proposed > reference
                || outside > lookups
                || hits > lookups - outside
                || recent > hits
            {
                result.invalid += 1;
                continue;
            }
            // Index into the retained timeline, never into an expired ring slot.
            if !result.rows.is_empty() {
                result.rows.push(';');
            }
            let _ = write!(
                result.rows,
                "{index},{},{lookups},{hits},{outside},{recent},{reference},{proposed},{mismatch},{peak}",
                c.calls
            );
        }
        result.accepted = t.overflow == 0
            && w.unknown.is_zero()
            && w.partial_chunks == 0
            && result.whole > 0
            && result.whole == w.full_chunks
            && result.calls == w.full_calls
            && result.missing == 0
            && result.invalid == 0;
        result
    }

    pub(super) fn report(t: &RecordingTrace, submit: Instant, end: Instant, w: &Window, wall_id: Option<u64>) {
        if !t.chunks().any(|c| c.upload.is_some()) {
            return;
        }
        let c = coverage(t, submit, end, w);
        tracing::info!(wall_id,accepted=c.accepted,overflow_chunks=t.overflow,partial_chunks=w.partial_chunks,
            missing=c.missing,invalid=c.invalid,whole=c.whole,calls=c.calls,
            nested=c.nested,saturated=c.saturated,mismatches=c.mismatches,
            finished_after_submit_us=(end-submit).as_micros() as u64,rows=%c.rows,
            "upload coverage: whole chunks only (index,calls,lookups,hits,outside,recent,reference,proposed,mismatch,peak)");
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::draw::upload_search::Sample;
        fn sample(start: Instant, row: Option<Sample>) -> Chunk {
            Chunk {
                #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
                allocations: Default::default(),
                start,
                duration: Duration::from_micros(10),
                calls: 7,
                closed: false,
                worker: true,
                tid: 23,
                cycles: None,
                #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
                cpus: [3, 5],
                upload: row,
            }
        }
        #[test]
        fn upload_search_chunk_whole_rows_preserve_timeline_indices() {
            let base = Instant::now();
            let us = |n| base + Duration::from_micros(n);
            let mut t = RecordingTrace::default();
            t.chunk(sample(base, None)); // Expires exactly at the submission edge.
            t.chunk(sample(
                us(10),
                Some(Sample {
                    values: [5, 2, 2, 1, 896, 256, 0, 128],
                    ..Default::default()
                }),
            ));
            t.chunk(sample(us(20), Some(Sample::default())));
            let coverage_at =
                |start, end| coverage(&t, us(start), us(end), &t.window(us(start), us(end)));
            let r = coverage_at(10, 30);
            assert!(r.accepted);
            assert_eq!((r.whole, r.calls), (2, 14));
            assert_eq!(r.rows, "1,7,5,2,2,1,896,256,0,128;2,7,0,0,0,0,0,0,0,0");
            assert!(!coverage_at(0, 30).accepted);
            assert_eq!(coverage_at(0, 30).missing, 1);
            assert!(!coverage_at(11, 30).accepted);
            assert!(!coverage_at(10, 29).accepted);
            assert!(!coverage_at(30, 31).accepted);
            let mut window = t.window(us(10), us(30));
            window.full_calls += 1;
            assert!(!coverage(&t, us(10), us(30), &window).accepted);
        }

        #[test]
        fn upload_search_chunk_rejects_overflow_overlap_mismatch_and_untracked_rows() {
            let base = Instant::now();
            let us = |n| base + Duration::from_micros(n);
            let mut t = RecordingTrace::default();
            for i in 0..=CAPACITY {
                t.chunk(sample(us(i as u64 * 10), Some(Sample::default())));
            }
            let end = us((CAPACITY as u64 + 1) * 10);
            assert_eq!(t.overflow, 1);
            assert!(!coverage(&t, us(10), end, &t.window(us(10), end)).accepted);
            for row in [
                None,
                Some(Sample {
                    nested: true,
                    ..Default::default()
                }),
                Some(Sample {
                    overflow: true,
                    ..Default::default()
                }),
                Some(Sample {
                    values: [1, 1, 0, 0, 2, 1, 1, 1],
                    ..Default::default()
                }),
                Some(Sample {
                    values: [1, 0, 0, 0, 1, 2, 0, 1],
                    ..Default::default()
                }),
            ] {
                let mut t = RecordingTrace::default();
                t.chunk(sample(base, row));
                assert!(!coverage(&t, base, us(10), &t.window(base, us(10))).accepted);
            }
            let mut t = RecordingTrace::default();
            t.chunk(sample(base, Some(Sample::default())));
            t.chunk(sample(us(5), Some(Sample::default())));
            assert!(!coverage(&t, base, us(15), &t.window(base, us(15))).accepted);
        }
    }
}
