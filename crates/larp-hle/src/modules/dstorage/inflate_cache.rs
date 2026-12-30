//! Short-lived working set for ordinary zlib requests. Changing the camera can
//! repeatedly request the same compressed blocks, even when the file data is
//! already in the OS cache. Probe this before the persistent store.
use super::{HRESULT, MEMORY_SOURCE, Request, Scratch, SourceBytes, ZLIB, ZlibReclaim};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

mod loans;
pub(super) mod prefetch;
pub(super) mod records;
mod reuse;

const SHARDS: usize = 16;
const MIB: usize = 1 << 20;
const MAX_ENTRIES: usize = 4096;
const MAX_RECORD_BYTES: usize = 4 * MIB;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Source {
    File {
        generation: u64,
        offset: u64,
        bytes: u32,
    },
    Memory([u8; 32]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    source: Source,
    size: u32,
}

#[derive(Default)]
struct Shard {
    used: usize,
    // Zero-sized without compiler trials. Count verified, initialized
    // lengths separately from capacities under the existing mutation lock.
    payload: larp_gpu::pager::memory_counts::Payload,
    order: VecDeque<Key>,
    data: HashMap<Key, (Arc<Vec<u8>>, bool)>,
}

impl Shard {
    fn get(&mut self, key: &Key) -> Option<Arc<Vec<u8>>> {
        let (value, used) = self.data.get_mut(key)?;
        *used = true;
        Some(value.clone())
    }

    // Second chance for frequently zoomed assets. A scan of unrelated world
    // data should evict cold entries first. One order entry per live key.
    fn insert(&mut self, key: Key, value: Arc<Vec<u8>>, budget: usize, retired: &mut Vec<Arc<Vec<u8>>>) {
        self.insert_using::<false>(key, value, budget, retired);
    }

    fn insert_using<const FAST: bool>(
        &mut self, key: Key, value: Arc<Vec<u8>>, budget: usize, retired: &mut Vec<Arc<Vec<u8>>>,
    ) {
        let cost = value.capacity();
        if cost > budget {
            return;
        }
        let size = value.len();
        if FAST && self.used <= budget - cost && self.order.len() < MAX_ENTRIES {
            // No eviction. The original duplicate retains its own Arc and age.
            let std::collections::hash_map::Entry::Vacant(slot) = self.data.entry(key) else { return };
            slot.insert((value, false));
            #[cfg(feature = "diagnostics")]
            larp_gpu::trial_counts::INFLATE_INSERT.add(1);
        } else {
            // A duplicate must never make space by evicting a live entry.
            if self.data.contains_key(&key) {
                return;
            }
            self.trim_using::<FAST>(budget - cost, MAX_ENTRIES - 1, retired);
            self.data.insert(key, (value, false));
        }
        self.order.push_back(key);
        self.used += cost;
        if let Some(n) = self.payload.counter() {
            *n += size;
        }
    }

    fn trim(&mut self, bytes: usize, entries: usize, retired: &mut Vec<Arc<Vec<u8>>>) {
        self.trim_using::<false>(bytes, entries, retired);
    }

    fn trim_using<const FAST: bool>(&mut self, bytes: usize, entries: usize, retired: &mut Vec<Arc<Vec<u8>>>) {
        while self.used > bytes || self.order.len() > entries {
            let Some(old) = self.order.pop_front() else { return };
            let removed = if FAST {
                let std::collections::hash_map::Entry::Occupied(mut slot) = self.data.entry(old) else { continue };
                if std::mem::take(&mut slot.get_mut().1) {
                    self.order.push_back(old);
                    continue;
                }
                Some(slot.remove())
            } else {
                if let Some((_, referenced)) = self.data.get_mut(&old)
                    && std::mem::take(referenced)
                {
                    self.order.push_back(old);
                    continue;
                }
                self.data.remove(&old)
            };
            if let Some((old, _)) = removed {
                self.used -= old.capacity();
                if let Some(n) = self.payload.counter() {
                    *n -= old.len();
                }
                // If reserving the retirement list failed, fall back to the
                // original eviction without growing the list under the lock.
                if retired.len() < retired.capacity() {
                    retired.push(old);
                }
            }
        }
    }
}

/// The most a worker keeps in evicted buffers for its next outputs, beside
/// the working set: 16 of the usual 64 KiB. Larger buffers are freed. With the
/// most workers the scheduler starts by itself (24), 24 MiB in all.
const SPARE_BYTES: usize = MIB;
const SPARE_COUNT: usize = 64;

/// Buffers the cache evicted, for this worker's next outputs. A full cache
/// evicts about what it takes in, so the outputs then come from memory that is
/// already resident instead of faulting in a fresh allocation page by page.
struct Spares {
    idle: Vec<Vec<u8>>,
    bytes: usize,
}

/// Times the decoded blocks were given back under pressure. Buffers that
/// were in use before the last one are freed, not kept.
static RELEASES: AtomicU64 = AtomicU64::new(0);

// The scheduler reports pressure. A failed allocation can escalate adaptive
// reclamation to a full purge until recovery. Shard and spare locks order
// insertions racing the worker's sweep.
static PRESSURE: AtomicU8 = AtomicU8::new(ZlibReclaim::Off as u8);

impl ZlibReclaim {
    fn limit(self, budget: usize) -> usize {
        match self {
            Self::Off => budget,
            Self::Full => 0,
            Self::Adaptive => budget / 4,
        }
    }
}

fn pressure() -> ZlibReclaim {
    match PRESSURE.load(Relaxed) {
        n if n == ZlibReclaim::Off as u8 => ZlibReclaim::Off,
        n if n == ZlibReclaim::Adaptive as u8 => ZlibReclaim::Adaptive,
        _ => ZlibReclaim::Full,
    }
}

pub(super) fn under_pressure() -> bool {
    PRESSURE.load(Relaxed) != ZlibReclaim::Off as u8
}

pub(super) fn set_pressure(policy: ZlibReclaim) {
    PRESSURE.store(policy as u8, Relaxed);
}

/// Every worker's buffers, so that pressure also reaches those of a worker
/// that is parked. A worker that ended takes its own along.
static WORKER_SPARES: Mutex<Vec<Weak<Mutex<Spares>>>> = Mutex::new(Vec::new());

impl Spares {
    const fn new() -> Self {
        Self { idle: Vec::new(), bytes: 0 }
    }

    /// The smallest buffer that holds `size`, if it wastes no more than an
    /// eighth of it: the cache is charged for whole buffers. Empty, and its
    /// old bytes are never exposed.
    fn take(&mut self, size: usize) -> Option<Vec<u8>> {
        self.take_using::<false>(size)
    }

    fn take_using<const FAST: bool>(&mut self, size: usize) -> Option<Vec<u8>> {
        let mut bytes = self.take_initialized::<FAST>(size)?;
        bytes.clear();
        Some(bytes)
    }

    fn take_initialized<const FAST: bool>(&mut self, size: usize) -> Option<Vec<u8>> {
        let i = if FAST {
            reuse::position(&self.idle, size)?
        } else {
            self.idle.iter().enumerate()
                .filter(|(_, data)| (size..=size + size / 8).contains(&data.capacity()))
                .min_by_key(|(_, data)| data.capacity())?.0
        };
        let data = self.idle.remove(i);
        self.bytes -= data.capacity();
        Some(data)
    }

    /// Keeps `data`, unless it is too large, in place of the oldest ones:
    /// sizes no longer asked for must not hold the room.
    fn put(&mut self, data: Vec<u8>) {
        self.put_with(data, false);
    }

    fn put_with(&mut self, mut data: Vec<u8>, retain_prefix: bool) {
        let capacity = data.capacity();
        if !(1..=SPARE_BYTES).contains(&capacity) {
            return;
        }
        while self.bytes + capacity > SPARE_BYTES || self.idle.len() == SPARE_COUNT {
            self.bytes -= self.idle.remove(0).capacity();
        }
        if !retain_prefix {
            data.clear();
        }
        self.bytes += capacity;
        self.idle.push(data);
    }
}

thread_local! {
    static RETIRED: RefCell<Vec<Arc<Vec<u8>>>> = const { RefCell::new(Vec::new()) };
    static SPARES: Arc<Mutex<Spares>> = {
        let spares = Arc::new(Mutex::new(Spares::new()));
        let mut workers = WORKER_SPARES.lock().unwrap_or_else(|e| e.into_inner());
        workers.retain(|worker| worker.strong_count() != 0);
        workers.push(Arc::downgrade(&spares));
        spares
    };
}

fn lock_spares(spares: &Mutex<Spares>) -> MutexGuard<'_, Spares> {
    spares.lock().unwrap_or_else(|e| e.into_inner())
}

fn take_spare(size: usize, limit: usize) -> Option<Vec<u8>> {
    let mode = reuse::mode();
    if size > SPARE_BYTES && mode.loan_minimum().is_some() {
        #[cfg(feature = "diagnostics")]
        larp_gpu::trial_counts::SP_LARGE.add(1);
        return None;
    }
    let fast = mode.spares();
    let data = SPARES.with(|spares| {
        let mut held = lock_spares(spares);
        if fast { held.take_using::<true>(size) } else { held.take(size) }
    })?;
    // Never spend an output the cache would refuse for its slack.
    #[cfg(feature = "diagnostics")]
    if fast && data.capacity() <= limit {
        larp_gpu::trial_counts::INFLATE_SPARE.add(1);
    }
    (data.capacity() <= limit).then_some(data)
}

// Only the exact-read path can take a nonempty spare. Ordinary
// decoders and promotions always start with an empty vector.
fn take_record_spare(size: usize, limit: usize) -> Option<Vec<u8>> {
    let fast = reuse::mode().spares();
    let data = SPARES.with(|spares| {
        let mut held = lock_spares(spares);
        if fast { held.take_initialized::<true>(size) } else { held.take_initialized::<false>(size) }
    })?;
    (data.capacity() <= limit).then_some(data)
}

/// Keeps `buffers` for this worker, unless memory was given back since
/// `releases` was read. The count is raised before any worker's buffers are
/// cleared, so these are either seen here to be late or cleared after.
fn keep_spares(releases: u64, buffers: impl Iterator<Item = Vec<u8>>) {
    SPARES.with(|owner| {
        let mut spares = lock_spares(owner);
        if RELEASES.load(Relaxed) == releases && !under_pressure() {
            let mode = reuse::mode();
            if let Some(minimum) = mode.loan_minimum() {
                buffers.for_each(|data| loans::give(owner, &mut spares, data, releases, minimum));
            } else if mode.record_minimum().is_some() {
                buffers.for_each(|data| spares.put_with(data, true));
            } else {
                buffers.for_each(|data| spares.put(data));
            }
        }
    });
}

// Reserve before locking. At most one full shard can be retired per insert.
// The caller retains the new value even if a concurrent miss won the race.
fn insert_and_collect(
    bucket: &Mutex<Shard>,
    admission: Admission,
    decoded: &Arc<Vec<u8>>,
    retired: &mut Vec<Arc<Vec<u8>>>,
) {
    debug_assert!(retired.is_empty());
    let _ = retired.try_reserve_exact(MAX_ENTRIES);
    let entries = reuse::mode().entries();
    let mut shard = bucket.lock().unwrap_or_else(|e| e.into_inner());
    // A sweep can finish and pressure can clear while the request is in
    // flight. Check its original generation under the sweep's shard lock.
    if !admission.current() {
        return;
    }
    // Recheck late decodes under the lock. Leave oversized shards for the
    // pressure worker so a completing request never performs the sweep.
    let policy = pressure();
    let key = admission.key;
    let limit = policy.limit(admission.limit);
    if policy == ZlibReclaim::Off || (limit != 0 && shard.used <= limit) {
        if entries && policy == ZlibReclaim::Off {
            shard.insert_using::<true>(key, decoded.clone(), limit, retired);
        } else {
            shard.insert(key, decoded.clone(), limit, retired);
        }
        drop(shard);
        if policy == ZlibReclaim::Off && decoded.capacity() <= limit && prefetch::enabled() {
            prefetch::publish(key);
        }
    }
}

