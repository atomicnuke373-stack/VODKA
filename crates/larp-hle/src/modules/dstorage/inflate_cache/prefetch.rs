//! Private overlap trial. Predict a completed duplicate from existing cache
//! publications, never issue a second file request or speculate on guest memory.
use super::{Key, Lookup, MAX_RECORD_BYTES, Miss, Request, Shard, Source, ZLIB, ZlibReclaim};
use std::sync::atomic::{
    AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex};

// A change is only a reason to try the ordinary full-key lookup. Collisions
// and wraparound can at worst add one lookup or lose an opportunity.
const SLOTS: usize = 2048;
static PUBLISHED: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];

fn slot(offset: u64, compressed: u32, decoded: u32) -> usize {
    let value = offset ^ u64::from(compressed).rotate_left(19) ^ u64::from(decoded).rotate_left(43);
    (value.wrapping_mul(0x9e3779b97f4a7c15) >> (64 - SLOTS.ilog2())) as usize
}

#[inline]
pub(super) fn enabled() -> bool {
    #[cfg(test)]
    if super::tests::replay27::armed() {
        return true;
    }
    larp_gpu::joint::reuse()
}

pub(super) fn publish(key: Key) {
    if let Source::File { offset, bytes, .. } = key.source {
        PUBLISHED[slot(offset, bytes, key.size)].fetch_add(1, Release);
    }
}

fn eligible(
    active: bool,
    buffer: bool,
    checking: bool,
    pressure: bool,
    flags: u64,
    offset: u64,
    bytes: u32,
    size: u32,
) -> bool {
    active
        && buffer
        && !checking
        && !pressure
        && flags == ZLIB
        && bytes != 0
        && (bytes as usize) <= MAX_RECORD_BYTES
        && (4096..=MAX_RECORD_BYTES).contains(&(size as usize))
        && offset.checked_add(u64::from(bytes)).is_some()
}

pub(in crate::modules::dstorage) struct Watch {
    key: Key,
    limit: usize,
    index: usize,
    seen: u64,
    audit: bool,
    sequential: bool,
}

// Sampling the stamp *before* lookup closes the gap between an ordinary miss
// and publication by another worker. The original lookup remains authoritative.
pub(in crate::modules::dstorage) fn lookup(
    request: &Request,
    buffer: bool,
) -> (Lookup, Option<Watch>) {
    let active = enabled();
    if !active
        || !eligible(
            active,
            buffer,
            super::super::store::check(),
            super::under_pressure(),
            request.options,
            request.offset,
            request.source_size,
            request.destination_size,
        )
    {
        return (super::lookup(request), None);
    }
    let index = slot(
        request.offset,
        request.source_size,
        request.destination_size,
    );
    let seen = PUBLISHED[index].load(Acquire);
    let original = super::lookup(request);
    let watch = match &original {
        Lookup::Miss(Miss(Some((key, limit)))) if matches!(key.source, Source::File { .. }) => {
            let audit = larp_gpu::joint::auditing();
            let sequential = audit && audit::begin(*key);
            Some(Watch {
                key: *key,
                limit: *limit,
                index,
                seen,
                audit,
                sequential,
            })
        }
        _ => None,
    };
    #[cfg(test)]
    if watch.is_some() {
        super::tests::replay27::after_miss(request);
    }
    (original, watch)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    NoChange,
    Busy,
    Pressure,
    Absent,
    Ready,
}

