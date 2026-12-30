//! Locate a returning slot under its existing pool lock. All positions
//! are hints, even those updated by compaction. A full heap ID
//! match in the current pool is always required before returning bytes.

use super::ReuseHeap;

#[cfg(feature = "diagnostics")]
use super::AtomicU64;
#[cfg(any(test, feature = "diagnostics"))]
use super::Relaxed;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Mode {
    Off,
    Hint,
    Cached,
    Tracked,
}

fn select(value: &str, no_mods: bool, mixed: bool) -> Mode {
    if !no_mods || mixed {
        return Mode::Off;
    }
    match value {
        "hint" => Mode::Hint,
        "cached" => Mode::Cached,
        "tracked" => Mode::Tracked,
        _ => Mode::Off,
    }
}

pub(super) fn requested() -> Mode {
    let Ok(value) = crate::trial_env::var("LARP_COPY_SLAB_RETURN") else {
        return Mode::Off;
    };
    select(
        &value,
        std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
        std::env::var_os("VODKA_TEST_JOINT").is_some() || crate::joint::active(),
    )
}

pub(super) fn hint(index: usize) -> u32 {
    u32::try_from(index).unwrap_or(u32::MAX)
}

const NONE: u32 = u32::MAX;

struct Positions {
    mode: Mode,
    // The cache uses a short tag to skip some probes after a move.
    recent: [u64; 8],
    // Tracked mode only. One word per heap at peak occupancy. Live keys
    // hold a vector position. Vacant keys form a free list headed by next.
    by_key: Vec<u32>,
    next: u32,
}

impl Positions {
    fn new(mode: Mode) -> Self {
        Self { mode, recent: [u64::MAX; 8], by_key: Vec::new(), next: NONE }
    }

    fn insert(&mut self, index: usize) -> u32 {
        if self.mode != Mode::Tracked {
            return hint(index);
        }
        let key = self.next;
        if key != NONE {
            let pos = &mut self.by_key[key as usize];
            self.next = *pos;
            *pos = hint(index);
            return key;
        }
        let key = hint(self.by_key.len());
        // A missing key gives the ordinary search. It must never turn
        // a successful GPU allocation into a placement failure.
        if key == NONE || self.by_key.try_reserve(1).is_err() {
            return NONE;
        }
        self.by_key.push(hint(index));
        key
    }

    fn remove(&mut self, key: u32) {
        if self.mode == Mode::Tracked && key != NONE {
            self.by_key[key as usize] = self.next;
            self.next = key;
        }
    }

    fn moved(&mut self, key: &mut u32, index: usize) {
        if self.mode == Mode::Tracked {
            if *key != NONE {
                self.by_key[*key as usize] = hint(index);
            }
        } else {
            // Future slots get the new position. Older ones can still
            // miss and use the checked cache or the original search.
            *key = hint(index);
        }
    }

    fn locate<H>(&mut self, heaps: &[H], id: u64, key: u32, identity: impl Fn(&H) -> u64) -> Option<usize> {
        let scan = || heaps.iter().position(|h| identity(h) == id);
        if self.mode == Mode::Off {
            return scan();
        }
        let valid = |i: u32| i != NONE && heaps.get(i as usize).is_some_and(|h| identity(h) == id);
        let index = if self.mode == Mode::Tracked {
            self.by_key.get(key as usize).copied().unwrap_or(NONE)
        } else {
            key
        };
        if valid(index) {
            #[cfg(feature = "diagnostics")]
            {
                EVENTS[0].fetch_add(1, Relaxed);
                crate::trial_counts::SLOT_DIRECT.add(1);
            }
            return Some(index as usize);
        }
        let slot = &mut self.recent[id as usize & 7];
        if self.mode == Mode::Cached {
            let moved = (*slot >> 32) as u32;
            if *slot as u32 == id as u32 && moved != index && valid(moved) {
                #[cfg(feature = "diagnostics")]
                {
                    EVENTS[1].fetch_add(1, Relaxed);
                    crate::trial_counts::SLOT_MOVED.add(1);
                }
                return Some(moved as usize);
            }
        }
        #[cfg(feature = "diagnostics")]
        {
            EVENTS[2].fetch_add(1, Relaxed);
            crate::trial_counts::SLOT_SCAN.add(1);
        }
        let found = scan()?;
        if self.mode == Mode::Cached {
            *slot = (u64::from(hint(found)) << 32) | u64::from(id as u32);
        }
        Some(found)
    }
}

// The existing pool mutex covers the vector and its keys together.
// Keep a slice interface for placement. All length changes go through
// these methods, without allocating on return or taking a second lock.
pub(super) struct HeapList<H> {
    heaps: Vec<ReuseHeap<H>>,
    positions: Positions,
    pub(super) history: super::binning::History,
}

impl<H> std::ops::Deref for HeapList<H> {
    type Target = [ReuseHeap<H>];
    fn deref(&self) -> &Self::Target { &self.heaps }
}

impl<H> std::ops::DerefMut for HeapList<H> {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.heaps }
}

