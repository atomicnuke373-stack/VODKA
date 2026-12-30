//! One nonblocking hint for an empty, already budgeted worker buffer.
//! A hint owns neither the worker nor the allocation. Only an exact match
//! under the donor lock can move, and a worker keeps its last spare.

use super::{SPARE_BYTES, Spares};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Weak};

const COUNT: usize = 64;
type Pool = Arc<Mutex<Spares>>;

struct Offer {
    capacity: usize,
    generation: u64,
    owner: Weak<Mutex<Spares>>,
}

struct Slot {
    // A cheap negative hint. Only offer under the lock is authoritative.
    size: AtomicUsize,
    offer: Mutex<Option<Offer>>,
}

impl Slot {
    const fn new() -> Self {
        Self { size: AtomicUsize::new(0), offer: Mutex::new(None) }
    }

    fn post(&self, pool: &Pool, capacity: usize, generation: u64) {
        let Ok(mut slot) = self.offer.try_lock() else { return };
        if slot.as_ref().is_some_and(|old| {
            old.capacity == capacity && old.generation == generation && old.owner.as_ptr() == Arc::as_ptr(pool)
        }) {
            return;
        }
        *slot = Some(Offer { capacity, generation, owner: Arc::downgrade(pool) });
        self.size.store(capacity, Relaxed);
        #[cfg(feature = "diagnostics")]
        larp_gpu::trial_counts::SP_POST.add(1);
    }

    fn take(&self, local: &Pool, size: usize, generation: u64, current: impl Fn() -> bool) -> Option<Vec<u8>> {
        if self.size.load(Relaxed) != size || !current() { return None; }
        let candidate = {
            let Ok(mut entry) = self.offer.try_lock() else {
                #[cfg(feature = "diagnostics")]
                larp_gpu::trial_counts::SP_BUSY.add(1);
                return None;
            };
            let hint = entry.as_ref()?;
            if hint.capacity != size || hint.generation != generation || hint.owner.as_ptr() == Arc::as_ptr(local) {
                return None;
            }
            self.size.store(0, Relaxed);
            entry.take()?
        };
        // The slot and local pool are unlocked before accessing another
        // worker. No memory or file content is referenced by the hint.
        #[cfg(feature = "diagnostics")]
        larp_gpu::trial_counts::SP_CHECK.add(1);
        let donor = candidate.owner.upgrade()?;
        let Ok(mut pool) = donor.try_lock() else {
            #[cfg(feature = "diagnostics")]
            larp_gpu::trial_counts::SP_BUSY.add(1);
            return None;
        };
        if !current() || pool.idle.len() < 2 || pool.bytes < size { return None; }
        let fits = |data: &Vec<u8>| data.is_empty() && data.capacity() == size;
        let pos = pool.idle.iter().position(fits)?;
        let data = pool.idle.remove(pos);
        pool.bytes -= data.capacity();
        if !current() {
            // A concurrent pressure sweep should release this spare too.
            drop(pool);
            drop(data);
            return None;
        }
        if pool.idle.len() > 1 && pool.idle.iter().any(fits) {
            self.post(&donor, size, generation);
        }
        drop(pool);
        #[cfg(feature = "diagnostics")]
        {
            larp_gpu::trial_counts::SP_TAKE.add(1);
            larp_gpu::trial_counts::SP_BYTES.add(data.capacity() as u64);
        }
        Some(data)
    }
}

static OFFERS: [Slot; COUNT] = [const { Slot::new() }; COUNT];

