//! Reuse initialized file and inflate buffers (adapted from eyyun's
//! larpcity/larp #1544). Archive reads and decoded store hits use the same
//! slot. Both slots together retain at most the old store reader's allowance.

use std::cell::RefCell;
use std::collections::TryReserveError;
use std::ops::{Deref, DerefMut};

pub(super) const RETAIN_CAP: usize = 8 << 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Read,
    Intermediate,
}

const MIB: usize = 1 << 20;

struct Pool {
    idle: [Vec<u8>; 2],
    live: usize,
    streak: Option<(Slot, usize, u8)>,
}

thread_local! {
    static POOL: RefCell<Pool> = const { RefCell::new(Pool {
        idle: [Vec::new(), Vec::new()],
        live: 0,
        streak: None,
    }) };
}

/// A request owns its bytes until its last use, including on decoder replay.
/// The vector keeps its initialized high-water mark. Only the current prefix
/// is visible, and file reads must fill it completely before it can be used.
pub(super) struct Scratch {
    bytes: Vec<u8>,
    len: usize,
    slot: Slot,
    // The live-borrow count belongs to the thread that issued this buffer.
    _local: std::marker::PhantomData<*mut ()>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum DecodeError {
    Storage,
    Stream(super::HRESULT),
}

impl Scratch {
    pub(super) fn read(len: usize) -> Result<Self, TryReserveError> {
        Self::take(Slot::Read, len)
    }

    pub(super) fn intermediate(len: usize) -> Result<Self, TryReserveError> {
        Self::take(Slot::Intermediate, len)
    }

    /// Keep allocation failures separate. Uncached streams can replay
    /// against their original source, but an allocation failure is final.
    pub(super) fn decoded(source: &[u8], len: usize) -> Result<Self, DecodeError> {
        let defer = super::inflate_cache::cold_scratch() && len != 0 && super::use_libdeflate();
        Self::decode_with(source, len, defer)
    }

    fn decode_with(source: &[u8], len: usize, defer: bool) -> Result<Self, DecodeError> {
        let mut data = super::inflate_cache::required_scratch(|| {
            if defer && len != 0 {
                Self::reserve_with(Slot::Intermediate, len, true, Vec::try_reserve_exact)
            } else {
                Self::intermediate(len)
            }
        }).map_err(|_| DecodeError::Storage)?;
        if len != 0 && data.bytes.is_empty() {
            // Only a new buffer can take this path. Decode privately into
            // reserved storage. Only the returned length is verified.
            // The fallback decoder may initialize more bytes privately.
            let status = super::inflate_cache::inflate_reserved(source, &mut data.bytes, len, true);
            // Keep the same initialized high-water mark for pool eviction,
            // transfer to the read slot and later smaller requests. There
            // is nothing to fill for an exact decode.
            data.bytes.resize(len, 0);
            data.len = status.map_err(DecodeError::Stream)?;
        } else {
            let written = super::inflate(source, &mut data).map_err(DecodeError::Stream)?;
            data.truncate(written);
        }
        Ok(data)
    }

    fn take(slot: Slot, len: usize) -> Result<Self, TryReserveError> {
        Self::take_with(slot, len, Vec::try_reserve_exact)
    }

    fn take_with(
        slot: Slot,
        len: usize,
        reserve: impl FnOnce(&mut Vec<u8>, usize) -> Result<(), TryReserveError>,
    ) -> Result<Self, TryReserveError> {
        Self::reserve_with(slot, len, false, reserve)
    }

