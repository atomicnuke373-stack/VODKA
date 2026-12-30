//! Extra observation on the independent scripted wait run only. Optional
//! worker cost samples use the existing recording timeline. Timing individual
//! commands requires a further opt-in. No scheduler locks or GPU queries.
//! The host's HITCH_THIN_WAIT swap precedes frame(). Rows close to that
//! boundary must be reconciled with the reported hitch total, not assigned
//! by log order alone. Different submitters' elapsed times may overlap.
use super::{Recording, batch_wall};
use std::ffi::OsStr;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const CAP: usize = 128;
const COLUMNS: &str = concat!(
    "charge_us,tid,deferred,lists,incomplete,output_lists,total_us,closed_us,gap_us,",
    "inline_us,inline_lists,sleep_us,waits,timeouts,owned_us,before_run_us,",
    "worker_run_us,other_run_us,post_done_us,prefix_wait_us,settle_us,spin_us,",
    "promote_us,claim_us,target_lock_us,cleanup_us,other_us,wake_requested,",
    "tail_boosts,send_us,prefix_offered,inline_peak_us,inline_slot,inline_kind,inline_words,",
    "inline_chain,wait_peak_us,wait_slot,wait_kind,wait_words,wait_chain,single_wait_us,done_wakes,held_us"
);
type Row = [u64; 44];

fn requested(flag: Option<&OsStr>, waits: bool, profiling: bool) -> bool {
    waits && !profiling && flag == Some(OsStr::new("1"))
}

fn costs_requested(flag: Option<&OsStr>, legacy: Option<&OsStr>) -> bool {
    flag == Some(OsStr::new("1")) && legacy.is_none()
}

// Only this observer's validated, live sink can request chunk samples.
// Earlier startup recordings have no samples. This never arms trace_us(),
// the general wall probe, or the legacy operation clock.
#[inline]
pub(super) fn with_costs() -> bool {
    live().is_some_and(|s| s.costs)
}

fn commands_requested(flag: Option<&OsStr>, present: impl Fn(&str) -> bool) -> bool {
    flag == Some(OsStr::new("1"))
        && ["LARP_THIN_TRACE_MS", "VODKA_TEST_THIN_CLOCK", "VODKA_TEST_BATCH_WALL",
            "LARP_CARD_CLOCK", "LARP_GPU_TIMING", "LARP_SHADER_PROFILES", "LARP_PSO_BIND_TRACE_US"]
            .iter().all(|name| !present(name))
}

// Only resolve the extra opt-in once this process has passed the scripted
// waits and list costs gates. Don't cache an early (pre-approval) rejection.
#[inline]
fn command_gate(costs: bool, on: &OnceLock<bool>, init: impl FnOnce() -> bool) -> bool {
    costs && *on.get_or_init(init)
}

#[inline]
pub(super) fn with_commands() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    command_gate(with_costs(), &ON, || {
        !cfg!(feature = "diagnostics") && !larp_tracy::ON && !crate::joint::auditing()
            && super::clock24::mode().is_none()
            && commands_requested(
                std::env::var_os("LARP_LOCAL_COMMAND_TIME").as_deref(),
                |name| std::env::var_os(name).is_some(),
            )
    })
}

struct Sink {
    costs: bool,
    epoch: Instant,
    serial: AtomicU64,
    rows: Mutex<Vec<Row>>,
    lost: AtomicU64,
    lost_us: AtomicU64,
}

static SINK: OnceLock<Option<Sink>> = OnceLock::new();

#[inline]
pub(super) fn enabled() -> bool {
    use crate::local_performance::combined;
    // observing_waits includes joint::rendering and the validated script,
    // hitch settings, no capture, scoring, or GPU timestamps. Do not cache
    // a false decision before the launch and adapter checks have run.
    let waits = combined::observing_waits();
    waits && SINK.get_or_init(|| {
        let flag = std::env::var_os("LARP_LOCAL_THIN_TRACE");
        requested(flag.as_deref(), waits, combined::profiling()).then(Sink::new)
    }).is_some()
}