impl<H> Default for HeapList<H> {
    fn default() -> Self { Self::new(Mode::Off) }
}

impl<H> HeapList<H> {
    pub(super) fn new(mode: Mode) -> Self {
        Self { heaps: Vec::new(), positions: Positions::new(mode), history: Default::default() }
    }

    pub(super) fn mode(&self) -> Mode { self.positions.mode }

    pub(super) fn push(&mut self, mut heap: ReuseHeap<H>) {
        heap.return_key = self.positions.insert(self.heaps.len());
        self.heaps.push(heap);
    }

    pub(super) fn find(&mut self, id: u64, key: u32) -> Option<usize> {
        self.positions.locate(&self.heaps, id, key, |heap| heap.id)
    }

    pub(super) fn swap_remove(&mut self, index: usize) -> ReuseHeap<H> {
        let gone = self.heaps.swap_remove(index);
        self.positions.remove(gone.return_key);
        if let Some(heap) = self.heaps.get_mut(index) {
            self.positions.moved(&mut heap.return_key, index);
        }
        gone
    }

    pub(super) fn sweep(&mut self, idle: impl Fn(u64) -> bool, gone: &mut Vec<ReuseHeap<H>>) {
        let mut kept = 0;
        let mut shifted = false;
        let positions = &mut self.positions;
        gone.extend(self.heaps.extract_if(.., |heap| {
            if heap.empty_since.is_some_and(&idle) {
                positions.remove(heap.return_key);
                shifted = true;
                true
            } else {
                if shifted {
                    positions.moved(&mut heap.return_key, kept);
                }
                kept += 1;
                false
            }
        }));
    }
}

#[cfg(feature = "diagnostics")]
static EVENTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