impl Watch {
    fn probe<'a>(
        &mut self,
        stamp: u64,
        bucket: impl FnOnce() -> &'a Mutex<Shard>,
        pressure: impl FnOnce() -> ZlibReclaim,
    ) -> (Outcome, Option<Arc<Vec<u8>>>) {
        if stamp == self.seen {
            return (Outcome::NoChange, None);
        }
        let result = reuse(bucket(), &self.key, self.limit, pressure);
        // Retry a busy candidate after the archive read even without a second
        // stamp change. Never wait or spin, and never retry a failed read.
        if result.0 != Outcome::Busy {
            self.seen = stamp;
        }
        result
    }

    fn ready(&mut self, before_read: bool) -> Option<Arc<Vec<u8>>> {
        let stamp = PUBLISHED[self.index].load(Acquire);
        let key = self.key;
        let (status, data) = self.probe(stamp, || super::shard(&key), super::pressure);
        if self.audit {
            audit::checked(before_read, status, self.sequential, self.key.size);
        }
        data
    }

    pub(in crate::modules::dstorage) fn before_read(&mut self) -> Option<Arc<Vec<u8>>> {
        self.ready(true)
    }

    pub(in crate::modules::dstorage) fn before_decode(&mut self) -> Option<Arc<Vec<u8>>> {
        self.ready(false)
    }

    pub(in crate::modules::dstorage) fn completed(&self, before_read: bool, success: bool) {
        if self.audit {
            audit::completed(before_read, success, self.key.size);
        }
    }
}

pub(in crate::modules::dstorage) fn report_shutdown() {
    audit::report(true);
}

fn reuse(
    bucket: &Mutex<Shard>,
    key: &Key,
    limit: usize,
    pressure: impl FnOnce() -> ZlibReclaim,
) -> (Outcome, Option<Arc<Vec<u8>>>) {
    if !matches!(key.source, Source::File { .. }) {
        return (Outcome::Absent, None);
    }
    let Ok(mut cache) = bucket.try_lock() else {
        return (Outcome::Busy, None);
    };
    if pressure() != ZlibReclaim::Off || key.size as usize > limit || cache.used > limit {
        return (Outcome::Pressure, None);
    }
    // Generation, archive offset, compressed bytes and output size must all
    // match. Only decoded prefixes already admitted by the stock cache exist
    // here. Keep its second-chance policy and release the lock before writing.
    let Some((data, used)) = cache.data.get_mut(key) else {
        return (Outcome::Absent, None);
    };
    if data.len() > key.size as usize || data.capacity() > limit {
        return (Outcome::Absent, None);
    }
    *used = true;
    (Outcome::Ready, Some(Arc::clone(data)))
}

mod audit {
    use super::*;
    use std::cell::Cell;
    thread_local! {
        // Worker-local history only. Neither file handles nor destinations.
        static PREVIOUS: Cell<Option<Key>> = const { Cell::new(None) };
    }
    static MISSES: AtomicU64 = AtomicU64::new(0);
    static NEXT: AtomicU64 = AtomicU64::new(0);
    static AGAIN: AtomicU64 = AtomicU64::new(0);
    static ARCHIVE: AtomicU64 = AtomicU64::new(0);
    static ADJACENT: AtomicU64 = AtomicU64::new(0);
    static READ_OK: AtomicU64 = AtomicU64::new(0);
    static CHANGED: AtomicU64 = AtomicU64::new(0);
    static BUSY: AtomicU64 = AtomicU64::new(0);
    static PRESSURE: AtomicU64 = AtomicU64::new(0);
    static ABSENT: AtomicU64 = AtomicU64::new(0);

    use std::sync::atomic::Ordering::SeqCst;

    // Only late candidates in audit mode pay for these counters. Lane zero
    // precedes an archive read, lane one precedes decompression. Publish the
    // candidate before its bytes and its completion last. No worker waits.
    struct Receipts {
        ready: [AtomicU64; 2],
        written: [AtomicU64; 2],
        failed: [AtomicU64; 2],
        requested: AtomicU64,
        delivered: AtomicU64,
    }

    #[derive(Default, Debug, PartialEq, Eq)]
    struct Snapshot {
        ready: [u64; 2],
        written: [u64; 2],
        failed: [u64; 2],
        requested: u64,
        delivered: u64,
    }

