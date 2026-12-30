//! The descriptor has already been resolved. Only its release and memory
//! watch indices can change here. Refreshes, holds and ownership stay with
//! the pass that consumes the published spans.
use super::{Picked, Picks};
use crate::local_performance::{combined, descriptors};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub(super) struct Pass {
    pub(super) enabled: bool,
    profile: Option<Profile>,
}

impl Pass {
    pub(super) fn begin() -> Self {
        Self::select(descriptors(), combined::approved(), crate::joint::rendering(), combined::profiling())
    }

    fn select(reuse: bool, approved: bool, rendering: bool, profiling: bool) -> Self {
        let enabled = reuse && approved && rendering;
        Self { enabled, profile: (enabled && profiling).then(Profile::default) }
    }

    pub(super) fn finish(&mut self, cached: bool) -> Option<Profile> {
        let mut sample = self.profile.take()?;
        // Another slot may already have forced the rebuild this pass.
        sample.avoided &= cached;
        Some(sample)
    }
}

impl<T> Picks<T> {
    // The slot already holds the new metadata. Apply the index changes
    // without touching the existing copy, endpoint counts or published slice.
    pub(super) fn reindex_metadata(&mut self, slot: u32, entry: Option<u32>, watch: (u64, u64), next: &Picked<T>) {
        if entry != next.entry {
            if let Some(old) = entry {
                self.by_entry.remove(&(old, slot));
            }
            if let Some(new) = next.entry {
                self.by_entry.insert((new, slot));
            }
        }
        if watch != next.watch {
            self.remove_watch(slot, watch);
            self.add_watch(slot, next.watch);
        }

        if let Some(profile) = &mut self.stability.profile {
            match (entry != next.entry, watch != next.watch) {
                (true, true) => profile.both += 1,
                (true, false) => profile.entry += 1,
                (false, true) => profile.watch += 1,
                _ => unreachable!("identical picks were already skipped"),
            }
            // A take followed by put would invalidate an existing snapshot
            // only if it removed the last reference to an outer endpoint.
            if !profile.avoided && self.published.is_some()
                && let Some((shadow, from, to)) = &next.copy
                && let Some(span) = self.spans.get(&(Arc::as_ptr(shadow) as usize))
            {
                profile.avoided = (*from == span.min_from && span.from.get(from) == Some(&1))
                    || (*to == span.max_to && span.to.get(to) == Some(&1));
            }
        }
    }
}

// One sample per heap pass. No global counter in the slot loop, no
// contact with the reporting mutex while holding the heap or pass locks.
#[derive(Default)]
pub(super) struct Profile {
    entry: u64,
    watch: u64,
    both: u64,
    avoided: bool,
}

#[derive(Default)]
struct Totals {
    passes: u64,
    inspected: u64,
    entry: u64,
    watch: u64,
    both: u64,
    rebuilds_avoided: u64,
    spans_retained: u64,
}

static TOTALS: Mutex<Option<Totals>> = Mutex::new(None);

impl Profile {
    fn add(self, t: &mut Totals, slots: usize, spans: usize) {
        t.passes += 1;
        t.inspected += slots as u64;
        t.entry += self.entry;
        t.watch += self.watch;
        t.both += self.both;
        if self.avoided {
            t.rebuilds_avoided += 1;
            t.spans_retained += spans as u64;
        }
    }

    #[cold]
    pub(super) fn record(self, slots: usize, spans: usize) {
        let mut sums = TOTALS.lock().unwrap_or_else(|e| e.into_inner());
        self.add(sums.get_or_insert_with(Totals::default), slots, spans);
    }
}

