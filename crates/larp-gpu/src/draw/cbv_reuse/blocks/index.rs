//! Optional search for long, irregular upload lists. Keep bounded groups
//! of allocations in their original sequence. Only the keys inside each
//! group are sorted. Each query can prepare at most one additional group.

use super::{EMPTY, Probe, Span, UploadBlock, overlap};

pub(super) const GROUP: usize = 64;
const LIMIT: usize = 2048;
const FIRST: u8 = 18;
const STOP: u8 = u8::MAX;
const HOT: usize = 8;
const TRAIN: u8 = 4;
const AMBIGUOUS: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Key {
    start: u64,
    // Inclusive distance, including when start + bytes would overflow.
    distance: u32,
    position: u32,
}

impl Key {
    fn last(self) -> u64 {
        self.start.saturating_add(u64::from(self.distance))
    }
}

#[derive(Default)]
pub(super) struct Index {
    keys: Vec<Key>,
    scans: u8,
    recent: Vec<Span>,
    deep_hits: u8,
    next: u8,
}

impl Index {
    // Only remember positives clipped by all earlier allocations. A
    // later append cannot become an earlier hit. Never cache a gap here.
    fn remember(&mut self, span: Span) {
        if self.deep_hits < TRAIN {
            self.deep_hits += 1;
            return;
        }
        if self.recent.is_empty() && self.recent.try_reserve_exact(HOT).is_err() {
            self.scans = STOP;
            return;
        }
        if self.recent.len() < HOT {
            self.recent.push(span);
        } else {
            self.recent[usize::from(self.next)] = span;
            self.next = (self.next + 1) % HOT as u8;
        }
    }

    fn extend(&mut self, blocks: &[UploadBlock], reserve: impl FnOnce(&mut Vec<Key>, usize) -> bool) -> bool {
        let first = self.keys.len();
        let needed = if first == 0 { FIRST } else { 1 };
        if first >= LIMIT || blocks.len() < first + GROUP || self.scans == STOP
            || self.scans < needed
        {
            return false;
        }
        self.scans = STOP;
        if self.keys.capacity() < first + GROUP && !reserve(&mut self.keys, first.max(GROUP).min(LIMIT - first)) {
            return false;
        }
        for (i, block) in blocks[first..first + GROUP].iter().enumerate() {
            let Some(distance) = block.len.checked_sub(1).and_then(|d| u32::try_from(d).ok()) else {
                self.keys.truncate(first);
                return false;
            };
            self.keys.push(Key { start: block.start, distance, position: i as u32 });
        }
        let keys = &mut self.keys[first..];
        keys.sort_unstable_by_key(|k| k.start);
        // Keep ends monotone as well as starts. Mark both members of
        // every overlap, including later members of a nested chain. A
        // hit on one of these keys must consult the original group.
        for j in 1..GROUP {
            let last = keys[j - 1].last();
            if keys[j].start <= last {
                keys[j - 1].position = AMBIGUOUS;
                keys[j].position = AMBIGUOUS;
                // Starts are ordered, so this distance cannot exceed
                // the preceding key's 32-bit distance.
                keys[j].distance = keys[j].distance.max((last - keys[j].start) as u32);
            }
        }
        self.scans = 0;
        true
    }

    pub(super) fn search(&mut self, blocks: &[UploadBlock], at: u64, observe: impl FnOnce(Probe)) -> Span {
        self.probe(blocks, at, |v, n| v.try_reserve_exact(n).is_ok(), observe)
    }

