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

// A compute list can reach the decoder before any ordinary scratch use.
// Borrow only an idle small mapping. Never allocate a GPU resource or
// change the cursor of a used list to make an indirect dispatch possible.
#[cfg(feature = "local-performance")]
pub(super) fn may_lend(space: DecoderSpace) -> bool {
    space == DecoderSpace::Reuse
        && crate::local_performance::combined::approved()
        && crate::joint::rendering()
        && super::SCRATCH_ROOM.load(std::sync::atomic::Ordering::Relaxed)
        && super::bind_pressure() == super::TrimPressure::Calm
}

#[cfg(feature = "local-performance")]
impl<T> super::Spare<T> {
    fn borrow_first(&mut self, usable: impl FnOnce(&T) -> bool) -> Option<T> {
        // Keep at least eight idle card mappings in the ordinary pool.
        // A fallback upload-only chunk cannot displace one of them.
        if self.unused[0] <= 8 {
            return None;
        }
        let top = self.first.last()?;
        if !(self.is_card)(top) || !usable(top) {
            return None;
        }
        self.take(super::SCRATCH_FIRST)
    }
}

#[cfg(feature = "local-performance")]
impl Scratch {
    fn prepare_first(&mut self, words: usize) -> Option<usize> {
        if !self.chunks.is_empty() || self.current != 0 || self.used != 0
            || self.decoder_gap != Gap::default()
        {
            return None;
        }
        let (_, end) = decoder_argument_range(0, super::SCRATCH_FIRST, words)?;
        self.chunks.try_reserve(1).ok()?;
        Some(end as usize)
    }

    fn attach_first(&mut self, chunk: super::Chunk, words: usize)
        -> Option<(ID3D12Resource, u64, *mut u8)>
    {
        // From prepare_first through this append the caller is the sole
        // recorder. No other thread may reset the list or change its cursor.
        debug_assert!(self.chunks.is_empty() && self.chunks.capacity() > 0);
        debug_assert_eq!((self.current, self.used, self.decoder_gap), (0, 0, Gap::default()));
        self.chunks.push((chunk, super::SCRATCH_FIRST));
        self.reserve_decoder(DecoderSpace::Reuse, words)
    }
}

#[cfg(feature = "local-performance")]
impl super::HostList {
    pub(super) fn try_first_decoder(&self, words: usize)
        -> Option<(ID3D12Resource, u64, *mut u8)>
    {
        use super::{ALIVE, DIRTY_SCRATCH, SCRATCH_FIRST, SPARE, SPARE_CARD_BYTES};
        use std::sync::atomic::Ordering::Relaxed;
        // No pool lock across a list session, nor any allocation once a
        // spare has been taken. The same list owns it up to its last fence.
        let end = self.record.session().scratch(|s| s.prepare_first(words))?;
        let chunk = {
            let mut pool = SPARE.try_lock().ok()?;
            let item = pool.borrow_first(|c| {
                c.data != 0 && c.gpu != 0 && c.data.checked_add(end).is_some()
            })?;
            SPARE_CARD_BYTES.store(pool.card_bytes, Relaxed);
            ALIVE[3].fetch_sub(1, Relaxed);
            ALIVE[4].fetch_sub(SCRATCH_FIRST, Relaxed);
            ALIVE[5].fetch_add(1, Relaxed);
            item
        };
        self.mark_dirty(DIRTY_SCRATCH);
        let result = self.record.session().scratch(|s| s.attach_first(chunk, words));
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::scratch(true, crate::trial_counts::ChunkSource::Spare).add(1);
        result
    }
}