    impl Receipts {
        const fn new() -> Self {
            Self {
                ready: [const { AtomicU64::new(0) }; 2],
                written: [const { AtomicU64::new(0) }; 2],
                failed: [const { AtomicU64::new(0) }; 2],
                requested: AtomicU64::new(0),
                delivered: AtomicU64::new(0),
            }
        }

        fn candidate(&self, before_read: bool, bytes: u32) {
            self.ready[usize::from(!before_read)].fetch_add(1, SeqCst);
            self.requested.fetch_add(u64::from(bytes), SeqCst);
        }

        fn completed(&self, before_read: bool, success: bool, bytes: u32) {
            let lane = usize::from(!before_read);
            if success {
                self.delivered.fetch_add(u64::from(bytes), SeqCst);
                self.written[lane].fetch_add(1, SeqCst);
            } else {
                self.failed[lane].fetch_add(1, SeqCst);
            }
        }

        fn snapshot(&self) -> Snapshot {
            // Sample outcomes first, then totals, then candidates. A race
            // can leave the snapshot incomplete. Never wait for an in-flight
            // writer at exit or attribute a pending candidate to success.
            let load = |v: &AtomicU64| v.load(SeqCst);
            let written = self.written.each_ref().map(load);
            let failed = self.failed.each_ref().map(load);
            let delivered = load(&self.delivered);
            let requested = load(&self.requested);
            let ready = self.ready.each_ref().map(load);
            Snapshot {
                ready,
                written,
                failed,
                requested,
                delivered,
            }
        }
    }

    static RECEIPTS: Receipts = Receipts::new();

    pub(super) fn completed(before_read: bool, success: bool, bytes: u32) {
        RECEIPTS.completed(before_read, success, bytes);
    }

    pub(super) fn report(shutdown: bool) {
        let Snapshot {
            ready,
            written,
            failed,
            requested,
            delivered,
        } = RECEIPTS.snapshot();
        let candidates = ready[0] + ready[1];
        let successes = written[0] + written[1];
        let failures = failed[0] + failed[1];
        tracing::info!(
            shutdown = shutdown,
            admitted_misses = MISSES.load(Relaxed),
            exact_next = NEXT.load(Relaxed),
            repeated = AGAIN.load(Relaxed),
            store_miss = ARCHIVE.load(Relaxed),
            exact_next_store_miss = ADJACENT.load(Relaxed),
            read_ok = READ_OK.load(Relaxed),
            reprobes = CHANGED.load(Relaxed),
            busy = BUSY.load(Relaxed),
            pressure = PRESSURE.load(Relaxed),
            absent = ABSENT.load(Relaxed),
            candidates = candidates,
            ready_before_read = ready[0],
            ready_before_decode = ready[1],
            successes = successes,
            written_before_read = written[0],
            written_before_decode = written[1],
            failures = failures,
            failed_before_read = failed[0],
            failed_before_decode = failed[1],
            unresolved = candidates.saturating_sub(successes + failures),
            ready_requested_bytes = requested,
            written_destination_bytes = delivered,
            "joint zlib overlap audit"
        );
    }

    #[cfg(test)]
    #[test]
    fn prefetch27_unresolved_candidates_and_errors_never_count_as_writes() {
        let totals = Receipts::new();
        assert_eq!(totals.snapshot(), Snapshot::default());
        totals.candidate(true, 4096);
        totals.candidate(false, 8192);
        assert_eq!(
            totals.snapshot(),
            Snapshot {
                ready: [1, 1],
                requested: 12288,
                ..Default::default()
            }
        );
        totals.completed(false, false, 8192);
        totals.completed(true, true, 4096);
        totals.candidate(true, 12288);
        totals.completed(true, false, 12288);
        totals.candidate(false, 16384);
        totals.completed(false, true, 16384);
        let final_read = Snapshot {
            ready: [2, 2],
            written: [1, 1],
            failed: [1, 1],
            requested: 40960,
            delivered: 20480,
        };
        assert_eq!(totals.snapshot(), final_read);
        assert_eq!(totals.snapshot(), final_read);
    }

