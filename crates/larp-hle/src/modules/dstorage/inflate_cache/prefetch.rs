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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Peers {
    #[default]
    Off,
    Standard,
    Fresh,
    Ready,
    Recover,
}

impl Peers {
    fn select(value: &str, clean: bool, mixed: bool, continuation: bool) -> Self {
        if !clean || mixed || continuation {
            return Self::Off;
        }
        match value {
            "standard" => Self::Standard,
            "fresh" => Self::Fresh,
            "ready" => Self::Ready,
            "recover" => Self::Recover,
            _ => Self::Off,
        }
    }

    fn recheck(self, fresh: bool) -> bool {
        matches!(self, Self::Ready | Self::Recover) || (self == Self::Fresh && fresh)
    }
}

#[inline]
fn policy() -> Peers {
    #[cfg(test)]
    if let Some(late) = super::tests::replay27::late_policy() {
        if super::tests::replay27::recovery_policy() { return Peers::Recover; }
        return if late { Peers::Ready } else { Peers::Standard };
    }
    if larp_gpu::joint::reuse() {
        return Peers::Standard;
    }
    if cfg!(feature = "continuation") {
        return Peers::Off;
    }
    static MODE: std::sync::OnceLock<Peers> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| {
        let Ok(value) = std::env::var("LARP_INFLATE_PEERS") else { return Peers::Off };
        Peers::select(
            &value, std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
            std::env::var_os("VODKA_TEST_JOINT").is_some() || larp_gpu::joint::active()
                || super::reuse::mode().record_minimum().is_some(),
            cfg!(feature = "continuation"),
        )
    })
}

#[inline]
pub(super) fn enabled() -> bool {
    policy() != Peers::Off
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::modules::dstorage) enum Point {
    After(bool),
    Failed,
}

pub(in crate::modules::dstorage) struct Watch {
    delayed: bool,
    key: Key,
    limit: usize,
    index: usize,
    seen: u64,
    audit: bool,
    sequential: bool,
    peers: Peers,
}

