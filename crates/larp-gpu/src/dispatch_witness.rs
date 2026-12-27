//! Private, unscored compute and mesh measurements. Copy exactly the final
//! dispatch records, including any empty parts. No counter, query or wait.
//! Only the caller that pairs this with the command's timestamps may enable it.
#![cfg(feature = "compiler-trials")]

use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

use crate::barriers::{self, ACCESS_COMMON, ACCESS_COPY_SOURCE, Buffer, SYNC_ALL, SYNC_COPY};
use crate::host::{HostList, host};
use crate::indirect::{PART, PART_BYTES, SPLIT};

const PARTS: usize = SPLIT as usize;
const SLOT_BYTES: usize = 128;
const WORDS: usize = 64;
const SLOTS: usize = WORDS * 64;
const BYTES: usize = SLOT_BYTES * SLOTS;
const _: () = assert!(PART_BYTES == 12 && PARTS == 6 && PARTS * 12 <= SLOT_BYTES);

pub(crate) type Shape = (u32, [[u32; 3]; PARTS], usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Layout {
    records: usize,
    bytes: u64,
}

// One ordinary record may be padded. A batch is only the adjacent 12-byte
// scratch records produced by bound_split or bound_run for a split dispatch.
// The caller must never pass the title's MaxCommandCount as the part count.
fn layout(at: u64, stride: u32, n: u32, counted: bool, width: u64) -> Option<Layout> {
    if counted
        || !(1..=SPLIT).contains(&n)
        || !at.is_multiple_of(4)
        || !stride.is_multiple_of(4)
        || u64::from(stride) < PART_BYTES
        || (n > 1 && u64::from(stride) != PART_BYTES)
        || at.checked_add(u64::from(n) * u64::from(stride))? > width
    {
        return None;
    }
    Some(Layout {
        records: n as usize,
        bytes: u64::from(n) * PART_BYTES,
    })
}

fn decode(rows: &[[u32; 3]]) -> Option<Shape> {
    if !(1..=PARTS).contains(&rows.len()) {
        return None;
    }
    let mut total = 0u32;
    let mut shape = [[0; 3]; PARTS];
    let mut tail = false;
    for (i, &[x, y, z]) in rows.iter().enumerate() {
        // The clamp writes the same Y and Z into every part. The X counts
        // are zero once a part has not filled to the dispatch limit.
        if x > PART
            || y > PART
            || z > PART
            || (tail && x != 0)
            || (i != 0 && x != 0 && (y > 1 || z > 1))
            || y != rows[0][1]
            || z != rows[0][2]
        {
            return None;
        }
        total = total.checked_add(x.checked_mul(y)?.checked_mul(z)?)?;
        shape[i] = [x, y, z];
        tail |= x < PART;
    }
    // Multi-record captures come only from the bounded split path.
    // The clamp empties products over GROUPS. Do not extend this rule
    // to untouched single records from the title.
    if rows.len() > 1 && total > (1 << 20) {
        return None;
    }
    Some((total, shape, rows.len()))
}

// Each bit is one exclusive slot. A recorder makes one bounded pass and
// declines the sample on exhaustion or contention. No spin or GPU wait.
struct Free {
    cursor: AtomicUsize,
    bits: [AtomicU64; WORDS],
}

impl Free {
    fn new() -> Self {
        Self {
            cursor: AtomicUsize::new(0),
            bits: [const { AtomicU64::new(u64::MAX) }; WORDS],
        }
    }

    fn take(&self) -> Option<usize> {
        let start = self.cursor.fetch_add(1, Ordering::Relaxed) % WORDS;
        for i in 0..WORDS {
            let index = (start + i) % WORDS;
            let word = &self.bits[index];
            let free = word.load(Ordering::Relaxed);
            if free != 0 {
                let bit = free.trailing_zeros() as usize;
                let mask = 1u64 << bit;
                if word.fetch_and(!mask, Ordering::Acquire) & mask != 0 {
                    return Some(index * 64 + bit);
                }
            }
        }
        None
    }

    fn put(&self, slot: usize) {
        let bit = 1u64 << (slot % 64);
        let previous = self.bits[slot / 64].fetch_or(bit, Ordering::Release);
        debug_assert_eq!(previous & bit, 0);
    }
}

struct Ring {
    free: Free,
    back: ID3D12Resource,
    mapped: NonNull<u8>,
}

// SAFETY: the D3D12 resource is free-threaded. Its persistent mapping stays
// alive on the singleton host. A slot is read only on the completed flight,
// is disjoint from every other lease, and cannot be reused until both the
// command list and the consumer have released their ownership.
unsafe impl Send for Ring {}
// SAFETY: as above. Slot management uses atomics.
unsafe impl Sync for Ring {}

impl Ring {
    fn new() -> Option<Self> {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_READBACK,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: BYTES as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut back: Option<ID3D12Resource> = None;
        let mut ptr = std::ptr::null_mut();
        // SAFETY: fixed readback allocation in its permanent COPY_DEST state.
        // A readback buffer may stay mapped, as for cardzones::Stamps.
        unsafe {
            host()?
                .device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut back,
                )
                .ok()?;
            back.as_ref()?.Map(0, None, Some(&mut ptr)).ok()?;
        }
        let back = back?;
        let mapped = NonNull::new(ptr.cast::<u8>())?;
        crate::hostmem::committed(crate::hostmem::Pool::Diagnostics, &heap, &back);
        Some(Self {
            free: Free::new(),
            back,
            mapped,
        })
    }

    fn get(compute: bool) -> Option<&'static Self> {
        // Independent resources for the direct and compute queues.
        static RINGS: [OnceLock<Option<Ring>>; 2] = [const { OnceLock::new() }; 2];
        RINGS[usize::from(compute)].get_or_init(Self::new).as_ref()
    }
}

