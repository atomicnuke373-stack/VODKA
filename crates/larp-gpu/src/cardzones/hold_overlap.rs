//! Private, unscored queue traces. Never change a deadline, submit an
//! extra list, or infer idle time from the number of microseconds in a wait.
//! Clock pairs anchor the CPU wait edges against the queue's own timestamps.
//! Reconcile the complete stream against the independent preflip totals offline.
use std::fmt::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
pub(crate) mod timeline;

const MAX_EVENTS: usize = 2048;
const MAX_GAPS: usize = 131072;
const CHUNK: usize = 128;
static ARMED: AtomicBool = AtomicBool::new(false);
static EVENTS: Mutex<Vec<Event>> = Mutex::new(Vec::new());
static MISSED: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug)]
struct Event {
    start: u64,
    end: u64,
    gate: bool,
    native: u64,
    extra: u64,
    optional: u64,
}

fn counter() -> u64 {
    let mut tick = 0i64;
    // SAFETY: a write of one counter into a live i64.
    let ok =
        unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut tick) } != 0;
    if ok && tick > 0 { tick as u64 } else { 0 }
}

fn frequency() -> u64 {
    let mut hz = 0i64;
    // SAFETY: a write of one frequency into a live i64.
    let ok =
        unsafe { windows_sys::Win32::System::Performance::QueryPerformanceFrequency(&mut hz) } != 0;
    if ok && hz > 0 { hz as u64 } else { 0 }
}

// The first full report arms the observer only after every private
// preflip check succeeds. A later zero is a clock error, not "no wait".
#[inline]
pub(crate) fn start() -> Option<u64> {
    ARMED.load(Ordering::Acquire).then(counter)
}

#[inline]
pub(crate) fn end(begin: Option<u64>) -> Option<(u64, u64)> {
    begin.map(|t| (t, counter()))
}

// Existing wait accounting includes oversleep in the adaptive share.
// The part removable by moving a deadline excludes that late suffix.
fn optional(extra: u64, requested: std::time::Duration, late: std::time::Duration) -> u64 {
    u128::from(extra)
        .saturating_sub(late.as_micros())
        .min(requested.as_micros()) as u64
}

pub(crate) fn record(
    edge: (u64, u64),
    gate: bool,
    parts: (u64, u64),
    requested: std::time::Duration,
    late: std::time::Duration,
) {
    if parts == (0, 0) {
        return;
    }
    let item = Event {
        start: edge.0,
        end: edge.1,
        gate,
        native: parts.0,
        extra: parts.1,
        optional: optional(parts.1, requested, late),
    };
    if let Ok(mut events) = EVENTS.try_lock()
        && push(&mut events, item)
    {
        return;
    }
    MISSED.fetch_add(1, Ordering::Relaxed);
}

fn push(events: &mut Vec<Event>, e: Event) -> bool {
    if e.start == 0 || e.start >= e.end || events.len() >= MAX_EVENTS {
        return false;
    }
    events.push(e);
    true
}

#[derive(Default)]
pub(super) struct Edges {
    rows: Vec<[u64; 3]>,
    faults: u64,
}

impl Edges {
    pub(super) fn gap(&mut self, start: u64, cut: u64, end: u64) {
        if self.rows.len() >= MAX_GAPS
            || start == 0
            || start >= end
            || cut < start
            || cut > end
            || self.rows.last().is_some_and(|prior| prior[2] > start)
        {
            self.faults += 1;
            return;
        }
        self.rows.push([start, cut, end]);
    }

    fn totals(&self) -> (u64, u64) {
        self.rows.iter().fold((0, 0), |(all, unsent), &[a, c, b]| {
            (all + (b - a), unsent + (c - a))
        })
    }

    pub(super) fn publish(
        &self,
        begin: u64,
        end: u64,
        hz: u64,
        frames: u64,
        base_ok: bool,
        totals: (u64, u64),
    ) {
        let prev = ARMED.load(Ordering::Acquire);
        let mut batch = Vec::with_capacity(MAX_EVENTS);
        let cpu_hz = frequency();
        let low = counter();
        let (gpu, cpu) = crate::host::host()
            .and_then(|h| h.trace_clock_pair(crate::queues::GRAPHICS))
            .unwrap_or_default();
        let high = counter();
        if let Ok(mut previous) = EVENTS.lock() {
            std::mem::swap(&mut *previous, &mut batch);
        } else {
            MISSED.fetch_add(1, Ordering::Relaxed);
        }
        ARMED.store(true, Ordering::Release);
        let lost = MISSED.swap(0, Ordering::Relaxed);
        let ok = base_ok
            && prev
            && lost == 0
            && self.faults == 0
            && self.totals() == totals
            && cpu_hz != 0
            && low > 0
            && low <= cpu
            && cpu <= high
            && gpu >= end
            && self.rows.first().is_none_or(|r| r[0] >= begin)
            && self.rows.last().is_none_or(|r| r[2] <= end);
        let waits = batch.len();
        let gaps = self.rows.len();
        let last = self.rows.last().map_or(begin, |row| row[2]);
        let native: u128 = batch.iter().map(|v| u128::from(v.native)).sum();
        let extra: u128 = batch.iter().map(|v| u128::from(v.extra)).sum();
        let optional: u128 = batch.iter().map(|v| u128::from(v.optional)).sum();
        tracing::info!(
            "direct witness v1 begin={begin} end={end} frames={frames} hz={hz} gpu={gpu} cpu={cpu} rate={cpu_hz} low={low} high={high} waits={waits} gaps={gaps} last={last} native={native} extra={extra} optional={optional} lost={lost} faults={} ok={}",
            self.faults,
            u8::from(ok)
        );
        let mut line = String::with_capacity(7680);
        for (part, items) in batch.chunks(CHUNK).enumerate() {
            line.clear();
            for item in items {
                let Event {
                    start,
                    end,
                    gate,
                    native,
                    extra,
                    optional,
                } = *item;
                let _ = write!(
                    line,
                    " {start}:{end}:{}:{native}:{extra}:{optional}",
                    u8::from(gate)
                );
            }
            tracing::info!("direct witness waits {begin} {part}{line}");
        }
        self.write_spans(begin, "direct", &mut line);
        #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
        timeline::publish(begin, cpu_hz);
    }