    fn probe(&mut self, blocks: &[UploadBlock], at: u64,
        reserve: impl FnOnce(&mut Vec<Key>, usize) -> bool, observe: impl FnOnce(Probe)) -> Span {
        if let Some(&hit) = self.recent.iter().find(|s| s.low <= at && at <= s.high) {
            #[cfg(feature = "diagnostics")]
            {
                static FIRST_HIT: std::sync::Once = std::sync::Once::new();
                crate::trial_counts::CBV_RECENT.add(1);
                FIRST_HIT.call_once(|| tracing::info!("promoted constant upload recent hit"));
            }
            observe(Probe::Recent);
            return hit;
        }
        let mut span = Span::gap(0, u64::MAX);
        let mut first = 0;
        for group in self.keys.chunks_exact(GROUP) {
            let part = lookup(group, &blocks[first..first + GROUP], at);
            span = intersect(span, part, first);
            if span.index != EMPTY {
                observe(Probe::Sorted);
                return span;
            }
            first += GROUP;
        }
        if self.extend(blocks, reserve) {
            let part = lookup(&self.keys[first..], &blocks[first..first + GROUP], at);
            span = intersect(span, part, first);
            if span.index != EMPTY {
                observe(Probe::Sorted);
                return span;
            }
            first += GROUP;
        }
        // Count one probe per query, not one per group. A query that
        // reached a sorted group can still need an overlap or tail scan.
        observe(if first == 0 { Probe::TailOnly } else { Probe::Sorted });
        let tail = &blocks[first..];
        let part = overlap(tail, at);
        let result = intersect(span, part, first);
        if self.scans != STOP && tail.len() >= GROUP && part.index >= GROUP - 1 {
            // EMPTY is the sentinel for a complete scan with no hit.
            if first < LIMIT {
                self.scans = (self.scans + 1).min(FIRST);
            }
            if part.index != EMPTY {
                self.remember(result);
            }
        }
        result
    }
}

fn intersect(previous: Span, next: Span, first: usize) -> Span {
    debug_assert_eq!(previous.index, EMPTY);
    Span {
        low: previous.low.max(next.low),
        high: previous.high.min(next.high),
        index: if next.index == EMPTY { EMPTY } else { first + next.index },
    }
}