#[cfg(all(test, feature = "local-performance"))]
impl Fixture {
    /// # Safety
    /// The private test buffer is mapped exclusively at data and kept
    /// through recording and execution. It never enters the live pool.
    pub(crate) unsafe fn attach_card(buffer: &ID3D12Resource, data: *mut u8, words: usize)
        -> (Self, (ID3D12Resource, u64, *mut u8))
    {
        use windows::Win32::Graphics::Direct3D12::{D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_GPU_UPLOAD};
        let mut properties = D3D12_HEAP_PROPERTIES::default();
        // SAFETY: caller holds the test mapping and resource.
        let gpu = unsafe {
            assert_eq!(buffer.GetDesc().Width, super::SCRATCH_FIRST);
            buffer.GetHeapProperties(Some(&mut properties), None).unwrap();
            buffer.GetGPUVirtualAddress()
        };
        assert_eq!(properties.Type, D3D12_HEAP_TYPE_GPU_UPLOAD);
        assert!(!data.is_null() && gpu != 0);
        let mut s = Self(Scratch::default());
        let end = s.0.prepare_first(words).unwrap();
        assert!(end >= words * 4 && (data as usize).checked_add(end).is_some());
        let range = s.0.attach_first(super::Chunk {
            buffer: buffer.clone(), data: data as usize, gpu, card: true,
        }, words).unwrap();
        assert_eq!(range.1, 0);
        assert_eq!(range.2, data);
        assert_eq!(s.0.used, end as u64);
        assert!(s.0.prepare_first(words).is_none());
        (s, range)
    }
}

#[cfg(all(test, feature = "local-performance"))]
mod first_tests {
    use super::super::{SCRATCH_CHUNK, SCRATCH_FIRST, Spare};

    #[test]
    fn decoder_first_does_not_grow_an_invalid_or_used_list() {
        let mut s = super::Scratch::default();
        assert!(s.prepare_first(0).is_none());
        assert!(s.prepare_first(12 * 1024 + 1).is_none());
        assert_eq!(s.chunks.capacity(), 0);
        s.used = 16;
        assert!(s.prepare_first(96).is_none());
        s.used = 0;
        s.current = 1;
        assert!(s.prepare_first(96).is_none());
        s.current = 0;
        assert_eq!(s.prepare_first(96), Some(384));
        assert_eq!(s.prepare_first(12 * 1024), Some(48 * 1024));
        assert!(s.chunks.capacity() > 0 && s.chunks.is_empty());
    }

    #[test]
    fn decoder_first_never_takes_the_worker_reserve_or_the_wrong_bin() {
        for n in 0..=16 {
            let mut pool = Spare::with_card(|v: &u8| *v != 0);
            let mut entries = (1..=n).map(|i| (i, SCRATCH_FIRST)).collect::<Vec<_>>();
            entries.push((66, SCRATCH_CHUNK));
            pool.give(&mut entries);
            assert!(entries.is_empty());
            let mut total = SCRATCH_FIRST * u64::from(n) + SCRATCH_CHUNK;
            assert_eq!(pool.borrow_first(|_| false), None);
            assert_eq!((pool.bytes, pool.card_bytes), (total, total));
            for id in (9..=n).rev() {
                assert_eq!(pool.borrow_first(|_| true), Some(id));
                total -= SCRATCH_FIRST;
                assert_eq!((pool.bytes, pool.card_bytes), (total, total));
                assert_eq!(pool.unused, [(id - 1) as usize, 1]);
            }
            assert_eq!(pool.borrow_first(|_| panic!("at the reserve")), None);
            assert_eq!(pool.take(SCRATCH_CHUNK), Some(66));
            assert_eq!(pool.first.len(), usize::from(n.min(8)));
        }
    }

    #[test]
    fn decoder_first_does_not_pop_a_host_mapping_or_reorder_spares() {
        let mut pool = Spare::with_card(|v: &u8| *v != 0);
        let mut entries = vec![(1, SCRATCH_FIRST); 9];
        entries.push((0, SCRATCH_FIRST));
        pool.give(&mut entries);
        assert_eq!(pool.borrow_first(|_| panic!("non-card")), None);
        assert_eq!(pool.unused[0], 9);
        assert_eq!(pool.take(SCRATCH_FIRST), Some(0));
        assert_eq!(pool.borrow_first(|_| true), Some(1));
        assert_eq!(pool.unused[0], 8);
        assert_eq!(pool.card_bytes, pool.bytes);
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