pub(super) fn report() {
    if !combined::profiling() {
        return;
    }
    let Some(t) = TOTALS.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    tracing::info!(
        passes = t.passes, inspected_slots = t.inspected, eligible = t.entry + t.watch + t.both,
        entry_only = t.entry, watch_only = t.watch, both = t.both,
        rebuilds_avoided = t.rebuilds_avoided, spans_retained = t.spans_retained,
        "local heap pick stability v1"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::{Mirrored, WATCH_LARGE};

    fn picked(copy: &Arc<u32>, range: (u64, u64), watch: (u64, u64), entry: Option<u32>) -> Picked<u32> {
        Picked { copy: Some((copy.clone(), range.0, range.1)), watch, entry }
    }

    fn enabled(profile: bool) -> Pass {
        Pass::select(true, true, true, profile)
    }

    fn hits(p: &Picks<u32>, change: (u64, u64)) -> Vec<u32> {
        let mut slots = Vec::new();
        p.slots_meeting(&[change], &mut slots);
        slots.sort_unstable();
        slots
    }

    #[test]
    fn pick_stability_requires_the_local_gameplay_plan_and_separate_profile() {
        for bits in 0..16 {
            let mut pass = Pass::select(bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
            assert_eq!(pass.enabled, bits & 7 == 7);
            assert_eq!(pass.finish(true).is_some(), bits == 15);
        }
    }

    #[test]
    fn pick_metadata_reindexes_entries_and_watches_without_republishing() {
        let copy = Arc::new(7);
        let mut picks = Picks { stability: enabled(true), ..Default::default() };
        let bind = |watch, entry| Some(picked(&copy, (100, 164), watch, entry));
        let small = (80, 200);
        let large = (32, WATCH_LARGE + 64);
        picks.update(3, bind(small, Some(1)));
        let reader = picks.published_spans();
        picks.refresh(3, Mirrored::Held, |_, _, _| panic!("held slot must not be read"));
        picks.update(3, bind(small, Some(1)));
        picks.update(3, bind(small, None));
        assert!(picks.by_entry.is_empty());
        picks.update(3, bind(large, None));
        assert!(picks.by_bucket.is_empty());
        assert_eq!(hits(&picks, (WATCH_LARGE, WATCH_LARGE + 1)), [3]);
        picks.update(3, bind(small, Some(8)));
        assert!(picks.large_watches.is_empty());
        assert!(hits(&picks, (WATCH_LARGE, WATCH_LARGE + 1)).is_empty());
        assert_eq!(hits(&picks, (90, 100)), [3]);
        assert!(picks.by_entry.contains(&(8, 3)));
        assert_eq!(picks.views, 1);
        assert!(Arc::ptr_eq(&reader, &picks.published_spans()));
        let mut t = Totals::default();
        picks.stability.finish(picks.published.is_some()).unwrap().add(&mut t, 5, 1);
        assert_eq!((t.entry, t.watch, t.both), (1, 1, 1));
        assert_eq!((t.rebuilds_avoided, t.spans_retained), (1, 1));
        picks.update(3, None);
        assert!(picks.by_entry.is_empty() && picks.by_bucket.is_empty() && picks.by_watch.is_empty());
        assert!(picks.published_spans().is_empty());
        assert_eq!(reader[0].1, 100);
    }

    #[test]
    fn pick_metadata_requires_same_allocation_and_both_endpoints() {
        let a = Arc::new(7);
        let b = Arc::new(7);
        let mut p = Picks { stability: enabled(true), ..Default::default() };
        let watch = (0, 1024);
        p.update(1, Some(picked(&a, (8, 80), watch, None)));
        let original = p.published_spans();
        for (copy, from, to) in [(&b, 8, 80), (&b, 9, 80), (&b, 9, 90)] {
            p.update(1, Some(picked(copy, (from, to), watch, Some(to as u32))));
            assert!(p.published.is_none());
            let snapshot = p.published_spans();
            assert!(Arc::ptr_eq(&snapshot[0].0, &b));
            assert_eq!((snapshot[0].1, snapshot[0].2), (from, to));
        }
        p.update(1, Some(Picked { copy: None, watch, entry: None }));
        p.update(1, Some(Picked { copy: None, watch, entry: Some(9) }));
        let profile = p.stability.finish(false).unwrap();
        assert_eq!((profile.entry, profile.watch, profile.both), (0, 0, 0));
        assert_eq!(p.views, 0);
        assert!(p.published_spans().is_empty());
        assert!(Arc::ptr_eq(&original[0].0, &a));
        assert_eq!(Arc::strong_count(&a), 2);
        assert_eq!(Arc::strong_count(&b), 1);
    }

    #[test]
    fn pick_metadata_does_not_count_shared_extrema_or_an_unrelated_rebuild() {
        let mut p = Picks { stability: enabled(true), ..Default::default() };
        let a = Arc::new(1);
        let range = (0x200, 0x300);
        for slot in 0..80 {
            p.update(slot, Some(picked(&a, range, range, None)));
        }
        let old = p.published_spans();
        p.update(3, Some(picked(&a, range, (0, 0x300), None)));
        assert_eq!(hits(&p, (1, 2)), [3]);
        assert_eq!(hits(&p, range), (0..80).collect::<Vec<_>>());
        assert!(!p.stability.finish(true).unwrap().avoided);
        assert!(Arc::ptr_eq(&old, &p.published_spans()));

        p.stability = enabled(true);
        p.update(3, Some(picked(&a, (0, 0x300), (0, 0x300), None)));
        let _ = p.published_spans();
        p.update(3, Some(picked(&a, (0, 0x300), (0, 0x300), Some(1))));
        assert!(p.stability.profile.as_ref().unwrap().avoided);
        p.update(3, None);
        assert!(p.published.is_none());
        assert!(!p.stability.finish(p.published.is_some()).unwrap().avoided);
        assert_eq!(p.views, 79);
        assert_eq!(p.published_spans()[0].1, 0x200);
    }

    // Exercise the original branch on the same copies and slots.
    fn legacy(p: &mut Picks<u32>, slot: u32, now: Option<Picked<u32>>) {
        match (p.slots.get(&slot), now.as_ref()) {
            (None, None) => return,
            (Some(a), Some(b)) if a.same(b) => return,
            _ => {}
        }
        p.take(slot);
        if let Some(next) = now {
            p.put(slot, next);
        }
    }

    fn compare(a: &mut Picks<u32>, b: &mut Picks<u32>) {
        assert_eq!(a.views, b.views);
        assert_eq!(a.slots.len(), b.slots.len());
        assert!(a.slots.iter().all(|(i, s)| b.slots[i].same(s)));
        assert_eq!(a.by_entry, b.by_entry);
        assert_eq!(a.by_bucket, b.by_bucket);
        assert_eq!(a.large_watches, b.large_watches);
        assert_eq!(a.by_watch.len(), b.by_watch.len());
        for (watch, slots) in &a.by_watch {
            let (mut x, mut y) = (Vec::new(), Vec::new());
            slots.append_to(&mut x);
            b.by_watch[watch].append_to(&mut y);
            assert_eq!(x, y);
        }
        let spans = |p: &mut Picks<u32>| {
            let mut rows: Vec<_> = p.published_spans().iter().map(|(s, lo, hi)| (Arc::as_ptr(s), *lo, *hi)).collect();
            rows.sort_unstable();
            rows
        };
        assert_eq!(spans(a), spans(b));
    }

    #[test]
    fn pick_metadata_matches_take_put_across_aliases_moves_and_removals() {
        let copies: Vec<_> = (0..8).map(|_| Arc::new(0)).collect();
        let mut a = Picks::default();
        let mut b = Picks { stability: enabled(false), ..Default::default() };
        for n in 0..1024u32 {
            let slot = n * 11 % 37;
            let from = u64::from(slot) * 64;
            let copy = &copies[((slot + n / 235) % 8) as usize];
            let row = || (n % 13 != 0).then(|| picked(copy, (from, from + 64),
                (0, 4096 + u64::from(n % 5)), (n % 7 != 0).then_some(n % 17)));
            legacy(&mut a, slot, row());
            b.update(slot, row());
            compare(&mut a, &mut b);
        }
    }

    #[test]
    #[ignore = "manual release heap pass comparison, one test thread"]
    fn pick_stability_cost() {
        use std::hint::black_box;
        use std::time::Instant;
        const COPIES: usize = 4096;
        const PASSES: usize = 16;
        const PAIRS: usize = 10;
        let copies: Vec<_> = (0..COPIES as u32).map(Arc::new).collect();
        let row = |slot: u32, entry: bool, watch: bool, moved: bool| {
            let copy = &copies[slot as usize / 8];
            let base = 0x10000 + u64::from(slot / 8) * 4096;
            let from = base + u64::from(slot % 8) * 64;
            picked(copy, (from + u64::from(moved), from + 64), (base, base + 512 + u64::from(watch) * 64),
                Some(slot + u32::from(entry) * 65536))
        };
        let build = |trial| {
            let mut p = Picks::default();
            for slot in 0..(COPIES * 8) as u32 {
                p.put(slot, row(slot, false, false, false));
            }
            drop(p.published_spans());
            if trial { p.stability = enabled(false); }
            p
        };
        let (mut a, mut b) = (build(false), build(true));
        // 128 inspected slots per pass. Each is the minimum of a shared
        // copy. Even pass counts restore the initial values between pairs.
        for (case, entries, watches, ranges) in [
            ("unchanged", 0, 0, 0), ("one-entry", 1, 0, 0), ("watch", 0, 64, 0),
            ("metadata", 64, 32, 0), ("other-rebuild", 64, 0, 1), ("ranges", 0, 0, 128),
        ] {
            let run = |p: &mut Picks<u32>, trial: bool| {
                let start = Instant::now();
                for frame in 0..PASSES {
                    let changed = frame % 2 == 0;
                    for i in 0..128u32 {
                        let slot = i * 31 * 8;
                        let now = Some(row(slot, changed && i < entries, changed && i < watches, changed && i < ranges));
                        if trial { p.update(slot, now); } else { legacy(p, slot, now); }
                    }
                    drop(black_box(p.published_spans()));
                }
                start.elapsed().as_nanos()
            };
            run(&mut a, false);
            run(&mut b, true);
            compare(&mut a, &mut b);
            let mut samples = [[0; PAIRS]; 2];
            for pair in 0..PAIRS {
                for side in [pair % 2, 1 - pair % 2] {
                    samples[side][pair] = if side == 0 { run(&mut a, false) } else { run(&mut b, true) };
                }
            }
            let [old, new] = samples.map(|mut ns| {
                ns.sort_unstable();
                (ns[PAIRS / 2 - 1] + ns[PAIRS / 2]) as f64 / (2 * PASSES) as f64
            });
            eprintln!("Heap picks {case}, copies={COPIES}, pairs={PAIRS}, old={old:.1} new={new:.1} ns/pass");
        }
    }
}