/// A block above the reduced limit takes the uncached path. If required
/// scratch fails, release retained data and retry once, just as for decoded
/// output. Optional promotions never get to evict the working set this way.
pub(super) fn required_scratch(
    mut allocate: impl FnMut() -> Result<Scratch, std::collections::TryReserveError>,
) -> Result<Scratch, std::collections::TryReserveError> {
    match allocate() {
        Err(_) if pressure() == ZlibReclaim::Adaptive => {
            release_decoded();
            allocate()
        }
        result => result,
    }
}

enum Reservation {
    Local(Vec<u8>),
    Shared(Arc<Vec<u8>>),
}

fn reserve_or_share(
    request: &Request,
    mut reserve: impl FnMut(&mut Vec<u8>, usize) -> Result<(), std::collections::TryReserveError>,
    release: impl FnOnce(),
    before_release: impl FnOnce() -> Option<Arc<Vec<u8>>>,
) -> Result<Reservation, HRESULT> {
    let size = request.destination_size as usize;
    let mut data = Vec::new();
    if reserve(&mut data, size).is_err() {
        // A completed peer can be retained by one ordinary in-flight Arc.
        // The lookup releases its lock before the original pressure sweep.
        let peer = before_release();
        release();
        if let Some(data) = peer {
            return Ok(Reservation::Shared(data));
        }
        reserve(&mut data, size).map_err(|_| {
            super::fail(request, super::E_OUTOFMEMORY, "allocating zlib output")
        })?;
    }
    Ok(Reservation::Local(data))
}

#[cfg(test)]
fn allocate_output(
    request: &Request,
    reserve: impl FnMut(&mut Vec<u8>, usize) -> Result<(), std::collections::TryReserveError>,
    release: impl FnOnce(),
) -> Result<Vec<u8>, HRESULT> {
    match reserve_or_share(request, reserve, release, || None)? {
        Reservation::Local(data) => Ok(data),
        Reservation::Shared(_) => unreachable!("no peer requested"),
    }
}

pub(super) fn cold_scratch() -> bool {
    reuse::mode().scratch()
}

fn inflate_uninit(source: &[u8], data: &mut Vec<u8>, size: usize) -> Result<(), HRESULT> {
    #[cfg(test)]
    tests::replay27::count_inflate();
    inflate_reserved(source, data, size, false).map(|_| ())
}

/// Decode into empty private storage only. Preserve the existing fallback
/// when this worker could not allocate a libdeflate decoder.
pub(super) fn inflate_reserved(
    source: &[u8],
    data: &mut Vec<u8>,
    size: usize,
    scratch: bool,
) -> Result<usize, HRESULT> {
    let _zone = larp_tracy::zone!("dstorage: inflate");
    super::stats::timed(super::Phase::Inflate, || {
        assert!(data.is_empty());
        if super::use_libdeflate()
            && let Some(result) = super::DECOMP.with_borrow_mut(|slot| {
                let decoder = slot.as_mut()?;
                Some(decoder.zlib_uninit(source, &mut data.spare_capacity_mut()[..size]))
            })
        {
            let written = result.map_err(|_| super::INVALID_DATA)?;
            assert!(written <= size);
            // SAFETY: libdeflate verified the stream and initialized this
            // prefix of the reserved storage. Never expose the unused tail.
            unsafe { data.set_len(written) };
            #[cfg(feature = "diagnostics")]
            if scratch && written != 0 {
                static FIRST: std::sync::Once = std::sync::Once::new();
                FIRST.call_once(|| tracing::info!(written, size, "libdeflate filled fresh streaming scratch"));
            }
            return Ok(written);
        }
        // zlib-rs requires initialized storage. Also use it if libdeflate
        // couldn't allocate a decompressor on this worker.
        data.resize(size, 0);
        let result = super::inflate_zlib(source, data);
        // Scratch keeps the initialized high-water mark and exposes
        // only the returned prefix. Cached vectors expose their own length.
        if !scratch {
            data.truncate(result.unwrap_or(0));
        }
        result.map_err(|_| super::INVALID_DATA)
    })
}

fn budget_mb(ram: Option<u64>) -> usize {
    match ram {
        Some(48..) => 768,
        Some(24..) => 512,
        Some(15..) => 192,
        _ => 0,
    }
}

fn budget() -> usize {
    #[cfg(test)]
    if let Some(limit) = tests::LIMIT.get() {
        return limit;
    }
    static BYTES: OnceLock<usize> = OnceLock::new();
    *BYTES.get_or_init(|| {
        let mb = std::env::var("LARP_INFLATE_CACHE_MB")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or_else(|| budget_mb(super::total_ram_gib()))
            .min(2048);
        #[cfg(feature = "native-profile")]
        let mb = if larp_gpu::joint::active() { mb.min(128) } else { mb };
        tracing::info!(mb, "dstorage: decoded zlib working set");
        let per_shard = mb * MIB / SHARDS;
        larp_gpu::pager::memory_counts::register(per_shard, report_memory);
        per_shard
    })
}

static CACHE: OnceLock<[Mutex<Shard>; SHARDS]> = OnceLock::new();

// No cache walk, allocating, waiting or logging while any shard is held.
// A busy shard invalidates the sample, never count a partial cache as zero.
fn decoded_sample(shards: &[Mutex<Shard>]) -> Option<(usize, usize, usize)> {
    let (mut charged, mut payload, mut entries) = (0, 0, 0);
    for shard in shards {
        let mut held = shard.try_lock().ok()?;
        charged += held.used;
        payload += *held.payload.counter()?;
        entries += held.data.len();
    }
    Some((charged, payload, entries))
}

fn spare_sample(workers: &Mutex<Vec<Weak<Mutex<Spares>>>>) -> Option<usize> {
    let list = workers.try_lock().ok()?;
    let mut bytes = 0;
    for worker in list.iter().filter_map(Weak::upgrade) {
        bytes += worker.try_lock().ok()?.bytes;
    }
    Some(bytes)
}

// A sequential snapshot of the 16 shards. Spares are sampled independently:
// moving a buffer to them between observations can count it in both lines.
fn report_memory(seq: u64, per_shard: usize) {
    static PEAK: AtomicU64 = AtomicU64::new(0);
    let policy = pressure();
    let releases = RELEASES.load(Relaxed);
    let cap = per_shard * SHARDS;
    let effective = policy.limit(per_shard) * SHARDS;
    let shards = CACHE.get().map(|s| s.as_slice()).unwrap_or_default();
    let Some((retained, payload, entries)) = decoded_sample(shards) else {
        tracing::info!("trial memory decoded seq={seq} status=busy");
        return;
    };
    let spares = spare_sample(&WORKER_SPARES).map_or(-1, |n| n as i64);
    if policy != pressure() || releases != RELEASES.load(Relaxed) {
        tracing::info!("trial memory decoded seq={seq} status=reclaim");
        return;
    }
    let peak = PEAK.fetch_max(retained as u64, Relaxed).max(retained as u64);
    tracing::info!(
        "trial memory decoded seq={seq} status=ok policy={policy:?} cap={cap} effective={effective} \
         retained={retained} payload={payload} slack={} unused={} excess={} entries={entries} \
         spares={spares} sampled_max_retained={peak}",
        retained - payload, effective.saturating_sub(retained), retained.saturating_sub(effective)
    );
}

fn release_spares() -> usize {
    RELEASES.fetch_add(1, Relaxed);
    let mut bytes = 0;
    for worker in WORKER_SPARES.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        if let Some(spares) = worker.upgrade() {
            let old = std::mem::replace(&mut *lock_spares(&spares), Spares::new());
            bytes += old.bytes;
            drop(old);
        }
    }
    bytes
}

/// Called by a storage worker after dropping the scheduler lock. Trim each
/// shard once using the same second chances as normal cache replacement.
#[cold]
pub(super) fn reclaim_for_pressure() {
    match pressure() {
        ZlibReclaim::Off => return,
        ZlibReclaim::Full => return release_decoded(),
        ZlibReclaim::Adaptive => {}
    }
    let Some(shards) = CACHE.get() else {
        release_spares();
        return;
    };
    let mut retired = Vec::new();
    if retired.try_reserve_exact(MAX_ENTRIES).is_err() {
        return release_decoded();
    }
    let spare_bytes = release_spares();
    let limit = ZlibReclaim::Adaptive.limit(budget());
    let (mut evicted_bytes, mut retained_bytes) = (0, 0);
    for shard in shards {
        let mut guard = shard.lock().unwrap_or_else(|e| e.into_inner());
        if pressure() != ZlibReclaim::Adaptive {
            return;
        }
        let before = guard.used;
        guard.trim(limit, MAX_ENTRIES, &mut retired);
        evicted_bytes += before - guard.used;
        retained_bytes += guard.used;
        drop(guard);
        retired.clear();
    }
    // Sum of buffer capacities at each shard's sweep, not process RSS.
    tracing::info!(
        evicted_bytes,
        retained_bytes,
        spare_bytes,
        "dstorage: trimmed decoded zlib working set"
    );
}

/// Give back disposable decoded blocks under resource pressure. In-flight
/// copies own their Arcs. Drop each shard outside its lock, before the next.
#[cold]
pub(super) fn release_decoded() {
    // Allocation and read failures require a full release even when a
    // pressure sweep has already retained a smaller working set.
    let _ = PRESSURE.compare_exchange(
        ZlibReclaim::Adaptive as u8,
        ZlibReclaim::Full as u8,
        Relaxed,
        Relaxed,
    );
    release_spares();
    if let Some(shards) = CACHE.get() {
        for shard in shards {
            let mut guard = shard.lock().unwrap_or_else(|e| e.into_inner());
            let old = std::mem::take(&mut *guard);
            drop(guard);
            drop(old);
        }
    }
}

fn shard(key: &Key) -> &'static Mutex<Shard> {
    let shards = CACHE.get_or_init(|| std::array::from_fn(|_| Mutex::default()));
    let seed = match key.source {
        Source::File {
            generation, offset, ..
        } => offset ^ generation.wrapping_mul(0x9e3779b97f4a7c15),
        Source::Memory(bytes) => u64::from_le_bytes(bytes[..8].try_into().unwrap()),
    };
    &shards[(seed.wrapping_mul(0x9e3779b97f4a7c15) >> 60) as usize]
}

fn count(hit: bool, size: usize, memory: bool) {
    static REPORT: OnceLock<bool> = OnceLock::new();
    if !*REPORT.get_or_init(|| std::env::var("LARP_INFLATE_STATS").as_deref() == Ok("1")) {
        return;
    }
    static REQUESTS: AtomicU64 = AtomicU64::new(0);
    static MEMORY: AtomicU64 = AtomicU64::new(0);
    static HITS: AtomicU64 = AtomicU64::new(0);
    static BYTES: AtomicU64 = AtomicU64::new(0);
    if hit {
        HITS.fetch_add(1, Relaxed);
        BYTES.fetch_add(size as u64, Relaxed);
    }
    if memory {
        MEMORY.fetch_add(1, Relaxed);
    }
    let requests = REQUESTS.fetch_add(1, Relaxed) + 1;
    if requests % 1024 == 0 {
        tracing::info!(
            requests,
            memory = MEMORY.load(Relaxed),
            hits = HITS.load(Relaxed),
            reused_mb = BYTES.load(Relaxed) >> 20,
            "dstorage: zlib reuse"
        );
    }
}

pub(super) enum Entry<'a> {
    Decoded(Arc<Vec<u8>>),
    Uncached(Scratch),
    Replay(SourceBytes<'a>),
}

impl Entry<'_> {
    pub(super) fn fill(&self, request: &Request, out: &mut [u8]) -> Result<usize, HRESULT> {
        let bytes: &[u8] = match self {
            Self::Decoded(bytes) => bytes,
            Self::Uncached(bytes) => bytes,
            Self::Replay(source) => {
                // A changed reread can succeed with a shorter stream. Replay
                // only on final failure, or the bad stream can taint the tail
                // of a successful request. Recovery copies only verified bytes.
                return recover(request, source, out).or_else(|why| {
                    super::inflate(source, out).map_err(|hr| {
                        super::fail_with_read(request, hr, &format!("zlib ({why})"), Some(source.len()))
                    })
                });
            }
        };
        out[..bytes.len()].copy_from_slice(bytes);
        Ok(bytes.len())
    }
}