// Sampling the stamp *before* lookup closes the gap between an ordinary miss
// and publication by another worker. The original lookup remains authoritative.
pub(in crate::modules::dstorage) fn lookup(
    request: &Request,
    buffer: bool,
) -> (Lookup, Option<Watch>) {
    let peers = policy();
    let active = peers != Peers::Off;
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
        Lookup::Miss(Miss(Some(admission))) if matches!(admission.key.source, Source::File { .. }) => {
            let audit = larp_gpu::joint::auditing();
            let sequential = audit && audit::begin(admission.key);
            #[cfg(feature = "diagnostics")]
            larp_gpu::trial_counts::ZLIB_WATCH.add(1);
            Some(Watch {
                delayed: false,
                peers,
                key: admission.key,
                limit: admission.limit,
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
        pressure: impl Fn() -> ZlibReclaim,
    ) -> (Outcome, Option<Arc<Vec<u8>>>) {
        if stamp == self.seen {
            return (Outcome::NoChange, None);
        }
        // A transient refusal cannot provide data. In recovery mode allow
        // the next existing checkpoint to retry the same publication once
        // pressure drops. Never lock a shard while still waiting for relief.
        if self.delayed && pressure() != ZlibReclaim::Off {
            return (Outcome::Pressure, None);
        }
        let result = reuse(bucket(), &self.key, self.limit, pressure);
        let defer = self.peers == Peers::Recover && result.0 == Outcome::Pressure
            && self.key.size as usize <= self.limit;
        #[cfg(feature = "diagnostics")]
        {
            use larp_gpu::trial_counts as c;
            c::ZLIB_DEFER.add(u64::from(defer && !self.delayed));
            c::ZLIB_RESUME.add(u64::from(self.delayed && result.0 == Outcome::Ready));
        }
        // Busy leaves the opportunity open. A miss or successful probe
        // consumes the stamp. The caller still propagates all read errors.
        if result.0 != Outcome::Busy {
            self.delayed = defer;
            if !defer { self.seen = stamp; }
        }
        result
    }

    fn ready(&mut self, before_read: bool) -> Option<Arc<Vec<u8>>> {
        let stamp = PUBLISHED[self.index].load(Acquire);
        let key = self.key;
        let (status, data) = self.probe(stamp, || super::shard(&key), super::pressure);
        #[cfg(feature = "diagnostics")]
        if status == Outcome::Ready {
            if before_read {
                larp_gpu::trial_counts::ZLIB_READ.add(1);
            } else {
                larp_gpu::trial_counts::ZLIB_DECODE.add(1);
            }
        }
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

    // Only a successful read and successful reservation reach this point.
    // An unchanged stamp costs one atomic load. Busy never waits or spins.
    pub(in crate::modules::dstorage) fn at_reservation(&mut self, point: Point) -> Option<Arc<Vec<u8>>> {
        let fresh = match point {
            Point::Failed => {
                if self.peers != Peers::Recover { return None; }
                #[cfg(feature = "diagnostics")]
                larp_gpu::trial_counts::ZLIB_FAILURE_PROBE.add(1);
                let stamp = PUBLISHED[self.index].load(Acquire);
                let key = self.key;
                let (_status, held) = self.probe(stamp, || super::shard(&key), super::pressure);
                #[cfg(feature = "diagnostics")]
                {
                    larp_gpu::trial_counts::ZLIB_BUSY.add(u64::from(_status == Outcome::Busy));
                    larp_gpu::trial_counts::ZLIB_PIN.add(u64::from(held.is_some()));
                }
                return held;
            }
            Point::After(fresh) => fresh,
        };
        if !self.peers.recheck(fresh) {
            return None;
        }
        #[cfg(feature = "diagnostics")]
        {
            if fresh {
                larp_gpu::trial_counts::ZLIB_FRESH.add(1);
            } else {
                larp_gpu::trial_counts::ZLIB_SPARE.add(1);
            }
        }
        let stamp = PUBLISHED[self.index].load(Acquire);
        let key = self.key;
        let (status, bytes) = self.probe(stamp, || super::shard(&key), super::pressure);
        #[cfg(feature = "diagnostics")]
        {
            larp_gpu::trial_counts::ZLIB_BUSY.add(u64::from(status == Outcome::Busy));
            larp_gpu::trial_counts::ZLIB_READY.add(u64::from(status == Outcome::Ready));
        }
        #[cfg(not(feature = "diagnostics"))]
        let _ = status;
        bytes
    }

    pub(in crate::modules::dstorage) fn finished_late(&self, _len: usize, _success: bool, _point: Point) {
        #[cfg(feature = "diagnostics")]
        if _success {
            larp_gpu::trial_counts::ZLIB_DONE.add(1);
            larp_gpu::trial_counts::ZLIB_RECOVERED.add(u64::from(_point == Point::Failed));
            larp_gpu::trial_counts::ZLIB_BYTES.add(_len as u64);
        } else {
            larp_gpu::trial_counts::ZLIB_FAILED.add(1);
        }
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
            delayed: false,
            key,
            limit: 8192,
            seen: 100,
            index: 0,
            audit: false,
            sequential: false,
            peers: Peers::Standard,
        }
    }

    fn off() -> ZlibReclaim {
        ZlibReclaim::Off
    }

    #[test]
    fn peer_trials_are_explicit_and_cannot_replace_joint_or_split_reads() {
        for (key, value, fresh, spare) in [
            ("standard", Peers::Standard, false, false),
            ("fresh", Peers::Fresh, true, false),
            ("ready", Peers::Ready, true, true),
            ("recover", Peers::Recover, true, true),
        ] {
            assert_eq!(Peers::select(key, true, false, false), value);
            assert_eq!(value.recheck(true), fresh);
            assert_eq!(value.recheck(false), spare);
            for (clean, mixed, packaged) in [(false, false, false), (true, true, false), (true, false, true)] {
                assert_eq!(Peers::select(key, clean, mixed, packaged), Peers::Off);
            }
        }
        for key in ["", "1", "on", "READY", "fresh "] {
            assert_eq!(Peers::select(key, true, false, false), Peers::Off);
        }
    }

    #[test]
    fn a_deferred_peer_can_resume_only_after_an_in_lock_pressure_check() {
        use std::cell::Cell;
        let key = file(4, 8192, 512, 4096);
        let mut w = watch(key);
        w.peers = Peers::Recover;
        let contents = Arc::new(vec![0x51; 500]);
        let mut cache = Shard::default();
        cache.insert(key, Arc::clone(&contents), 8192, &mut Vec::new());
        let bucket = Mutex::new(cache);
        assert_eq!(w.probe(101, || &bucket, || ZlibReclaim::Adaptive).0, Outcome::Pressure);
        assert!(w.delayed);
        assert_eq!(w.probe(101, || panic!("no lock during continued pressure"),
            || ZlibReclaim::Full).0, Outcome::Pressure);
        let calls = Cell::new(0);
        let changed = || {
            let n = calls.get();
            calls.set(n + 1);
            if n == 0 { ZlibReclaim::Off } else { ZlibReclaim::Adaptive }
        };
        assert_eq!(w.probe(101, || &bucket, changed).0, Outcome::Pressure);
        assert_eq!(calls.get(), 2);
        assert!(!bucket.lock().unwrap().data[&key].1);
        let guard = bucket.lock().unwrap();
        assert_eq!(w.probe(101, || &bucket, off).0, Outcome::Busy);
        drop(guard);
        let (outcome, data) = w.probe(101, || &bucket, off);
        assert_eq!(outcome, Outcome::Ready);
        assert!(Arc::ptr_eq(&contents, &data.unwrap()));
        assert!(!w.delayed);
        assert_eq!(w.probe(101, || panic!("consumed stamp"), off).0, Outcome::NoChange);
    }

    #[test]
    fn a_pressure_sweep_or_changed_generation_cannot_supply_a_deferred_block() {
        let key = file(5, 4096, 128, 4096);
        let mut w = watch(key);
        w.peers = Peers::Recover;
        let bucket = Mutex::new(Shard::default());
        assert_eq!(w.probe(101, || &bucket, || ZlibReclaim::Full).0, Outcome::Pressure);
        let other = file(6, 4096, 128, 4096);
        bucket.lock().unwrap().insert(other, Arc::new(vec![0xfe; 4096]), 8192, &mut Vec::new());
        assert_eq!(w.probe(101, || &bucket, off).0, Outcome::Absent);
        assert!(!w.delayed);
        assert_eq!(w.probe(101, || panic!("stale key"), off).0, Outcome::NoChange);
        assert!(!bucket.lock().unwrap().data[&other].1);
        w.limit = 4095;
        assert_eq!(w.probe(102, || &bucket, off).0, Outcome::Pressure);
        assert_eq!(w.probe(102, || panic!("permanent size refusal"), off).0, Outcome::NoChange);
    }

    #[test]
    fn ordinary_peer_modes_skip_the_allocation_failure_probe() {
        let key = file(9, 500, 150, 4096);
        let mut w = watch(key);
        w.index = usize::MAX;
        for peers in [Peers::Off, Peers::Standard, Peers::Fresh, Peers::Ready] {
            w.peers = peers;
            assert!(w.at_reservation(Point::Failed).is_none());
        }
    }

    #[test]
    fn the_final_probe_can_retry_contention_but_never_bypasses_pressure() {
        let key = file(2, 4096, 2048, 4096);
        let mut w = watch(key);
        let contents = Arc::new(vec![0x71; 4096]);
        let mut cache = Shard::default();
        cache.insert(key, contents.clone(), 8192, &mut Vec::new());
        let bucket = Mutex::new(cache);
        let held = bucket.lock().unwrap();
        assert_eq!(w.probe(101, || &bucket, off).0, Outcome::Busy);
        drop(held);
        assert_eq!(w.probe(101, || &bucket, || ZlibReclaim::Adaptive).0, Outcome::Pressure);
        assert_eq!(w.probe(101, || panic!("no new publication"), off).0, Outcome::NoChange);
        assert!(!bucket.lock().unwrap().data[&key].1);
        let (ready, value) = w.probe(102, || &bucket, off);
        assert_eq!(ready, Outcome::Ready);
        assert!(Arc::ptr_eq(&contents, &value.unwrap()));
        let held = bucket.lock().unwrap();
        assert_eq!(held.used, contents.capacity());
        assert!(held.data[&key].1);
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
