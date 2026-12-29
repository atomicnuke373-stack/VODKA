//! Scratch choices for decoder command records. A list never returns to
//! a skipped chunk for ordinary allocations. Preserve just one unused
//! suffix, with no mapping, COM reference or pointer of its own.

use super::{Scratch, decoder_argument_range};
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DecoderSpace {
    Current,
    Grow,
    Slack,
    Reuse,
    Guarded,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Gap {
    index: usize,
    used: u64,
    size: u64,
}

impl Gap {
    fn room(self) -> u64 {
        let Some(at) = self.used.checked_next_multiple_of(16) else { return 0 };
        self.size.saturating_sub(at)
    }

    pub(super) fn remember(&mut self, index: usize, used: u64, size: u64) {
        let next = Self { index, used, size };
        if next.room() > self.room() {
            *self = next;
        }
    }

    fn earlier(self, current: usize, mapped_size: impl FnOnce(usize) -> Option<u64>) -> Self {
        if self.size != 0 && self.index < current && mapped_size(self.index) == Some(self.size) {
            self
        } else {
            Self::default()
        }
    }

    fn reserve(self, words: usize) -> Option<(usize, u64, u64)> {
        let (at, end) = decoder_argument_range(self.used, self.size, words)?;
        Some((self.index, at, end))
    }
}

struct Choices {
    earlier: Gap,
    active: Gap,
}

impl Choices {
    fn new(space: DecoderSpace, earlier: Gap, mut active: Gap) -> Self {
        let empty = Gap::default();
        match space {
            DecoderSpace::Current => Self { earlier: empty, active },
            DecoderSpace::Slack => Self { earlier, active: empty },
            DecoderSpace::Reuse => Self { earlier, active },
            DecoderSpace::Guarded => {
                // Keep the last seven eighths of this chunk out of reach
                // of the trial. Other allocations still get the full size.
                active.size /= 8;
                Self { earlier, active }
            }
            // Grow uses the ordinary scratch allocator instead.
            DecoderSpace::Grow => Self { earlier: empty, active: empty },
        }
    }

    fn room(&self) -> u64 {
        // An ExecuteIndirect range cannot cross a resource boundary.
        self.earlier.room().max(self.active.room())
    }

    fn reserve(&self, words: usize) -> Option<(usize, u64, u64)> {
        self.earlier.reserve(words).or_else(|| self.active.reserve(words))
    }
}

impl Scratch {
    fn decoder_choices(&self, space: DecoderSpace) -> Choices {
        let mapped = |index: usize| {
            let (chunk, size) = self.chunks.get(index)?;
            (chunk.data != 0).then_some(*size)
        };
        let active = Gap { index: self.current, used: self.used, size: mapped(self.current).unwrap_or(0) };
        let earlier = match space {
            DecoderSpace::Current | DecoderSpace::Grow => Gap::default(),
            _ => self.decoder_gap.earlier(self.current, mapped),
        };
        Choices::new(space, earlier, active)
    }

    pub(super) fn decoder_room(&self, space: DecoderSpace) -> u64 {
        self.decoder_choices(space).room()
    }

    pub(super) fn reserve_decoder(&mut self, space: DecoderSpace, words: usize) -> Option<(ID3D12Resource, u64, *mut u8)> {
        // Recheck both candidates in the same recording session as the
        // commit. Even if the hint is stale, never split or partially bind.
        let (index, at, end) = self.decoder_choices(space).reserve(words)?;
        let (chunk, size) = self.chunks.get(index)?;
        if chunk.data == 0 || end > *size {
            return None;
        }
        chunk.data.checked_add(usize::try_from(end).ok()?)?;
        let address = chunk.data.checked_add(usize::try_from(at).ok()?)?;
        let buffer = chunk.buffer.clone();
        if index == self.current {
            self.used = end;
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::RT_ARGUMENT_ACTIVE_BYTES.add(words as u64 * 4);
        } else {
            debug_assert_eq!(index, self.decoder_gap.index);
            debug_assert!(index < self.current);
            self.decoder_gap.used = end;
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::RT_ARGUMENT_EARLIER_BYTES.add(words as u64 * 4);
        }
        Some((buffer, at, address as *mut u8))
    }
}

/// One private upload resource at either side of a rollover. The caller
/// retains the resource through GPU completion. Never feed test mappings
/// into the real scratch pool, including during unwinding.
#[cfg(test)]
pub(crate) struct Fixture(Scratch);

#[cfg(test)]
impl Drop for Fixture {
    fn drop(&mut self) {
        self.0.chunks.clear();
    }
}

#[cfg(test)]
impl Fixture {
    /// # Safety
    /// The buffer stays mapped exclusively at data while this fixture
    /// and its returned write ranges are in use.
    pub(crate) unsafe fn new(buffer: &ID3D12Resource, data: *mut u8, used: u64, skipped: bool) -> Self {
        // SAFETY: caller supplies a live private buffer.
        let size = unsafe { buffer.GetDesc() }.Width;
        assert!(!data.is_null() && used <= size);
        let mut fixture = Self(Scratch::default());
        let s = &mut fixture.0;
        s.chunks.push((super::Chunk { buffer: buffer.clone(), data: data as usize, gpu: 0, card: false }, size));
        if skipped {
            s.decoder_gap.remember(0, used, size);
            s.current = 1;
        } else {
            s.used = used;
        }
        fixture
    }

    pub(crate) fn room(&self, space: DecoderSpace) -> u64 {
        self.0.decoder_room(space)
    }

    pub(crate) fn reserve(&mut self, space: DecoderSpace, words: usize) -> Option<(ID3D12Resource, u64, *mut u8)> {
        self.0.reserve_decoder(space, words)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DecoderSpace::*;

    #[test]
    fn remember_only_the_largest_valid_skipped_range() {
        let mut gap = Gap::default();
        gap.remember(0, 17, 416);
        assert_eq!(gap.room(), 384);
        gap.remember(1, 1, 399);
        gap.remember(2, u64::MAX, u64::MAX);
        gap.remember(3, 8193, 8192);
        assert_eq!(gap.reserve(96), Some((0, 32, 416)));
        assert_eq!(gap.reserve(97), None);
        gap.remember(4, 384, 1024);
        assert_eq!(gap.reserve(160), Some((4, 384, 1024)));
        assert_eq!(gap.earlier(4, |_| panic!("active chunk")), Gap::default());
        assert_eq!(gap.earlier(2, |_| panic!("after reset")), Gap::default());
        assert_eq!(gap.earlier(5, |_| None), Gap::default());
        assert_eq!(gap.earlier(5, |_| Some(512)), Gap::default());
        assert_eq!(gap.earlier(5, |i| (i == 4).then_some(1024)), gap);
    }

    #[test]
    fn each_group_uses_one_range_and_preserves_the_other_cursor() {
        let mut old = Gap { index: 0, used: 16, size: 784 };
        let now = Gap { index: 1, used: 32, size: 2048 };
        let pair = Choices::new(Reuse, old, now);
        assert_eq!(pair.room(), 2016);
        assert_eq!(pair.reserve(12 * 43), None);
        assert_eq!(pair.reserve(12 * 17), Some((1, 32, 848)));
        for start in [16, 400] {
            let one = Choices::new(Slack, old, now);
            assert_eq!(one.reserve(96), Some((0, start, start + 384)));
            old.used = start + 384;
        }
        assert_eq!(Choices::new(Slack, old, now).room(), 0);
        assert_eq!(Choices::new(Reuse, old, now).reserve(96), Some((1, 32, 416)));
        old.remember(1, 416, now.size);
        assert_eq!(old.reserve(96), Some((1, 416, 800)));
    }

    #[test]
    fn guarded_staging_leaves_room_for_ordinary_allocations() {
        for size in [super::super::SCRATCH_FIRST, super::super::SCRATCH_CHUNK] {
            let limit = size / 8;
            for used in [0, limit - 384, limit - 383, limit, size, u64::MAX] {
                let now = Gap { index: 2, used, size };
                let guard = Choices::new(Guarded, Gap::default(), now);
                let ok = used <= limit - 384;
                assert_eq!(guard.reserve(96).is_some(), ok);
                assert_eq!(guard.room() >= 384, ok);
                let old = Gap { index: 1, used: size - 384, size };
                assert_eq!(Choices::new(Guarded, old, now).reserve(96), Some((1, size - 384, size)));
                assert_eq!(Choices::new(Current, old, now).reserve(96), now.reserve(96));
                assert_eq!(Choices::new(Grow, old, now).room(), 0);
            }
        }
    }

    #[test]
    fn stale_or_short_room_cannot_change_list_state() {
        let mut scratch = Scratch::default();
        scratch.current = 1;
        scratch.used = 64;
        scratch.decoder_gap.remember(0, 128, 65536);
        let before = scratch.decoder_gap;
        for space in [Current, Grow, Slack, Reuse, Guarded] {
            assert_eq!(scratch.decoder_room(space), 0);
            for words in [0, 96, 12 * 1024, usize::MAX] {
                assert!(scratch.reserve_decoder(space, words).is_none());
                assert_eq!((scratch.current, scratch.used, scratch.decoder_gap), (1, 64, before));
            }
        }
    }
}
