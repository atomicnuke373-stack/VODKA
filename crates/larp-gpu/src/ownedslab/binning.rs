//! Size bins for reusable local slabs. Size only newly created heaps.
//! Never count the omitted bytes as space, even on a returned run.

use super::{ALIGN, LARGEST, HeapList, Search, reuse_capacity};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode { Off, Short, Long, Tight }

// Keep one observation per producer under the existing lock. Retiring
// the last heap must not erase a previous change of width or a refusal.
#[derive(Clone, Copy, Default)]
pub(super) enum History {
    #[default]
    Fresh,
    Uniform { width: u64, requests: u32 },
    Closed,
}

impl History {
    pub(super) fn observe(&mut self, bytes: u64, nominal: u64) {
        if nominal != reuse_capacity(true) {
            *self = Self::Closed;
            return;
        }
        match self {
            Self::Fresh => *self = Self::Uniform { width: bytes, requests: 1 },
            Self::Uniform { width, requests } if *width == bytes => {
                *requests = requests.saturating_add(1);
            }
            _ => *self = Self::Closed,
        }
    }

    fn sustained(self, bytes: u64, heaps: usize) -> bool {
        let Self::Uniform { width, requests } = self else { return false };
        let slots = reuse_capacity(true) / bytes;
        width == bytes && u64::from(requests) / (4 * slots) >= heaps as u64
    }
}

fn select(value: &str, search: Search, native: bool, unmodified: bool, joint: bool) -> Mode {
    if !native || !unmodified || joint || matches!(search, Search::Join | Search::Rescue) {
        return Mode::Off;
    }
    match value {
        "short" => Mode::Short,
        "long" => Mode::Long,
        "tight" => Mode::Tight,
        _ => Mode::Off,
    }
}

