//! Observation only. A title wait inside a flight can already cover its
//! last RT writer. Count how often the full flight still wins the real
//! cross-queue wait for that reason alone. No duration is implied.
use super::{Shared, Touch};
use crate::queues::{self, WHY_SHARED};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

fn enabled() -> bool {
    !cfg!(feature = "continuation")
        && crate::local_performance::combined::profiling()
        && crate::joint::rendering()
        && crate::cardzones::times()
        && queues::async_compute()
}

// Host submissions are serialized. Within a queue, (Touch::from, fence]
// intervals are disjoint. A stale mark can never qualify another flight.
// A newer writer supersedes an earlier one in the existing shared wait.
static WRITER: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static COUNTS: [[AtomicU64; 9]; 2] = [const { [const { AtomicU64::new(0) }; 9] }; 2];

#[derive(Default)]
pub(super) struct Probe {
    queue: usize,
    prior: u64,
    writer: u64,
    reader_pair: bool,
    covered: bool,
    rt_only: bool,
    target: u64,
    issued: bool,
    isolated: bool,
}

impl Probe {
    pub(super) fn begin(queue: usize, eligible: bool) -> Option<Self> {
        (eligible && enabled()).then(|| Self {
            queue,
            prior: WRITER[queues::other(queue)].load(Relaxed),
            ..Self::default()
        })
    }

    pub(super) fn pair(&mut self, t: &Touch, other: &Touch, shared: &Shared, floor: u64, fence: u64) {
        if !t.rt_read || t.rt_write || !other.rt_write {
            return;
        }
        self.reader_pair = true;
        // Only the title's existing order counts. Do not substitute a
        // completed watermark, a helper mark or a predicted signal.
        if !(other.from < self.prior && self.prior <= floor && floor < fence) {
            return;
        }
        self.covered = true;
        if shared.rt_only {
            self.rt_only = true;
            // Treat common unnamed access modes conservatively, even
            // though the scheduler only counts these held objects.
            if !shared.held {
                self.target = fence;
            }
        }
    }

    pub(super) fn dependencies(
        &mut self, shared: u64, untold: u64, waited: u64, flights: &[(u64, Option<&Touch>)],
    ) {
        if self.target == 0 || shared != self.target || shared <= waited || untold != 0
            || flights.iter().any(|(_, touch)| touch.is_none())
        {
            self.target = 0;
        }
    }

    pub(super) fn ordered(&mut self, value: u64, why: usize, issued: bool) {
        // Compute takes the maximum over title, setup, sends, shared and
        // unknown texture waits. Graphics can already be ordered or done.
        self.issued = issued && why == WHY_SHARED && value != 0 && value == self.target;
    }

    pub(super) fn before_send(&mut self, other_wait_alone: bool) {
        // Taken after the copy and relay checks, before the first list.
        self.isolated = self.issued && other_wait_alone;
    }

    pub(super) fn writer(&mut self, writes: bool, mark: u64) {
        if writes {
            self.writer = self.writer.max(mark);
        }
    }

    pub(super) fn finish(self, fence: u64) {
        // The caller uses the actual title marks, after removal of a
        // synthetic prelude mark. Unmarked writers count at the final fence.
        let early = self.writer != 0 && self.writer < fence;
        if self.writer != 0 {
            WRITER[self.queue].store(if early { self.writer } else { 0 }, Relaxed);
        }
        let flags = [
            true, self.writer != 0, early, self.reader_pair, self.covered,
            self.rt_only, self.target != 0, self.issued, self.isolated,
        ];
        for (counter, add) in COUNTS[self.queue].iter().zip(flags) {
            if add {
                counter.fetch_add(1, Relaxed);
            }
        }
    }
}