fn index(bytes: usize) -> usize {
    ((bytes as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (64 - COUNT.ilog2())) as usize
}

fn eligible(size: usize, limit: usize, minimum: usize) -> bool {
    (minimum..=limit.min(SPARE_BYTES)).contains(&size)
}

// The caller holds its own pool lock. Always apply the existing count,
// capacity, eviction and clearing rules before publishing an offer.
pub(super) fn give(
    owner: &Pool, pool: &mut Spares, data: Vec<u8>, generation: u64, minimum: usize,
) {
    let bytes = data.capacity();
    pool.put(data);
    if !(1..=SPARE_BYTES).contains(&bytes) || pool.idle.len() < 2 { return; }
    if pool.idle.len() == 2 {
        let prior = pool.idle[0].capacity();
        if prior != bytes && prior >= minimum {
            OFFERS[index(prior)].post(owner, prior, generation);
        }
    }
    if bytes >= minimum {
        OFFERS[index(bytes)].post(owner, bytes, generation);
    }
}

pub(super) fn borrow(size: usize, limit: usize, generation: u64, minimum: usize) -> Option<Vec<u8>> {
    if !eligible(size, limit, minimum) { return None; }
    super::SPARES.with(|local| OFFERS[index(size)].take(local, size, generation, || {
        super::RELEASES.load(Relaxed) == generation && !super::under_pressure()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{RELEASES, inflate_reserved, keep_spares, release_spares, reuse, tests::alone_with_env};

    fn pool(sizes: &[usize]) -> Pool {
        let mut idle = Spares::new();
        for &size in sizes {
            idle.put(Vec::with_capacity(size));
        }
        Arc::new(Mutex::new(idle))
    }

    fn capacities(owner: &Pool) -> Vec<usize> {
        let pool = owner.lock().unwrap();
        let caps = pool.idle.iter().map(Vec::capacity).collect::<Vec<_>>();
        assert_eq!(pool.bytes, caps.iter().sum::<usize>());
        caps
    }

    #[test]
    fn workers_respect_the_exact_minimum_and_both_capacity_limits() {
        use reuse::Mode;
        assert_eq!(Mode::Both.loan_minimum(), None);
        for (mode, min) in [(Mode::Workers, 128 << 10), (Mode::Workers64, 64 << 10)] {
            assert_eq!(mode.loan_minimum(), Some(min));
            assert!(!eligible(min - 1, SPARE_BYTES, min));
            assert!(!eligible(min, min - 1, min));
            assert!(eligible(min, min, min));
            assert!(eligible(SPARE_BYTES, usize::MAX, min));
            assert!(!eligible(SPARE_BYTES + 1, usize::MAX, min));
            assert!(!eligible(usize::MAX, usize::MAX, min));
        }
    }

    #[test]
    fn offers_exclude_the_owner_other_sizes_and_old_generations() {
        let slot = Slot::new();
        let a = pool(&[128, 133, 128, 128]);
        let b = pool(&[]);
        let first = a.lock().unwrap().idle[0].as_ptr();
        slot.post(&a, 128, 9);
        assert!(slot.take(&a, 128, 9, || true).is_none());
        assert!(slot.take(&b, 128, 10, || true).is_none());
        let collision = (129..10000).find(|&n| index(n) == index(128)).unwrap();
        assert!(slot.take(&b, collision, 9, || true).is_none());
        assert_eq!(capacities(&a), [128, 133, 128, 128]);
        let won = slot.take(&b, 128, 9, || true).unwrap();
        assert_eq!(won.as_ptr(), first);
        assert!(won.is_empty());
        for _ in 0..2 {
            assert!(slot.take(&b, 128, 9, || true).is_some());
        }
        assert_eq!(capacities(&a), [133]);
        assert!(capacities(&b).is_empty());
        slot.post(&a, 133, 9);
        assert!(slot.take(&b, 133, 9, || true).is_none());
        assert_eq!(capacities(&a), [133]);
    }

    #[test]
    fn stale_or_busy_offers_never_wait_or_keep_a_worker_alive() {
        let slot = Slot::new();
        let a = pool(&[32, 64]);
        let b = pool(&[]);
        slot.post(&a, 64, 1);
        {
            let _lock = slot.offer.lock().unwrap();
            slot.post(&b, 32, 1);
            assert!(slot.take(&b, 64, 1, || true).is_none());
        }
        {
            let _lock = a.lock().unwrap();
            assert!(slot.take(&b, 64, 1, || true).is_none());
        }
        assert_eq!(capacities(&a), [32, 64]);
        slot.post(&a, 64, 1);
        let weak = Arc::downgrade(&a);
        drop(a);
        assert!(weak.upgrade().is_none());
        assert!(slot.take(&b, 64, 1, || true).is_none());
    }

    #[test]
    fn retained_prefixes_and_near_sizes_stay_with_the_donor() {
        let slot = Slot::new();
        let a = pool(&[129, 132]);
        let b = pool(&[]);
        a.lock().unwrap().put_with(vec![0x7b; 128], true);
        slot.post(&a, 128, 3);
        assert!(slot.take(&b, 128, 3, || true).is_none());
        assert_eq!(capacities(&a), [129, 132, 128]);
        assert_eq!(a.lock().unwrap().idle[2], [0x7b; 128]);
    }

    #[test]
    fn pressure_before_or_during_transfer_cannot_revive_a_swept_spare() {
        for stop in 1..=3 {
            let slot = Slot::new();
            let a = pool(&[64, 128]);
            let b = pool(&[]);
            slot.post(&a, 128, 3);
            let count = std::cell::Cell::new(0);
            assert!(slot.take(&b, 128, 3, || {
                count.set(count.get() + 1);
                count.get() != stop
            }).is_none());
            assert_eq!(count.get(), stop);
            assert_eq!(capacities(&a), if stop == 3 { vec![64] } else { vec![64, 128] });
        }
    }

    #[test]
    fn concurrent_consumers_can_only_move_a_spare_once() {
        let slot = Slot::new();
        let a = pool(&[128, 128]);
        let b = pool(&[]);
        slot.post(&a, 128, 2);
        std::thread::scope(|scope| {
            let jobs = (0..8).map(|_| {
                scope.spawn(|| slot.take(&b, 128, 2, || true))
            }).collect::<Vec<_>>();
            let won = jobs.into_iter().filter_map(|job| job.join().unwrap()).collect::<Vec<_>>();
            assert_eq!(won.len(), 1);
            assert_eq!(won[0].capacity(), 128);
        });
        assert_eq!(capacities(&a), [128]);
    }

    #[test]
    fn worker_handoff_decodes_only_the_new_prefix_and_obeys_release() {
        if !alone_with_env("LARP_TEST_SPARE_TRANSFER", &[
            ("LARP_NO_MODS", "1"), ("LARP_INFLATE_REUSE", "workers"),
        ]) { return; }
        if cfg!(feature = "continuation") {
            assert_eq!(reuse::mode(), reuse::Mode::Off);
            return;
        }
        const SIZE: usize = 128 << 10;
        assert_eq!(reuse::mode().loan_minimum(), Some(SIZE));
        let epoch = RELEASES.load(Relaxed);
        let spare = vec![0xa5u8; SIZE];
        let ptr = spare.as_ptr() as usize;
        keep_spares(epoch, [spare, Vec::with_capacity(8192)].into_iter());
        std::thread::spawn(move || {
            let mut data = borrow(SIZE, SIZE, epoch, SIZE).expect("worker spare");
            assert!(data.is_empty());
            assert_eq!(data.as_ptr() as usize, ptr);
            let input = vec![0x42u8; 4093];
            let mut packed = vec![0; zlib_rs::compress_bound(input.len())];
            let (stream, code) = zlib_rs::compress_slice(&mut packed, &input, Default::default());
            assert_eq!(code, zlib_rs::ReturnCode::Ok);
            assert_eq!(inflate_reserved(stream, &mut data, SIZE, false).unwrap(), input.len());
            assert_eq!(data, input);
        }).join().unwrap();
        super::super::SPARES.with(|owner| assert_eq!(capacities(owner), [8192]));
        keep_spares(epoch, std::iter::once(Vec::with_capacity(SIZE)));
        assert_eq!(release_spares(), SIZE + 8192);
        std::thread::spawn(move || {
            assert!(borrow(SIZE, SIZE, epoch, SIZE).is_none());
            assert!(borrow(SIZE, SIZE, RELEASES.load(Relaxed), SIZE).is_none());
        }).join().unwrap();
    }
}