pub(super) fn requested(search: Search) -> Mode {
    let Ok(value) = std::env::var("LARP_COPY_SLAB_BINS") else { return Mode::Off };
    if !matches!(value.as_str(), "short" | "long" | "tight") {
        return Mode::Off;
    }
    select(
        &value,
        search,
        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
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
    pub(super) fn capacity<H>(self, heaps: &HeapList<H>, bytes: u64, nominal: u64) -> u64 {
        let threshold = match self {
            Self::Off => return nominal,
            Self::Short => 128,
            Self::Long | Self::Tight => 256,
        };
        if bytes == 0 || bytes > LARGEST || !bytes.is_multiple_of(ALIGN)
            || (nominal != reuse_capacity(true) && nominal != reuse_capacity(false))
            || nominal.is_multiple_of(bytes) || heaps.len() < 2
        {
            return nominal;
        }
        if self == Self::Tight {
            // Wait for 128 MiB of nominal capacity in this producer
            // and at least 512 KiB of unused tail per new 4 MiB heap.
            // Alternate by pool length to keep some full-size tails.
            if nominal != reuse_capacity(true) || heaps.len() < 32
                || !heaps.len().is_multiple_of(2) || nominal % bytes < nominal / 8
                || !heaps.history.sustained(bytes, heaps.len())
            {
                return nominal;
            }
        }
        let mut placements = 0u16;
        for heap in heaps.iter() {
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
            let gap = nominal - actual;
            EVENTS[2].fetch_add(gap, super::Relaxed);
            crate::trial_counts::BIN_SHORTENED.add(1);
            crate::trial_counts::BIN_OMITTED_BYTES.add(gap);
        } else {
            crate::trial_counts::BIN_ORDINARY.add(1);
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
        for (value, mode) in [("short", Mode::Short), ("long", Mode::Long), ("tight", Mode::Tight)] {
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

    // Fill the pool, then reuse one returned slot. Each allocation
    // exercises the real picker, clear decision and slot destructor.
    fn sustained(
        s: &'static ReuseSlabs<u64>, pool: PoolKind, bytes: u64, cap: u64, heaps: usize,
    ) -> Vec<Slot<u64>> {
        let n = heaps * (cap / bytes) as usize;
        let mut pins = (0..n).map(|_| take(s, pool, bytes, cap)).collect::<Vec<_>>();
        for _ in 0..3 * n {
            drop(pins.pop().unwrap());
            let slot = take(s, pool, bytes, cap);
            assert!(slot.needs_zero);
            pins.push(slot);
        }
        pins
    }

    #[test]
    fn tight_requires_both_growth_and_repeated_placements() {
        let s = fixture(Mode::Tight, Search::Rank);
        let mut pins = sustained(s, OWN, WIDTH, CAP, 30);
        for _ in 0..100 {
            drop(pins.pop().unwrap());
            pins.push(take(s, OWN, WIDTH, CAP));
        }
        let more = fill(s, 10);
        assert!(more.iter().all(|p| p.heap == CAP));
        let short = fill(s, 5);
        assert!(short.iter().all(|p| p.heap == PACKED));
        assert_eq!(take(s, OWN, WIDTH, CAP).heap, CAP);

        let fresh = fixture(Mode::Tight, Search::Original);
        let _first = fill(fresh, 260);
        assert_eq!(take(fresh, OWN, WIDTH, CAP).heap, CAP);
    }

    #[test]
    fn tight_checks_the_actual_remainder_and_budget_class() {
        for (units, cap, expected) in [(14, CAP, 56 * ALIGN), (15, CAP, CAP), (11, 2 * CAP, 2 * CAP)] {
            let s = fixture(Mode::Tight, Search::Bound);
            let bytes = units * ALIGN;
            let _pins = sustained(s, OWN, bytes, cap, 32);
            assert_eq!(take(s, OWN, bytes, cap).heap, expected);
        }
    }

    #[test]
    fn tight_recalls_retired_widths_and_class_changes_per_producer() {
        for (bytes, cap) in [(ALIGN, CAP), (WIDTH, 2 * CAP)] {
            let s = fixture(Mode::Tight, Search::Bound);
            drop(take(s, OWN, bytes, cap));
            drop(s.sweep(|_| true));
            assert_eq!(s.counts.kept.load(Relaxed), 0);
            let _pins = sustained(s, OWN, WIDTH, CAP, 32);
            assert_eq!(take(s, OWN, WIDTH, CAP).heap, CAP);
            let _uploads = sustained(s, UP, WIDTH, CAP, 32);
            assert_eq!(take(s, UP, WIDTH, CAP).heap, PACKED);
        }
    }

    #[test]
    fn tight_stops_after_growth_refusal_or_driver_failure() {
        for driver in [false, true] {
            let s = fixture(Mode::Tight, Search::Rank);
            let _pins = sustained(s, OWN, WIDTH, CAP, 32);
            let before = s.counts.kept.load(Relaxed);
            let refused = s.allocate(OWN, WIDTH, CAP, true, |price| {
                assert_eq!(price, CAP);
                driver
            }, |cap| {
                assert!(driver);
                assert!(s.pools.try_lock().is_ok());
                assert_eq!(cap, PACKED);
                None
            });
            assert!(refused.is_none());
            assert_eq!(s.counts.withheld.load(Relaxed), 0);
            assert_eq!(s.counts.reserved.load(Relaxed), before);
            assert_eq!(take(s, OWN, WIDTH, CAP).heap, CAP);
        }
    }

    #[test]
    fn tight_mixed_request_during_creation_preserves_the_inflight_reservation() {
        let s = fixture(Mode::Tight, Search::Bound);
        let pins = sustained(s, OWN, WIDTH, CAP, 32);
        let started = s.allocate(OWN, WIDTH, CAP, true, |_| true, |cap| {
            assert_eq!(cap, PACKED);
            let small = take(s, OWN, ALIGN, CAP);
            assert_eq!(small.offset, PACKED);
            Some(cap)
        }).unwrap();
        assert_eq!(started.heap, PACKED);
        let more = fill(s, 4);
        assert!(more.iter().all(|p| p.heap_id == started.heap_id));
        assert_eq!(take(s, OWN, WIDTH, CAP).heap, CAP);
        drop((pins, more, started));
        drop(s.sweep(|_| true));
        assert_eq!(s.counts.reserved.load(Relaxed), 0);
    }

    #[test]
    fn tight_handles_tracked_returns_and_sweeping() {
        use super::super::slot_return::Mode::Tracked;
        let base = ReuseSlabs::new(Box::leak(Box::new(Counts::default())), || false, Search::Bound, || true);
        let s = Box::leak(Box::new(ReuseSlabs {
            sizing: Mode::Tight,
            pools: std::sync::Mutex::new([HeapList::new(Tracked), HeapList::new(Tracked)]),
            ..base
        }));
        let mut pins = sustained(s, OWN, WIDTH, CAP, 32);
        pins.extend(fill(s, 5));
        let last = pins.last().unwrap().heap_id;
        assert_eq!(pins.last().unwrap().heap, PACKED);
        drop(pins.drain(..10));
        drop(s.sweep(|_| true));
        drop(pins.pop());
        let returned = take(s, OWN, WIDTH, CAP);
        assert_eq!((returned.heap_id, returned.offset, returned.needs_zero), (last, PACKED - WIDTH, true));
        drop((returned, pins));
        drop(s.sweep(|_| true));
        assert_eq!(s.counts.live.load(Relaxed), 0);
        assert_eq!(s.counts.kept.load(Relaxed), 0);
        assert_eq!(s.counts.reserved.load(Relaxed), 0);
    }

    #[test]
    fn tight_stops_after_pressure_reclaims_the_spare() {
        let base = ReuseSlabs::new(Box::leak(Box::new(Counts::default())), || true, Search::Bound, || true);
        let s = Box::leak(Box::new(ReuseSlabs { sizing: Mode::Tight, ..base }));
        drop(take(s, OWN, WIDTH, CAP));
        assert_eq!(s.counts.reserved.load(Relaxed), 0);
        let _pins = sustained(s, OWN, WIDTH, CAP, 32);
        assert_eq!(take(s, OWN, WIDTH, CAP).heap, CAP);
    }

    #[test]
    fn tight_history_saturates_and_closes_permanently() {
        let mut h = History::Uniform { width: WIDTH, requests: 638 };
        h.observe(WIDTH, CAP);
        assert!(!h.sustained(WIDTH, 32));
        h.observe(WIDTH, CAP);
        assert!(h.sustained(WIDTH, 32));
        h = History::Uniform { width: WIDTH, requests: u32::MAX };
        h.observe(WIDTH, CAP);
        assert!(h.sustained(WIDTH, 32));
        h.observe(ALIGN, CAP);
        h.observe(WIDTH, CAP);
        assert!(matches!(h, History::Closed));
    }

    #[test]
    fn tight_keeps_the_other_producer_from_spending_omitted_bytes() {
        // 50 nominal heaps, one shortened by 12 units. A budget of 3260
        // units would admit 3188 + 64, yet the ordinary 3200 + 64 misses.
        let s = fixture(Mode::Tight, Search::Original);
        let width = 13 * ALIGN;
        let mut pins = sustained(s, OWN, width, CAP, 32);
        pins.extend((0..4).map(|_| take(s, OWN, width, CAP)));
        pins.extend((0..68).map(|_| take(s, UP, width, CAP)));
        let physical = s.counts.reserved.load(Relaxed);
        assert_eq!(physical, 3188 * ALIGN);
        assert_eq!(s.counts.withheld.load(Relaxed), 12 * ALIGN);
        assert!(physical + CAP <= 3260 * ALIGN);
        let denied = s.allocate(UP, width, CAP, true, |price| {
            assert_eq!(price, 76 * ALIGN);
            physical + price <= 3260 * ALIGN
        }, |_| unreachable!());
        assert!(denied.is_none());
        drop(pins);
        drop(s.sweep(|_| true));
        assert_eq!(s.counts.reserved.load(Relaxed), 0);
        assert_eq!(s.counts.withheld.load(Relaxed), 0);
    }

    #[test]
    fn tight_rolls_back_only_the_losing_reservation() {
        let s = fixture(Mode::Tight, Search::Rank);
        let pins = sustained(s, OWN, WIDTH, CAP, 32);
        let before = s.counts.kept.load(Relaxed);
        let gap = CAP - PACKED;
        let mut winner = None;
        let hit = s.allocate(OWN, WIDTH, CAP, true, |price| price == CAP, |cap| {
            assert_eq!(cap, PACKED);
            assert_eq!(s.counts.withheld.load(Relaxed), gap);
            winner = s.allocate(OWN, WIDTH, CAP, true, |price| {
                assert_eq!(price, CAP + gap);
                true
            }, Some);
            assert_eq!(s.counts.withheld.load(Relaxed), 2 * gap);
            Some(cap)
        }).unwrap();
        assert_eq!(hit.heap_id, winner.as_ref().unwrap().heap_id);
        assert_eq!(s.counts.reserved.load(Relaxed), before + PACKED);
        assert_eq!(s.counts.withheld.load(Relaxed), gap);
        drop((winner, hit, pins));
        drop(s.sweep(|_| true));
        assert_eq!(s.counts.reserved.load(Relaxed), 0);
        assert_eq!(s.counts.withheld.load(Relaxed), 0);
    }

    #[test]
    fn replay_retired_widths_before_a_late_size_switch() {
        fn replay(mode: Mode) -> (u64, u32) {
            let s = fixture(mode, Search::Rank);
            let mut seed = 994_248u32;
            let mut draw = |bound: u64| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (u64::from(seed) * bound) >> 32
            };
            let mut live = Vec::new();
            let mut peak = 0;
            let mut created = 0;
            for i in 1..=1523 {
                if i % 650 == 0 {
                    while live.len() > 8 {
                        let index = draw(live.len() as u64) as usize;
                        drop(live.swap_remove(index));
                    }
                    drop(s.sweep(|_| true));
                }
                let pool = if draw(4) == 0 { UP } else { OWN };
                // Keep the same draw order as the general size generator.
                let _ = draw(17);
                let units = if draw(1000) < 3 { 1 + draw(16) } else { 11 };
                while !live.is_empty() && (live.len() >= 160 || draw(100) < 36) {
                    let index = draw(live.len() as u64) as usize;
                    drop(live.swap_remove(index));
                }
                let slot = s.allocate(pool, units * ALIGN, 2 * CAP, i % 59 != 0, |_| true, |cap| {
                    created += 1;
                    Some(cap)
                }).unwrap();
                live.push(slot);
                peak = peak.max(s.counts.reserved.load(Relaxed));
            }
            (peak / ALIGN, created)
        }
        assert_eq!(replay(Mode::Off), (2176, 34));
        assert_eq!(replay(Mode::Long), (2276, 35));
        assert_eq!(replay(Mode::Tight), (2176, 34));
    }
}