    fn reserve_with(
        slot: Slot,
        len: usize,
        defer_empty: bool,
        reserve: impl FnOnce(&mut Vec<u8>, usize) -> Result<(), TryReserveError>,
    ) -> Result<Self, TryReserveError> {
        let mut bytes = POOL.with_borrow_mut(|pool| {
            let previous = pool.streak.take();
            pool.live += 1;
            if !(1..=RETAIN_CAP).contains(&len) {
                return Vec::new();
            }
            let index = slot as usize;
            let other = 1 - index;
            if len + pool.idle[other].capacity() <= RETAIN_CAP {
                return std::mem::take(&mut pool.idle[index]);
            }
            // A previous two-stage decode may occupy the entire allowance.
            if slot == Slot::Read && pool.idle[other].len() >= len {
                return std::mem::take(&mut pool.idle[other]);
            }
            // Nested stages interrupt the streak, even if dropped out of order.
            if pool.live == 1 {
                let mib = len.div_ceil(MIB);
                let count = match previous {
                    Some((s, size, n)) if s == slot && size == mib => n + 1,
                    _ => 1,
                };
                pool.streak = Some((slot, mib, count));
            }
            Vec::new()
        });
        if bytes.len() < len {
            let extra = len - bytes.len();
            if let Err(error) = reserve(&mut bytes, extra) {
                POOL.with_borrow_mut(|pool| {
                    pool.live -= 1;
                    pool.streak = None;
                });
                return Err(error);
            }
            if defer_empty && bytes.is_empty() {
                // Capacity is reserved, but no bytes are visible through
                // Deref until the decoder has verified the stream.
                return Ok(Self { bytes, len: 0, slot, _local: std::marker::PhantomData });
            }
            bytes.resize(len, 0);
        }
        Ok(Self { bytes, len, slot, _local: std::marker::PhantomData })
    }