#[inline]
fn live() -> Option<&'static Sink> {
    SINK.get()?.as_ref()
}

impl Sink {
    fn new() -> Self {
        Self {
            costs: costs_requested(
                std::env::var_os("LARP_LOCAL_LIST_COSTS").as_deref(),
                std::env::var_os("LARP_THIN_TRACE_MS").as_deref(),
            ),
            epoch: Instant::now(), serial: AtomicU64::new(0),
            rows: Mutex::new(Vec::with_capacity(CAP)),
            lost: AtomicU64::new(0), lost_us: AtomicU64::new(0),
        }
    }

    fn ns(&self, at: Instant) -> u64 {
        at.saturating_duration_since(self.epoch).as_nanos() as u64
    }

    fn push(&self, row: Row) {
        if let Ok(mut rows) = self.rows.try_lock()
            && rows.len() < CAP
        {
            rows.push(row);
        } else {
            self.lost.fetch_add(1, Relaxed);
            self.lost_us.fetch_add(row[6], Relaxed);
        }
    }
}

// Only the first chunk on a resume and a completion with a waiter need
// timestamps. These are observations under the existing recording lock,
// sampled after reacquiring it. Neither counter participates in waking.
#[derive(Default)]
pub(super) struct Activity {
    run: AtomicU64,
    done: AtomicU64,
}

impl Activity {
    #[inline]
    pub(super) fn resumed(&self, worker: bool) {
        if let Some(s) = live() {
            self.run.store((s.ns(Instant::now()) << 1) | u64::from(worker), Relaxed);
        }
    }

    #[inline]
    pub(super) fn published(&self) {
        if let Some(s) = live() {
            self.done.store(s.ns(Instant::now()), Relaxed);
        }
    }
}

#[derive(Default)]
struct Sleeps {
    timeouts: u64,
    owned: u64,
    prefix: u64,
    before: u64,
    worker: u64,
    other: u64,
    after: u64,
    completions: u64,
    longest: u64,
    held: u64,
}

impl Sleeps {
    // Only partition waits with a witnessed completion. "before" can
    // include carrier predecessors and earlier translation slices. The
    // final run can include preemption, allocation and locking. "after"
    // includes publication, notification and mutex reacquisition. This
    // is neither a pure OS wake latency nor a CPU execution time.
    fn completion(&mut self, start: u64, end: u64, run: u64, done: u64, same_owner: bool) {
        let resumed = run >> 1;
        if resumed == 0 || resumed > done || done < start || done > end {
            // A timeout can split a long wait. Same nonzero worker epoch on
            // both sides, but no completion: count ownership, not execution.
            if same_owner {
                self.held += end - start;
            }
            return;
        }
        self.completions += 1;
        let from = resumed.max(start);
        self.before += from - start;
        if run & 1 != 0 {
            self.worker += done - from;
        } else {
            self.other += done - from;
        }
        self.after += end - done;
    }
}

// A recording remains live in slots. No Arc retention or lookup under
// scheduler locks. Only the first one-based submission slot is reported.
#[derive(Default, Clone, Copy)]
pub(super) struct Peak {
    key: usize,
    duration: Duration,
}

impl Peak {
    pub(super) fn observe(&mut self, r: &Arc<Recording>, duration: Duration) {
        if duration > self.duration {
            self.key = Arc::as_ptr(r) as usize;
            self.duration = duration;
        }
    }

    fn fields(self, slots: &[Option<Arc<Recording>>]) -> [u64; 5] {
        let mut result = [us(self.duration), 0, 0, 0, 0];
        if self.key != 0 {
            for (i, rec) in slots.iter().enumerate() {
                if let Some(r) = rec && Arc::as_ptr(r) as usize == self.key {
                    result[1] = i as u64 + 1;
                    result[2] = r.kind as u64;
                    result[3] = r.handed_words.load(Relaxed);
                    result[4] = r.chain_words.load(Relaxed);
                    break;
                }
            }
        }
        result
    }
}