struct Lease {
    ring: &'static Ring,
    slot: usize,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.ring.free.put(self.slot);
    }
}

struct Pending(AtomicBool);

impl Pending {
    fn new() -> Self {
        Self(AtomicBool::new(true))
    }

    fn invalidate(&self) {
        self.0.store(false, Ordering::Release);
    }

    fn take(&self) -> bool {
        self.0.swap(false, Ordering::AcqRel)
    }
}

pub(crate) struct Witness {
    lease: Arc<Lease>,
    layout: Layout,
    pending: Pending,
}

impl Witness {
    /// Invalidate every repeated list before the first landed callback for
    /// its flight. The final execution can overwrite all earlier snapshots.
    pub(crate) fn invalidate(&self) {
        self.pending.invalidate();
    }

    /// Once only, from cardzones after successful completion of this flight.
    /// The usable shape is the array prefix of length `n`, including empty
    /// parts. Some(0 groups) means no work. None is not a zero-work launch.
    ///
    /// # Safety
    /// Call only after the GPU has signalled this exact recording's fence,
    /// with the list still retained. Invalidate repeated submissions before
    /// the first landing. Never read a removed device or an outstanding copy.
    pub(crate) unsafe fn groups(&self) -> Option<Shape> {
        if !self.pending.take() {
            return None;
        }
        let mut rows = [[0u32; 3]; PARTS];
        // SAFETY: the caller owns the fence-completed recording. Layout
        // bounds the copy to this lease and to the initialized array. Copy
        // through bytes so no alignment is assumed for the mapped pointer.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.lease
                    .ring
                    .mapped
                    .as_ptr()
                    .add(self.lease.slot * SLOT_BYTES),
                rows.as_mut_ptr().cast::<u8>(),
                self.layout.bytes as usize,
            );
        }
        decode(&rows[..self.layout.records])
    }
}