    // A prediction is exact only if all dimensions match. No speculative
    // issue. The next worker-local RAM miss is not necessarily the next
    // submitted request, and nearby offsets alone do not establish identity.
    pub(super) fn next(previous: Key, current: Key) -> bool {
        let Source::File {
            generation,
            offset,
            bytes,
        } = previous.source
        else {
            return false;
        };
        let Some(offset) = offset.checked_add(u64::from(bytes)) else {
            return false;
        };
        current
            == (Key {
                source: Source::File {
                    generation,
                    offset,
                    bytes,
                },
                size: previous.size,
            })
    }

    pub(super) fn begin(key: Key) -> bool {
        let previous = PREVIOUS.replace(Some(key));
        let next = previous.is_some_and(|p| next(p, key));
        if next {
            NEXT.fetch_add(1, Relaxed);
        }
        if previous == Some(key) {
            AGAIN.fetch_add(1, Relaxed);
        }
        let n = MISSES.fetch_add(1, Relaxed) + 1;
        if n.is_power_of_two() || n.is_multiple_of(512) {
            report(false);
        }
        next
    }

    pub(super) fn checked(before_read: bool, outcome: Outcome, next: bool, bytes: u32) {
        if before_read {
            ARCHIVE.fetch_add(1, Relaxed);
            if next {
                ADJACENT.fetch_add(1, Relaxed);
            }
        } else {
            READ_OK.fetch_add(1, Relaxed);
        }
        match outcome {
            Outcome::NoChange => return,
            Outcome::Pressure => {
                PRESSURE.fetch_add(1, Relaxed);
            }
            Outcome::Busy => {
                BUSY.fetch_add(1, Relaxed);
            }
            Outcome::Absent => {
                ABSENT.fetch_add(1, Relaxed);
            }
            Outcome::Ready => RECEIPTS.candidate(before_read, bytes),
        }
        CHANGED.fetch_add(1, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(generation: u64, offset: u64, bytes: u32, size: u32) -> Key {
        Key {
            source: Source::File {
                generation,
                offset,
                bytes,
            },
            size,
        }
    }

    fn watch(key: Key) -> Watch {
        Watch {
            key,
            limit: 8192,
            seen: 100,
            index: 0,
            audit: false,
            sequential: false,
        }
    }

    fn off() -> ZlibReclaim {
        ZlibReclaim::Off
    }

    #[test]
    fn prefetch27_declines_invalid_or_unsuitable_input_before_any_probe() {
        let accept = |f, a, n, s| eligible(true, true, false, false, f, a, n, s);
        assert!(accept(ZLIB, 0, 16, 4096));
        assert!(accept(ZLIB, u64::MAX - 16, 16, MAX_RECORD_BYTES as u32));
        assert!(!accept(ZLIB, u64::MAX - 15, 16, 4096));
        for f in [
            0,
            2,
            3,
            ZLIB | (1 << 21),
            ZLIB | (1 << 22),
            ZLIB | (1 << 23),
            u64::MAX,
        ] {
            assert!(!accept(f, 0, 16, 4096));
        }
        for (n, s) in [
            (0, 4096),
            (1, 0),
            (1, 4095),
            (1, MAX_RECORD_BYTES as u32 + 1),
            (MAX_RECORD_BYTES as u32 + 1, 4096),
            (u32::MAX, u32::MAX),
        ] {
            assert!(!accept(ZLIB, 0, n, s));
        }
        for (on, buf, check, pressure) in [
            (false, true, false, false),
            (true, false, false, false),
            (true, true, true, false),
            (true, true, false, true),
        ] {
            assert!(!eligible(on, buf, check, pressure, ZLIB, 0, 16, 4096));
        }
    }

    #[test]
    fn prefetch27_generation_and_each_dimension_are_authoritative() {
        let key = file(7, 4096, 37, 4096);
        let cache = Mutex::new(Shard::default());
        let bytes = Arc::new(vec![42; 23]);
        cache
            .lock()
            .unwrap()
            .data
            .insert(key, (bytes.clone(), false));
        for alias in [
            file(8, 4096, 37, 4096),
            file(7, 4097, 37, 4096),
            file(7, 4096, 38, 4096),
            file(7, 4096, 37, 8192),
            Key {
                source: Source::Memory([0; 32]),
                size: 4096,
            },
        ] {
            let mut observer = watch(alias);
            assert_eq!(observer.probe(101, || &cache, off).0, Outcome::Absent);
        }
        assert!(!cache.lock().unwrap().data[&key].1);
        let mut observer = watch(key);
        let (outcome, held) = observer.probe(101, || &cache, off);
        assert_eq!(outcome, Outcome::Ready);
        assert!(cache.lock().unwrap().data[&key].1);
        let held = held.unwrap();
        assert!(Arc::ptr_eq(&bytes, &held));
        cache.lock().unwrap().data.clear();
        assert_eq!(&held[..], &[42; 23]);
    }

    #[test]
    fn prefetch27_does_not_wait_and_retries_only_after_a_busy_lookup_or_new_publication() {
        let key = file(9, 32, 12, 4096);
        let cache = Mutex::new(Shard::default());
        let mut observer = watch(key);
        assert_eq!(
            observer.probe(100, || panic!("unexpected lookup"), off).0,
            Outcome::NoChange
        );
        let held = cache.lock().unwrap();
        assert_eq!(observer.probe(101, || &cache, off).0, Outcome::Busy);
        assert_eq!(observer.seen, 100);
        drop(held);
        assert_eq!(observer.probe(101, || &cache, off).0, Outcome::Absent);
        assert_eq!(
            observer.probe(101, || panic!("redundant lookup"), off).0,
            Outcome::NoChange
        );
        cache
            .lock()
            .unwrap()
            .data
            .insert(key, (Arc::new(vec![1; 4096]), false));
        assert_eq!(observer.probe(102, || &cache, off).0, Outcome::Ready);
    }

    #[test]
    fn prefetch27_pressure_and_invalid_lengths_leave_the_reference_bit_untouched() {
        let key = file(7, 64, 8, 4096);
        let cache = Mutex::new(Shard::default());
        cache
            .lock()
            .unwrap()
            .data
            .insert(key, (Arc::new(vec![0; 4096]), false));
        for p in [ZlibReclaim::Full, ZlibReclaim::Adaptive] {
            assert_eq!(reuse(&cache, &key, 8192, || p).0, Outcome::Pressure);
        }
        assert_eq!(reuse(&cache, &key, 2048, off).0, Outcome::Pressure);
        cache.lock().unwrap().used = 8193;
        assert_eq!(reuse(&cache, &key, 8192, off).0, Outcome::Pressure);
        assert!(!cache.lock().unwrap().data[&key].1);
        cache.lock().unwrap().used = 0;
        cache
            .lock()
            .unwrap()
            .data
            .insert(key, (Arc::new(vec![0; 4097]), false));
        assert_eq!(reuse(&cache, &key, 8192, off).0, Outcome::Absent);
        assert!(!cache.lock().unwrap().data[&key].1);
    }

    #[test]
    fn prefetch27_forecast_is_same_open_exact_contiguous_and_nonwrapping() {
        let p = file(7, 4096, 37, 4096);
        assert!(audit::next(p, file(7, 4133, 37, 4096)));
        for other in [
            p,
            file(8, 4133, 37, 4096),
            file(7, 4132, 37, 4096),
            file(7, 4133, 38, 4096),
            file(7, 4133, 37, 4097),
        ] {
            assert!(!audit::next(p, other));
        }
        assert!(!audit::next(
            file(7, u64::MAX - 2, 3, 4096),
            file(7, 0, 3, 4096)
        ));
    }
}