#[derive(Default)]
pub(super) struct Batch {
    pub(super) promote: Duration,
    pub(super) wake: usize,
    pub(super) claim: Duration,
    pub(super) target_lock: Duration,
    pub(super) seal: Duration,
    pub(super) spin: Duration,
    // The queue may decline an offered prefix. Only the callback is observed.
    pub(super) prefix_offered: usize,
    sleeps: Sleeps,
    streak: Peak,
    peak: Peak,
}

#[inline]
pub(super) fn begin() -> Option<Batch> {
    live().map(|_| Batch::default())
}

#[inline]
pub(super) fn start(batch: &Option<Batch>) -> Option<Instant> {
    batch.as_ref().map(|_| Instant::now())
}

fn us(time: Duration) -> u64 {
    time.as_micros() as u64
}

fn remainder(total: u64, deferred: bool, closed: u64, phases: [u64; 8]) -> u64 {
    let charged_close = if deferred { 0 } else { closed };
    phases.into_iter().fold(total.saturating_sub(charged_close), u64::saturating_sub)
}

impl Batch {
    pub(super) fn wait(
        &mut self, r: &Arc<Recording>, start: Instant, elapsed: Duration, owner: u64, notified: bool, gap: bool,
    ) {
        let Some(s) = live() else { return };
        let ns = elapsed.as_nanos() as u64;
        let from = s.ns(start);
        let w = &mut self.sleeps;
        w.timeouts += u64::from(!notified);
        w.longest = w.longest.max(ns);
        if owner != 0 { w.owned += ns; }
        if gap { w.prefix += ns; }
        let same_owner = owner != 0 && r.owner.load(Relaxed) == owner;
        w.completion(from, from + ns, r.activity.run.load(Relaxed), r.activity.done.load(Relaxed), same_owner);
        self.note_target(r, elapsed);
    }

