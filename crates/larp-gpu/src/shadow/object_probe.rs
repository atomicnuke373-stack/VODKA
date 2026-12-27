//! Private upload counts in unscored, plain-staging runs. No timing calls,
//! back-buffer reads, guest reads or changes to the copy plan.
use std::ffi::{OsStr, OsString};
#[cfg(any(test, feature = "diagnostics"))]
use std::sync::Weak;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

use crate::host::{FastSet, Reuse};

fn requested(get: impl Fn(&str) -> Option<OsString>) -> bool {
    let one = Some(OsStr::new("1"));
    get("VODKA_TEST_OBJECT_UPLOADS").as_deref() == one
        && get("LARP_CARD_TIMES").as_deref() == one
        && get("LARP_UNLOCK_COPY_OFFLOCK").is_none_or(|v| v == "1")
        && [
            "LARP_OBJECT_DIRECT",
            "LARP_HEAP_DIRECT",
            "LARP_UNLOCK_SKIP_UNCHANGED",
            "LARP_PRELUDE_UPLOADS",
            "LARP_HEAP_SCATTER",
        ]
        .iter()
        .all(|key| get(key).is_none_or(|v| v == "0"))
}

#[inline]
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| requested(|key| std::env::var_os(key)) && crate::cardzones::times())
}

type Counts = (u64, u64);

struct Pair(AtomicU64, AtomicU64);

impl Pair {
    const fn new() -> Self {
        Self(AtomicU64::new(0), AtomicU64::new(0))
    }

    fn add(&self, (count, bytes): Counts) {
        if count != 0 {
            self.0.fetch_add(count, Relaxed);
            self.1.fetch_add(bytes, Relaxed);
        }
    }

    fn take(&self) -> Counts {
        (self.0.swap(0, Relaxed), self.1.swap(0, Relaxed))
    }
}

static FIRST: Pair = Pair::new();
static CLOSED: Pair = Pair::new();
static OPEN: Pair = Pair::new();
static FAILED: Pair = Pair::new();
static WRITER_WAITS: AtomicU64 = AtomicU64::new(0);

pub(super) fn first(bytes: u64) {
    if enabled() {
        FIRST.add((1, bytes));
    }
}

pub(super) fn write(bytes: u64, at_submission: bool) {
    if enabled() {
        let counter = if at_submission { &OPEN } else { &CLOSED };
        counter.add((1, bytes));
    }
}

pub(super) fn failed(bytes: u64) {
    if enabled() {
        FAILED.add((1, bytes));
    }
}

pub(super) fn waited(count: u64) {
    if count != 0 && enabled() {
        WRITER_WAITS.fetch_add(count, Relaxed);
    }
}

struct Drain {
    input: Pair,
    repeat: Pair,
    emitted: Pair,
}

impl Drain {
    const fn new() -> Self {
        Self {
            input: Pair::new(),
            repeat: Pair::new(),
            emitted: Pair::new(),
        }
    }

    fn record(&self, [input, repeat]: [Counts; 2], emitted: Counts) {
        self.input.add(input);
        self.repeat.add(repeat);
        self.emitted.add(emitted);
    }

    fn take(&self) -> [Counts; 3] {
        [self.input.take(), self.repeat.take(), self.emitted.take()]
    }
}

static EARLY: Drain = Drain::new();
static FINAL: Drain = Drain::new();

fn totals(
    seen: &mut FastSet<usize>,
    objects: impl IntoIterator<Item = (usize, u64)>,
) -> [Counts; 2] {
    seen.reuse();
    let mut input = (0, 0);
    let mut repeat = (0, 0);
    for (identity, bytes) in objects {
        input.0 += 1;
        input.1 += bytes;
        if !seen.insert(identity) {
            repeat.0 += 1;
            repeat.1 += bytes;
        }
    }
    [input, repeat]
}

/// Called only after recording and outside OWNED_SENDS. Each shadow stays
/// alive throughout the drain. Two objects sharing a slab remain distinct.
pub(crate) fn drained(early: bool, up: &[super::OwnedSend], emitted: Counts) {
    thread_local! {
        static SEEN: std::cell::RefCell<FastSet<usize>> = std::cell::RefCell::new(FastSet::default());
    }
    let objects = up
        .iter()
        .filter(|s| s.copy.uploaded())
        .map(|s| (Arc::as_ptr(&s.copy) as usize, s.len));
    let counts = SEEN.with(|set| totals(&mut set.borrow_mut(), objects));
    let drain = if early { &EARLY } else { &FINAL };
    drain.record(counts, emitted);
}