// Cumulative per submitting queue. A sample may straddle a report.
pub(super) fn report() {
    if !enabled() {
        return;
    }
    for (queue, counts) in COUNTS.iter().enumerate() {
        let [sampled, writers, early, readers, covered, rt_only, dominant, issued, isolated] =
            counts.each_ref().map(|c| c.load(Relaxed));
        tracing::info!(
            queue = queues::name(queue), sampled, writers, early, readers, covered,
            rt_only, dominant, issued, isolated, "RT writer waits v1"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{TexUse, TouchRanges, across, submission_marks};

    fn pair() -> (Touch, Touch) {
        (
            Touch { rt_read: true, ..Touch::default() },
            Touch { rt_write: true, from: 3, ..Touch::default() },
        )
    }

    fn inspect(t: &Touch, flights: &[(u64, Option<&Touch>)], prior: u64, floor: u64, waited: u64) -> Probe {
        let mut p = Probe { prior, ..Probe::default() };
        let stock = across(queues::GRAPHICS, t, flights, waited, floor, None);
        let checked = across(queues::GRAPHICS, t, flights, waited, floor, Some(&mut p));
        assert_eq!(checked, stock);
        p.ordered(checked.0, WHY_SHARED, true);
        p.before_send(true);
        p
    }

    #[test]
    fn rt_overlap_requires_a_real_title_mark_covering_every_writer() {
        let (reader, producer) = pair();
        let flights = [(8, Some(&producer))];
        let (_, marks) = submission_marks(&[4, 5, 5, 6], 8, true);
        let mut writer = Probe::default();
        for (i, writes) in [true, false, true, false].into_iter().enumerate() {
            writer.writer(writes, marks.get(i).copied().unwrap_or(8));
        }
        assert_eq!(writer.writer, 6);
        for floor in 3..=7 {
            assert_eq!(inspect(&reader, &flights, writer.writer, floor, 0).isolated, floor >= 6);
        }
        writer.writer(true, 8);
        for prior in [0, 2, 3, writer.writer, 9] {
            assert!(!inspect(&reader, &flights, prior, 7, 0).isolated);
        }
        assert!(!inspect(&reader, &[], 6, 6, 0).isolated);
        assert!(!inspect(&reader, &flights, 6, 6, 8).isolated);
        assert!(!inspect(&Touch::default(), &flights, 6, 6, 0).isolated);
        assert!(!inspect(&Touch { rt_read: true, rt_write: true, ..Touch::default() }, &flights, 6, 6, 0).isolated);
    }

    #[test]
    fn rt_overlap_rejects_other_hazards_unknowns_and_later_flights() {
        let (mut reader, mut producer) = pair();
        let flight = (8, Some(&producer));
        let later = Touch { rt_write: true, from: 8, ..Touch::default() };
        assert!(!inspect(&reader, &[flight, (10, None)], 6, 6, 0).isolated);
        assert!(!inspect(&reader, &[flight, (10, Some(&later))], 6, 6, 0).isolated);
        reader.textures.insert(1, TexUse { write: false, bracket: true });
        assert!(!inspect(&reader, &[flight], 6, 6, 0).isolated);
        producer.textures.insert(1, TexUse { write: true, bracket: false });
        assert!(!inspect(&reader, &[(8, Some(&producer))], 6, 6, 0).isolated);
        let (mut reader, mut producer) = pair();
        reader.reads.insert(9, TouchRanges::One((10, 20)));
        producer.writes.insert(9, TouchRanges::One((19, 22)));
        assert!(!inspect(&reader, &[(8, Some(&producer))], 6, 6, 0).isolated);
        producer.writes.clear();
        producer.held.insert(9);
        assert!(!inspect(&reader, &[(8, Some(&producer))], 6, 6, 0).isolated);
    }

    #[test]
    fn rt_overlap_counts_only_an_issued_wait_without_a_competing_copy_or_fetch() {
        let (reader, producer) = pair();
        let mut p = inspect(&reader, &[(8, Some(&producer))], 6, 6, 0);
        assert!(p.isolated);
        p.before_send(false);
        assert!(!p.isolated);
        for (value, reason, issued) in [
            (8, WHY_SHARED, false), (8, queues::WHY_SETUP, true), (8, queues::WHY_SEND, true),
            (8, queues::WHY_TITLE, true), (9, WHY_SHARED, true),
        ] {
            p.ordered(value, reason, issued);
            p.before_send(true);
            assert!(!p.isolated);
        }
    }
}