    fn note_target(&mut self, r: &Arc<Recording>, elapsed: Duration) {
        // A 15 ms tail can span three successive five-millisecond waits.
        // Count only time waiting, even if a retry did other work between.
        let key = Arc::as_ptr(r) as usize;
        if self.streak.key != key {
            self.streak = Peak { key, duration: Duration::ZERO };
        }
        self.streak.duration += elapsed;
        self.peak.observe(r, self.streak.duration);
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    pub(super) fn complete(
        self, slots: &[Option<Arc<Recording>>], deferred: bool, began: Instant, entered: Instant,
        end: Instant, total: u64, closed: u64, send: u64, parts: &batch_wall::Parts,
        lists: usize, incomplete: usize, output_lists: usize, inline_lists: usize, inline_peak: Peak,
        waits: usize, tail_boosts: usize,
    ) {
        let Some(s) = live() else { return };
        let inline = parts.inline_ns / 1000;
        let sleep = parts.sleep_ns / 1000;
        let settle = parts.settle_ns / 1000;
        let gap = us(entered.saturating_duration_since(began)).saturating_sub(closed);
        // The existing charge already excludes the split send, and excludes
        // close plus handoff for a deferred batch. Counts within sleep are
        // overlapping subsets. Unclassified work and rounding stay in other.
        let other = remainder(total, deferred, closed, [
            inline, sleep, settle, us(self.spin), us(self.promote), us(self.claim), us(self.target_lock), us(self.seal),
        ]);
        let w = self.sleeps;
        let [ip, ix, ik, iw, ic] = inline_peak.fields(slots);
        let [wp, wx, wk, ww, wc] = self.peak.fields(slots);
        let tid = crate::host::thread_id();
        let charge = s.ns(end) / 1000;
        s.push([
            charge, tid.into(), deferred.into(),
            lists as u64, incomplete as u64, output_lists as u64, total, closed, gap,
            inline, inline_lists as u64, sleep, waits as u64, w.timeouts, w.owned / 1000,
            w.before / 1000, w.worker / 1000, w.other / 1000, w.after / 1000, w.prefix / 1000,
            settle, us(self.spin), us(self.promote), us(self.claim), us(self.target_lock),
            us(self.seal), other, self.wake as u64, tail_boosts as u64, send, self.prefix_offered as u64,
            ip, ix, ik, iw, ic, wp, wx, wk, ww, wc, w.longest / 1000, w.completions, w.held / 1000,
        ]);
        if s.costs {
            for (leg, us, slot, words) in [("wait", wp, wx, ww), ("inline", ip, ix, iw)] {
                if us < 900 || slot == 0 { continue; }
                let Some(Some(r)) = slots.get(slot as usize - 1) else { continue };
                if !r.done.load(std::sync::atomic::Ordering::Acquire) { continue; }
                // No scheduler locks or waiting. Retain only an immutable
                // snapshot of the completed recording through formatting.
                let snapshot = r.inner.try_lock().ok().and_then(|g| g.trace.clone());
                if let Some(t) = snapshot {
                    t.local_cost(entered, end, charge, tid, leg, slot, words);
                }
            }
        }
    }
}

// The host calls this immediately after its hitch markers. As in batch_wall,
// dump compact rows outside the lock. Contention never blocks the submitter.
pub(super) fn frame(now: Instant) {
    if let Some(s) = live() {
        s.flush(now);
    }
}

impl Sink {
    #[inline(never)]
    fn flush(&self, now: Instant) {
        let serial = self.serial.fetch_add(1, Relaxed) + 1;
        if serial == 1 {
            tracing::info!(columns = COLUMNS, "local thin waits v1 columns");
        }
        let mut rows = Vec::with_capacity(CAP);
        let busy = match self.rows.try_lock() {
            Ok(mut buf) => { std::mem::swap(&mut rows, &mut *buf); false }
            Err(_) => true,
        };
        let sum_us: u64 = rows.iter().map(|row| row[6]).sum();
        tracing::info!(
            serial, boundary_us = self.ns(now) / 1000, presented = crate::queue::presented(),
            count = rows.len(), sum_us, busy, lost = self.lost.load(Relaxed), lost_us = self.lost_us.load(Relaxed),
            rows = %Encoded(&rows), "local thin waits v1 frame"
        );
    }
}

struct Encoded<'a>(&'a [Row]);
impl fmt::Display for Encoded<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[")?;
        for row in self.0 {
            for (i, value) in row.iter().enumerate() {
                if i != 0 { f.write_str(",")?; }
                write!(f, "{value}")?;
            }
            f.write_str(";")?;
        }
        f.write_str("]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thin_costs_need_an_additional_exact_request_and_no_legacy_trace() {
        assert!(costs_requested(Some(OsStr::new("1")), None));
        for other in ["0", "on", "1 ", ""] {
            assert!(!costs_requested(Some(OsStr::new(other)), None));
        }
        assert!(!costs_requested(None, None));
        for old in ["1", "0", ""] {
            assert!(!costs_requested(Some(OsStr::new("1")), Some(OsStr::new(old))));
        }
    }

    #[test]
    fn local_command_time_needs_exact_request_and_no_conflicting_clock() {
        let on = OnceLock::new();
        assert!(!command_gate(false, &on, || panic!("read before approval")));
        assert!(on.get().is_none());
        assert!(command_gate(true, &on, || true));
        assert!(!command_gate(false, &on, || true));
        assert!(command_gate(true, &on, || panic!("re-read after approval")));
        for value in [None, Some(""), Some("0"), Some("true"), Some("cycles"), Some(" 1"), Some("1 ")] {
            assert!(!commands_requested(value.map(OsStr::new), |_| panic!("checked other clocks")));
        }
        let flag = Some(OsStr::new("1"));
        assert!(commands_requested(flag, |_| false));
        for other in ["VODKA_TEST_THIN_CLOCK", "VODKA_TEST_BATCH_WALL", "LARP_THIN_TRACE_MS",
            "LARP_CARD_CLOCK", "LARP_GPU_TIMING", "LARP_SHADER_PROFILES", "LARP_PSO_BIND_TRACE_US"]
        {
            assert!(!commands_requested(flag, |name| name == other));
        }
    }

    #[test]
    fn thin_trace_requires_the_exact_request_and_the_approved_wait_run() {
        for waits in [true, false] {
            for profiling in [true, false] {
                for flag in [None, Some(""), Some("0"), Some("1"), Some(" 1"), Some("1 "), Some("on")] {
                    assert_eq!(
                        requested(flag.map(OsStr::new), waits, profiling),
                        waits && !profiling && flag == Some("1"),
                    );
                }
            }
        }
        assert!(start(&None).is_none());
    }

    #[test]
    fn thin_trace_reconciles_the_same_charge_with_a_prefix_and_a_deferred_close() {
        // Raw intervals: close 200, gap 50, finish 1000 including send 300.
        let phases = [100, 200, 30, 40, 50, 60, 70, 80];
        let immediate = 1250 - 300;
        let deferred = 1000 - 300;
        let parts = phases.into_iter().sum::<u64>();
        assert_eq!(remainder(immediate, false, 200, phases), 120);
        assert_eq!(remainder(deferred, true, 200, phases), 70);
        assert_eq!(immediate, 200 + parts + remainder(immediate, false, 200, phases));
        assert_eq!(deferred, parts + remainder(deferred, true, 200, phases));
        assert_eq!(remainder(1, true, 500, [0; 8]), 1);
        assert_eq!(remainder(0, false, 0, [0; 8]), 0);
    }

    #[test]
    fn thin_trace_clips_the_final_run_and_separates_timeout_from_wakeup() {
        let mut w = Sleeps::default();
        // Worker was scheduled during this wait. Its publication precedes
        // the caller's return. A non-worker was already running on entry.
        w.completion(100, 400, (150 << 1) | 1, 350, true);
        w.completion(500, 600, 420 << 1, 570, false);
        assert_eq!((w.completions, w.before, w.worker, w.other, w.after), (2, 50, 200, 70, 80));
        // A timeout owned by one worker, a missed marker, and a stale stamp.
        w.completion(600, 700, (520 << 1) | 1, 0, true);
        w.completion(700, 800, 0, 745, false);
        w.completion(800, 900, (400 << 1) | 1, 699, false);
        assert_eq!(w.completions, 2);
        assert_eq!(w.held, 100);
        assert_eq!(w.before + w.worker + w.other + w.after + w.held, 500);
    }

    #[test]
    fn thin_trace_peak_joins_consecutive_timeouts_without_owning_or_reordering_slots() {
        let a = Arc::new(Recording::new(2));
        let b = Arc::new(Recording::new(0));
        a.handed_words.store(101, Relaxed);
        a.chain_words.store(22, Relaxed);
        let slots = [None, Some(a.clone()), Some(b.clone()), Some(a.clone())];
        let mut stats = Batch::default();
        for (r, time) in [(&a, 5), (&a, 5), (&b, 7), (&a, 4)] {
            stats.note_target(r, Duration::from_millis(time));
        }
        assert_eq!(stats.peak.fields(&slots), [10_000, 2, 2, 101, 22]);
        assert_eq!(Arc::strong_count(&a), 3);
        assert_eq!(Arc::strong_count(&b), 2);
        assert!(slots[0].is_none() && Arc::ptr_eq(slots[2].as_ref().unwrap(), &b));
        assert_eq!(a.owner.load(Relaxed), 0);
        assert!(!a.done());
    }

    #[test]
    fn thin_trace_keeps_small_rows_and_reports_contention_and_overflow() {
        let sink = Sink::new();
        let mut row: Row = [0; 44];
        row[6] = 1;
        assert_eq!(COLUMNS.split(',').count(), row.len());
        let guard = sink.rows.lock().unwrap();
        sink.push(row); // never wait on a diagnostic consumer
        drop(guard);
        for _ in 0..=CAP {
            sink.push(row);
        }
        assert_eq!(sink.lost.load(Relaxed), 2);
        assert_eq!(sink.lost_us.load(Relaxed), 2);
        let rows = sink.rows.lock().unwrap();
        assert_eq!(rows.len(), CAP);
        let encoded = Encoded(&rows[..1]).to_string();
        let fields: Vec<_> = encoded[1..encoded.len() - 2].split(',').collect();
        assert_eq!(fields.len(), row.len());
        assert_eq!(fields[6], "1");
    }
}
