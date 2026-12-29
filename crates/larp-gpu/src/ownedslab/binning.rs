//! Size bins for reusable local slabs. Size only newly created heaps.
//! Never count the omitted bytes as space, even on a returned run.

use super::{ALIGN, LARGEST, ReuseHeap, Search, reuse_capacity};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode { Off, Short, Long }

fn select(value: &str, search: Search, native: bool, unmodified: bool, joint: bool) -> Mode {
    if !native || !unmodified || joint || matches!(search, Search::Join | Search::Rescue) {
        return Mode::Off;
    }
    match value {
        "short" => Mode::Short,
        "long" => Mode::Long,
        _ => Mode::Off,
    }
}

pub(super) fn requested(search: Search) -> Mode {
    let Ok(value) = std::env::var("LARP_COPY_SLAB_BINS") else { return Mode::Off };
    if !matches!(value.as_str(), "short" | "long") {
        return Mode::Off;
    }
    select(
        &value,
        search,
        cfg!(target_os = "windows") && !crate::host::on_wine(),
        std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
        crate::joint::active() || std::env::var_os("VODKA_TEST_JOINT").is_some(),
    )
}

#[derive(Clone, Copy, Default)]
pub(super) struct Sample {
    width: u8,
    omitted: u8,
    placements: u16,
}

impl Sample {
    pub(super) fn new(mode: Mode, bytes: u64, nominal: u64, actual: u64) -> Self {
        if mode == Mode::Off {
            return Self::default();
        }
        debug_assert!(bytes != 0 && bytes <= LARGEST && bytes.is_multiple_of(ALIGN));
        debug_assert!(actual <= nominal && nominal - actual < bytes);
        Self { width: (bytes / ALIGN) as u8, omitted: ((nominal - actual) / ALIGN) as u8, placements: 0 }
    }

    #[inline]
    pub(super) fn record(&mut self, bytes: u64) {
        if self.width == 0 {
            return;
        }
        if u64::from(self.width) * ALIGN != bytes {
            // Mixed even after the differently sized slot retires.
            self.width = 0;
            return;
        }
        self.placements = self.placements.saturating_add(1);
    }

    // Preserve nominal ordering between heaps with equal occupancy.
    // Only this ranking key includes the omitted tail.
    #[inline]
    pub(super) fn rank(self, free: u64) -> u64 {
        free + u64::from(self.omitted) * ALIGN
    }
}

impl Mode {
    pub(super) fn capacity<H>(self, heaps: &[ReuseHeap<H>], bytes: u64, nominal: u64) -> u64 {
        let threshold = match self {
            Self::Off => return nominal,
            Self::Short => 128,
            Self::Long => 256,
        };
        if bytes == 0 || bytes > LARGEST || !bytes.is_multiple_of(ALIGN)
            || (nominal != reuse_capacity(true) && nominal != reuse_capacity(false))
            || nominal.is_multiple_of(bytes) || heaps.len() < 2
        {
            return nominal;
        }
        let mut placements = 0u16;
        for heap in heaps {
            if u64::from(heap.sample.width) * ALIGN != bytes
                || heap.sample.rank(heap.size) != nominal
                || heap.free_bytes >= bytes
            {
                return nominal;
            }
            placements = placements.saturating_add(heap.sample.placements);
        }
        if placements < threshold {
            return nominal;
        }
        // Each previous heap held only this size, and none has even a
        // slot's worth of total space. Keep the nominal slot count.
        nominal - nominal % bytes
    }
}

#[cfg(feature = "diagnostics")]
static EVENTS: [super::AtomicU64; 3] = [const { super::AtomicU64::new(0) }; 3];

#[cfg(feature = "diagnostics")]
pub(super) fn published(mode: Mode, nominal: u64, actual: u64) {
    if mode != Mode::Off {
        EVENTS[0].fetch_add(1, super::Relaxed);
        if actual < nominal {
            EVENTS[1].fetch_add(1, super::Relaxed);
            EVENTS[2].fetch_add(nominal - actual, super::Relaxed);
        }
    }
}