    // The independently sampled compute queue has its own clock. Never
    // consume or rearm the direct queue's CPU wait stream here.
    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    pub(super) fn publish_compute(
        &self,
        begin: u64,
        end: u64,
        hz: u64,
        frames: u64,
        good: bool,
        (total, unsent): (u64, u64),
        covered: u64,
    ) {
        let rate = frequency();
        let low = counter();
        let (gpu, cpu) = crate::host::host()
            .and_then(|h| h.trace_clock_pair(crate::queues::COMPUTE))
            .unwrap_or_default();
        let high = counter();
        let ok = good && self.faults == 0 && self.totals() == (total, unsent)
            && begin != 0 && begin < end && rate != 0 && low != 0 && low <= cpu && cpu <= high
            && gpu >= end && self.rows.first().is_none_or(|r| r[0] >= begin)
            && self.rows.last().is_none_or(|r| r[2] <= end);
        let gaps = self.rows.len();
        let last = self.rows.last().map_or(begin, |r| r[2]);
        tracing::info!(
            "compute witness v1 begin={begin} end={end} frames={frames} hz={hz} gpu={gpu} cpu={cpu} rate={rate} low={low} high={high} gaps={gaps} last={last} total={total} unsent={unsent} covered={covered} faults={} ok={}",
            self.faults, u8::from(ok)
        );
        self.write_spans(begin, "compute", &mut String::with_capacity(7680));
    }

    fn write_spans(&self, begin: u64, label: &str, line: &mut String) {
        let mut prior = begin;
        for (part, group) in self.rows.chunks(CHUNK).enumerate() {
            line.clear();
            for &row in group {
                let [covered, unsent, sent] = encode(prior, row);
                let _ = write!(line, " {covered}:{unsent}:{sent}");
                prior = row[2];
            }
            tracing::info!("{label} witness spans {begin} {part}{line}");
        }
    }
}

fn encode(prior: u64, [a, c, b]: [u64; 3]) -> [u64; 3] {
    [a.saturating_sub(prior), c - a, b - c]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn witness_splits_oversleep_out_of_the_optional_part() {
        let us = std::time::Duration::from_micros;
        assert_eq!(optional(2600, us(100), us(2500)), 100);
        assert_eq!(optional(47, us(100), us(80)), 0);
        assert_eq!(optional(600, us(500), us(0)), 500);
        assert_eq!(optional(1650, us(2000), us(100)), 1550);
        assert_eq!(optional(43, us(0), us(26)), 0);
    }

    #[test]
    fn witness_edges_keep_gaps_and_unsent_exact() {
        let mut edges = Edges::default();
        edges.gap(100, 130, 145);
        edges.gap(145, 145, 147);
        edges.gap(160, 162, 162);
        assert_eq!(edges.faults, 0);
        assert_eq!(edges.totals(), (49, 32));
        let mut prev = 90;
        for (row, expected) in edges.rows.iter().zip([[10, 30, 15], [0, 0, 2], [13, 2, 0]]) {
            let coded = encode(prev, *row);
            assert_eq!(coded, expected);
            prev += coded.iter().sum::<u64>();
            assert_eq!(prev, row[2]);
        }
    }

    #[test]
    fn witness_rejects_overlap_zero_and_wrong_cut() {
        let mut edges = Edges::default();
        edges.gap(100, 115, 130);
        for [a, c, b] in [
            [0, 1, 2],
            [129, 135, 140],
            [130, 130, 130],
            [140, 139, 141],
            [140, 143, 142],
        ] {
            edges.gap(a, c, b);
        }
        assert_eq!(edges.faults, 5);
        assert_eq!(edges.totals(), (30, 15));
        edges.rows.resize(MAX_GAPS, [100, 115, 130]);
        edges.gap(130, 135, 140);
        assert_eq!(edges.faults, 6);
        assert_eq!(edges.rows.len(), MAX_GAPS);
    }

    #[test]
    fn witness_wait_bounds_and_capacity_are_strict() {
        let e = Event {
            start: 100,
            end: 200,
            gate: true,
            native: 3,
            extra: 11,
            optional: 10,
        };
        let mut waits = Vec::new();
        for (start, end) in [(0, 1), (10, 10), (11, 10)] {
            assert!(!push(&mut waits, Event { start, end, ..e }));
        }
        assert!(push(&mut waits, e));
        assert_eq!(waits[0].native + waits[0].extra, 14);
        waits.resize(MAX_EVENTS, e);
        assert!(!push(&mut waits, e));
        assert_eq!(waits.len(), MAX_EVENTS);
    }
}