pub(super) enum Lookup {
    Hit(Arc<Vec<u8>>),
    Miss(Miss),
    Direct,
}

#[derive(Clone, Copy)]
struct Admission {
    key: Key,
    limit: usize,
    releases: u64,
}

impl Admission {
    fn new(key: Key, limit: usize) -> Self {
        Self { key, limit, releases: RELEASES.load(Relaxed) }
    }

    fn current(&self) -> bool {
        self.releases == RELEASES.load(Relaxed)
    }
}

// None still needs private scratch for replay, but won't populate the cache.
pub(super) struct Miss(Option<Admission>);

/// File reads are stable for the life of the open, read-only, FILE_SHARE_READ
/// handle. A new open always receives a fresh generation, even at the same
/// path and object address. Memory sources can be overwritten between reads.
pub(super) fn lookup(request: &Request) -> Lookup {
    lookup_with_limit(request, budget())
}

fn lookup_with_limit(request: &Request, limit: usize) -> Lookup {
    if request.options != ZLIB && request.options != (ZLIB | MEMORY_SOURCE) {
        return Lookup::Direct;
    }
    let size = request.destination_size;
    if size as usize > MAX_RECORD_BYTES || request.source_size == 0 || request.source.is_null() {
        return Lookup::Direct;
    }
    // Save the original limit in Miss. A later insertion rechecks pressure
    // under the shard lock and must not apply the quarter limit twice.
    if size < 4096 || size as usize > pressure().limit(limit) {
        return Lookup::Miss(Miss(None));
    }
    let memory = request.options & MEMORY_SOURCE != 0;
    let source = if memory {
        // SAFETY: request validation and lifetime are the same as read_source.
        let bytes = unsafe {
            std::slice::from_raw_parts(request.source.cast::<u8>(), request.source_size as usize)
        };
        Source::Memory(*blake3::hash(bytes).as_bytes())
    } else {
        // SAFETY: file reference is held by this worker until completion.
        let file = unsafe { &*request.source.cast::<super::Instance<super::File>>() };
        Source::File {
            generation: file.state.generation,
            offset: request.offset,
            bytes: request.source_size,
        }
    };
    let key = Key { source, size };
    let bucket = shard(&key);
    let result = {
        let mut guard = bucket.lock().unwrap_or_else(|e| e.into_inner());
        match guard.get(&key) {
            Some(data) => Lookup::Hit(data),
            // Bind the generation to the miss before unlocking. A hit
            // already owns its bytes and needs no extra atomic load.
            None => Lookup::Miss(Miss::new(key, limit)),
        }
    };
    count(matches!(result, Lookup::Hit(_)), size as usize, memory);
    result
}

impl Miss {
    fn new(key: Key, limit: usize) -> Self {
        Self(Some(Admission::new(key, limit)))
    }

    pub(super) fn admitted(&self) -> bool {
        self.0.is_some()
    }

    /// Promote a verified disk hit using the same key, admission limits and
    /// retirement path as a fresh inflate. A failed copy is just a cache miss.
    pub(super) fn remember_stored(self, bytes: &[u8]) {
        let Some(admission) = self.0 else { return };
        let size = admission.key.size as usize;
        // Skip the optional copy before taking a spare from a newer pool.
        if !admission.current() || bytes.len() > size || size > pressure().limit(admission.limit) {
            return;
        }
        let mut data = take_spare(size, admission.limit).unwrap_or_default();
        if data.try_reserve_exact(size).is_err() {
            return;
        }
        data.extend_from_slice(bytes);
        admission.remember(data);
    }

    // No lock held during I/O, decoding or copying to the title. Cache only
    // successful results, and never remember uninitialised destination tails.
    pub(super) fn serve<'a>(self, request: &Request, compressed: SourceBytes<'a>) -> Result<Entry<'a>, HRESULT> {
        self.serve_checked(request, compressed, |_| None)
    }

    pub(super) fn serve_checked<'a>(
        self, request: &Request, compressed: SourceBytes<'a>,
        mut recheck: impl FnMut(prefetch::Point) -> Option<Arc<Vec<u8>>>,
    ) -> Result<Entry<'a>, HRESULT> {
        let size = request.destination_size as usize;
        let Some(admission) = self.0 else {
            // Keep retryable decodes private even with the cache disabled. A
            // decoder can write past its returned prefix on padded input.
            return match Scratch::decoded(&compressed, size) {
                Ok(data) => Ok(Entry::Uncached(data)),
                Err(super::scratch::DecodeError::Stream(_)) => Ok(Entry::Replay(compressed)),
                Err(super::scratch::DecodeError::Storage) => {
                    Err(super::fail(request, super::E_OUTOFMEMORY, "allocating zlib output"))
                }
            };
        };
        let Admission { key, limit, releases } = admission;
        // Release the local pool lock before any nonblocking transfer.
        // Only empty storage moves. Content still comes from this request.
        let spare = take_spare(size, limit).or_else(|| {
            let minimum = reuse::mode().loan_minimum()?;
            if !matches!(key.source, Source::File { .. }) || larp_gpu::joint::active() { return None; }
            loans::borrow(size, limit, releases, minimum)
        });
        let (mut data, fresh) = match spare {
            Some(data) => (data, false),
            None => {
                let reserve = |data: &mut Vec<u8>, size| {
                    #[cfg(test)]
                    if tests::replay27::fail_reservation(request) {
                        return data.try_reserve_exact(usize::MAX);
                    }
                    data.try_reserve_exact(size)
                };
                match reserve_or_share(request, reserve, release_decoded, || recheck(prefetch::Point::Failed))? {
                    Reservation::Local(data) => (data, true),
                    Reservation::Shared(data) => return Ok(Entry::Decoded(data)),
                }
            }
        };
        #[cfg(test)]
        tests::replay27::after_reserve(request);
        if let Some(peer) = recheck(prefetch::Point::After(fresh)) {
            // Return a borrowed empty vector only under the same release
            // generation and pressure checks. Drop unused new storage.
            if !fresh {
                keep_spares(releases, std::iter::once(data));
            }
            return Ok(Entry::Decoded(peer));
        }
        if inflate_uninit(&compressed, &mut data, size).is_err() {
            keep_spares(releases, std::iter::once(data));
            return Ok(Entry::Replay(compressed));
        }

        Ok(Entry::Decoded(admission.remember(data)))
    }
}

impl Admission {
    fn remember(self, data: Vec<u8>) -> Arc<Vec<u8>> {
        let decoded = Arc::new(data);
        RETIRED.with_borrow_mut(|retired| {
            insert_and_collect(shard(&self.key), self, &decoded, retired);
            // Empty retirement has nothing for the worker pool to retain.
            if retired.is_empty() && reuse::mode().spares() {
                #[cfg(feature = "diagnostics")]
                larp_gpu::trial_counts::INFLATE_EMPTY.add(1);
                return;
            }
            // A buffer still being copied or written to disk is freed by its
            // last owner instead.
            keep_spares(self.releases, retired.drain(..).filter_map(Arc::into_inner));
            retired.clear();
        });
        decoded
    }
}

// A second buffered read can see the same bad file-cache page. Reopen the
// same file object for direct I/O only after a failed decode.
#[cold]
fn reopen_uncached(file: &std::fs::File) -> Option<std::fs::File> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Win32::Foundation::{GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_NO_BUFFERING, FILE_SHARE_READ, ReOpenFile};

    // SAFETY: the request keeps the original handle live throughout the retry.
    let handle = unsafe {
        ReOpenFile(file.as_raw_handle(), GENERIC_READ, FILE_SHARE_READ, FILE_FLAG_NO_BUFFERING)
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: ReOpenFile returned a new handle owned exclusively by this File.
    Some(unsafe { std::fs::File::from_raw_handle(handle) })
}

// Align the offset, transfer length and buffer for 512-byte and 4 KiB
// sectors. Volumes that reject this alignment take the buffered fallback.
#[cold]
fn read_aligned(reader: &std::fs::File, out: &mut [u8], offset: u64) -> Option<()> {
    use std::os::windows::fs::FileExt;

    const ALIGN: usize = 4096;
    if out.is_empty() || out.len() > MAX_RECORD_BYTES {
        return None;
    }
    let skip = (offset % ALIGN as u64) as usize;
    let start = offset - skip as u64;
    let end = skip.checked_add(out.len())?;
    let span = end.checked_next_multiple_of(ALIGN)?;
    if start.checked_add(span as u64)? > i64::MAX as u64 {
        return None;
    }

    let size = span.checked_add(ALIGN - 1)?;
    let mut bytes = Vec::<u8>::new();
    bytes.try_reserve_exact(size).ok()?;
    bytes.resize(size, 0);
    let pad = bytes.as_ptr().align_offset(ALIGN);
    let aligned = bytes.get_mut(pad..pad.checked_add(span)?)?;
    // EOF may cut off padding, but never publish a partial record.
    if super::shield::file_read(|| reader.seek_read(aligned, start)).ok()? < end {
        return None;
    }
    out.copy_from_slice(&aligned[skip..end]);
    Some(())
}

#[cold]
fn read_retry(file: &std::fs::File, out: &mut [u8], offset: u64) -> Result<(), (usize, HRESULT)> {
    if let Some(reader) = reopen_uncached(file)
        && read_aligned(&reader, out, offset).is_some()
    {
        return Ok(());
    }
    super::read_exact_at(file, out, offset)
}

/// Failed plain file reads only. Never extend a borrowed memory span.
#[cold]
pub(super) fn recover(request: &Request, source: &[u8], out: &mut [u8]) -> Result<usize, &'static str> {
    if request.options != ZLIB {
        return Err("no archive retry for a memory source");
    }
    let file = request.file_source().ok_or("no file for archive retry")?;
    // SAFETY: queued file requests keep the original file alive until completion.
    let entry = unsafe { &(*file).state };
    retry_archive(
        source,
        out,
        entry.id.as_ref().and_then(super::store::FileId::basename),
        request.offset,
        entry.length.or_else(|| entry.file.metadata().ok().map(|m| m.len())),
        |buf, at| read_retry(&entry.file, buf, at),
    )
}

// A trailer read or size check can fail after the first decode error.
// Only a terminal decoder error can diagnose the record's contents.
#[derive(Debug, PartialEq, Eq)]
enum RetryError {
    Decode(&'static str),
    Other(&'static str),
}

impl From<&'static str> for RetryError {
    fn from(why: &'static str) -> Self {
        Self::Other(why)
    }
}

impl RetryError {
    fn reason(&self) -> &'static str {
        match *self {
            Self::Decode(why) | Self::Other(why) => why,
        }
    }
}

fn finish_record(source: &mut Vec<u8>, out: &mut [u8], tail: &[u8]) -> Result<usize, RetryError> {
    let tail = &tail[..tail.len().min(4)];
    if source.len() > MAX_RECORD_BYTES - tail.len() {
        return Err(RetryError::Other("record size outside archive retry limits"));
    }
    // A normal Vec growth here can double the buffer for just four bytes.
    source.try_reserve_exact(tail.len()).map_err(|_| "no memory for retry")?;
    source.extend_from_slice(tail);
    let n = super::inflate_zlib(source, out).map_err(RetryError::Decode)?;
    if n != out.len() {
        return Err(RetryError::Other("completed record did not fill destination"));
    }
    Ok(n)
}

