//! Unscored CPU spans for the same direct and compute queue trace.
//! Tick edges use the performance counter used by both queue clock pairs.
//! Intervals are inclusive of nested work. They are never additive: e.g.
//! finishing command lists may include a complete prefix submission.
use std::fmt::Write;
use std::sync::{Mutex, atomic::{AtomicU64, Ordering}};

// Recording, simulation, presentation and submission use independent bins.
// Never wait on another writer while the host holds a submission lock.
const BINS: usize = 11;
const MAX: usize = 4096;
const CHUNK: usize = 96;
static MINIMUM: AtomicU64 = AtomicU64::new(0);
static ROWS: [Mutex<Vec<Row>>; BINS] = [const { Mutex::new(Vec::new()) }; BINS];
static LOST: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
pub(crate) enum Phase {
    Finish,
    DriverSleep,
    Present,
    Enter(usize),
    Plan(usize),
    Prepare(usize),
    Send(usize),
}

impl Phase {
    fn code(self) -> Option<usize> {
        use crate::queues::{GRAPHICS, COMPUTE};
        let (base, queue) = match self {
            Self::Finish => return Some(0),
            Self::DriverSleep => return Some(1),
            Self::Present => return Some(2),
            Self::Enter(q) => (3, q),
            Self::Plan(q) => (5, q),
            Self::Prepare(q) => (7, q),
            Self::Send(q) => (9, q),
        };
        match queue {
            GRAPHICS => Some(base),
            COMPUTE => Some(base + 1),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct Row {
    code: usize,
    start: u64,
    end: u64,
}

fn sample(start: u64, end: u64, min: u64, phase: Phase) -> Result<Option<Row>, ()> {
    if start == 0 || end < start || min == 0 {
        return Err(());
    }
    let code = phase.code().ok_or(())?;
    Ok((end - start >= min).then_some(Row { code, start, end }))
}

// No counter reads, environment access or locking outside this trace.
pub(crate) struct Edge {
    start: u64,
    min: u64,
}

#[inline]
pub(crate) fn open() -> Option<Edge> {
    let min = MINIMUM.load(Ordering::Acquire);
    (min != 0).then(|| Edge { start: super::counter(), min })
}

#[inline]
fn append(slot: &Mutex<Vec<Row>>, row: Row) -> bool {
    if let Ok(mut rows) = slot.try_lock() && rows.len() < MAX {
        rows.push(row);
        return true;
    }
    false
}

impl Edge {
    // Close each phase at the next one's start. Avoid counting the time
    // used to emit diagnostic rows by emitting only after a batch swap.
    pub(crate) fn step(&mut self, phase: Phase) {
        let end = super::counter();
        let start = std::mem::replace(&mut self.start, end);
        match sample(start, end, self.min, phase) {
            Ok(None) => return,
            Ok(Some(row)) if append(&ROWS[row.code], row) => return,
            _ => {}
        }
        LOST.fetch_add(1, Ordering::Relaxed);
    }
}

fn minimum(hz: u64, profile: bool, rendering: bool) -> u64 {
    // Retain phases of at least 250 microseconds, including across reports.
    if profile && rendering { hz.div_ceil(4000) } else { 0 }
}

pub(super) fn publish(begin: u64, hz: u64) {
    let min = minimum(hz, crate::local_performance::combined::profiling(), crate::joint::rendering());
    if min == 0 {
        MINIMUM.store(0, Ordering::Release);
        return;
    }
    let mut parts: [_; BINS] = std::array::from_fn(|_| Vec::with_capacity(MAX));
    let low = super::counter();
    for (slot, part) in ROWS.iter().zip(&mut parts) {
        if let Ok(mut rows) = slot.lock() {
            std::mem::swap(&mut *rows, part);
        } else {
            LOST.fetch_add(1, Ordering::Relaxed);
        }
    }
    let high = super::counter();
    let previous = MINIMUM.swap(min, Ordering::AcqRel);
    // A writer can straddle a batch boundary. Loss invalidates the run.
    let lost = LOST.load(Ordering::Relaxed);
    let batch: Vec<_> = parts.into_iter().flatten().collect();
    let count = batch.len();
    let ok = previous == min && low > 0 && low <= high && lost == 0;
    tracing::info!(
        "host phases v1 begin={begin} rate={hz} min={min} low={low} high={high} count={count} lost={lost} ok={}",
        u8::from(ok)
    );
    let mut line = String::with_capacity(5200);
    for (part, rows) in batch.chunks(CHUNK).enumerate() {
        line.clear();
        for &Row { code, start, end } in rows {
            let _ = write!(line, " {code}:{start}:{end}");
        }
        tracing::info!("host phases rows {begin} {part}{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queues::{GRAPHICS, COMPUTE};

    #[test]
    fn host_phases_inactive_except_in_an_armed_private_profile() {
        assert!(open().is_none());
        assert_eq!(minimum(0, true, true), 0);
        assert_eq!(minimum(10_000_000, true, false), 0);
        assert_eq!(minimum(10_000_000, false, true), 0);
        assert_eq!(minimum(10_000_001, true, true), 2501);
        assert_eq!(minimum(10_000_000, true, true), 2500);
    }

    #[test]
    fn host_phases_thresholds_and_invalid_edges_cannot_create_time() {
        assert!(matches!(sample(1, 2500, 2500, Phase::Finish), Ok(None)));
        assert!(matches!(sample(1, 2501, 2500, Phase::Finish),
            Ok(Some(Row { code: 0, start: 1, end: 2501 }))));
        assert!(sample(0, 5000, 2500, Phase::Present).is_err());
        assert!(sample(5000, 9, 2500, Phase::DriverSleep).is_err());
        assert!(sample(1, u64::MAX, 2500, Phase::Prepare(usize::MAX)).is_err());
        assert!(sample(1, 2, 0, Phase::Prepare(COMPUTE)).is_err());
    }

    #[test]
    fn host_phases_reject_contended_and_full_slots_without_overwriting() {
        let row = Row { code: 0, start: 3, end: 11 };
        let slot = Mutex::new(Vec::with_capacity(MAX));
        let held = slot.lock().unwrap();
        assert!(!append(&slot, row));
        drop(held);
        assert!(append(&slot, row));
        slot.lock().unwrap().resize(MAX, row);
        assert!(!append(&slot, Row { end: 99, ..row }));
        let seen = slot.lock().unwrap();
        assert_eq!(seen.len(), MAX);
        assert!(seen.iter().all(|v| v.end == 11));
    }

    #[test]
    fn host_phases_record_both_host_queues_separately() {
        use Phase::*;
        let phases: [_; BINS] = [Finish, DriverSleep, Present, Enter(GRAPHICS), Enter(COMPUTE), Plan(GRAPHICS),
            Plan(COMPUTE), Prepare(GRAPHICS), Prepare(COMPUTE), Send(GRAPHICS), Send(COMPUTE)];
        for (index, phase) in phases.into_iter().enumerate() {
            assert_eq!(phase.code(), Some(index));
        }
    }
}