/// Immediately before the opening timestamp, after successful binding and
/// before the first ExecuteIndirect. `args` is its actual host buffer and
/// host-relative offset, never a guest address or the pre-clamp source.
/// For split work, max = active_parts. For ordinary work max must be one.
/// Caller excludes predication and counters. Require an argument-only Dispatch
/// or a single DispatchMesh. Both store X, Y and Z in the first three words.
pub(crate) fn record(
    list: &HostList,
    args: (&ID3D12Resource, u64),
    stride: u32,
    max: u32,
    count: Option<(&ID3D12Resource, u64)>,
) -> Option<Witness> {
    let (source, at) = args;
    // SAFETY: the same live buffer the title is about to execute.
    let desc = unsafe { source.GetDesc() };
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER
        || desc.Layout != D3D12_TEXTURE_LAYOUT_ROW_MAJOR
    {
        return None;
    }
    let layout = layout(at, stride, max, count.is_some(), desc.Width)?;
    let mut heap = D3D12_HEAP_PROPERTIES::default();
    // SAFETY: read-only query. No assumptions about reserved buffers.
    unsafe { source.GetHeapProperties(Some(&mut heap), None) }.ok()?;
    if !matches!(
        heap.Type,
        D3D12_HEAP_TYPE_DEFAULT | D3D12_HEAP_TYPE_GPU_UPLOAD | D3D12_HEAP_TYPE_CUSTOM
    ) {
        return None;
    }
    let ring = Ring::get(list.compute)?;
    let slot = ring.free.take()?;
    let lease = Arc::new(Lease { ring, slot });
    // The list must own the slot even if the adjacent time query fails,
    // drops its witness immediately, or never reaches a reporting callback.
    list.hold(Box::new(Arc::clone(&lease)));
    list.keep(source);
    // Only a source read. Flush pending title dependencies and leave the
    // shadow refresh epoch, depth twins, all root values and PSO untouched.
    list.note_gpu_commands(|| true);
    // Same source scope as barriers::around_buffer_reads, using the existing
    // list7 interface. A clamp's UAV -> indirect barrier alone does not
    // make its output available for COPY_SOURCE. Release the read before
    // any later use, including a write after the indirect command.
    let before = Buffer::whole(
        [SYNC_ALL, SYNC_COPY],
        [ACCESS_COMMON, ACCESS_COPY_SOURCE],
        source,
    );
    let after = Buffer::whole(
        [SYNC_COPY, SYNC_ALL],
        [ACCESS_COPY_SOURCE, ACCESS_COMMON],
        source,
    );
    barriers::record_buffers(list, &[before]);
    // SAFETY: bounded source and destination ranges, independent resources,
    // and an open graphics or compute list. The readback stays in COPY_DEST.
    unsafe {
        list.list.CopyBufferRegion(
            &ring.back,
            (slot * SLOT_BYTES) as u64,
            source,
            at,
            layout.bytes,
        );
    }
    barriers::record_buffers(list, &[after]);
    Some(Witness {
        lease,
        layout,
        pending: Pending::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_witness_bounds_and_stride() {
        assert_eq!(
            layout(8, 16, 1, false, 24),
            Some(Layout {
                records: 1,
                bytes: 12
            })
        );
        assert_eq!(
            layout(4, 12, 6, false, 76),
            Some(Layout {
                records: 6,
                bytes: 72
            })
        );
        for (at, stride, n, counted, width) in [
            (0, 12, 1, true, 12),
            (0, 12, 0, false, 12),
            (0, 12, 7, false, 84),
            (0, 8, 1, false, 12),
            (2, 12, 1, false, 14),
            (0, 13, 1, false, 16),
            (0, 16, 2, false, 32),
            (8, 16, 1, false, 23),
            (4, 12, 6, false, 75),
            (u64::MAX - 3, 12, 1, false, u64::MAX),
        ] {
            assert_eq!(layout(at, stride, n, counted, width), None);
        }
    }

    #[test]
    fn dispatch_witness_keeps_partition_and_empty_parts() {
        let empty = [0, 1, 1];
        let (groups, shape, n) =
            decode(&[[PART, 1, 1], [49_665, 1, 1], empty, empty, empty, empty]).unwrap();
        assert_eq!((groups, n), (115_200, 6));
        assert_eq!(shape[2..], [empty; 4]);
        let few = decode(&shape[..2]).unwrap();
        assert_eq!(few.0, groups);
        assert_eq!(few.2, 2);
        assert_eq!(few.1[2..], [[0; 3]; 4]);
        assert_eq!(decode(&[[PART, 1, 1]; PARTS]).unwrap().0, PART * SPLIT);
        let zero = decode(&[[PART, 0, 1], [7, 0, 1]]).unwrap();
        assert_eq!(zero.0, 0);
        assert_eq!(zero.1[1], [7, 0, 1]);
        assert_eq!(decode(&[[0; 3]; 6]).unwrap().0, 0);
        let a = decode(&[[4, 8, 3]]).unwrap();
        let b = decode(&[[3, 4, 8]]).unwrap();
        assert_eq!(a.0, 96);
        assert_eq!(a.0, b.0);
        assert_ne!(a.1, b.1);
    }

    #[test]
    fn dispatch_witness_rejects_bad_parts_and_overflow() {
        assert!(decode(&[]).is_none());
        assert!(decode(&[[0; 3]; PARTS + 1]).is_none());
        assert!(decode(&[[PART, PART, 2]]).is_none());
        assert!(decode(&[[PART, 17, 1], [0, 17, 1]]).is_none());
        assert_eq!(decode(&[[PART, 17, 1]]).unwrap().0, PART * 17);
        assert!(decode(&[[0, 0, PART + 1]]).is_none());
        assert!(decode(&[[0, PART + 1, 0]]).is_none());
        assert!(decode(&[[PART + 1, 0, 0]]).is_none());
        assert!(decode(&[[1, 1, 1], [1, 1, 1]]).is_none());
        assert!(decode(&[[PART, 1, 1], [0, 1, 1], [1, 1, 1]]).is_none());
        assert!(decode(&[[PART, 1, 1], [0, 0, 1]]).is_none());
        assert!(decode(&[[PART, 2, 1], [1, 2, 1]]).is_none());
        assert_eq!(decode(&[[PART, 2, 1], [0, 2, 1]]).unwrap().0, 2 * PART);
    }

    #[test]
    fn dispatch_witness_invalidated_or_consumed_once() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<Witness>();
        let pending = Pending::new();
        pending.invalidate();
        assert!(!pending.take());
        let pending = Pending::new();
        assert!(pending.take());
        assert!(!pending.take());
    }

    #[test]
    fn dispatch_witness_pool_does_not_wrap_onto_live_slots() {
        let free = Free::new();
        let mut held = [false; SLOTS];
        for _ in 0..SLOTS {
            let at = free.take().unwrap();
            assert!(!held[at]);
            held[at] = true;
            assert!(at * SLOT_BYTES + PARTS * 12 <= BYTES);
        }
        assert_eq!(free.take(), None);
        free.put(123);
        assert_eq!(free.take(), Some(123));
        assert_eq!(free.take(), None);
    }
}
