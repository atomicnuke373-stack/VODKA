//! Return part of a release batch's byte charge after destructors complete.
//! The existing queue still makes every admission and owns each whole batch.
//! Only scratch chunks and constant slabs use this wrapper.
use super::{Chunk, ID3D12Resource, TrimPressure, bind_pressure, release_batches, release_queue};
use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const STEP: u64 = 4 << 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Off,
    Staged,
    Busy,
}

struct Batch<T> {
    items: Vec<(T, u64)>,
    mode: Mode,
}

pub(super) fn submit<T: Send + 'static>(items: Vec<(T, u64)>, bytes: u64) {
    if items.len() > 1 && bytes > STEP && bytes <= super::RELEASE_PENDING_MOST {
        let mode = super::upload_holds::mode().release;
        if mode != Mode::Off {
            release_batches(release_queue(), [(Batch { items, mode }, bytes)]);
            return;
        }
    }
    super::release_later(items, bytes);
}

// Only the worker opens a queued batch. Refusal, a disconnected channel or
// a release inside a deferred scope drops an ordinary owner with no refund.
pub(super) fn settle(
    mut gone: Box<dyn Any + Send>, bytes: u64, most: u64,
    pending: &AtomicU64, stopped: &AtomicBool,
) -> (Box<dyn Any + Send>, u64) {
    let mut due = bytes;
    if bytes > STEP && bytes <= most {
        if let Some(batch) = gone.downcast_mut::<Batch<Chunk>>() {
            due = consume(batch, bytes, most, pending, stopped, bind_pressure);
        } else if let Some(batch) = gone.downcast_mut::<Batch<ID3D12Resource>>() {
            due = consume(batch, bytes, most, pending, stopped, bind_pressure);
        }
    }
    (gone, due)
}