#[cfg(feature = "diagnostics")]
pub(super) fn report() {
    let [published, shortened, omitted_bytes] = EVENTS.each_ref().map(|x| x.swap(0, super::Relaxed));
    if published != 0 || shortened != 0 || omitted_bytes != 0 {
        tracing::info!(published, shortened, omitted_bytes, "reusable copy slab sizing interval");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Counts, PoolKind, Relaxed, ReuseSlabs, Slot};

    const OWN: PoolKind = PoolKind::Owned;
    const UP: PoolKind = PoolKind::Uploaded;
    const CAP: u64 = 64 * ALIGN;
    const WIDTH: u64 = 11 * ALIGN;
    const PACKED: u64 = 55 * ALIGN;

    fn fixture(mode: Mode, search: Search) -> &'static ReuseSlabs<u64> {
        let counts = Box::leak(Box::new(Counts::default()));
        let base = ReuseSlabs::new(counts, || false, search, || true);
        Box::leak(Box::new(ReuseSlabs { sizing: mode, ..base }))
    }

    fn take(s: &'static ReuseSlabs<u64>, pool: PoolKind, width: u64, cap: u64) -> Slot<u64> {
        s.allocate(pool, width, cap, true, |_| true, Some).unwrap()
    }

    fn fill(s: &'static ReuseSlabs<u64>, n: usize) -> Vec<Slot<u64>> {
        (0..n).map(|_| take(s, OWN, WIDTH, CAP)).collect()
    }

    #[test]
    fn bin_controls_keep_the_original_switch_and_exclude_tail_joins() {
        for (value, mode) in [("short", Mode::Short), ("long", Mode::Long)] {
            for search in [Search::Original, Search::Rank, Search::Bound] {
                assert_eq!(select(value, search, true, true, false), mode);
                assert_eq!(select(value, search, false, true, false), Mode::Off);
                assert_eq!(select(value, search, true, false, false), Mode::Off);
                assert_eq!(select(value, search, true, true, true), Mode::Off);
            }
            for search in [Search::Join, Search::Rescue] {
                assert_eq!(select(value, search, true, true, false), Mode::Off);
            }
        }
        for value in ["", "1", "0", "short ", "Long", "on"] {
            assert_eq!(select(value, Search::Original, true, true, false), Mode::Off);
        }
    }

    #[test]
    fn every_class_keeps_the_same_number_of_full_slots() {
        for cap in [reuse_capacity(true), reuse_capacity(false)] {
            for units in 1..=16 {
                let width = units * ALIGN;
                let count = cap / width;
                let n = 128u64.div_ceil(count) * count;
                let s = fixture(Mode::Short, Search::Bound);
                let pins = (0..n).map(|_| take(s, OWN, width, cap)).collect::<Vec<_>>();
                assert!(pins.iter().all(|p| p.heap == cap));
                let packed = count * width;
                let next = (0..count).map(|i| {
                    let slot = take(s, OWN, width, cap);
                    assert_eq!((slot.heap, slot.offset), (packed, i * width));
                    assert!(!slot.needs_zero);
                    slot
                }).collect::<Vec<_>>();
                assert!(next.iter().all(|p| p.heap_id == next[0].heap_id));
                assert_ne!(take(s, OWN, width, cap).heap_id, next[0].heap_id);
                drop((pins, next));
                drop(s.sweep(|_| true));
                assert_eq!(s.counts.live.load(Relaxed), 0);
                assert_eq!(s.counts.kept.load(Relaxed), 0);
                assert_eq!(s.counts.reserved.load(Relaxed), 0);
            }
        }
    }

    #[test]
    fn producer_thresholds_are_independent_and_only_affect_fresh_heaps() {
        for (mode, last) in [(Mode::Off, 260), (Mode::Short, 130), (Mode::Long, 260)] {
            let s = fixture(mode, Search::Original);
            let pins = fill(s, last);
            assert!(pins.iter().all(|p| p.heap == CAP));
            let next = take(s, OWN, WIDTH - 1, CAP);
            assert_eq!(next.bytes, WIDTH);
            assert_eq!(next.heap, if mode == Mode::Off { CAP } else { PACKED });
            assert_eq!(take(s, UP, WIDTH, CAP).heap, CAP);
            assert_eq!(pins[0].heap, CAP);
        }
    }

    #[test]
    fn mixed_sizes_and_a_changed_budget_class_decline_shortening() {
        let s = fixture(Mode::Short, Search::Bound);
        let _pins = fill(s, 130);
        // This small allocation consumes part of an ordinary tail. Even
        // after its return the heap has seen two different sizes.
        drop(take(s, OWN, ALIGN, CAP));
        assert_eq!(take(s, OWN, WIDTH, CAP).heap, CAP);

        let other = fixture(Mode::Short, Search::Bound);
        let _pinned = fill(other, 130);
        assert_eq!(take(other, OWN, WIDTH, 2 * CAP).heap, 2 * CAP);
    }

    #[test]
    fn nominal_ranking_preserves_ties_but_never_supplies_physical_space() {
        for search in [Search::Original, Search::Rank, Search::Bound] {
            let s = fixture(Mode::Short, search);
            let mut pins = fill(s, 135);
            let first = pins[0].heap_id;
            let last = pins.last().unwrap().heap_id;
            assert_eq!(pins.last().unwrap().heap, PACKED);
            drop(pins.pop().unwrap());
            drop(pins.remove(0));
            let old = take(s, OWN, WIDTH, CAP);
            assert_eq!(old.heap_id, first);
            assert!(old.needs_zero);
            let short = take(s, OWN, WIDTH, CAP);
            assert_eq!((short.heap_id, short.offset), (last, PACKED - WIDTH));
            assert!(short.needs_zero);
            // Consume all real tails first. Otherwise an earlier tie
            // could conceal a false fit in the omitted bytes.
            let tails = (0..26).map(|_| {
                let p = take(s, OWN, CAP - PACKED, CAP);
                assert_ne!(p.heap_id, last);
                assert_eq!(p.offset, PACKED);
                p
            }).collect::<Vec<_>>();
            let smaller = take(s, OWN, ALIGN, CAP);
            assert_ne!(smaller.heap_id, last);
            assert_eq!((smaller.heap, smaller.offset), (CAP, 0));
            drop(tails);
        }
    }

    #[test]
    fn no_clear_source_and_free_slots_preserve_original_capacity() {
        let s = fixture(Mode::Short, Search::Bound);
        let mut pins = fill(s, 130);
        drop(pins.pop().unwrap());
        let new = s.allocate(OWN, WIDTH, CAP, false, |_| true, Some).unwrap();
        assert_eq!((new.heap, new.offset, new.needs_zero), (CAP, 0, false));
        let restored = take(s, OWN, WIDTH, CAP);
        assert!(restored.needs_zero);
        assert_ne!(restored.heap_id, new.heap_id);
    }

    #[test]
    fn refusal_driver_failure_and_racing_creation_balance_actual_bytes() {
        let s = fixture(Mode::Short, Search::Bound);
        let pins = fill(s, 130);
        let before = 26 * CAP;
        assert_eq!(s.counts.reserved.load(Relaxed), before);
        assert!(s.allocate(OWN, WIDTH, CAP, true, |cap| {
            assert_eq!(cap, PACKED);
            false
        }, |_| unreachable!()).is_none());
        assert!(s.allocate(OWN, WIDTH, CAP, true, |_| true, |cap| {
            assert_eq!(cap, PACKED);
            assert_eq!(s.counts.reserved.load(Relaxed), before + PACKED);
            assert!(s.pools.try_lock().is_ok());
            None
        }).is_none());
        assert_eq!(s.counts.reserved.load(Relaxed), before);
        let mut peer = None;
        let hit = s.allocate(OWN, WIDTH, CAP, true, |_| true, |cap| {
            assert_eq!(cap, PACKED);
            peer = Some(take(s, OWN, WIDTH, CAP));
            assert_eq!(s.counts.reserved.load(Relaxed), before + 2 * PACKED);
            Some(cap)
        }).unwrap();
        assert_eq!(hit.heap_id, peer.as_ref().unwrap().heap_id);
        assert_eq!(hit.offset, WIDTH);
        assert_eq!(s.counts.kept.load(Relaxed), before + PACKED);
        assert_eq!(s.counts.reserved.load(Relaxed), before + PACKED);
        drop((peer, hit, pins));
        drop(s.sweep(|_| true));
        assert_eq!(s.counts.reserved.load(Relaxed), 0);
    }

    #[test]
    fn mixed_evidence_is_sticky_and_placement_count_saturates() {
        let mut sample = Sample::new(Mode::Long, WIDTH, CAP, PACKED);
        for _ in 0..70_000 {
            sample.record(WIDTH);
        }
        assert_eq!(sample.placements, u16::MAX);
        sample.record(ALIGN);
        sample.record(WIDTH);
        assert_eq!(sample.width, 0);
        assert_eq!(sample.rank(0), CAP - PACKED);
    }
}