// #820: distinguish transient reads from a reproducibly invalid stream.
// Bypass the pool of reopened handles. Only a complete, checksum-verified
// zlib stream can turn a failed request into a successful one.
#[cold]
fn retry_archive(
    source: &[u8],
    output: &mut [u8],
    archive: Option<&str>,
    offset: u64,
    length: Option<u64>,
    mut read: impl FnMut(&mut [u8], u64) -> Result<(), (usize, HRESULT)>,
) -> Result<usize, &'static str> {
    // Uncached requests can have much larger destinations. Bound both
    // scratch buffers before rereading, even for a tiny compressed record.
    if source.is_empty() || source.len() > MAX_RECORD_BYTES || output.len() > MAX_RECORD_BYTES {
        return Err("record size outside archive retry limits");
    }
    let mut fresh = vec![0; source.len()];
    // An I/O error can itself be ERROR_INVALID_DATA. Never interpret it as
    // a decoder failure or try adding a trailer to a partially read buffer.
    let mut read_part = |buf: &mut [u8], at, part| {
        read(buf, at).map_err(|(done, hr)| {
            tracing::warn!(
                archive, offset, part, at, requested = buf.len(), read = done,
                retry_hr = format_args!("{:#010x}", hr as u32),
                "dstorage: archive retry read failed"
            );
            "archive retry read failed"
        })
    };
    read_part(&mut fresh, offset, "record")?;
    let read_len = fresh.len();
    let digest = blake3::hash(&fresh);
    let changed = source != fresh;
    // Leave the first decoder's partial writes intact if either retry fails.
    let mut decoded = Vec::new();
    decoded.try_reserve_exact(output.len()).map_err(|_| "no memory for retry")?;
    decoded.resize(output.len(), 0);
    let mut trailer_read = 0;
    let result = super::inflate_zlib(&fresh, &mut decoded).or_else(|why| {
        // #827: some 64 KiB RPF records omit the end of the four-byte
        // Adler-32 trailer from source_size. Never read beyond EOF.
        if output.len() != 65536 || !archive.is_some_and(|name| name.ends_with(".rpf")) {
            return Err(RetryError::Decode(why));
        }
        let at = offset.checked_add(source.len() as u64).ok_or("record offset overflow")?;
        let available = length.ok_or("archive length unknown")?.saturating_sub(at);
        let tail = available.min(4) as usize;
        if tail == 0 {
            return Err(RetryError::Decode(why));
        }
        let mut extra = [0; 4];
        read_part(&mut extra[..tail], at, "trailer")?;
        trailer_read = tail;
        finish_record(&mut fresh, &mut decoded, &extra[..tail])
    });
    tracing::warn!(
        archive, offset, requested = source.len(), read = read_len, trailer_read,
        digest = %digest, changed, written = result.as_ref().ok().copied(),
        recovered = result.is_ok(), reason = result.as_ref().err().map(RetryError::reason),
        "dstorage: retried archive read with zlib-rs"
    );
    let n = result.map_err(|error| match error {
        RetryError::Decode(_) if !changed && source.iter().all(|&byte| byte == 0) => {
            "archive record was all zeros on both reads"
        }
        _ => error.reason(),
    })?;
    output[..n].copy_from_slice(&decoded[..n]);
    Ok(n)
}

#[cfg(test)]
pub(super) mod tests {
    pub(in crate::modules::dstorage) mod replay27;

    use super::super::{
        Destination, FILE_VTABLE, File, INVALID_DATA, Instance, Object, execute, store,
    };
    use super::*;
    use std::cell::Cell;

    thread_local! {
        pub(in super::super) static NOTIFIED: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
        pub(in super::super) static LIMIT: Cell<Option<usize>> = const { Cell::new(None) };
    }

    fn compressed(len: usize) -> Vec<u8> {
        let mut output = vec![0; zlib_rs::compress_bound(len)];
        let (stream, code) =
            zlib_rs::compress_slice(&mut output, &vec![0x33; len], Default::default());
        assert_eq!(code, zlib_rs::ReturnCode::Ok);
        stream.to_vec()
    }

    // Compare the actual request dispatcher with the cache disabled, on a
    // miss, and on a second request. Observe the post-fill GPU notification
    // on this worker, including when the decoder reports an error.
    fn compare(
        request: Request,
        key: Key,
        expected: Result<(), HRESULT>,
        cacheable: bool,
    ) -> Vec<u8> {
        let mut baseline = Vec::new();
        let size = request.destination_size as usize;
        for limit in [0, MIB, MIB] {
            let mut out = vec![0xa5; size];
            let request = Request {
                destination: out.as_mut_ptr().cast(),
                ..request
            };
            NOTIFIED.set(None);
            LIMIT.set(Some(limit));
            let result = execute(&request, Some(&Destination::Title)).map(drop);
            LIMIT.set(None);
            assert_eq!(result, expected, "{key:?} limit={limit}");
            assert_eq!(NOTIFIED.take(), Some((request.destination as usize, size)));
            if limit == 0 {
                baseline = out;
            } else {
                assert!(out == baseline, "cached output differed from direct output");
                assert_eq!(
                    shard(&key).lock().unwrap().data.contains_key(&key),
                    cacheable
                );
            }
        }
        baseline
    }

    fn memory_request(source: &[u8], size: usize) -> (Request, Key) {
        let request = Request {
            options: ZLIB | MEMORY_SOURCE,
            source: source.as_ptr().cast(),
            offset: 0,
            source_size: source.len() as u32,
            destination_size: size as u32,
            intermediate_size: 0,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        let key = Key {
            source: Source::Memory(*blake3::hash(source).as_bytes()),
            size: size as u32,
        };
        (request, key)
    }

    fn archive(
        source: &[u8],
        missing: usize,
        size: usize,
        expected: Result<(), HRESULT>,
    ) -> Vec<u8> {
        archive_with_first_read(source, missing, size, expected, None)
    }

    fn archive_with_first_read(
        source: &[u8],
        missing: usize,
        size: usize,
        expected: Result<(), HRESULT>,
        first_read: Option<&[u8]>,
    ) -> Vec<u8> {
        let cacheable = expected.is_ok() && missing == 0 && first_read.is_none();
        with_archive(source, missing, size, first_read, |request, key| {
            compare(request, key, expected, cacheable)
        })
    }

    fn with_archive<R>(
        source: &[u8],
        missing: usize,
        size: usize,
        first_read: Option<&[u8]>,
        run: impl FnOnce(Request, Key) -> R,
    ) -> R {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Relaxed);
        let path = std::env::temp_dir().join(format!("larp-zlib-{}-{id}.rpf", std::process::id()));
        std::fs::write(&path, source).unwrap();
        let handle = std::fs::File::open(&path).unwrap();
        let id = store::FileId::of(path.to_str().unwrap(), &handle);
        let file = Instance {
            base: Object::new("dstorage file", &FILE_VTABLE),
            refs: std::sync::atomic::AtomicU32::new(1),
            state: File::new(handle, id),
        };
        // Feed the pooled reader a different record. Recovery reads the
        // original file, so no file needs to change while open.
        let alternate = path.with_extension("first");
        if let Some(bytes) = first_read {
            assert_eq!(bytes.len(), source.len());
            std::fs::write(&alternate, bytes).unwrap();
            let reader = std::fs::File::open(&alternate).unwrap();
            file.state.readers.lock().unwrap().push(reader);
        }
        let (mut request, mut key) = memory_request(source, size);
        request.source = std::ptr::from_ref(&file).cast();
        request.options = ZLIB;
        request.source_size -= missing as u32;
        key.source = Source::File {
            generation: file.state.generation,
            offset: 0,
            bytes: request.source_size,
        };
        let out = run(request, key);
        drop(file);
        if first_read.is_some() {
            std::fs::remove_file(alternate).unwrap();
        }
        std::fs::remove_file(path).unwrap();
        out
    }