#[cfg(any(test, feature = "diagnostics"))]
const BLOCK: usize = 64 << 10;
static COMPARED: Pair = Pair::new();
static EQUAL: Pair = Pair::new();

// Only diagnostics builds already capture ordinary RAM bytes on the way
// into staging. Keep the sampled bytes private and bounded. Every even cut
// learns one complete block. The next odd cut can compare only that block
// of the same allocation. A dropped observation or a collision loses a pair.
#[cfg(any(test, feature = "diagnostics"))]
struct Sample<T> {
    owner: Weak<T>,
    cut: u64,
    bytes: Vec<u8>,
}

#[cfg(any(test, feature = "diagnostics"))]
impl<T> Sample<T> {
    const fn new() -> Self {
        Self {
            owner: Weak::new(),
            cut: 0,
            bytes: Vec::new(),
        }
    }

    fn observe(&mut self, owner: &Arc<T>, cut: u64, cached: &[u8]) -> Option<bool> {
        let blocks = cached.len() / BLOCK;
        if blocks < 4 {
            return None;
        }
        let at = ((cut / 2) % blocks as u64) as usize * BLOCK;
        let bytes = &cached[at..at + BLOCK];
        if cut.is_multiple_of(2) {
            self.bytes.clear();
            self.bytes.try_reserve_exact(BLOCK).ok()?;
            self.bytes.extend_from_slice(bytes);
            self.owner = Arc::downgrade(owner);
            self.cut = cut;
            return None;
        }
        if self.owner.as_ptr() != Arc::as_ptr(owner)
            || self.cut.checked_add(1) != Some(cut)
            || self.bytes.len() != BLOCK
        {
            return None;
        }
        Some(self.bytes.as_slice() == bytes)
    }
}

#[cfg(feature = "diagnostics")]
pub(super) fn cached(owner: &Arc<super::Shadow>, cut: u64, bytes: &[u8]) {
    if !enabled()
        || bytes.len() < 4 * BLOCK
        || bytes.len() as u64 != owner.len
        || owner.object_direct.is_some()
        || owner.readback.is_some()
        || !owner.uploaded.as_ref().is_some_and(|obj| obj.in_class())
    {
        return;
    }
    // Up to 2 MiB in private RAM across the process. Never wait on a
    // sampler or use a strong reference that would extend a resource's life.
    use std::sync::Mutex;
    static SLOTS: [Mutex<Sample<super::Shadow>>; 32] = [const { Mutex::new(Sample::new()) }; 32];
    let key = Arc::as_ptr(owner) as usize as u64;
    let index = (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 59) as usize;
    let Ok(mut slot) = SLOTS[index].try_lock() else {
        return;
    };
    if let Some(equal) = slot.observe(owner, cut, bytes) {
        COMPARED.add((1, BLOCK as u64));
        if equal {
            EQUAL.add((1, BLOCK as u64));
        }
    }
}