#[cfg(feature = "diagnostics")]
pub(super) fn report() {
    let [direct, repaired, scanned] = EVENTS.each_ref().map(|x| x.swap(0, Relaxed));
    if direct != 0 || repaired != 0 || scanned != 0 {
        tracing::info!(direct, repaired, scanned, "reusable copy slab returns this interval");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ownedslab::{ALIGN, Counts, PoolKind, ReuseSlabs, Search, Slot};

    fn pool(mode: Mode, search: Search) -> &'static ReuseSlabs<u64> {
        let counts = Box::leak(Box::new(Counts::default()));
        let mut original = ReuseSlabs::new(counts, || false, search, || true);
        original.pools = std::sync::Mutex::new([HeapList::new(mode), HeapList::new(mode)]);
        Box::leak(Box::new(original))
    }

    fn take(slabs: &'static ReuseSlabs<u64>, pool: PoolKind, units: u64) -> Slot<u64> {
        slabs.allocate(pool, units * ALIGN, 4 * ALIGN, true, |_| true, |_| Some(0)).unwrap()
    }

    #[test]
    fn position_hints_require_an_explicit_unmodified_trial() {
        for (key, mode) in [("hint", Mode::Hint), ("cached", Mode::Cached), ("tracked", Mode::Tracked)] {
            assert_eq!(select(key, true, false), mode);
            assert_eq!(select(key, false, false), Mode::Off);
            assert_eq!(select(key, true, true), Mode::Off);
        }
        for key in ["", "1", "hint ", "Cached", "fast"] {
            assert_eq!(select(key, true, false), Mode::Off);
        }
    }

    #[test]
    fn repair_uses_full_identity_even_when_the_tag_and_position_collide() {
        let mut q = Positions::new(Mode::Cached);
        let mut other = Positions::new(Mode::Cached);
        let id = 17_u64;
        let alias = id + (1_u64 << 32);
        assert_eq!(q.locate(&[2, id, 3], id, 2, |i| *i), Some(1));
        // A different full ID, the same repair slot, the same short tag.
        assert_eq!(q.locate(&[alias, id, 3], alias, 2, |i| *i), Some(0));
        assert_eq!(q.locate(&[alias, id, 3], id, 0, |i| *i), Some(1));
        assert_eq!(other.locate(&[id, alias, 3], id, 2, |i| *i), Some(0));
        assert_eq!(q.locate(&[3, alias, id], id, u32::MAX, |i| *i), Some(2));
        assert_eq!(q.locate(&[3, 4, alias], id, 2, |i| *i), None);
        assert_eq!(q.locate(&[] as &[u64], id, 0, |i| *i), None);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(hint(u32::MAX as usize + 1), u32::MAX);
    }

    #[test]
    fn fresh_heap_and_old_slots_survive_both_swap_removal_and_idle_sweeps() {
        for mode in [Mode::Hint, Mode::Cached, Mode::Tracked] {
            for search in [Search::Original, Search::Rank, Search::Bound, Search::Join, Search::Rescue] {
                for p in [PoolKind::Owned, PoolKind::Uploaded] {
                    let slabs = pool(mode, search);
                    let a = take(slabs, p, 4);
                    let b = take(slabs, p, 4);
                    let c = take(slabs, p, 1);
                    let d = take(slabs, p, 1);
                    let e = take(slabs, p, 2);
                    assert_eq!((a.hint, b.hint, c.hint, d.hint, e.hint), (0, 1, 2, 2, 2));
                    let id = c.heap_id;
                    drop(a);
                    drop(b);
                    assert_eq!(slabs.pools.lock().unwrap()[p as usize][1].id, id);
                    drop(c);
                    drop(d);
                    drop(slabs.sweep(|_| true));
                    assert_eq!(slabs.pools.lock().unwrap()[p as usize][0].id, id);
                    drop(e);
                    assert_eq!(slabs.counts.live.load(Relaxed), 0);
                    let slot = take(slabs, p, 4);
                    assert_eq!((slot.heap_id, slot.offset, slot.needs_zero), (id, 0, true));
                    drop(slot);
                    drop(slabs.sweep(|_| true));
                    assert_eq!(slabs.counts.reserved.load(Relaxed), 0);
                }
            }
        }
    }

    #[test]
    fn tracked_keys_follow_moves_recycle_holes_and_allow_an_untracked_slot() {
        let mut q = Positions::new(Mode::Tracked);
        let a = q.insert(0);
        let mut b = q.insert(1);
        let mut c = q.insert(2);
        let mut d = q.insert(3);
        assert_eq!(q.by_key.len(), 4);
        q.remove(a);
        q.moved(&mut d, 0);
        assert_eq!(q.locate(&[11u64, 44, 92], 11, d, |i| *i), Some(0));
        q.remove(d);
        q.moved(&mut b, 0);
        q.moved(&mut c, 1);
        assert_eq!(q.insert(2), d);
        assert_eq!(q.insert(3), a);
        assert_eq!(q.by_key.len(), 4);
        assert_eq!(q.next, NONE);
        let values = [44, 92, 71, 99];
        for (key, id, i) in [(a, 99, 3), (b, 44, 0), (c, 92, 1), (d, 71, 2)] {
            assert_eq!(q.by_key[key as usize], i);
            assert_eq!(q.locate(&values, id, key, |v| *v), Some(i as usize));
        }
        let mut missing = NONE;
        q.remove(missing);
        q.moved(&mut missing, 1);
        assert_eq!(q.locate(&values, 92, missing, |v| *v), Some(1));
        assert_eq!(q.locate(&values, 92, a, |v| *v), Some(1));
        assert_eq!(q.locate(&values, 11, d, |v| *v), None);
    }

    #[test]
    fn over_budget_spare_removal_updates_the_surviving_position() {
        let mut slabs = ReuseSlabs::new(Box::leak(Box::default()), || true, Search::Bound, || true);
        slabs.pools = std::sync::Mutex::new([HeapList::new(Mode::Tracked), HeapList::default()]);
        let slabs: &'static ReuseSlabs<u64> = Box::leak(Box::new(slabs));
        let first = take(slabs, PoolKind::Owned, 4);
        let last = take(slabs, PoolKind::Owned, 4);
        drop(first);
        {
            let lists = slabs.pools.lock().unwrap();
            let list = &lists[PoolKind::Owned as usize];
            assert_eq!(list.len(), 1);
            assert_eq!(list.positions.by_key[last.hint as usize], 0);
            assert_eq!(list[0].id, last.heap_id);
        }
        drop(last);
        assert_eq!(slabs.counts.reserved.load(Relaxed), 0);
    }

    #[test]
    fn parallel_returns_leave_each_reusable_range_with_exactly_one_owner() {
        let slabs = pool(Mode::Tracked, Search::Bound);
        let live = std::sync::Mutex::new(std::collections::HashSet::new());
        std::thread::scope(|scope| {
            for worker in 0..4 {
                let live = &live;
                scope.spawn(move || {
                    let mut holding = Vec::new();
                    let release = |slot: Slot<u64>| {
                        let mut cells = live.lock().unwrap();
                        for cell in slot.offset / ALIGN..(slot.offset + slot.bytes) / ALIGN {
                            assert!(cells.remove(&(slot.heap_id, cell)));
                        }
                        drop(cells);
                        drop(slot);
                    };
                    for i in 0..1024 {
                        let p = if (i + worker) % 2 == 0 { PoolKind::Owned } else { PoolKind::Uploaded };
                        let slot = take(slabs, p, 1 + (i * 7 + worker) as u64 % 4);
                        {
                            let mut cells = live.lock().unwrap();
                            for cell in slot.offset / ALIGN..(slot.offset + slot.bytes) / ALIGN {
                                assert!(cells.insert((slot.heap_id, cell)));
                            }
                        }
                        holding.push(slot);
                        if holding.len() > 18 {
                            release(holding.swap_remove((worker + i * 5) % 19));
                        }
                        if i % 11 == 0 {
                            drop(slabs.sweep(|_| true));
                        }
                    }
                    for slot in holding {
                        release(slot);
                    }
                });
            }
        });
        drop(slabs.sweep(|_| true));
        assert!(live.lock().unwrap().is_empty());
        assert_eq!(slabs.counts.live.load(Relaxed), 0);
        assert_eq!(slabs.counts.reserved.load(Relaxed), 0);
    }
}