    #[test]
    fn aligned_retry_requires_the_record_but_not_sector_padding_at_eof() {
        let path = std::env::temp_dir().join(format!("larp-aligned-{}.rpf", std::process::id()));
        let bytes: Vec<u8> = (0..4133).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        // Exercise the same range calculations even without direct I/O support.
        let file = std::fs::File::open(&path).unwrap();
        for at in [0, 4093, 4096, 4097] {
            let mut buf = vec![0; bytes.len() - at];
            assert_eq!(read_aligned(&file, &mut buf, at as u64), Some(()));
            assert_eq!(buf, bytes[at..]);
        }
        let eof = bytes.len() as u64;
        for at in [eof - 1, eof, eof + 1, i64::MAX as u64 - 16, u64::MAX] {
            let mut buf = [0xa5; 16];
            assert_eq!(read_aligned(&file, &mut buf, at), None);
            assert_eq!(buf, [0xa5; 16]);
        }
        assert_eq!(read_aligned(&file, &mut [], 0), None);
        assert_eq!(read_aligned(&file, &mut vec![0; MAX_RECORD_BYTES + 1], 4095), None);
        // A short direct read falls back to the original reader's byte count.
        let mut buf = [0xa5; 2];
        assert_eq!(read_retry(&file, &mut buf, eof - 1), Err((1, super::super::END_OF_FILE)));
        assert_eq!(buf, [bytes[bytes.len() - 1], 0xa5]);
        drop(file);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn denied_direct_reopen_retries_on_the_original_handle() {
        use std::os::windows::fs::OpenOptionsExt;

        let path = std::env::temp_dir().join(format!("larp-buffered-{}.rpf", std::process::id()));
        std::fs::write(&path, b"prefix-record").unwrap();
        let file = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        assert!(reopen_uncached(&file).is_none());
        let mut buf = [0; 6];
        assert_eq!(read_retry(&file, &mut buf, 7), Ok(()));
        assert_eq!(&buf, b"record");
        drop(file);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    #[ignore = "requires a Windows volume supporting unbuffered reads"]
    fn direct_retry_verifies_a_record_across_sectors_and_releases_handles() {
        let record = compressed(262144);
        let mut bad = record.clone();
        *bad.last_mut().unwrap() ^= 1;
        let mut out = vec![0; 262144];
        assert!(super::super::inflate_zlib(&bad, &mut out).is_err());
        out.fill(0xa5);

        let path = std::env::temp_dir().join(format!("larp-direct-{}.rpf", std::process::id()));
        let mut bytes = vec![0x42; 4093];
        bytes.extend_from_slice(&record);
        std::fs::write(&path, &bytes).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let eof = bytes.len() as u64;
        let n = retry_archive(&bad, &mut out, Some("test.rpf"), 4093, Some(eof), |buf, at| {
            let reader = reopen_uncached(&file).unwrap();
            read_aligned(&reader, buf, at).ok_or((0, INVALID_DATA))
        });
        assert_eq!(n, Ok(out.len()));
        assert!(out.iter().all(|&byte| byte == 0x33));

        // FILE_SHARE_READ excludes deletion while any reopened handle lives.
        let reader = reopen_uncached(&file).unwrap();
        assert_eq!(read_aligned(&reader, &mut [0; 2], eof - 1), None);
        assert!(std::panic::catch_unwind(move || {
            let _reader = reader;
            panic!("unwind during retry");
        }).is_err());
        drop(file);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn shorter_verified_reread_cannot_publish_the_failed_decoders_tail() {
        let mut bad = compressed(8192);
        *bad.last_mut().unwrap() ^= 1;
        let mut good = compressed(4096);
        assert!(good.len() <= bad.len());
        good.resize(bad.len(), 0);

        // Prove the original decoder writes past the end of the good stream.
        let mut partial = vec![0xa5; 8192];
        assert_eq!(super::super::inflate(&bad, &mut partial), Err(INVALID_DATA));
        assert_eq!(partial[4096], 0x33);
        Scratch::intermediate(8192).unwrap().fill(0xcc);
        let out = archive_with_first_read(&good, 0, 8192, Ok(()), Some(&bad));
        assert_eq!(&out[..4096], &[0x33; 4096]);
        assert_eq!(&out[4096..], &[0xa5; 4096]);
    }

    #[test]
    fn shorter_verified_reread_clears_a_held_mips_failed_tail() {
        use larp_gpu::mips;
        let mut bad = compressed(8192);
        *bad.last_mut().unwrap() ^= 1;
        let mut good = compressed(4096);
        good.resize(bad.len(), 0);
        with_archive(&good, 0, 8192, Some(&bad), |mut request, _| {
            let at = mips::read_into(mips::HANDLE, 0, 8192);
            let held = mips::destination(at as usize, 8192);
            assert!(matches!(held, Destination::Buffer(_)));
            // SAFETY: the test has exclusive use of the held buffer.
            unsafe { at.write_bytes(0xa5, 8192) };
            request.destination = at.cast();
            let old = LIMIT.replace(Some(0));
            NOTIFIED.set(None);
            let result = execute(&request, Some(&held)).map(drop);
            LIMIT.set(old);
            // SAFETY: the initialized buffer is still held by this worker.
            let bytes = unsafe { std::slice::from_raw_parts(at, 8192) }.to_vec();
            mips::landed(held, result.is_ok());
            assert_eq!(result, Ok(()));
            assert_eq!(NOTIFIED.take(), None);
            assert_eq!(bytes[..4096], [0x33; 4096]);
            assert_eq!(bytes[4096..], [0; 4096]);
        });
    }

    #[test]
    fn padded_short_stream_publishes_only_the_returned_prefix() {
        // A fixed-Huffman 'A' followed by enough input padding to exercise
        // libdeflate's fast loop, which stores two bytes for one literal.
        let mut stream = vec![0x78, 0x9c, 0x73, 0x04, 0, 0, 0x42, 0, 0x42];
        stream.extend_from_slice(&[0; 64]);
        let (request, key) = memory_request(&stream, 4096);
        let out = compare(request, key, Ok(()), true);
        assert_eq!(out[0], b'A');
        assert!(out[1..].iter().all(|&byte| byte == 0xa5));
    }

    fn check_scratch_routes(setting: &str, codec: &str) {
        if !alone_with_env("LARP_TEST_COLD_SCRATCH", &[
            ("LARP_INFLATE_REUSE", setting), ("LARP_NO_MODS", "1"), ("LARP_INFLATE", codec),
        ]) {
            return;
        }
        assert_eq!(cold_scratch(), !cfg!(feature = "continuation"));
        assert_eq!(super::super::use_libdeflate(), codec != "zlib");
        let mut input = compressed(4096);
        let (mut request, _) = memory_request(&input, 8192);
        let entry = Miss(None).serve(&request, SourceBytes::Memory(&input)).unwrap();
        assert!(matches!(&entry, Entry::Uncached(_)));
        let mut out = vec![0xa5; 8192];
        assert_eq!(entry.fill(&request, &mut out), Ok(4096));
        assert_eq!(&out[..4096], &[0x33; 4096]);
        assert_eq!(&out[4096..], &[0xa5; 4096]);

        // Hold the first allocation live so the intermediate must get
        // separate storage as well.
        request.options |= 1 << 1;
        request.intermediate_size = 8192;
        let bc = super::super::unpacked_source(&request, 1).unwrap();
        assert_eq!(&*bc, &[0x33; 4096]);
        drop(bc);
        drop(entry);

        *input.last_mut().unwrap() ^= 1;
        let (broken, _) = memory_request(&input, 8192);
        let failed = Miss(None).serve(&broken, SourceBytes::Memory(&input)).unwrap();
        assert!(matches!(failed, Entry::Replay(SourceBytes::Memory(bytes)) if std::ptr::eq(bytes, &input[..])));
    }

    #[test]
    fn fresh_output_and_bcpack_intermediate_keep_private_prefixes() {
        check_scratch_routes("scratch", "libdeflate");
    }

    #[test]
    fn combined_cache_and_scratch_leave_fallback_codec_intact() {
        check_scratch_routes("combined", "zlib");
    }

    #[test]
    fn zlib_before_bcpack_exposes_only_the_inflated_bytes_on_reuse() {
        let mut retained = super::super::Scratch::intermediate(16384).unwrap();
        retained.fill(0xa5);
        let at = retained.as_ptr();
        drop(retained);
        let compressed = compressed(4096);
        let (mut request, _) = memory_request(&compressed, 8192);
        request.options |= 1 << 1;
        request.intermediate_size = 8192;
        let packed = super::super::unpacked_source(&request, 1).unwrap();
        assert_eq!(packed.as_ptr(), at);
        assert_eq!(&*packed, &[0x33; 4096]);
    }

    #[test]
    fn damaged_streams_preserve_partial_writes_error_and_untouched_tail() {
        for (size, payload) in [(65536, 65536), (393216, 393216), (393216, 393216 - 4096)] {
            let mut source = compressed(payload);
            *source.last_mut().unwrap() ^= 1;
            let out = archive(&source, 0, size, Err(INVALID_DATA));
            assert!(out[..payload].iter().all(|&b| b == 0x33));
            assert!(out[payload..].iter().rev().take(64).all(|&b| b == 0xa5));
            let (request, key) = memory_request(&source, size);
            let out = compare(request, key, Err(INVALID_DATA), false);
            assert!(out[..payload].iter().all(|&b| b == 0x33));
        }
        let (request, key) = memory_request(b"not a zlib stream", 65536);
        assert!(
            compare(request, key, Err(INVALID_DATA), false)
                .iter()
                .all(|&b| b == 0xa5)
        );
    }

    #[test]
    fn complete_short_and_truncated_records_use_the_same_destination_contract() {
        let full = compressed(65536);
        for missing in 0..=4 {
            let out = archive(&full, missing, 65536, Ok(()));
            assert!(out.iter().all(|&b| b == 0x33));
        }
        archive(&full, 5, 65536, Err(INVALID_DATA));
        archive(&full, 1, 131072, Err(INVALID_DATA));
        let (request, key) = memory_request(&full[..full.len() - 1], 65536);
        compare(request, key, Err(INVALID_DATA), false);
        // Uncacheable output sizes must continue through the ordinary path.
        let (request, key) = memory_request(&full, 4 * MIB + 1);
        let out = compare(request, key, Ok(()), false);
        assert_eq!(out[65536], 0xa5);
        let short = compressed(61440);
        let out = archive(&short, 0, 65536, Ok(()));
        assert!(out[..61440].iter().all(|&b| b == 0x33));
        assert!(out[61440..].iter().all(|&b| b == 0xa5));
    }

    fn key(i: u64) -> Key {
        Key {
            source: Source::File {
                generation: i,
                offset: 0,
                bytes: 4,
            },
            size: 8,
        }
    }

    #[test]
    fn memory_counts_charge_capacity_and_preserve_replacement_order() {
        let shards = [Mutex::new(Shard::default())];
        let mut data = Vec::with_capacity(64);
        data.extend_from_slice(&[1; 17]);
        let capacity = data.capacity();
        let id = Key { size: 64, ..key(1) };
        let mut retired = Vec::with_capacity(2);
        let mut guard = shards[0].lock().unwrap();
        guard.insert(id, Arc::new(data), capacity, &mut retired);
        guard.insert(id, Arc::new(vec![0; 3]), capacity, &mut retired);
        assert!(decoded_sample(&shards).is_none());
        let tracked = guard.payload.counter().is_some();
        drop(guard);
        let before = decoded_sample(&shards);
        if tracked {
            assert_eq!(before, Some((capacity, 17, 1)));
        } else {
            assert_eq!(before, None);
        }
        let mut guard = shards[0].lock().unwrap();
        assert_eq!(guard.order.iter().copied().collect::<Vec<_>>(), [id]);
        guard.trim(0, 0, &mut retired);
        drop(guard);
        assert_eq!(decoded_sample(&shards), tracked.then_some((0, 0, 0)));
        assert_eq!(retired[0].len(), 17);
    }

    #[test]
    fn memory_counts_spares_skip_busy_and_expired_workers() {
        let worker = Arc::new(Mutex::new(Spares::new()));
        let workers = Mutex::new(vec![Arc::downgrade(&worker)]);
        let mut held = worker.lock().unwrap();
        held.put(Vec::with_capacity(16));
        assert_eq!(spare_sample(&workers), None);
        let expected = held.bytes;
        drop(held);
        assert_eq!(spare_sample(&workers), Some(expected));
        drop(worker);
        assert_eq!(spare_sample(&workers), Some(0));
    }

    #[test]
    fn stored_result_respects_ram_admission_and_keeps_only_the_verified_prefix() {
        let key = Key { size: 16384, ..key(u64::MAX) };
        let cached = || shard(&key).lock().unwrap().get(&key);
        let payload = vec![0x31; key.size as usize - 7];
        Miss(None).remember_stored(&payload);
        assert!(cached().is_none());
        Miss::new(key, MIB).remember_stored(&vec![0; key.size as usize + 1]);
        assert!(cached().is_none());
        Miss::new(key, MIB).remember_stored(&payload);
        let hit = cached().expect("disk hit retained for the next read");
        assert_eq!(hit.as_slice(), payload);
        assert_eq!(hit.capacity(), key.size as usize);
    }

    fn spare_bytes() -> (usize, usize) {
        SPARES.with(|spares| {
            let spares = lock_spares(spares);
            assert_eq!(spares.bytes, spares.idle.iter().map(Vec::capacity).sum::<usize>());
            assert!(spares.bytes <= SPARE_BYTES && spares.idle.len() <= SPARE_COUNT);
            assert!(spares.idle.iter().all(Vec::is_empty));
            (spares.idle.len(), spares.bytes)
        })
    }

    #[test]
    fn spare_buffers_fit_closely_and_stay_within_one_workers_bound() {
        let mut spares = Spares::new();
        let buffer = |capacity| {
            let data = vec![0xa5; capacity];
            assert_eq!(data.capacity(), capacity);
            data
        };
        for capacity in [73728, 65536, 73729] {
            spares.put(buffer(capacity));
        }
        // The closest first, then up to an eighth more, never less or more.
        assert_eq!(spares.take(65536).map(|d| (d.len(), d.capacity())), Some((0, 65536)));
        assert_eq!(spares.take(65536).map(|d| d.capacity()), Some(73728));
        assert_eq!(spares.take(65536), None);
        assert_eq!(spares.take(73730), None);
        assert_eq!(spares.bytes, 73729);

        // Too large for the bound: dropped, and what is kept stays.
        spares.put(buffer(SPARE_BYTES + 1));
        spares.put(Vec::new());
        assert_eq!((spares.idle.len(), spares.bytes), (1, 73729));
        // The oldest make room, by bytes and by count.
        for capacity in [4096, SPARE_BYTES - 4096, 8192] {
            spares.put(buffer(capacity));
        }
        assert_eq!((spares.idle.len(), spares.bytes), (1, 8192));
        spares.put(buffer(SPARE_BYTES));
        assert_eq!((spares.idle.len(), spares.bytes), (1, SPARE_BYTES));
        spares.put(buffer(1));
        assert_eq!((spares.idle.len(), spares.bytes), (1, 1));
        for _ in 0..2 * SPARE_COUNT {
            spares.put(buffer(4096));
        }
        assert_eq!((spares.idle.len(), spares.bytes), (SPARE_COUNT, SPARE_COUNT * 4096));
    }

    /// Decodes `source` through the cache on this worker, at the shard's limit.
    fn decode(source: &[u8], size: usize, limit: usize) -> Arc<Vec<u8>> {
        let (request, key) = memory_request(source, size);
        match Miss::new(key, limit).serve(&request, SourceBytes::Memory(source)).unwrap() {
            Entry::Decoded(data) => data,
            _ => panic!("a valid stream is cached"),
        }
    }

    #[test]
    fn evicted_outputs_are_reused_without_changing_what_is_decoded() {
        const CHILD: &str = "LARP_TEST_INFLATE_SPARES";
        if !alone(CHILD) {
            return;
        }
        let size = 65536;
        // Distinct full streams, then a short one, which must not show the
        // longer output that was in its buffer.
        let payload = |i: usize| -> Vec<u8> {
            (0..if i % 3 == 2 { size / 2 } else { size }).map(|at| (at * 7 + at / 251 + i) as u8).collect()
        };
        let mut reused = 0;
        for i in 0..96 {
            let expected = payload(i);
            let mut packed = vec![0; zlib_rs::compress_bound(expected.len())];
            let (stream, code) = zlib_rs::compress_slice(&mut packed, &expected, Default::default());
            assert_eq!(code, zlib_rs::ReturnCode::Ok);
            // One entry a shard: each insert into a used shard evicts one.
            let spare = SPARES.with(|spares| lock_spares(spares).idle.first().map(|data| data.as_ptr()));
            let data = decode(stream, size, size);
            assert_eq!(*data, expected);
            assert_eq!(data.capacity(), size);
            if let Some(spare) = spare {
                assert_eq!(data.as_ptr(), spare);
                reused += 1;
            }
            drop(data);
            // What this worker holds besides the cache is at most one eviction.
            assert!(spare_bytes().0 <= 1);
        }
        // Only the output after a shard's first has nothing to reuse.
        assert!(reused >= 95 - SHARDS, "{reused}");

        // A failed decode returns its buffer, not its bytes.
        let before = spare_bytes();
        let mut bad = compressed(size);
        *bad.last_mut().unwrap() ^= 1;
        let (request, bad_key) = memory_request(&bad, size);
        let entry = Miss::new(bad_key, size).serve(&request, SourceBytes::Memory(&bad)).unwrap();
        assert!(matches!(entry, Entry::Replay(_)));
        assert_eq!(spare_bytes().0, before.0.max(1));

        // Stored results take the same buffers and keep only their own prefix.
        let key = Key { size: size as u32, ..key(u64::MAX - 1) };
        Miss::new(key, size).remember_stored(&[0x31; 100]);
        assert_eq!(shard(&key).lock().unwrap().get(&key).unwrap().as_slice(), [0x31; 100]);

        // Pressure leaves nothing behind on this worker.
        release_decoded();
        assert_eq!(spare_bytes(), (0, 0));
    }

    #[test]
    fn pressure_frees_the_buffers_of_parked_workers_at_once() {
        const CHILD: &str = "LARP_TEST_INFLATE_PARKED";
        if !alone(CHILD) {
            return;
        }
        let size = 65536;
        let held = || -> usize {
            WORKER_SPARES.lock().unwrap().iter().filter_map(Weak::upgrade).map(|s| lock_spares(&s).bytes).sum()
        };
        let (parked, resume) = (std::sync::Barrier::new(4), std::sync::Barrier::new(4));
        std::thread::scope(|scope| {
            let workers = [0, 1, 2u8].map(|i| {
                let (parked, resume) = (&parked, &resume);
                scope.spawn(move || {
                    let releases = RELEASES.load(Relaxed);
                    keep_spares(releases, (0..=i).map(|_| Vec::with_capacity(size)));
                    assert_eq!(spare_bytes().0, usize::from(i) + 1);
                    parked.wait();
                    resume.wait();
                    // Awake again: nothing old to reuse, and what was in use
                    // across the release is not kept either.
                    assert!(take_spare(size, size).is_none());
                    keep_spares(releases, std::iter::once(Vec::with_capacity(size)));
                    assert_eq!(spare_bytes(), (0, 0));
                    // New ones are.
                    keep_spares(RELEASES.load(Relaxed), std::iter::once(Vec::with_capacity(size)));
                    assert_eq!(spare_bytes(), (1, size));
                })
            });
            parked.wait();
            let before = held();
            release_decoded();
            let after = held();
            // Let the workers go before a failure here could leave them waiting.
            resume.wait();
            assert_eq!((before, after), (6 * size, 0), "freed while every worker was parked");
            // The scope alone does not wait for thread-local destructors.
            for worker in workers {
                worker.join().unwrap();
            }
        });
        // Workers that ended leave nothing.
        assert_eq!(held(), 0);
    }

    #[test]
    fn a_buffer_still_being_copied_is_never_reused() {
        const CHILD: &str = "LARP_TEST_INFLATE_SHARED";
        if !alone(CHILD) {
            return;
        }
        let size = 8192;
        let mut held = Vec::new();
        for i in 0..64u8 {
            let mut packed = vec![0; zlib_rs::compress_bound(size)];
            let (stream, _) = zlib_rs::compress_slice(&mut packed, &vec![i; size], Default::default());
            held.push(decode(stream, size, size));
            assert_eq!(spare_bytes(), (0, 0));
        }
        for (i, data) in held.iter().enumerate() {
            assert_eq!(data.as_slice(), vec![i as u8; size]);
        }
    }

    #[test]
    fn a_spare_the_cache_would_refuse_is_not_spent_on_an_output() {
        SPARES.with(|spares| lock_spares(spares).put(Vec::with_capacity(9000)));
        assert!(take_spare(8192, 8999).is_none());
    }

    #[test]
    fn only_verified_bytes_become_visible_in_reserved_output() {
        let mut input = compressed(4096);
        let mut data = Vec::with_capacity(8192);
        *input.last_mut().unwrap() ^= 1;
        assert_eq!(inflate_uninit(&input, &mut data, 8192), Err(INVALID_DATA));
        assert!(data.is_empty());
        *input.last_mut().unwrap() ^= 1;
        inflate_uninit(&input, &mut data, 8192).unwrap();
        assert_eq!(data, [0x33; 4096]);
    }

    #[test]
    fn retained_output_survives_the_release_without_a_second_allocation() {
        let (request, _) = memory_request(b"test", 8192);
        let cache = std::cell::RefCell::new(Some(Arc::new(vec![0x35u8; 4133])));
        let alive = Arc::downgrade(cache.borrow().as_ref().unwrap());
        let calls = std::cell::Cell::new(0);
        let result = reserve_or_share(&request, |local, size| {
            assert_eq!((calls.replace(1), size), (0, 8192));
            local.try_reserve_exact(usize::MAX)
        }, || {
            assert_eq!(calls.replace(3), 2);
            drop(cache.borrow_mut().take());
        }, || {
            assert_eq!(calls.replace(2), 1);
            cache.borrow().clone()
        }).unwrap();
        assert_eq!(calls.get(), 3);
        let Reservation::Shared(output) = result else { panic!("expected an owned peer result") };
        assert_eq!(alive.strong_count(), 1);
        assert_eq!(output.as_slice(), &[0x35u8; 4133]);
        drop(output);
        assert!(alive.upgrade().is_none());
    }

    #[test]
    fn ample_output_space_never_runs_the_recovery_probe() {
        let (request, _) = memory_request(b"test", 8192);
        let result = reserve_or_share(&request, Vec::try_reserve_exact, || panic!("release"),
            || panic!("probe")).unwrap();
        let Reservation::Local(data) = result else { panic!("unexpected peer") };
        assert!(data.is_empty() && data.capacity() >= 8192);
    }

    #[test]
    fn allocation_releases_once_and_retries_once_or_returns_oom() {
        let (request, _) = memory_request(b"test", 4096);
        for fail_again in [false, true] {
            let mut attempts = 0;
            let releases = std::cell::Cell::new(0);
            let result = allocate_output(&request, |data, size| {
                assert_eq!(releases.get(), attempts);
                attempts += 1;
                let fail = attempts == 1 || fail_again;
                data.try_reserve_exact(if fail { usize::MAX } else { size })
            }, || releases.set(releases.get() + 1));
            assert_eq!((attempts, releases.get()), (2, 1));
            if fail_again {
                assert_eq!(result.unwrap_err(), super::super::E_OUTOFMEMORY);
            } else {
                let data = result.unwrap();
                assert!(data.is_empty() && data.capacity() >= 4096);
            }
        }
        let data = allocate_output(&request, Vec::try_reserve_exact, || panic!("unneeded release")).unwrap();
        assert!(data.is_empty() && data.capacity() >= 4096);
    }

    #[test]
    fn full_referenced_sweep_releases_last_arcs_after_unlock_and_charges_capacity() {
        let bucket = Mutex::new(Shard::default());
        let mut retired = Vec::new();
        let mut weak = Vec::new();
        let budget = MAX_ENTRIES * 8;
        for i in 0..MAX_ENTRIES as u64 {
            let value = Arc::new(vec![3; 8]);
            weak.push(Arc::downgrade(&value));
            insert_and_collect(&bucket, Admission::new(key(i), budget), &value, &mut retired);
            bucket.lock().unwrap().get(&key(i)).unwrap();
        }
        let active = weak[1].upgrade().unwrap();
        let mut bytes = Vec::with_capacity(budget);
        bytes.push(7);
        let decoded = Arc::new(bytes);
        let admission = Admission::new(key(9000), budget);
        insert_and_collect(&bucket, admission, &decoded, &mut retired);
        assert_eq!(retired.len(), MAX_ENTRIES);
        assert_eq!(Arc::strong_count(&retired[0]), 1);
        assert!(weak.iter().all(|w| w.upgrade().is_some()));
        {
            let shard = bucket.try_lock().expect("shard unlocked before releasing evictions");
            assert_eq!((shard.used, shard.order.len(), shard.data.len()), (budget, 1, 1));
        }
        retired.clear();
        assert!(weak[0].upgrade().is_none());
        assert_eq!(Arc::strong_count(&active), 1);
        assert_eq!(active.as_slice(), &[3; 8]);
        drop(active);
        assert!(weak.iter().all(|w| w.upgrade().is_none()));
        // A duplicate cannot evict the winner, even with a full budget.
        insert_and_collect(&bucket, admission, &Arc::new(vec![9; 8]), &mut retired);
        assert!(retired.is_empty());
        assert!(Arc::ptr_eq(&bucket.lock().unwrap().get(&key(9000)).unwrap(), &decoded));
    }

    #[test]
    fn racing_decodes_publish_only_one_value() {
        let bucket = Mutex::new(Shard::default());
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for i in 0..4 {
                let (bucket, start) = (&bucket, &start);
                scope.spawn(move || {
                    let value = Arc::new(vec![i; 8]);
                    start.wait();
                    insert_and_collect(bucket, Admission::new(key(0), 8), &value, &mut Vec::new());
                    assert_eq!(value.as_slice(), &[i; 8]);
                });
            }
        });
        let shard = bucket.lock().unwrap();
        assert_eq!((shard.used, shard.order.len(), shard.data.len()), (8, 1, 1));
    }

    /// Whether this is the test's own process, where the process-wide cache is
    /// its alone. Otherwise runs it there: clearing or filling the cache must
    /// not race the cache hit tests.
    fn alone(child: &str) -> bool {
        alone_with_env(child, &[])
    }

    pub(in crate::modules::dstorage) fn alone_with_env(child: &str, env: &[(&str, &str)]) -> bool {
        if std::env::var_os(child).is_some() {
            return true;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
            .env(child, "1")
            .envs(env.iter().copied())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        false
    }

    #[test]
    fn adaptive_reclaim_is_explicit_and_scales_the_configured_budget() {
        for (value, expected) in [
            (None, ZlibReclaim::Off),
            (Some("0"), ZlibReclaim::Off),
            (Some("invalid"), ZlibReclaim::Off),
            (Some("1"), ZlibReclaim::Full),
            (Some("yes"), ZlibReclaim::Full),
            (Some(" true "), ZlibReclaim::Full),
            (Some("ON"), ZlibReclaim::Full),
            (Some(" Adaptive "), ZlibReclaim::Adaptive),
        ] {
            let policy = super::super::Scheduling::from_env(|name| {
                value
                    .filter(|_| name == "LARP_DSTORAGE_ZLIB_RECLAIM")
                    .map(str::to_owned)
            });
            assert_eq!(policy.zlib_reclaim, expected);
            assert_eq!(
                policy.ram_pressure_handler().is_some(),
                expected != ZlibReclaim::Off
            );
        }
        for (ram, low_mb) in [(8, 0), (15, 48), (31, 128), (48, 192)] {
            let full = budget_mb(Some(ram)) * MIB / SHARDS;
            assert_eq!(ZlibReclaim::Adaptive.limit(full) * SHARDS, low_mb * MIB);
            assert_eq!(ZlibReclaim::Off.limit(full), full);
            assert_eq!(ZlibReclaim::Full.limit(full), 0);
        }
    }

    #[test]
    fn adaptive_trim_preserves_second_chances_and_charges_whole_buffers() {
        let mut cache = Shard::default();
        let mut retired = Vec::with_capacity(8);
        for i in 0..8 {
            let mut data = vec![i as u8; 8];
            data.truncate(1);
            cache.insert(key(i), Arc::new(data), 64, &mut retired);
        }
        let held = cache.data[&key(1)].0.clone();
        let idle = Arc::downgrade(&cache.data[&key(3)].0);
        for i in [0, 2] {
            cache.get(&key(i)).unwrap();
        }
        cache.trim(ZlibReclaim::Adaptive.limit(64), MAX_ENTRIES, &mut retired);
        assert_eq!(cache.order, [key(0), key(2)]);
        assert_eq!((cache.used, cache.data.len(), retired.len()), (16, 2, 6));
        assert!(idle.upgrade().is_some());
        drop(retired);
        assert!(idle.upgrade().is_none());
        assert_eq!(Arc::strong_count(&held), 1);
        assert_eq!(held.as_slice(), &[1]);
    }

    #[test]
    fn reclaim_defaults_off_and_preserves_cache_hits_and_spares() {
        if !alone("LARP_TEST_ZLIB_RECLAIM_OFF") {
            return;
        }
        let src = compressed(4096);
        let (req, _) = memory_request(&src, 4096);
        LIMIT.set(Some(MIB));
        let active = decode(&src, 4096, MIB);
        keep_spares(RELEASES.load(Relaxed), std::iter::once(vec![0; 4096]));
        for value in [None, Some("0"), Some("off"), Some("invalid")] {
            let policy = super::super::Scheduling::from_env(|name| {
                value.filter(|_| name == "LARP_DSTORAGE_ZLIB_RECLAIM").map(str::to_owned)
            });
            assert!(policy.ram_pressure_handler().is_none());
            assert!(matches!(lookup(&req), Lookup::Hit(hit) if Arc::ptr_eq(&active, &hit)));
            assert_eq!(spare_bytes(), (1, 4096));
        }
    }

    #[test]
    fn pressure_wakes_a_worker_and_blocks_readmission_until_recovery() {
        if !alone("LARP_TEST_ZLIB_RECLAIM_ON") {
            return;
        }
        let policy = super::super::Scheduling::from_env(|name| {
            (name == "LARP_DSTORAGE_ZLIB_RECLAIM").then(|| "1".to_owned())
        });
        let report = policy.ram_pressure_handler().unwrap();
        let scheduler = super::super::scheduler().unwrap();
        let src = compressed(4096);
        let (req, key) = memory_request(&src, 4096);
        LIMIT.set(Some(MIB));
        let active = decode(&src, 4096, MIB);
        let idle = Arc::downgrade(&Admission::new(self::key(2), MIB).remember(vec![1; 8]));
        keep_spares(RELEASES.load(Relaxed), std::iter::once(vec![0; 4096]));
        let before = RELEASES.load(Relaxed);

        // Contention must neither block the present thread nor lose the retry.
        let lanes = scheduler.lock();
        report(true);
        assert!(!under_pressure());
        drop(lanes);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while idle.upgrade().is_some() || Arc::strong_count(&active) != 1 {
            assert!(std::time::Instant::now() < deadline, "worker did not reclaim decoded blocks");
            report(true);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(RELEASES.load(Relaxed), before + 1);
        assert_eq!(spare_bytes(), (0, 0));
        assert_eq!(active.as_slice(), &[0x33; 4096]);
        assert!(matches!(lookup(&req), Lookup::Miss(Miss(None))));
        let mut out = vec![0; 4096];
        let req = Request { destination: out.as_mut_ptr().cast(), ..req };
        execute(&req, Some(&Destination::Title)).unwrap();
        assert_eq!(out, active.as_slice());

        // Both a disk promotion and a decode started before the sweep can
        // arrive late. Neither may refill a shard or the worker spare pool.
        Miss::new(key, MIB).remember_stored(&active);
        let _ = Admission::new(key, MIB).remember(vec![0; 4096]);
        keep_spares(RELEASES.load(Relaxed), std::iter::once(vec![0; 4096]));
        assert_eq!(spare_bytes(), (0, 0));
        assert!(shard(&key).lock().unwrap().data.is_empty());
        report(false);
        assert!(matches!(lookup(&req), Lookup::Miss(Miss(Some(_)))));
        execute(&req, Some(&Destination::Title)).unwrap();
        assert!(matches!(lookup(&req), Lookup::Hit(hit) if hit.as_slice() == active.as_slice()));
    }

    #[test]
    fn adaptive_required_scratch_releases_once_and_retries_before_failing() {
        if !alone("LARP_TEST_ADAPTIVE_SCRATCH") {
            return;
        }
        let failed = || Vec::<u8>::new().try_reserve_exact(usize::MAX).unwrap_err();
        for (policy, succeeds, calls) in [
            (ZlibReclaim::Off, false, 1),
            (ZlibReclaim::Full, false, 1),
            (ZlibReclaim::Adaptive, false, 2),
            (ZlibReclaim::Adaptive, true, 2),
        ] {
            set_pressure(policy);
            let before = RELEASES.load(Relaxed);
            let mut attempts = 0;
            let output = required_scratch(|| {
                attempts += 1;
                if succeeds && attempts == 2 {
                    Scratch::intermediate(4096)
                } else {
                    Err(failed())
                }
            });
            assert_eq!(output.is_ok(), succeeds);
            assert_eq!(attempts, calls);
            assert_eq!(RELEASES.load(Relaxed) - before, calls - 1);
            assert_eq!(pressure(), if calls == 2 { ZlibReclaim::Full } else { policy });
        }
    }

    #[test]
    fn adaptive_worker_reuses_hot_bytes_until_oom_then_recovers() {
        if !alone_with_env(
            "LARP_TEST_ZLIB_ADAPTIVE",
            &[
                ("LARP_INFLATE_CACHE_MB", "1"),
                ("LARP_DSTORAGE_ZLIB_RECLAIM", "adaptive"),
                ("LARP_DSTORAGE_WORKERS", "1"),
            ],
        ) {
            return;
        }
        let report = super::super::scheduling().ram_pressure_handler().unwrap();
        let _scheduler = super::super::scheduler().unwrap();
        let full = budget();
        assert_eq!(full, 65536);
        let low = full / 4;
        // One source, four padded destination sizes: distinct keys, same shard.
        let src = compressed(4096);
        let (request, hot_key) = memory_request(&src, low);
        let bucket = shard(&hot_key);
        let hot = decode(&src, low, full);
        let held = decode(&src, low - 3, full);
        drop(decode(&src, low + 1, full));
        drop(decode(&src, low + 2, full));
        assert_eq!(bucket.lock().unwrap().used, full);
        assert!(matches!(lookup(&request), Lookup::Hit(hit) if Arc::ptr_eq(&hit, &hot)));
        let before = RELEASES.load(Relaxed);
        keep_spares(before, std::iter::once(vec![0; 4096]));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while bucket.lock().unwrap().used != low || Arc::strong_count(&held) != 1 {
            assert!(
                std::time::Instant::now() < deadline,
                "worker did not trim the shard"
            );
            report(true);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        report(true);
        assert_eq!(RELEASES.load(Relaxed), before + 1);
        assert_eq!(pressure(), ZlibReclaim::Adaptive);
        assert_eq!(held.as_slice(), &[0x33; 4096]);
        assert_eq!(spare_bytes(), (0, 0));
        let (large, _) = memory_request(&src, low + 1);
        assert!(matches!(lookup(&large), Lookup::Miss(Miss(None))));

        // Count actual payload reuse for eight identical reads under each
        // policy. Both must produce the same bytes and leave padding intact.
        let reused = || {
            let mut bytes = 0;
            for _ in 0..8 {
                let entry = match lookup(&request) {
                    Lookup::Hit(hit) => {
                        bytes += hit.len();
                        Entry::Decoded(hit)
                    }
                    Lookup::Miss(miss) => miss.serve(&request, SourceBytes::Memory(&src)).unwrap(),
                    Lookup::Direct => panic!("expected a cacheable request"),
                };
                let mut out = vec![0xa5; low];
                assert_eq!(entry.fill(&request, &mut out), Ok(4096));
                assert!(out[..4096].iter().all(|&b| b == 0x33));
                assert!(out[4096..].iter().all(|&b| b == 0xa5));
            }
            bytes
        };
        assert_eq!(reused(), 8 * 4096);

        // Simulated allocation failure requires a full release before retry.
        let mut attempts = 0;
        allocate_output(
            &request,
            |data, size| {
                attempts += 1;
                data.try_reserve_exact(if attempts == 1 { usize::MAX } else { size })
            },
            release_decoded,
        )
        .unwrap();
        report(true);
        assert_eq!(attempts, 2);
        assert_eq!(pressure(), ZlibReclaim::Full);
        assert_eq!(Arc::strong_count(&hot), 1);
        assert_eq!(reused(), 0);
        assert_eq!(bucket.lock().unwrap().used, 0);
        report(false);
        assert_eq!(pressure(), ZlibReclaim::Off);
        assert!(matches!(lookup(&large), Lookup::Miss(Miss(Some(_)))));
        drop(decode(&src, low + 1, full));
        assert!(matches!(lookup(&large), Lookup::Hit(_)));
    }

    #[test]
    fn late_cache_fills_cannot_undo_a_pressure_release() {
        if !alone("LARP_TEST_ZLIB_LATE_FILLS") {
            return;
        }
        LIMIT.set(Some(65536));
        let src = compressed(4096);
        let (request, _) = memory_request(&src, 4096);
        for policy in [ZlibReclaim::Adaptive, ZlibReclaim::Full] {
            for promotion in [false, true] {
                release_decoded();
                let Lookup::Miss(late) = lookup(&request) else {
                    panic!("expected a cold cache")
                };
                assert!(late.admitted());
                // Complete the sweep and recover before the old request resumes.
                // The block fits even the adaptive budget, so size cannot reject it.
                set_pressure(policy);
                reclaim_for_pressure();
                set_pressure(ZlibReclaim::Off);
                let fill = |miss: Miss| {
                    if promotion {
                        miss.remember_stored(&[0x33; 4096]);
                    } else {
                        let entry = miss.serve(&request, SourceBytes::Memory(&src)).unwrap();
                        let Entry::Decoded(bytes) = entry else {
                            panic!("the original request still needs its bytes")
                        };
                        assert_eq!(bytes.as_slice(), &[0x33; 4096]);
                    }
                };
                fill(late);
                let Lookup::Miss(fresh) = lookup(&request) else {
                    panic!("a late fill repopulated the cache after recovery")
                };
                fill(fresh);
                assert!(matches!(lookup(&request), Lookup::Hit(hit) if hit.as_slice() == &[0x33; 4096]));
            }
        }
    }

    #[test]
    fn adaptive_reclaim_bounds_decodes_and_promotions_racing_the_sweep() {
        if !alone("LARP_TEST_ZLIB_ADAPTIVE_RACE") {
            return;
        }
        let full = 65536;
        let low = full / 4;
        LIMIT.set(Some(full));
        let src = compressed(4096);
        let held = decode(&src, full, full);
        let (request, key) = memory_request(&src, low);
        let bucket = shard(&key);
        let (large, large_key) = memory_request(&src, low + 1);
        let Lookup::Miss(late) = lookup(&large) else {
            panic!("expected an uncached oversized block")
        };
        let Lookup::Miss(promotion) = lookup(&request) else {
            panic!("expected an uncached block at the quarter limit")
        };
        set_pressure(ZlibReclaim::Adaptive);
        // A request completing before the sweep must not do the worker's
        // trimming, even when its own result would fit the smaller cache.
        drop(decode(&src, low, full));
        assert_eq!(bucket.lock().unwrap().used, full);
        let start = std::sync::Barrier::new(3);
        std::thread::scope(|scope| {
            let start = &start;
            scope.spawn(move || {
                start.wait();
                promotion.remember_stored(&[0x33; 4096]);
            });
            scope.spawn(move || {
                start.wait();
                Admission::new(large_key, full).remember(vec![0x33; low + 1]);
            });
            start.wait();
            reclaim_for_pressure();
        });
        late.remember_stored(&held);
        assert!(bucket.lock().unwrap().used <= low);
        assert_eq!(Arc::strong_count(&held), 1);
        assert_eq!(held.as_slice(), &[0x33; 4096]);
        // Either racer can finish first. A subsequent miss must still
        // admit up to the full quarter, including at the exact boundary.
        if let Lookup::Miss(miss) = lookup(&request) {
            miss.remember_stored(&held);
        }
        assert!(matches!(lookup(&request), Lookup::Hit(hit) if hit.as_slice() == held.as_slice()));
        assert_eq!(bucket.lock().unwrap().used, low);
        keep_spares(RELEASES.load(Relaxed), std::iter::once(vec![0; 4096]));
        assert_eq!(spare_bytes(), (0, 0));
        set_pressure(ZlibReclaim::Off);
        reclaim_for_pressure();
        assert!(matches!(lookup(&request), Lookup::Hit(_)));
    }

    #[test]
    fn pressure_releases_cache_ownership_but_keeps_active_copies() {
        if !alone("LARP_TEST_DSTORAGE_PRESSURE") {
            return;
        }

        let bucket = shard(&key(0));
        let mut cache = bucket.lock().unwrap();
        cache.insert(key(0), Arc::new(vec![7; 8]), 16, &mut Vec::new());
        cache.insert(key(1), Arc::new(vec![9; 8]), 16, &mut Vec::new());
        let active = cache.get(&key(0)).unwrap();
        let idle = Arc::downgrade(&cache.get(&key(1)).unwrap());
        drop(cache);

        release_decoded();
        assert!(idle.upgrade().is_none());
        assert_eq!(Arc::strong_count(&active), 1);
        assert_eq!(active.as_slice(), &[7; 8]);
        let mut cache = bucket.lock().unwrap();
        assert_eq!((cache.used, cache.order.len(), cache.data.len()), (0, 0, 0));
        cache.insert(key(0), Arc::new(vec![3; 8]), 8, &mut Vec::new());
        assert_eq!(cache.get(&key(0)).unwrap().as_slice(), &[3; 8]);
    }

    #[test]
    fn clock_keeps_hot_entries_and_active_copies_survive_eviction() {
        let mut cache = Shard::default();
        for i in 0..2 {
            cache.insert(key(i), Arc::new(vec![i as u8; 8]), 16, &mut Vec::new());
        }
        let hold = cache.get(&key(0)).unwrap();
        cache.insert(key(2), Arc::new(vec![2; 8]), 16, &mut Vec::new());
        assert!(cache.get(&key(1)).is_none());
        assert!(cache.get(&key(0)).is_some());
        for i in 3..9 {
            cache.insert(key(i), Arc::new(vec![i as u8; 8]), 16, &mut Vec::new());
        }
        assert_eq!(hold.as_slice(), &[0; 8]);
        assert_eq!(cache.used, 16);
    }
    #[test]
    fn concurrent_misses_cannot_double_charge_or_override_a_value() {
        let mut cache = Shard::default();
        for _ in 0..4 {
            cache.insert(key(1), Arc::new(vec![3; 8]), 8, &mut Vec::new());
        }
        assert_eq!((cache.used, cache.order.len()), (8, 1));
        assert!(cache.get(&key(2)).is_none());
        assert!(cache.get(&Key { size: 7, ..key(1) }).is_none());
        cache.insert(key(3), Arc::new(vec![0; 9]), 8, &mut Vec::new());
        assert!(cache.get(&key(1)).is_some());
        assert_eq!(budget_mb(Some(8)), 0);
    }

    #[test]
    fn short_archive_trailer_requires_checksum_and_exact_length() {
        // zlib-compressed 4096 x 'A'.
        let data = [
            120, 156, 237, 193, 1, 13, 0, 0, 0, 194, 160, 108, 239, 95, 202, 30, 14, 40, 0, 0, 0,
            160, 115, 3, 255, 173, 16, 61,
        ];
        for missing in 1..=5 {
            let (head, tail) = data.split_at(data.len() - missing);
            let mut out = vec![0; 4096];
            let result = finish_record(&mut head.to_vec(), &mut out, tail);
            if missing == 5 {
                assert!(result.is_err());
            } else {
                assert_eq!(result.unwrap(), 4096);
                assert!(out.iter().all(|&b| b == b'A'));
            }
            assert!(finish_record(&mut head.to_vec(), &mut out, &[0; 4]).is_err());
            assert!(finish_record(&mut head.to_vec(), &mut [0; 4097], tail).is_err());
        }
    }

    #[test]
    fn oversized_retry_is_skipped_before_rereading_or_writing() {
        let mut oversized = vec![0xa5; MAX_RECORD_BYTES + 1];
        let mut small = [0x33; 16];
        assert_eq!(
            retry_archive(&small, &mut oversized, None, 0, None, |_, _| panic!("unexpected reread")),
            Err("record size outside archive retry limits")
        );
        assert_eq!(
            retry_archive(&oversized, &mut small, None, 0, None, |_, _| panic!("unexpected reread")),
            Err("record size outside archive retry limits")
        );
        assert!(oversized.iter().all(|&b| b == 0xa5));
        assert_eq!(small, [0x33; 16]);

        oversized.truncate(MAX_RECORD_BYTES);
        assert_eq!(
            finish_record(&mut oversized, &mut small, &[0; 4]),
            Err(RetryError::Other("record size outside archive retry limits"))
        );
        assert_eq!(oversized.len(), MAX_RECORD_BYTES);
    }

    #[test]
    fn file_retry_requires_a_complete_valid_stream() {
        let good = [
            120, 156, 237, 193, 1, 13, 0, 0, 0, 194, 160, 108, 239, 95, 202, 30, 14, 40, 0, 0, 0,
            160, 115, 3, 255, 173, 16, 61,
        ];
        let mut bad = good;
        bad[27] ^= 1;
        let mut output = vec![0; 8192];
        assert!(super::super::inflate(&bad, &mut output).is_err());
        let retry = retry_archive(&bad, &mut output, None, 123, None, |buf, _| {
            buf.copy_from_slice(&bad);
            Ok(())
        });
        assert_eq!(retry, Err("incorrect data check"));
        output.fill(0xa5);
        let n = retry_archive(&bad, &mut output, Some("test.rpf"), 123, None, |buf, _| {
            buf.copy_from_slice(&good);
            Ok(())
        })
        .unwrap();
        assert_eq!(n, 4096);
        assert_eq!(&output[..n], &[0x41; 4096]);
        assert!(output[n..].iter().all(|&b| b == 0xa5));
    }

    #[test]
    fn zero_record_diagnosis_requires_two_complete_identical_reads() {
        let zeros = [0; 32];
        let mut damaged = zeros;
        damaged[31] = 1;
        let mut out = [0xa5; 4096];
        let raw = |bytes: &[u8]| super::super::inflate_zlib(bytes, &mut [0; 4096]).unwrap_err();
        for (first, second, expected) in [
            (zeros, zeros, "archive record was all zeros on both reads"),
            (damaged, zeros, raw(&zeros)),
            (zeros, damaged, raw(&damaged)),
            (damaged, damaged, raw(&damaged)),
        ] {
            let result = retry_archive(&first, &mut out, None, 0, None, |buf, _| {
                buf.copy_from_slice(&second);
                Ok(())
            });
            assert_eq!(result, Err(expected));
            assert_eq!(out, [0xa5; 4096]);
        }
        assert_eq!(
            retry_archive(&[], &mut out, None, 0, None, |_, _| panic!("unexpected reread")),
            Err("record size outside archive retry limits")
        );
        assert_eq!(
            retry_archive(&zeros, &mut out, None, 0, None, |_, _| Err((8, INVALID_DATA))),
            Err("archive retry read failed")
        );
        // Exercise the dispatcher with caching disabled and enabled.
        archive(&zeros, 0, 4096, Err(INVALID_DATA));
    }

    #[test]
    fn zero_record_diagnosis_excludes_trailer_bytes_and_preserves_io_errors() {
        let mut out = vec![0xa5; 65536];
        for fail_trailer in [false, true] {
            let read = |buf: &mut [u8], at| {
                if at == 0 {
                    buf.fill(0);
                } else {
                    assert_eq!(at, 32);
                    if fail_trailer {
                        return Err((0, INVALID_DATA));
                    }
                    buf.fill(1);
                }
                Ok(())
            };
            let result = retry_archive(&[0; 32], &mut out, Some("test.rpf"), 0, Some(36), read);
            let why = if fail_trailer {
                "archive retry read failed"
            } else {
                "archive record was all zeros on both reads"
            };
            assert_eq!(result, Err(why));
            assert!(out.iter().all(|&b| b == 0xa5));
        }
    }

    #[test]
    fn failed_reread_never_uses_a_partial_record_or_replaces_the_first_writes() {
        let mut record = compressed(65536);
        let mut out = vec![0xa5; 65536];
        let mut calls = 0;
        let result = retry_archive(&record, &mut out, Some("test.rpf"), 123, Some(4096), |buf, at| {
            calls += 1;
            assert_eq!(at, 123);
            buf[..8].copy_from_slice(&record[..8]);
            Err((8, INVALID_DATA))
        });
        assert_eq!(result, Err("archive retry read failed"));
        assert_eq!(calls, 1);
        assert!(out.iter().all(|&b| b == 0xa5));

        // A different, damaged reread can itself produce all 64 KiB before
        // failing its checksum. None of those writes should escape.
        *record.last_mut().unwrap() ^= 1;
        let result = retry_archive(
            &vec![0; record.len()],
            &mut out,
            Some("test.rpf"),
            123,
            Some(4096),
            |buf, at| {
                if at == 123 {
                    buf.copy_from_slice(&record);
                } else {
                    assert_eq!(at, 123 + record.len() as u64);
                    buf.fill(0);
                }
                Ok(())
            },
        );
        assert!(result.is_err());
        assert!(out.iter().all(|&b| b == 0xa5));
    }

    #[test]
    fn repeated_decode_matches_bytes_and_never_reuses_a_mutated_memory_source() {
        fn serve_with_limit(request: &Request, limit: usize) -> Option<Result<Entry<'_>, HRESULT>> {
            match lookup_with_limit(request, limit) {
                Lookup::Hit(bytes) => Some(Ok(Entry::Decoded(bytes))),
                Lookup::Miss(miss) => Some(super::super::unpacked_source(request, 0)
                    .and_then(|source| miss.serve(request, source))),
                Lookup::Direct => None,
            }
        }

        // Two equal-size compressed streams at the same address, shorter than
        // the destination. A cache hit must not change either written length.
        let mut src: [u8; 28] = [
            120, 156, 237, 193, 1, 13, 0, 0, 0, 194, 160, 108, 239, 95, 202, 30, 14, 40, 0, 0, 0,
            160, 115, 3, 255, 173, 16, 61,
        ];
        let mut req = Request {
            options: ZLIB | MEMORY_SOURCE,
            source: src.as_ptr().cast(),
            offset: 0,
            source_size: src.len() as u32,
            destination_size: 8192,
            intermediate_size: 0,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        assert!(matches!(serve_with_limit(&req, 0), Some(Ok(Entry::Uncached(_)))));
        let decoded = |r: &Request| match serve_with_limit(r, MIB).unwrap().unwrap() {
            Entry::Decoded(bytes) => bytes,
            Entry::Uncached(_) => panic!("cacheable stream unexpectedly bypassed the cache"),
            Entry::Replay(_) => panic!("valid stream unexpectedly failed"),
        };
        let first = decoded(&req);
        let again = decoded(&req);
        assert!(Arc::ptr_eq(&first, &again));
        assert_eq!(first.as_slice(), &[0x41; 4096]);
        src.copy_from_slice(&[
            120, 156, 237, 193, 1, 13, 0, 0, 0, 194, 160, 110, 239, 31, 202, 30, 14, 40, 0, 0, 0,
            160, 115, 3, 15, 60, 32, 61,
        ]);
        req.source = src.as_ptr().cast();
        let changed = decoded(&req);
        assert_eq!(changed.as_slice(), &[0x42; 4096]);
        req.options |= super::super::BCPACK;
        assert!(serve_with_limit(&req, MIB).is_none());
    }

    #[test]
    fn source_ranges_and_output_limits_distinguish_entries() {
        let original = key(1);
        let mut other = original;
        if let Source::File { ref mut offset, .. } = other.source {
            *offset = 65536;
        }
        assert_ne!(original, other);
        if let Source::File {
            ref mut offset,
            ref mut bytes,
            ..
        } = other.source
        {
            *offset = 0;
            *bytes += 1;
        }
        assert_ne!(original, other);
        assert_ne!(original, key(2));
    }
}