fn lookup(keys: &[Key], originals: &[UploadBlock], at: u64) -> Span {
    #[cfg(feature = "diagnostics")]
    {
        static FIRST_USE: std::sync::Once = std::sync::Once::new();
        crate::trial_counts::CBV_INDEX.add(1);
        FIRST_USE.call_once(|| tracing::info!("promoted constant upload index searched"));
    }
    let mut gap = Span::gap(0, u64::MAX);
    let mut left = 0;
    let mut right = keys.len();
    while left < right {
        let mid = left + (right - left) / 2;
        let key = keys[mid];
        let last = key.last();
        if last < at {
            gap.low = gap.low.max(last + 1);
            left = mid + 1;
        } else if key.start > at {
            gap.high = gap.high.min(key.start - 1);
            right = mid;
        } else if key.position == AMBIGUOUS {
            // Recompute the entire local window, including any earlier
            // overlapping bytes that clip its left or right edge.
            return overlap(originals, at);
        } else {
            return Span { low: key.start, high: last, index: key.position as usize };
        }
    }
    gap
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Window, inspect};

    fn series(n: usize) -> Vec<UploadBlock> {
        (0..n).map(|i| {
            let j = if i % 2 == 0 { i / 2 } else { 2 * n - i / 2 };
            UploadBlock { start: (32 * j) as u64, len: 9, copy: None }
        }).collect()
    }

    fn compare(index: &mut Index, blocks: &[UploadBlock], at: u64) {
        let got = index.search(blocks, at, |_| {});
        assert_eq!(got, overlap(blocks, at), "at {at}");
        for size in [0, 1, 16, 128, u32::MAX] {
            for track in [false, true] {
                let range = (at, size);
                assert_eq!(got.answer(range, track), inspect(blocks, range, track));
            }
        }
    }

    #[test]
    fn cbv_coverage_counts_actual_sorted_probes_separately_from_scans_and_recent_hits() {
        let blocks = series(2 * GROUP + 3);
        let check = |index: &mut Index, at, expected| {
            let mut observed = None;
            let got = index.search(&blocks, at, |route| observed = Some(route));
            assert_eq!(observed, Some(expected));
            assert_eq!(got, overlap(&blocks, at));
        };
        let mut index = Index::default();
        for _ in 0..FIRST {
            check(&mut index, 14, Probe::TailOnly);
        }
        // The first group is now ready, but 14 is a gap. This still
        // performed a sorted probe before consulting the remaining tail.
        check(&mut index, 14, Probe::Sorted);
        check(&mut index, blocks[1].start, Probe::Sorted);
        let mut recent = Index::default();
        let at = blocks[GROUP + 5].start;
        for _ in 0..=TRAIN {
            check(&mut recent, at, Probe::TailOnly);
        }
        check(&mut recent, at, Probe::Recent);
    }

    #[test]
    fn cold_lists_do_no_index_work_and_one_request_adds_at_most_one_group() {
        let blocks = series(4 * GROUP + 3);
        let mut index = Index::default();
        for _ in 0..64 {
            compare(&mut index, &blocks, 0);
        }
        assert_eq!(index.scans, 0);
        for _ in 0..FIRST {
            compare(&mut index, &blocks, 14);
        }
        assert_eq!(index.keys.capacity(), 0);
        for groups in 1..=4 {
            compare(&mut index, &blocks, 14);
            assert_eq!(index.keys.len(), groups * GROUP);
            compare(&mut index, &blocks, blocks[1].start);
            assert_eq!(index.keys.len(), groups * GROUP);
        }
        for entry in &blocks {
            for at in [entry.start, entry.start + 8, entry.start + 9, entry.start + 31] {
                compare(&mut index, &blocks, at);
            }
        }
    }

    #[test]
    fn nested_and_cross_group_overlaps_preserve_the_clipped_first_hit() {
        let mut blocks = series(GROUP * 3 + 1);
        for (i, start, len) in [
            (0, 48, 4), (1, 48, 64), (2, 54, 1), (3, 108, 32), (4, 100, 8),
            (5, u64::MAX - 5, 4), (6, u64::MAX - 6, 13), (7, u64::MAX, 1),
            (GROUP, 40, 105), (2 * GROUP, 11, 160), (3 * GROUP, 0, 200),
        ] {
            blocks[i].start = start;
            blocks[i].len = len;
        }
        let mut index = Index::default();
        for _ in 0..3 {
            index.scans = FIRST;
            assert!(index.extend(&blocks, |v, n| v.try_reserve_exact(n).is_ok()));
        }
        assert!(index.keys.iter().any(|k| k.position == AMBIGUOUS));
        for at in (0..256).chain(u64::MAX - 10..=u64::MAX) {
            compare(&mut index, &blocks, at);
        }
    }

    #[test]
    fn refusal_keeps_prepared_groups_and_checks_the_whole_suffix() {
        let blocks = series(GROUP * 3);
        let mut index = Index { scans: FIRST, ..Default::default() };
        compare(&mut index, &blocks, 14);
        assert_eq!(index.keys.len(), GROUP);
        index.keys = index.keys.into_boxed_slice().into_vec();
        let target = blocks[2 * GROUP + 9].start;
        let answer = index.probe(&blocks, target, |v, _| v.try_reserve_exact(usize::MAX).is_ok(), |_| {});
        assert_eq!(answer.index, 2 * GROUP + 9);
        assert_eq!(index.scans, STOP);
        for block in &blocks {
            let at = block.start;
            let span = index.probe(&blocks, at, |_, _| panic!("retried refused capacity"), |_| {});
            assert_eq!(span, overlap(&blocks, at));
        }
        assert_eq!(index.keys.len(), GROUP);
    }

    #[test]
    fn an_unrepresentable_size_discards_only_the_partial_group() {
        let mut blocks = series(2 * GROUP);
        blocks[GROUP + 8].len = u64::MAX;
        let mut index = Index { scans: FIRST, ..Default::default() };
        compare(&mut index, &blocks, 14);
        compare(&mut index, &blocks, u64::MAX);
        assert_eq!(index.scans, STOP);
        assert_eq!(index.keys.len(), GROUP);
        for block in &blocks {
            compare(&mut index, &blocks, block.start);
        }
    }

    #[test]
    fn search_across_a_live_prefix_preserves_appends_and_reset() {
        use super::super::super::Mode;
        let mut state = crate::draw::State::default();
        state.flags.cbv_policy = Mode::Index;
        for (i, block) in series(3 * GROUP + 1).into_iter().enumerate() {
            state.upload_block(block.start, block.len);
            let at = (i as u64 % 12) * 32 + 16;
            let w = &mut state.cbv_window;
            assert_eq!(w.cover(&state.upload_blocks, at, true), overlap(&state.upload_blocks, at));
        }
        assert_eq!(state.cbv_window.index.keys.len(), 3 * GROUP);
        state.upload_block(16, 25);
        for at in 0..256 {
            assert_eq!(state.cbv_window.cover(&state.upload_blocks, at, true), overlap(&state.upload_blocks, at));
        }
        state.clear();
        assert_eq!(state.cbv_window.index.keys.capacity(), 0);
        assert_eq!(state.cbv_window.index.scans, 0);
    }

    #[test]
    fn the_index_caps_capacity_without_dropping_the_remaining_blocks() {
        assert_eq!(std::mem::size_of::<Key>() * LIMIT, 32 * 1024);
        let blocks = series(LIMIT + 4 * GROUP);
        let mut index = Index { scans: FIRST, ..Default::default() };
        for _ in 0..LIMIT / GROUP + 4 {
            compare(&mut index, &blocks, 14);
        }
        assert_eq!(index.keys.len(), LIMIT);
        compare(&mut index, &blocks, blocks.last().unwrap().start);
        let mut ordered = Window::default();
        let mut normal = Vec::new();
        for i in 0..GROUP * 2 {
            let start = i as u64 * 32;
            normal.push(UploadBlock { start, len: 1, copy: None });
            ordered.append(normal.len(), start, 1);
        }
        for at in 0..512 {
            assert_eq!(ordered.cover(&normal, at, true), overlap(&normal, at));
        }
        assert_eq!(ordered.index.keys.capacity(), 0);
    }

    #[test]
    fn recent_hints_only_retain_clipped_deep_hits_and_survive_appends() {
        let mut blocks = series(3 * GROUP);
        let mut index = Index::default();
        for i in 0..usize::from(TRAIN) {
            compare(&mut index, &blocks, blocks[GROUP + i].start);
        }
        assert_eq!(index.recent.capacity(), 0);
        for i in 0..HOT + 2 {
            compare(&mut index, &blocks, blocks[GROUP + 10 + i].start);
        }
        assert_eq!(index.recent.len(), HOT);
        assert_eq!(index.keys.capacity(), 0);
        let original = index.recent.clone();
        let before = index.scans;
        blocks.push(UploadBlock { start: 0, len: u64::MAX, copy: None });
        for _ in 0..8 {
            for hit in &original {
                compare(&mut index, &blocks, hit.low);
                compare(&mut index, &blocks, hit.high);
            }
        }
        assert_eq!(index.scans, before);
        assert_eq!(index.recent, original);
        compare(&mut index, &blocks, 14);
        assert_eq!(index.recent[2].low, 9);
        assert_eq!(index.recent[2].high, 31);
        compare(&mut index, &blocks, 32);
    }

    #[test]
    fn indexed_ranges_match_each_original_group_during_incremental_growth() {
        let mut seed = 9u64;
        let mut random = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            seed >> 32
        };
        for pass in 0..16 {
            let mut blocks = Vec::new();
            let mut index = Index::default();
            for group in 0..6 {
                for _ in 0..GROUP {
                    let x = random() % 2048;
                    let start = if pass % 2 == 0 { x } else { u64::MAX - x };
                    let len = 1 + random() % (1 << (pass % 8));
                    blocks.push(UploadBlock { start, len, copy: None });
                }
                index.scans = FIRST;
                assert!(index.extend(&blocks, |v, n| v.try_reserve_exact(n).is_ok()));
                assert_eq!(index.keys.len(), (group + 1) * GROUP);
                for _ in 0..64 {
                    let x = random() % 2304;
                    let at = if pass % 2 == 0 { x } else { u64::MAX - x };
                    compare(&mut index, &blocks, at);
                }
            }
        }
    }
}
