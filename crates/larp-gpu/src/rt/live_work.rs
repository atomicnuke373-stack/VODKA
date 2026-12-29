//! CPU work for one instance snapshot. The cache writer already excludes
//! concurrent rebuilds. Only capacity can survive a successful upload.
//! Buffer identities and their bounds always die with the current walk.

use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Mode {
    pub(super) recent: bool,
    pub(super) guarded: bool,
    pub(super) arrays: bool,
}

fn choose(value: &str, diagnostics: bool) -> Mode {
    Mode {
        recent: matches!(value, "recent" | "combined" | "adaptive" | "guarded"),
        guarded: matches!(value, "adaptive" | "guarded"),
        // Diagnostics consumes the CPU copy after a successful upload.
        arrays: !diagnostics && matches!(value, "arrays" | "combined" | "guarded"),
    }
}

pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let Some(value) = super::instance_search::trial_value("LARP_RT_INSTANCE_TABLE") else {
            return Mode::default();
        };
        let mode = choose(&value, cfg!(feature = "diagnostics"));
        if mode != Mode::default() {
            tracing::info!(?mode, "host ray tracing: instance snapshot CPU work");
        }
        mode
    })
}

type Bounds = (u64, u64);
type Hit = (usize, Bounds);
const PAUSE: u8 = 8;

/// The first two unique resources need no hash allocation. The first
/// overflow seeds the complete map. Later evictions only lose a hint.
/// The caller's retained COM references keep raw identities unique.
#[derive(Default)]
pub(super) struct Resources {
    #[cfg(any(test, feature = "diagnostics"))]
    counts: LookupCounts,
    recent: bool,
    guarded: bool,
    misses: u8,
    first: Option<Hit>,
    second: Option<Hit>,
    seen: crate::host::FastMap<usize, Bounds>,
}

impl Resources {
    pub(super) fn new(recent: bool, guarded: bool) -> Self {
        Self { recent, guarded, ..Self::default() }
    }

    #[inline]
    pub(super) fn hold(&mut self, key: usize, retain: impl FnOnce() -> Bounds) -> Bounds {
        if !self.recent {
            return *self.seen.entry(key).or_insert_with(retain);
        }
        // Only a seeded map can reach PAUSE. Stop rewriting both slots
        // for streams of new resources. An occupied entry is a repeat and
        // immediately makes the pair useful again, even late in the walk.
        if self.misses == PAUSE {
            #[cfg(any(test, feature = "diagnostics"))]
            {
                self.counts.map += 1;
                self.counts.paused += 1;
            }
            use std::collections::hash_map::Entry;
            match self.seen.entry(key) {
                Entry::Vacant(slot) => return *slot.insert(retain()),
                Entry::Occupied(slot) => {
                    #[cfg(any(test, feature = "diagnostics"))]
                    { self.counts.resumed += 1; }
                    let bounds = *slot.get();
                    if self.first.is_none_or(|(id, _)| id != key) {
                        self.second = self.first.replace((key, bounds));
                    }
                    self.misses = 0;
                    return bounds;
                }
            }
        }
        if let Some((id, bounds)) = self.first
            && key == id
        {
            #[cfg(any(test, feature = "diagnostics"))]
            { self.counts.first += 1; }
            self.misses = 0;
            return bounds;
        }
        if let Some((id, bounds)) = self.second
            && key == id
        {
            #[cfg(any(test, feature = "diagnostics"))]
            { self.counts.second += 1; }
            self.misses = 0;
            std::mem::swap(&mut self.first, &mut self.second);
            return bounds;
        }
        let bounds = if let (Some((a, aa)), Some((b, bb))) = (self.first, self.second) {
            if self.seen.is_empty() {
                self.seen.insert(a, aa);
                self.seen.insert(b, bb);
            }
            if self.guarded {
                self.misses += 1;
            }
            #[cfg(any(test, feature = "diagnostics"))]
            { self.counts.map += 1; }
            *self.seen.entry(key).or_insert_with(retain)
        } else {
            retain()
        };
        self.second = self.first.replace((key, bounds));
        bounds
    }
}