fn consume<T>(
    batch: &mut Batch<T>, bytes: u64, most: u64,
    pending: &AtomicU64, stopped: &AtomicBool, pressure: impl Fn() -> TrimPressure,
) -> u64 {
    if batch.mode == Mode::Off || batch.items.len() < 2 || bytes <= STEP || bytes > most {
        return bytes;
    }
    #[cfg(feature = "diagnostics")]
    crate::trial_counts::RQ_CHECKED.add(1);
    // Count only the exact sizes charged by the sender, including any
    // returns made in the same sweep. Never refund an untrusted prefix.
    let total = batch.items.iter().try_fold(0u64, |sum, (_, n)| {
        if *n == 0 { None } else { sum.checked_add(*n) }
    });
    if total != Some(bytes) || pending.load(Ordering::Acquire) < bytes {
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::RQ_MISMATCH.add(1);
        return bytes;
    }

    let mut due = bytes;
    let mut completed = 0u64;
    let mut paused = false;
    let mut items = std::mem::take(&mut batch.items).into_iter();
    while !items.as_slice().is_empty() {
        if stopped.load(Ordering::Acquire) {
            // Same failing-device policy as the outer worker.
            std::mem::forget(items);
            return due;
        }
        let Some((resource, size)) = items.next() else { break };
        drop(resource);
        completed += size;
        // The last charge always belongs to the caller's final subtraction.
        if paused || completed < STEP || items.as_slice().is_empty() || stopped.load(Ordering::Acquire) {
            continue;
        }
        if pressure() != TrimPressure::Calm {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::RQ_PRESSURE.add(1);
            // Keep all remaining bytes charged through the final drop.
            paused = true;
            continue;
        }
        if batch.mode == Mode::Busy && pending.load(Ordering::Acquire) < most / 2 {
            continue;
        }
        pending.fetch_sub(completed, Ordering::Release);
        #[cfg(feature = "diagnostics")]
        {
            use crate::trial_counts as c;
            if due == bytes { c::RQ_BATCHES.add(1); }
            c::RQ_STEPS.add(1);
            c::RQ_BYTES.add(completed);
        }
        due -= completed;
        completed = 0;
    }
    due
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{ReleaseQueue, ReleaseScope, RELEASE_PENDING_MOST};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    const LIMIT: u64 = RELEASE_PENDING_MOST;
    const CALM: fn() -> TrimPressure = || TrimPressure::Calm;

    fn numbers(mode: Mode, sizes: &[u64]) -> Batch<usize> {
        Batch { mode, items: sizes.iter().copied().enumerate().collect() }
    }

    #[test]
    fn only_charged_groups_can_return_partial_credit() {
        let stop = AtomicBool::new(false);
        for (mode, sizes, bytes, charge) in [
            (Mode::Off, vec![STEP; 2], STEP * 2, STEP * 2),
            (Mode::Staged, vec![STEP; 2], STEP * 2, STEP),
            (Mode::Staged, vec![STEP; 2], STEP * 3, STEP * 3),
            (Mode::Staged, vec![STEP; 2], STEP + 1, STEP + 1),
            (Mode::Staged, vec![STEP / 2; 2], STEP, STEP),
            (Mode::Staged, vec![STEP * 2], STEP * 2, STEP * 2),
            (Mode::Staged, vec![LIMIT; 2], LIMIT * 2, LIMIT * 2),
            (Mode::Staged, vec![STEP, 0, STEP], STEP * 2, STEP * 2),
            (Mode::Staged, vec![u64::MAX, STEP], STEP * 2, STEP * 2),
        ] {
            let mut group = numbers(mode, &sizes);
            let pending = AtomicU64::new(charge);
            let due = consume(&mut group, bytes, LIMIT, &pending, &stop, CALM);
            assert_eq!((due, pending.load(Ordering::Acquire)), (bytes, charge));
            assert_eq!(group.items.len(), sizes.len());
        }
    }

    #[test]
    fn first_credit_waits_for_the_destructor_and_the_last_for_the_outer_worker() {
        struct Gate(mpsc::Sender<()>, mpsc::Receiver<()>);
        impl Drop for Gate {
            fn drop(&mut self) {
                let _ = self.0.send(());
                let _ = self.1.recv_timeout(Duration::from_secs(10));
            }
        }
        let pending = AtomicU64::new(STEP * 3);
        let stop = AtomicBool::new(false);
        let (mut gates, mut handles) = (Vec::new(), Vec::new());
        for _ in 0..3 {
            let (tx, rx) = mpsc::channel();
            let (go, wait) = mpsc::channel();
            gates.push((Gate(tx, wait), STEP));
            handles.push((rx, go));
        }
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                let mut batch = Batch { items: gates, mode: Mode::Staged };
                consume(&mut batch, STEP * 3, LIMIT, &pending, &stop, CALM)
            });
            let mut seen = Vec::new();
            for (rx, go) in handles {
                rx.recv_timeout(Duration::from_secs(10)).unwrap();
                seen.push(pending.load(Ordering::Acquire));
                go.send(()).unwrap();
            }
            assert_eq!(worker.join().unwrap(), STEP);
            assert_eq!(seen, [3 * STEP, 2 * STEP, STEP]);
        });
        assert_eq!(pending.fetch_sub(STEP, Ordering::Release), STEP);
    }

    #[test]
    fn the_busy_arm_checks_live_headroom_and_never_spends_another_batch() {
        for (mode, ahead, expected) in [
            (Mode::Busy, 0, 3 * STEP),
            (Mode::Busy, LIMIT / 2 - 3 * STEP, 2 * STEP),
            (Mode::Busy, LIMIT / 2, STEP),
            (Mode::Staged, 0, STEP),
        ] {
            let mut batch = numbers(mode, &[STEP; 3]);
            let stop = AtomicBool::new(false);
            let pending = AtomicU64::new(ahead + 3 * STEP);
            let due = consume(&mut batch, 3 * STEP, LIMIT, &pending, &stop, CALM);
            assert_eq!(due, expected);
            assert_eq!(pending.fetch_sub(due, Ordering::Release), ahead + due);
            assert_eq!(pending.load(Ordering::Acquire), ahead);
        }
    }

    #[test]
    fn pressure_stops_subsequent_credits_even_if_the_next_sample_is_calm() {
        for pressure in [TrimPressure::Target, TrimPressure::OverBudget] {
            for delay in 0..3 {
                let mut batch = numbers(Mode::Staged, &[STEP; 5]);
                let pending = AtomicU64::new(5 * STEP);
                let sample = std::cell::Cell::new(0);
                let due = consume(&mut batch, 5 * STEP, LIMIT, &pending, &AtomicBool::new(false), || {
                    let i = sample.get();
                    sample.set(i + 1);
                    if i == delay { pressure } else { TrimPressure::Calm }
                });
                assert_eq!(due, (5 - delay) * STEP);
                assert_eq!(pending.load(Ordering::Acquire), due);
                assert_eq!(sample.get(), delay + 1);
                assert!(batch.items.is_empty());
            }
        }
    }

    #[test]
    fn uneven_returns_drop_once_in_order_and_preserve_reentrant_charges() {
        struct Probe<'a>(&'a AtomicU64, &'a Mutex<Vec<(u64, u64)>>, u64);
        impl Drop for Probe<'_> {
            fn drop(&mut self) {
                let before = self.0.fetch_add(1, Ordering::AcqRel);
                self.1.lock().unwrap().push((self.2, before));
            }
        }
        let sizes = [STEP / 4, 3 * STEP / 4, STEP / 2, STEP, 1];
        let sum = sizes.iter().sum::<u64>();
        let pending = AtomicU64::new(sum + 11);
        let log = Mutex::new(Vec::new());
        let items = sizes.into_iter().enumerate().map(|(i, n)| (Probe(&pending, &log, i as u64), n)).collect();
        let mut batch = Batch { items, mode: Mode::Staged };
        let due = consume(&mut batch, sum, LIMIT, &pending, &AtomicBool::new(false), CALM);
        assert_eq!(due, 1);
        assert_eq!(pending.fetch_sub(due, Ordering::Release), 17);
        assert_eq!(*log.lock().unwrap(), [
            (0, sum + 11), (1, sum + 12), (2, sum + 13 - STEP),
            (3, sum + 14 - STEP), (4, 16),
        ]);
    }

    #[test]
    fn a_rejected_batch_never_refunds_and_waits_for_the_outer_release_scope() {
        struct Probe(Arc<AtomicU64>);
        impl Drop for Probe {
            fn drop(&mut self) { self.0.fetch_add(1, Ordering::Relaxed); }
        }
        for connected in [false, true] {
            let (tx, rx) = mpsc::sync_channel(1);
            let pending = Box::leak(Box::new(AtomicU64::new(0)));
            let queue = ReleaseQueue { batches: tx, pending, most: LIMIT,
                stopped: Box::leak(Box::new(AtomicBool::new(false))) };
            let held = Arc::new(AtomicU64::new(0));
            let mut receiver = Some(rx);
            if connected { assert!(queue.offer(9u8, 1).is_none()); } else { drop(receiver.take()); }
            let baseline = pending.load(Ordering::Acquire);
            {
                let _outer = ReleaseScope::enter();
                let items = (0..3).map(|_| (Probe(held.clone()), STEP)).collect();
                let batch = Batch { items, mode: Mode::Staged };
                release_batches(Some(&queue), [(batch, 3 * STEP)]);
                assert_eq!(held.load(Ordering::Relaxed), 0);
                assert_eq!(pending.load(Ordering::Acquire), baseline);
            }
            assert_eq!(held.load(Ordering::Relaxed), 3);
            if let Some(rx) = receiver {
                assert_eq!(rx.try_recv().unwrap().1, 1);
                assert!(rx.try_recv().is_err());
            }
        }
    }

    #[test]
    fn unrelated_owners_and_single_returns_keep_their_original_charge() {
        let pending = AtomicU64::new(STEP * 2);
        let original = vec![(123u32, STEP), (456, STEP)];
        let (same, due) = settle(Box::new(original.clone()), STEP * 2, LIMIT, &pending, &AtomicBool::new(false));
        assert_eq!(due, STEP * 2);
        assert_eq!(pending.load(Ordering::Acquire), STEP * 2);
        assert_eq!(*same.downcast::<Vec<(u32, u64)>>().unwrap(), original);
    }

    #[test]
    fn the_credit_path_stops_dropping_after_a_device_failure() {
        struct Stop(&'static AtomicU64, &'static AtomicBool);
        impl Drop for Stop {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
                self.1.store(true, Ordering::Release);
            }
        }
        let stop: &'static AtomicBool = Box::leak(Box::new(AtomicBool::new(false)));
        let count: &'static AtomicU64 = Box::leak(Box::new(AtomicU64::new(0)));
        let items = (0..3).map(|_| (Stop(count, stop), STEP)).collect();
        let mut batch = Batch { items, mode: Mode::Staged };
        let pending = AtomicU64::new(3 * STEP);
        assert_eq!(consume(&mut batch, 3 * STEP, LIMIT, &pending, stop, CALM), 3 * STEP);
        assert_eq!(count.load(Ordering::Relaxed), 1);
        assert_eq!(pending.load(Ordering::Acquire), 3 * STEP);
    }

    #[test]
    #[ignore = "requires the Windows software adapter"]
    fn warp_checks_both_typed_release_batches() {
        use crate::device_test::{warp, warp_heap_buffer};
        use windows::Win32::Graphics::Direct3D12::D3D12_HEAP_TYPE_UPLOAD;
        let device = warp().expect("WARP device required");
        let stop = AtomicBool::new(false);
        for scratch in [true, false] {
            let mut raw = Vec::new();
            let mut chunks = Vec::new();
            // No command lists, mappings or GPU work. Exercise only retirement.
            for _ in 0..3 {
                let buffer = warp_heap_buffer(&device, STEP, D3D12_HEAP_TYPE_UPLOAD).unwrap();
                if scratch {
                    chunks.push((Chunk { buffer, data: 0, gpu: 0, card: false }, STEP));
                } else {
                    raw.push((buffer, STEP));
                }
            }
            let owner: Box<dyn Any + Send> = if scratch {
                Box::new(Batch { items: chunks, mode: Mode::Staged })
            } else {
                Box::new(Batch { items: raw, mode: Mode::Staged })
            };
            assert!(bind_pressure() == TrimPressure::Calm);
            let pending = AtomicU64::new(3 * STEP);
            let (gone, due) = settle(owner, 3 * STEP, LIMIT, &pending, &stop);
            drop(gone);
            assert_eq!(due, STEP);
            assert_eq!(pending.fetch_sub(due, Ordering::Release), STEP);
        }
        eprintln!("WARP verified staged release for three scratch and three constant buffers");
    }
}
