//! An append-only list keeps the same upload addresses across host-list
//! cuts. A reset discards this summary with the blocks. Never keep a copy,
//! pointer or eligibility decision here. The caller rechecks each fill.

use super::{Probe, UploadBlock, inspect};

mod index;

const EMPTY: usize = usize::MAX;
const ORDERED_AT: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    low: u64,
    high: u64,
    index: usize,
}

impl Span {
    const NONE: Self = Self { low: 1, high: 0, index: EMPTY };

    fn gap(low: u64, high: u64) -> Self {
        Self { low, high, index: EMPTY }
    }

    fn answer(self, (address, size): (u64, u32), track: bool) -> (Option<usize>, bool) {
        debug_assert!(self.low <= address && address <= self.high);
        if self.index != EMPTY {
            return (Some(self.index), false);
        }
        // A gap ends immediately before the next block or at MAX.
        // Keep the original refusal for any wrapping exclusive end.
        let clear = track && size != 0
            && address.checked_add(u64::from(size)).is_some_and(|end| end - 1 <= self.high);
        (None, clear)
    }
}

impl Default for Span {
    fn default() -> Self {
        Self::NONE
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
enum Order {
    #[default]
    Mixed,
    Up,
    Down,
}

#[derive(Default)]
pub(in crate::draw) struct Window {
    count: usize,
    low: u64,
    high: u64,
    // Last address of the first block when ascending, first address
    // when descending. The other end is a global bound in either case.
    cut: u64,
    order: Order,
    previous: Span,
    index: index::Index,
}

impl Window {
    pub(in crate::draw) fn append(&mut self, count: usize, start: u64, len: u64) {
        if len == 0 || self.count.checked_add(1) != Some(count) {
            // Permanently decline until clear if any insertion was missed.
            self.count = usize::MAX;
            return;
        }
        self.count = count;
        let last = start.saturating_add(len - 1);
        let above = start > self.high;
        let below = last < self.low;
        if count == 1 {
            self.low = start;
            self.high = last;
            self.cut = last;
        } else {
            self.order = if above && (count == 2 || self.order == Order::Up) {
                Order::Up
            } else if below && (count == 2 || self.order == Order::Down) {
                if count == 2 {
                    self.cut = self.low;
                }
                Order::Down
            } else {
                Order::Mixed
            };
            self.low = self.low.min(start);
            self.high = self.high.max(last);
        }
        if count == 1 || above || below {
            // No earlier block can cover a byte of this one.
            self.previous = Span { low: start, high: last, index: count - 1 };
        } else if self.previous.index == EMPTY && self.previous.low <= last && start <= self.previous.high {
            // A new block may split an empty gap. A positive result
            // remains the first hit even if the new block overlaps it.
            self.previous = Span::NONE;
        }
    }

    #[cfg(test)]
    fn find(
        &mut self, blocks: &[UploadBlock], range: (u64, u32), track: bool, indexed: bool,
    ) -> (Option<usize>, bool) {
        self.find_with(blocks, range, track, indexed, |_| {})
    }

    #[inline]
    pub(super) fn find_with(
        &mut self, blocks: &[UploadBlock], range: (u64, u32), track: bool, indexed: bool,
        observe: impl FnOnce(Probe),
    ) -> (Option<usize>, bool) {
        if blocks.is_empty() || self.count != blocks.len() {
            return inspect(blocks, range, track);
        }
        let span = self.cover_with(blocks, range.0, indexed, observe);
        let result = span.answer(range, track);
        #[cfg(feature = "diagnostics")]
        {
            let original = inspect(blocks, range, track);
            if result != original {
                self.count = usize::MAX;
                crate::trial_counts::CBV_MISMATCH.add(1);
                tracing::error!("promoted constant upload window mismatch");
                return original;
            }
            static FIRST: std::sync::Once = std::sync::Once::new();
            crate::trial_counts::CBV_WINDOW.add(1);
            FIRST.call_once(|| tracing::info!("promoted constant upload window checked"));
        }
        result
    }

    #[cfg(test)]
    fn cover(&mut self, blocks: &[UploadBlock], at: u64, indexed: bool) -> Span {
        self.cover_with(blocks, at, indexed, |_| {})
    }

    #[inline]
    fn cover_with(&mut self, blocks: &[UploadBlock], at: u64, indexed: bool,
        observe: impl FnOnce(Probe)) -> Span {
        if at < self.low {
            return Span::gap(0, self.low - 1);
        }
        if at > self.high {
            return Span::gap(self.high + 1, u64::MAX);
        }
        if self.previous.low <= at && at <= self.previous.high {
            return self.previous;
        }
        let span = if self.order != Order::Mixed && blocks.len() >= ORDERED_AT {
            self.ordered(blocks, at)
        } else if indexed && blocks.len() >= index::GROUP {
            self.index.search(blocks, at, observe)
        } else {
            overlap(blocks, at)
        };
        self.previous = span;
        span
    }

    // Starts and ends are strictly ordered and disjoint. Resolve the
    // first block from its bounds, then test 1, 3, 7, ... before halving
    // the remaining interval. Early hits cost less than a midpoint start.
    fn ordered(&self, blocks: &[UploadBlock], at: u64) -> Span {
        let up = self.order == Order::Up;
        let mut span = if up {
            if at <= self.cut {
                return Span { low: self.low, high: self.cut, index: 0 };
            }
            Span::gap(self.cut + 1, u64::MAX)
        } else {
            if at >= self.cut {
                return Span { low: self.cut, high: self.high, index: 0 };
            }
            Span::gap(0, self.cut - 1)
        };
        let mut left = 1;
        let mut right = blocks.len();
        let mut probe = 1;
        while left < right {
            let block = &blocks[probe];
            let last = block.start.saturating_add(block.len - 1);
            if last < at {
                span.low = span.low.max(last + 1);
            } else if block.start > at {
                span.high = span.high.min(block.start - 1);
            } else {
                return Span { low: block.start, high: last, index: probe };
            }
            if (last < at) == up {
                left = probe + 1;
            } else {
                right = probe;
            }
            probe = if right == blocks.len() {
                (probe * 2 + 1).min(right - 1)
            } else {
                left + (right - left) / 2
            };
        }
        span
    }
}

// Clip a hit by every earlier block. A byte outside the clipped span
// may belong to an earlier overlapping allocation. On a miss keep both
// nearest neighbours so a longer request cannot reuse a short clearance.
fn overlap(blocks: &[UploadBlock], at: u64) -> Span {
    let mut span = Span::gap(0, u64::MAX);
    for (index, block) in blocks.iter().enumerate() {
        if block.start > at {
            span.high = span.high.min(block.start - 1);
        } else if at - block.start >= block.len {
            span.low = span.low.max(block.start + block.len);
        } else {
            span.index = index;
            span.low = span.low.max(block.start);
            span.high = span.high.min(block.start.saturating_add(block.len - 1));
            break;
        }
    }
    span
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(w: &mut Window, blocks: &mut Vec<UploadBlock>, start: u64, len: u64) {
        blocks.push(UploadBlock { start, len, copy: None });
        w.append(blocks.len(), start, len);
    }

    fn same(w: &mut Window, blocks: &[UploadBlock], at: u64) {
        // Check the proposal itself before the diagnostic fallback.
        let span = w.cover(blocks, at, false);
        assert!(span.low <= at && at <= span.high);
        for size in [0, 1, 3, 8, u32::MAX] {
            for track in [false, true] {
                let range = (at, size);
                let expected = inspect(blocks, range, track);
                assert_eq!(span.answer(range, track), expected);
                assert_eq!(w.find(blocks, range, track, false), expected);
            }
        }
    }

    #[test]
    fn ordered_search_preserves_adjacent_gaps_and_both_ends_of_the_address_space() {
        assert!(std::mem::size_of::<Window>() <= 120);
        for descending in [false, true] {
            for n in [2, 7, 8, 9, 11, 16, 31, 32, 33, 129, 256] {
                let mut blocks = Vec::new();
                let mut window = Window::default();
                let mut inputs = vec![(0, 1)];
                for i in 1..n - 1 {
                    inputs.push((16 * i, if i % 3 == 0 { 16 } else { 9 }));
                }
                inputs.push((u64::MAX - 6, u64::MAX));
                if descending {
                    inputs.reverse();
                }
                for (x, size) in inputs {
                    add(&mut window, &mut blocks, x, size);
                }
                assert_eq!(window.order, if descending { Order::Down } else { Order::Up });
                for at in (0..16 * n).chain(u64::MAX - 8..=u64::MAX) {
                    same(&mut window, &blocks, at);
                }
            }
        }
    }

    #[test]
    fn mixed_blocks_keep_the_first_hit_and_the_nearest_following_start() {
        for mut code in 0..16u32.pow(3) {
            let mut blocks = Vec::new();
            let mut w = Window::default();
            for _ in 0..3 {
                let a = u64::from(code % 16);
                code /= 16;
                add(&mut w, &mut blocks, 2 * (a / 4), [1, 2, 5, u64::MAX][a as usize % 4]);
                for at in (0..14).rev().chain([0, 3, 5, 0, 1, u64::MAX, u64::MAX - 1]) {
                    same(&mut w, &blocks, at);
                }
            }
        }
    }

    #[test]
    fn cached_hits_clip_earlier_overlaps_and_empty_gaps_expire_on_insert() {
        let mut blocks = Vec::new();
        let mut w = Window::default();
        add(&mut w, &mut blocks, 20, 10);
        add(&mut w, &mut blocks, 60, 10);
        let gap = w.cover(&blocks, 33, false);
        assert_eq!(gap, Span::gap(30, 59));
        assert_eq!(w.find(&blocks, (33, 27), true, false), (None, true));
        assert_eq!(w.find(&blocks, (33, 28), true, false), (None, false));
        add(&mut w, &mut blocks, 40, 2);
        assert_eq!(w.find(&blocks, (33, 8), true, false), (None, false));
        add(&mut w, &mut blocks, 0, 100);
        assert_eq!(w.cover(&blocks, 32, false), Span { low: 30, high: 39, index: 3 });
        for at in [40, 29, 39, 0, 100, 49, 68, 22] {
            same(&mut w, &blocks, at);
        }
    }

    #[test]
    fn missed_append_cannot_reactivate_a_partial_index() {
        let mut blocks = Vec::new();
        let mut w = Window::default();
        add(&mut w, &mut blocks, 100, 8);
        blocks.push(UploadBlock { start: 2, len: 9, copy: None });
        assert_eq!(w.find(&blocks, (2, 2), true, false), (Some(1), false));
        add(&mut w, &mut blocks, 200, 4);
        assert_eq!(w.count, usize::MAX);
        add(&mut w, &mut blocks, 300, 4);
        assert_eq!(w.count, usize::MAX);
        assert_eq!(w.find(&blocks, (0, 3), true, false), (None, false));
        let mut w = Window::default();
        w.append(1, 0, 0);
        assert_eq!(w.count, usize::MAX);
    }

    #[test]
    fn list_clear_discards_the_previous_upload_and_gap() {
        use super::super::Mode;
        let mut state = crate::draw::State::default();
        state.flags.cbv_policy = Mode::Window;
        for start in [200, 500, 0] {
            state.upload_block(start, 64);
            state.upload_block(0, 0);
            let blocks = &state.upload_blocks;
            assert_eq!(state.cbv_window.count, 1);
            for at in [0, 200, start, start + 63, start + 64, 500] {
                same(&mut state.cbv_window, blocks, at);
            }
            state.clear();
            assert!(state.upload_blocks.is_empty());
            assert_eq!(state.cbv_window.count, 0);
            assert_eq!(state.cbv_window.previous, Span::NONE);
        }
    }
}