// Accumulate locally during the walk. Publish once per built snapshot
// so a large instance table does not perform an atomic operation per key.
#[cfg(any(test, feature = "diagnostics"))]
#[derive(Default, Debug, PartialEq, Eq)]
struct LookupCounts {
    first: u64,
    second: u64,
    map: u64,
    paused: u64,
    resumed: u64,
}

#[cfg(feature = "diagnostics")]
impl Resources {
    pub(super) fn report(&self) {
        if !self.recent {
            return;
        }
        use crate::trial_counts as c;
        c::RT_TABLE_WALKS.add(1);
        c::RT_TABLE_FIRST.add(self.counts.first);
        c::RT_TABLE_SECOND.add(self.counts.second);
        c::RT_TABLE_MAP.add(self.counts.map);
        c::RT_TABLE_PAUSED.add(self.counts.paused);
        c::RT_TABLE_RESUMED.add(self.counts.resumed);
    }
}

type Arrays = (Vec<u64>, Vec<u32>);
const SMALL: usize = 4096;
const MAX: usize = 32768;
const STEP: usize = 256;
const SLACK: usize = 512;

fn slot(cap: usize) -> Option<usize> {
    if (1..=MAX).contains(&cap) { Some(usize::from(cap > SMALL)) } else { None }
}

fn ordinary(entries: usize) -> Arrays {
    (Vec::with_capacity(2 * entries), Vec::with_capacity(entries))
}

/// At most 720 KiB across the cache. Separate small lists from big ones
/// and cap extra CPU capacity if an upload fails and the table stays live.
pub(super) struct Spares([Arrays; 2]);

impl Spares {
    pub(super) const fn new() -> Self {
        Self([const { (Vec::new(), Vec::new()) }; 2])
    }

    pub(super) fn take(&mut self, enabled: bool, n: usize) -> Arrays {
        let Some(i) = slot(n).filter(|_| enabled) else { return ordinary(n) };
        let mut pair = std::mem::take(&mut self.0[i]);
        let capacity = pair.1.capacity();
        if (n..=n + SLACK).contains(&capacity) && pair.0.capacity() == 2 * capacity {
            return pair;
        }
        // Avoid keeping a large former spare alongside a new allocation.
        pair = (Vec::new(), Vec::new());
        let count = n.next_multiple_of(STEP);
        if pair.0.try_reserve_exact(2 * count).is_ok()
            && pair.1.try_reserve_exact(count).is_ok()
            && pair.0.capacity() == 2 * count
            && pair.1.capacity() == count
        {
            pair
        } else {
            drop(pair);
            ordinary(n)
        }
    }