/// Use the existing five-second report. The producer counts are requests
/// and the drain counts are the copy planner's inputs and outputs. Events
/// can straddle a report boundary. Only aggregate counts and bytes leave here.
pub(crate) fn report(frames: f64) {
    if !enabled() {
        return;
    }
    let (first, closed, open, failed) = (FIRST.take(), CLOSED.take(), OPEN.take(), FAILED.take());
    let [early, early_repeat, early_out] = EARLY.take();
    let [late, late_repeat, late_out] = FINAL.take();
    let (compared, equal) = (COMPARED.take(), EQUAL.take());
    let waits = WRITER_WAITS.swap(0, Relaxed);
    tracing::info!(
        "object uploads (count/bytes) frames={frames:.0} first={}/{} close={}/{} open_use={}/{} failed={}/{} \
         early_in={}/{} early_repeat={}/{} early_out={}/{} final_in={}/{} final_repeat={}/{} final_out={}/{} \
         owned_writer_waits={waits} compared={}/{} equal={}/{}",
        first.0,
        first.1,
        closed.0,
        closed.1,
        open.0,
        open.1,
        failed.0,
        failed.1,
        early.0,
        early.1,
        early_repeat.0,
        early_repeat.1,
        early_out.0,
        early_out.1,
        late.0,
        late.1,
        late_repeat.0,
        late_repeat.1,
        late_out.0,
        late_out.1,
        compared.0,
        compared.1,
        equal.0,
        equal.1,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configured(pairs: &[(&str, &str)]) -> bool {
        requested(|key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| std::ffi::OsString::from(*v))
        })
    }

    #[test]
    fn only_explicit_unscored_plain_staging_runs_are_counted() {
        let opt = ("VODKA_TEST_OBJECT_UPLOADS", "1");
        let timing = ("LARP_CARD_TIMES", "1");
        assert!(configured(&[opt, timing]));
        assert!(!configured(&[]));
        assert!(!configured(&[timing]));
        assert!(!configured(&[opt]));
        for value in ["", "0", "true", "1 ", "dispatches", "variants:other"] {
            assert!(!configured(&[(opt.0, value), timing]));
            assert!(!configured(&[opt, (timing.0, value)]));
        }
        for key in [
            "LARP_OBJECT_DIRECT",
            "LARP_HEAP_DIRECT",
            "LARP_UNLOCK_SKIP_UNCHANGED",
            "LARP_PRELUDE_UPLOADS",
            "LARP_HEAP_SCATTER",
        ] {
            assert!(!configured(&[opt, timing, (key, "1")]));
            assert!(!configured(&[opt, timing, (key, "unknown")]));
            assert!(configured(&[opt, timing, (key, "0")]));
        }
        assert!(!configured(&[opt, timing, ("LARP_PRELUDE_UPLOADS", "all")]));
        assert!(!configured(&[
            opt,
            timing,
            ("LARP_UNLOCK_COPY_OFFLOCK", "off")
        ]));
        assert!(configured(&[
            opt,
            timing,
            ("LARP_UNLOCK_COPY_OFFLOCK", "1")
        ]));
    }

    #[test]
    fn repeats_are_identity_based_and_do_not_cross_drains() {
        let mut seen = crate::host::FastSet::default();
        let a = totals(&mut seen, [(9, 4096), (2, 4096), (9, 4096), (9, 4096)]);
        assert_eq!(a, [(4, 16384), (2, 8192)]);
        assert_eq!(totals(&mut seen, [(9, 4096)]), [(1, 4096), (0, 0)]);
        assert_eq!(totals(&mut seen, []), [(0, 0), (0, 0)]);
    }

    #[test]
    fn first_and_final_drains_and_emitted_copy_counts_are_independent() {
        let early = Drain::new();
        let late = Drain::new();
        early.record([(4, 32768), (1, 8192)], (2, 24576));
        late.record([(2, 8192), (0, 0)], (1, 8192));
        assert_eq!(early.take(), [(4, 32768), (1, 8192), (2, 24576)]);
        // Two adjacent copies can merge even when no bytes were eliminated.
        assert_eq!(late.take(), [(2, 8192), (0, 0), (1, 8192)]);
        assert_eq!(early.take(), [(0, 0); 3]);
        assert_eq!(late.take(), [(0, 0); 3]);
    }

    #[test]
    fn samples_require_a_consecutive_pair_from_the_same_live_allocation() {
        let a = Arc::new(1u8);
        let b = Arc::new(1u8);
        let body = vec![7u8; 4 * BLOCK];
        let mut slot = Sample::new();
        assert_eq!(slot.observe(&a, 1, &body), None);
        assert_eq!(slot.observe(&a, 2, &body), None);
        assert_eq!(slot.observe(&a, 3, &body), Some(true));
        assert_eq!(slot.observe(&a, 4, &body), None);
        assert_eq!(slot.observe(&a, 7, &body), None);
        assert_eq!(slot.observe(&a, 8, &body), None);
        assert_eq!(slot.observe(&b, 9, &body), None);
        assert_eq!(slot.observe(&a, 10, &body), None);
        assert_eq!(slot.observe(&b, 10, &body), None);
        assert_eq!(slot.observe(&a, 11, &body), None);
        assert_eq!(Arc::strong_count(&b), 1);
    }

    #[test]
    fn samples_compare_only_one_rotating_complete_block_and_exclude_small_copies() {
        let owner = Arc::new(());
        let mut data = vec![1u8; 4 * BLOCK + 9];
        let mut slot = Sample::new();
        assert_eq!(slot.observe(&owner, 2, &data), None);
        data[BLOCK + 7] ^= 1;
        assert_eq!(slot.observe(&owner, 3, &data), Some(false));
        assert_eq!(slot.observe(&owner, 4, &data), None);
        data[BLOCK + 7] ^= 1;
        assert_eq!(slot.observe(&owner, 5, &data), Some(true));
        assert_eq!(slot.observe(&owner, 6, &data), None);
        data[4 * BLOCK - 1] ^= 1;
        assert_eq!(slot.observe(&owner, 7, &data), Some(false));
        assert_eq!(slot.observe(&owner, 8, &data[..BLOCK]), None);
        assert_eq!(slot.observe(&owner, 9, &data[..BLOCK]), None);
    }
}