    pub(super) fn truncate(&mut self, len: usize) {
        self.len = self.len.min(len);
    }
}

impl Deref for Scratch {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl DerefMut for Scratch {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.bytes[..self.len]
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let cap = self.bytes.capacity();
        let _ = POOL.try_with(|cell| {
            let Ok(mut pool) = cell.try_borrow_mut() else {
                return;
            };
            pool.live -= 1;
            if !(1..=RETAIN_CAP).contains(&cap) {
                pool.streak = None;
                return;
            }
            let slot = self.slot as usize;
            if pool.live == 0 && matches!(pool.streak, Some((_, _, 3))) {
                pool.streak = None;
                // A conflict always allocated a fresh vector. Its initialized
                // length still holds the original request after truncate().
                if pool.idle[slot].capacity() < self.bytes.len() {
                    pool.idle[1 - slot] = Vec::new();
                    pool.idle[slot] = std::mem::take(&mut self.bytes);
                    return;
                }
            }
            if cap > pool.idle[slot].capacity() && cap + pool.idle[1 - slot].capacity() <= RETAIN_CAP {
                pool.idle[slot] = std::mem::take(&mut self.bytes);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_stages_expose_only_their_prefix_and_reuse_initialized_bytes() {
        let mut source = Scratch::read(8192).unwrap();
        source.fill(0x2a);
        let mut packed = Scratch::intermediate(16384).unwrap();
        packed.fill(0x7a);
        packed.truncate(12);
        assert_eq!(&*packed, &[0x7a; 12]);
        assert_eq!(&*source, &[0x2a; 8192]);
        let addresses = (source.as_ptr(), packed.as_ptr());
        drop((source, packed));
        let source = Scratch::read(4).unwrap();
        let packed = Scratch::intermediate(512).unwrap();
        assert_eq!((source.as_ptr(), packed.as_ptr()), addresses);
        assert_eq!(&*source, &[0x2a; 4]);
        assert_eq!(&*packed, &[0x7a; 512]);
    }

    #[test]
    fn defer_only_an_empty_allocation_and_preserve_the_warm_prefix() {
        let mut cold = Scratch::reserve_with(Slot::Intermediate, 4096, true, Vec::try_reserve_exact).unwrap();
        assert!(cold.is_empty() && cold.bytes.is_empty() && cold.bytes.capacity() >= 4096);
        cold.bytes.resize(4096, 0x55);
        drop(cold);
        let warm = Scratch::reserve_with(Slot::Intermediate, 8192, true, Vec::try_reserve_exact).unwrap();
        assert_eq!(&warm[..4096], &[0x55; 4096]);
        assert_eq!(&warm[4096..], &[0; 4096]);
        drop(warm);
        let read = Scratch::read(4096).unwrap();
        assert_eq!(&*read, &[0; 4096]);
    }

    const EMPTY: &[u8] = &[0x78, 0x9c, 3, 0, 0, 0, 0, 1];
    const SINGLE: &[u8] = &[0x78, 0x9c, 0x73, 4, 0, 0, 0x42, 0, 0x42];

    #[test]
    fn short_stream_hides_padding_and_keeps_the_pool_high_water_mark() {
        let mut input = SINGLE.to_vec();
        input.extend_from_slice(&[0; 64]);
        let short = Scratch::decode_with(&input, 8192, true).unwrap();
        let addr = short.as_ptr();
        assert_eq!(&*short, b"A");
        assert_eq!(short.bytes.len(), 8192);
        let libdeflate = super::super::use_libdeflate() && super::super::DECOMP.with_borrow(Option::is_some);
        if libdeflate {
            assert!(short.bytes[1..].iter().all(|&b| b == 0));
        }
        drop(short);
        let recycled = Scratch::intermediate(8192).unwrap();
        assert_eq!(recycled.as_ptr(), addr);
        assert_eq!(recycled[0], b'A');
        if libdeflate {
            assert!(recycled[1..].iter().all(|&b| b == 0));
        }
    }

    #[test]
    fn failed_checksum_returns_no_private_prefix_or_uninitialized_tail() {
        let mut bad = SINGLE.to_vec();
        *bad.last_mut().unwrap() ^= 1;
        assert_eq!(Scratch::decode_with(&bad, 4096, true).err(), Some(DecodeError::Stream(super::super::INVALID_DATA)));
        // A failed decoder may have written a partial result. It must
        // stay private even if this allocation is used again immediately.
        let mut again = Scratch::intermediate(4096).unwrap();
        let address = again.as_ptr();
        again.fill(0xcc);
        drop(again);
        let verified = Scratch::decode_with(SINGLE, 4096, true).unwrap();
        assert_eq!(verified.as_ptr(), address);
        assert_eq!(&*verified, b"A");
    }

    #[test]
    fn empty_and_unallocatable_targets_keep_distinct_errors() {
        for defer in [true, false] {
            assert!(Scratch::decode_with(EMPTY, 0, defer).unwrap().is_empty());
            assert_eq!(Scratch::decode_with(SINGLE, 0, defer).err(), Some(DecodeError::Stream(super::super::INVALID_DATA)));
            assert_eq!(Scratch::decode_with(SINGLE, usize::MAX, defer).err(), Some(DecodeError::Storage));
            POOL.with_borrow(|pool| assert_eq!(pool.live, 0));
        }
    }

    #[test]
    fn short_decode_after_three_conflicts_still_transfers_storage_to_reads() {
        warm_pair();
        let mut address = std::ptr::null::<u8>();
        for _ in 0..3 {
            let bytes = Scratch::decode_with(SINGLE, 5 * MIB, true).unwrap();
            assert_eq!(&*bytes, b"A");
            address = bytes.as_ptr();
        }
        assert_eq!(capacities(), [0, 5 * MIB]);
        let read = Scratch::read(5 * MIB).unwrap();
        assert_eq!(read.as_ptr(), address);
        assert_eq!(read.len(), 5 * MIB);
    }

    #[test]
    fn missing_worker_decoder_keeps_fallback_bytes_private() {
        let worker = &super::super::DECOMP;
        let old = worker.with_borrow_mut(Option::take);
        let short = Scratch::decode_with(SINGLE, 4096, true);
        let mut corrupt = SINGLE.to_vec();
        *corrupt.last_mut().unwrap() ^= 1;
        let bad = Scratch::decode_with(&corrupt, 8192, true);
        let recovered = Scratch::decode_with(EMPTY, 8192, true);
        worker.with_borrow_mut(|slot| *slot = old);
        let short = short.unwrap();
        assert_eq!(short.bytes.len(), 4096);
        assert_eq!(&*short, b"A");
        assert_eq!(bad.err(), Some(DecodeError::Stream(super::super::INVALID_DATA)));
        let recovered = recovered.unwrap();
        assert!(recovered.is_empty());
        assert_eq!(recovered.bytes.len(), 8192);
        drop((short, recovered));
        POOL.with_borrow(|pool| assert_eq!(pool.live, 0));
    }

    fn warm_pair() {
        drop(Scratch::read(4 * MIB).unwrap());
        drop(Scratch::intermediate(4 * MIB).unwrap());
        assert_eq!(capacities(), [4 * MIB; 2]);
    }

    fn capacities() -> [usize; 2] {
        POOL.with_borrow(|pool| {
            let caps = pool.idle.each_ref().map(Vec::capacity);
            assert!(caps.iter().sum::<usize>() <= RETAIN_CAP);
            caps
        })
    }

    #[test]
    fn third_conflict_replaces_the_idle_pair_and_reuses_the_initialized_prefix() {
        warm_pair();
        let mut allocations = 0;
        for i in 0..6 {
            let mut read = Scratch::take_with(Slot::Read, 5 * MIB, |v, extra| {
                allocations += 1;
                v.try_reserve_exact(extra)
            }).unwrap();
            if i == 2 {
                read[5 * MIB - 1] = 42;
                read.truncate(7);
            } else if i > 2 {
                assert_eq!(read[5 * MIB - 1], 42);
            }
            drop(read);
            assert_eq!(capacities(), if i < 2 { [4 * MIB; 2] } else { [5 * MIB, 0] });
        }
        assert_eq!(allocations, 3);
    }

    #[test]
    fn reuse_outliers_failed_reserve_and_nested_borrows_interrupt_conflicts() {
        warm_pair();
        for _ in 0..4 {
            drop(Scratch::read(5 * MIB).unwrap());
            drop(Scratch::read(4 * MIB).unwrap());
        }
        let twice = || {
            for _ in 0..2 {
                drop(Scratch::read(5 * MIB).unwrap());
                assert_eq!(capacities(), [4 * MIB; 2]);
            }
        };
        twice();
        drop(Scratch::read(RETAIN_CAP + 1).unwrap());
        twice();
        assert!(Scratch::take_with(Slot::Read, 5 * MIB, |v, _| v.try_reserve_exact(usize::MAX)).is_err());
        twice();
        // Even a retainable request may receive an over-cap allocation.
        let oversized = Scratch::take_with(Slot::Read, 5 * MIB, |v, _| {
            v.try_reserve_exact(RETAIN_CAP + 1)
        }).unwrap();
        drop(oversized);
        twice();
        let third = Scratch::read(5 * MIB).unwrap();
        let live = Scratch::read(1).unwrap();
        drop(third);
        assert_eq!(capacities(), [0, 4 * MIB]);
        drop(live);
        assert_eq!(capacities(), [4 * MIB; 2]);
        POOL.with_borrow(|pool| assert!(pool.live == 0 && pool.streak.is_none()));
    }

    #[test]
    fn streak_requires_the_same_slot_and_rounded_size() {
        warm_pair();
        for (slot, len) in [
            (Slot::Read, 5 * MIB), (Slot::Read, 5 * MIB),
            (Slot::Intermediate, 5 * MIB), (Slot::Intermediate, 5 * MIB),
            (Slot::Intermediate, 5 * MIB + 1), (Slot::Intermediate, 6 * MIB - 1),
        ] {
            drop(Scratch::take(slot, len).unwrap());
            assert_eq!(capacities(), [4 * MIB; 2]);
        }
        drop(Scratch::intermediate(6 * MIB).unwrap());
        assert_eq!(capacities(), [0, 6 * MIB]);
    }

    #[test]
    fn a_large_idle_intermediate_becomes_the_read_buffer() {
        let packed = Scratch::intermediate(RETAIN_CAP).unwrap();
        let at = packed.as_ptr();
        drop(packed);
        for _ in 0..3 {
            let source = Scratch::read(1 << 20).unwrap();
            assert_eq!(source.as_ptr(), at);
            assert_eq!(source.len(), 1 << 20);
        }
        POOL.with_borrow(|pool| assert_eq!(pool.idle.iter().map(Vec::capacity).sum::<usize>(), RETAIN_CAP));
    }

    #[test]
    fn two_stages_share_one_retention_limit_and_outliers_leave_warm_storage_intact() {
        let source = Scratch::read(RETAIN_CAP / 2).unwrap();
        let at = source.as_ptr();
        drop(source);
        drop(Scratch::intermediate(RETAIN_CAP / 2).unwrap());
        drop(Scratch::read(RETAIN_CAP / 2 + 1).unwrap());
        drop(Scratch::intermediate(RETAIN_CAP / 2 + 1).unwrap());
        drop(Scratch::read(RETAIN_CAP + 1).unwrap());
        POOL.with_borrow(|pool| {
            assert!(pool.idle.iter().map(Vec::capacity).sum::<usize>() <= RETAIN_CAP)
        });
        assert_eq!(Scratch::read(1).unwrap().as_ptr(), at);
    }
}