    pub(super) fn finish(
        &mut self,
        enabled: bool,
        mut pair: Arrays,
        uploaded: bool,
        diagnostics: bool,
    ) -> Arrays {
        // A failure keeps the actual data for per-list scratch uploads.
        if !uploaded || diagnostics {
            return pair;
        }
        let capacity = pair.1.capacity();
        if enabled && let Some(i) = slot(capacity) && pair.0.capacity() == 2 * capacity {
            pair.0.clear();
            pair.1.clear();
            self.0[i] = pair;
        }
        (Vec::new(), Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn array_reuse_requires_a_run_that_can_discard_the_cpu_copy() {
        for (value, recent, arrays) in [
            ("recent", true, false),
            ("arrays", false, true),
            ("combined", true, true),
            ("adaptive", true, false),
            ("guarded", true, true),
            ("1", false, false),
            ("", false, false),
            ("combined ", false, false),
        ] {
            let guarded = matches!(value, "adaptive" | "guarded");
            assert_eq!(choose(value, false), Mode { recent, guarded, arrays });
            assert_eq!(choose(value, true), Mode { recent, guarded, arrays: false });
        }
    }

    fn check_resources(keys: &[usize]) {
        let mut unique = Vec::new();
        for &key in keys {
            if !unique.contains(&key) {
                unique.push(key);
            }
        }
        for (recent, guarded) in [(false, false), (true, false), (true, true)] {
            let mut held = Vec::new();
            let mut resources = Resources::new(recent, guarded);
            for &key in keys {
                let result = resources.hold(key, || {
                    held.push(key);
                    (key as u64, !(key as u64))
                });
                assert_eq!(result, (key as u64, !(key as u64)));
            }
            assert_eq!(held, unique);
            if recent && unique.len() <= 2 {
                assert_eq!(resources.seen.capacity(), 0);
            } else {
                assert_eq!(resources.seen.len(), unique.len());
            }
        }
    }

    #[test]
    fn inline_buffers_and_overflow_preserve_retention_order_and_full_identity() {
        for mut code in 0..4usize.pow(7) {
            let keys: [usize; 7] = std::array::from_fn(|_| {
                let k = [0usize, 0x1_0000_0000, usize::MAX, 0xffff_ffff][code & 3];
                code >>= 2;
                k
            });
            check_resources(&keys);
        }
        let same = [47; 513];
        check_resources(&same);
        check_resources(&(0..512).chain((0..512).rev()).collect::<Vec<_>>());
        let mut walk = Resources::new(true, false);
        let bounds = walk.hold(7, || (41, 91));
        assert_eq!(walk.hold(7, || panic!("already held")), bounds);
        let mut next = Resources::new(true, false);
        assert_eq!(next.hold(7, || (92, 99)), (92, 99));
    }

    #[test]
    fn lookup_counts_separate_slot_hits_from_backing_map_probes() {
        let mut original = Resources::new(false, false);
        let mut recent = Resources::new(true, false);
        let mut guarded = Resources::new(true, true);
        for key in [0usize, 0, 1, 0].into_iter().chain(2..=10).chain([0, 0]) {
            for walk in [&mut original, &mut recent, &mut guarded] {
                assert_eq!(walk.hold(key, || (key as u64, 50)), (key as u64, 50));
            }
        }
        assert_eq!(original.counts, LookupCounts::default());
        assert_eq!(recent.counts, LookupCounts { first: 2, second: 1, map: 10, paused: 0, resumed: 0 });
        assert_eq!(guarded.counts, LookupCounts { first: 2, second: 1, map: 10, paused: 2, resumed: 1 });
    }

    #[test]
    fn paused_walk_resumes_on_the_first_cached_identity() {
        for key in [0, 1, 155, 254, 255] {
            let mut scan = Resources::new(true, true);
            for k in 0..256 {
                let want = (k as u64 * 17, 2048);
                assert_eq!(scan.hold(k, || want), want);
                assert_eq!(scan.misses, (k.saturating_sub(1)).min(PAUSE as usize) as u8);
            }
            assert_eq!(scan.seen.len(), 256);
            assert_eq!(scan.first.unwrap().0, 1 + PAUSE as usize);
            let want = (key as u64 * 17, 2048);
            assert_eq!(scan.hold(key, || panic!("lost identity")), want);
            assert_eq!(scan.first, Some((key, want)));
            assert_eq!(scan.misses, 0);
            assert_eq!(scan.hold(key, || panic!("duplicate retain")), want);
            assert_eq!(scan.seen.len(), 256);
        }
    }

    #[test]
    fn repeated_pauses_preserve_lookup_results_and_first_use_order() {
        let mut keys = Vec::new();
        for start in (1..300).step_by(28) {
            keys.extend(start..start + 27);
            // Revisit a recent key, one from a previous run and the first.
            keys.extend([start + 9, start + 8, start + 9, 1, 1, start + 9]);
        }
        check_resources(&keys);
        for i in 0..=PAUSE as usize {
            let mut scan = Resources::new(true, true);
            for k in 0..2 + i {
                scan.hold(k, || (k as u64, 0));
            }
            assert_eq!(scan.misses, i as u8);
            assert_eq!(scan.hold(i, || panic!("repeated key")), (i as u64, 0));
            assert_eq!(scan.misses, 0);
        }
    }

    fn filled(work: &mut Spares, n: usize) -> Arrays {
        let mut pair = work.take(true, n);
        assert!(pair.0.is_empty() && pair.1.is_empty());
        assert!(pair.0.capacity() >= 2 * n && pair.1.capacity() >= n);
        assert!(pair.0.capacity() <= 2 * (n + SLACK));
        assert!(pair.1.capacity() <= n + SLACK);
        pair.0.extend([0x1234, 0x5678]);
        pair.1.push(96);
        pair
    }

    #[test]
    fn small_and_large_snapshots_reuse_only_empty_bounded_arrays() {
        let mut work = Spares::new();
        let mut ptrs = Vec::new();
        for n in [SMALL, MAX] {
            let a = filled(&mut work, n);
            ptrs.push((a.0.as_ptr(), a.1.as_ptr()));
            let empty = work.finish(true, a, true, false);
            assert_eq!((empty.0.capacity(), empty.1.capacity()), (0, 0));
        }
        for n in [0, MAX + 1] {
            let a = work.take(true, n);
            work.finish(true, a, true, false);
        }
        for (i, n) in [SMALL - SLACK, MAX - SLACK].into_iter().enumerate() {
            let a = filled(&mut work, n);
            assert_eq!((a.0.as_ptr(), a.1.as_ptr()), ptrs[i]);
            work.finish(true, a, true, false);
        }
        let bytes: usize = work.0.iter()
            .map(|(a, b)| a.capacity() * 8 + b.capacity() * 4)
            .sum();
        assert_eq!(bytes, 720 * 1024);
        for n in [1, SMALL + 1] {
            let a = filled(&mut work, n);
            assert!(a.1.capacity() <= n + STEP - 1);
            work.finish(true, a, true, false);
        }
    }

    #[test]
    fn refused_uploads_and_diagnostics_keep_independent_cpu_data() {
        for (uploaded, diagnostics) in [(false, false), (false, true), (true, true)] {
            let mut work = Spares::new();
            let a = filled(&mut work, 300);
            let first = a.0.as_ptr();
            work.finish(true, a, true, false);
            let a = filled(&mut work, 299);
            assert_eq!(a.0.as_ptr(), first);
            let retained = work.finish(true, a, uploaded, diagnostics);
            assert_eq!(retained.0.as_ptr(), first);
            let mut b = filled(&mut work, 300);
            b.0.fill(0);
            b.1.fill(0);
            work.finish(true, b, true, false);
            assert_eq!(retained, (vec![0x1234, 0x5678], vec![96]));
            let plain = work.take(false, 300);
            assert_ne!(plain.0.as_ptr(), work.0[0].0.as_ptr());
            work.finish(false, plain, true, false);
            assert!(work.0[0].0.capacity() > 0);
        }
    }

    #[test]
    fn a_sweep_moves_both_spares_away_with_the_stale_generation() {
        use super::super::{LiveCache, take_stale_tables};
        use std::sync::{Arc, RwLock, atomic::AtomicU64};
        let cache = RwLock::new(LiveCache::new());
        {
            let mut live = cache.write().unwrap();
            live.put(2, None, Arc::new(17u8));
            for n in [SMALL, MAX] {
                let a = filled(&mut live.spares, n);
                live.spares.finish(true, a, true, false);
            }
        }
        let old = take_stale_tables(&cache, 4, &AtomicU64::new(3)).unwrap();
        assert_eq!(*old.get(2, 0).unwrap(), 17);
        assert_eq!(old.spares.0[1].1.capacity(), MAX);
        let current = cache.read().unwrap();
        assert!(current.get(2, 0).is_none());
        assert!(current.spares.0.iter().all(|(a,b)| a.capacity() + b.capacity() == 0));
    }
}
