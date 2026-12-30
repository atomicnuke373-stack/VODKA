//! One exceptional payload otherwise sends the entire batch back to
//! individual copies. Give its full slot a zero-only shader entry, then
//! copy exactly the payload bytes after the UAV-to-copy transition.

use super::{MOST_GROUPS, Run, Runs, entry, packed};
use crate::host::{CARD_CONST_FULL, FedSnapshot, FedSnapshots, ZEROS_COPY_LEN};
use std::ops::Range;
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList7;

const MAX_REPAIRS: usize = 8;
const MIN_SLOTS: usize = 32;
const PER_REPAIR: usize = 16;

#[derive(Default)]
pub(super) struct Repairs {
    slots: [u16; MAX_REPAIRS],
    len: usize,
}

impl Repairs {
    pub(super) fn active(&self) -> bool {
        self.len != 0
    }

    fn indices(&self) -> &[u16] {
        &self.slots[..self.len]
    }

    pub(super) fn zero(&self, index: usize, copy: &FedSnapshot) -> Option<[u32; 4]> {
        if !self.indices().contains(&u16::try_from(index).ok()?) {
            return None;
        }
        Some([0, copy.dst_offset, 0, copy.copy_len.checked_add(copy.pad_len)? / 4])
    }
}

pub(super) fn plan(batch: &FedSnapshots) -> Option<(Runs, Repairs)> {
    let (runs, repairs, _) = plan_with_span(batch)?;
    Some((runs, repairs))
}

// Each source was validated against the shadow when added. These extra
// requirements restrict the experiment to a single, disjoint slab and
// one source. Keep all other batches on their original path.
pub(super) fn plan_with_span(batch: &FedSnapshots) -> Option<(Runs, Repairs, Range<u32>)> {
    let [src] = batch.sources.as_slice() else { return None };
    let [dst] = batch.destinations.as_slice() else { return None };
    if src.buffer.as_raw() == dst.as_raw() {
        return None;
    }
    split(&batch.copies)
}

fn split(copies: &[FedSnapshot]) -> Option<(Runs, Repairs, Range<u32>)> {
    if !(MIN_SLOTS..=MOST_GROUPS as usize).contains(&copies.len()) {
        return None;
    }
    let limit = MAX_REPAIRS.min(copies.len() / PER_REPAIR);
    let mut repairs = Repairs::default();
    let mut extent: Option<packed::Extent> = None;
    let mut end = 0;
    for (i, c) in copies.iter().enumerate() {
        let size = c.copy_len.checked_add(c.pad_len)?;
        if c.src_idx != 0 || c.slab_idx != 0 || size == 0 || (i != 0 && c.dst_offset != end)
            || (size | c.dst_offset) & 255 != 0 || u64::from(c.pad_len) > ZEROS_COPY_LEN
        {
            return None;
        }
        end = c.dst_offset.checked_add(size)?;
        if u64::from(end) > CARD_CONST_FULL {
            return None;
        }
        if c.copy_len != 0 {
            u32::try_from(c.src_offset).ok()?.checked_add(c.copy_len)?;
        }
        if entry(c).is_none() {
            if repairs.len == limit || c.copy_len == 0 {
                return None;
            }
            repairs.slots[repairs.len] = u16::try_from(i).ok()?;
            repairs.len += 1;
        }
        extent.get_or_insert_with(|| packed::Extent::new(size / 4)).include(size / 4);
    }
    if !repairs.active() {
        return None;
    }
    let mut runs = Runs::new();
    runs.push(Run { src: Some(0), slab: 0, first: 0, count: copies.len() as u32, extent: extent? });
    // Every full slot, including padding and byte repairs, is nonempty,
    // contiguous and 256-byte aligned. No span escapes a failed scan.
    Some((runs, repairs, copies[0].dst_offset..end))
}

#[cfg(test)]
pub(super) fn split_for_test(copies: &[FedSnapshot]) -> Option<(Runs, Repairs, Range<u32>)> {
    split(copies)
}

pub(super) fn record(
    repairs: &Repairs,
    list: &ID3D12GraphicsCommandList7,
    batch: &FedSnapshots,
    dispatch: impl FnOnce(),
) {
    let src = &batch.sources[0].buffer;
    let dst = &batch.destinations[0];
    crate::barriers::fed_snapshot_repairs(list, src, dst, dispatch, || {
        for (n, &slot) in repairs.indices().iter().enumerate() {
            let copy = &batch.copies[usize::from(slot)];
            if n != 0 {
                crate::barriers::copies_again(list, std::iter::once(dst));
            }
            // SAFETY: the original capture validated these byte ranges.
            // The shader zeroed the entire slot. Do not round the source
            // read or overwrite the tail. The list retains both buffers.
            unsafe {
                list.CopyBufferRegion(dst, u64::from(copy.dst_offset), src, copy.src_offset, u64::from(copy.copy_len));
            }
        }
    });
    #[cfg(feature = "diagnostics")]
    {
        let bytes: u64 = repairs.indices().iter().map(|&i| u64::from(batch.copies[usize::from(i)].copy_len)).sum();
        crate::trial_counts::SS_COPIES.add(repairs.len as u64);
        crate::trial_counts::SS_BYTES.add(bytes);
    }
    #[cfg(test)]
    COPIED.fetch_add(repairs.len as u64, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
pub(super) static COPIED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(feature = "diagnostics")]
pub(super) fn recorded(mode: packed::Mode, repairs: &Repairs, runs: usize, copies: &[FedSnapshot]) {
    use crate::trial_counts as c;
    use super::packed::Mode;
    match mode {
        Mode::Original => c::SS_ORIGINAL.add(1),
        Mode::Vector => c::SS_VECTOR.add(1),
        Mode::Pair => c::SS_PAIR.add(1),
        Mode::Quad => c::SS_QUAD.add(1),
        Mode::Balanced => c::SS_BALANCED.add(1),
        Mode::Trimmed => c::SS_TRIMMED.add(1),
        Mode::Mixed if repairs.active() => c::SS_MIXED.add(1),
        Mode::Mixed => c::SS_CLEAN.add(1),
        Mode::Chunks => c::SS_CHUNKS.add(1),
    }
    c::SS_RUNS.add(runs as u64);
    c::SS_SLOTS.add(copies.len() as u64);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(i: usize) -> FedSnapshot {
        FedSnapshot {
            src_offset: (i * 4) as u64,
            slab_idx: 0,
            dst_offset: (i * 256) as u32,
            src_idx: 0,
            copy_len: 12,
            pad_len: 244,
        }
    }

    fn inputs(n: usize, odd: usize) -> Vec<FedSnapshot> {
        (0..n).map(|i| {
            let mut s = slot(i);
            if i < odd {
                s.src_offset += 1;
            }
            s
        }).collect()
    }

    #[test]
    fn only_rare_exceptions_in_a_long_run_can_replace_the_copy_fallback() {
        for count in [8, 31, 32, 33, 47, 48, 63, 64, 127, 128, 256, 4096] {
            for odd in 0..=9 {
                let slots = inputs(count, odd);
                let expected = count >= 32 && (1..=8).contains(&odd) && odd * 16 <= count;
                let result = split(&slots);
                assert_eq!(result.is_some(), expected, "{count} {odd}");
                if let Some((runs, repairs, span)) = result {
                    assert!(super::super::plan(&slots).is_none());
                    assert_eq!(span, 0..count as u32 * 256);
                    assert_eq!(runs.len(), 1);
                    assert_eq!((runs[0].first, runs[0].count), (0, count as u32));
                    assert_eq!((runs[0].src, runs[0].slab), (Some(0), 0));
                    assert_eq!(repairs.len, odd);
                }
            }
        }
    }

    #[test]
    fn invalid_offsets_overflow_overlaps_and_unknown_sources_use_the_original_fallback() {
        let initial = inputs(64, 1);
        let s = initial[10];
        for changed in [
            FedSnapshot { src_offset: u32::MAX as u64 - 6, ..s },
            FedSnapshot { src_offset: u64::MAX, ..s },
            FedSnapshot { src_idx: 1, ..s },
            FedSnapshot { slab_idx: 1, ..s },
            FedSnapshot { dst_offset: 9 * 256, ..s },
            FedSnapshot { dst_offset: 11 * 256, ..s },
            FedSnapshot { dst_offset: s.dst_offset + 1, ..s },
            FedSnapshot { dst_offset: u32::MAX - 255, ..s },
            FedSnapshot { dst_offset: CARD_CONST_FULL as u32, ..s },
            FedSnapshot { copy_len: 0, pad_len: 0, ..s },
            FedSnapshot { copy_len: 1, pad_len: u32::MAX, ..s },
            FedSnapshot { copy_len: 1, pad_len: 12, ..s },
            FedSnapshot { copy_len: 0, pad_len: 65792, ..s },
        ] {
            let mut data = initial.clone();
            data[10] = changed;
            assert!(split(&data).is_none());
        }
        assert!(split(&inputs(4097, 1)).is_none());
        let mut zeros = initial;
        zeros[10] = FedSnapshot { src_offset: u64::MAX, copy_len: 0, pad_len: 256, ..s };
        assert_eq!(split(&zeros).unwrap().1.indices(), &[0]);
    }

    #[test]
    fn repaired_slots_load_no_shader_payload_and_keep_their_exact_padding() {
        let src: Vec<_> = (0..4096).map(|i| (i % 251 + 1) as u8).collect();
        for tail in 0..4 {
            for offset in 0..4 {
                let mut slots = inputs(64, 0);
                for i in [0, 31, 32, 63] {
                    let len = 80 + tail;
                    slots[i].copy_len = len;
                    slots[i].pad_len = 256 - len;
                    slots[i].src_offset = (i * 4 + offset) as u64;
                }
                let result = split(&slots);
                if offset == 0 && tail == 0 {
                    assert!(result.is_none());
                    continue;
                }
                let (runs, repairs, span) = result.unwrap();
                assert_eq!(span, 0..64 * 256);
                assert_eq!(repairs.indices(), &[0, 31, 32, 63]);
                assert_eq!(runs[0].extent, packed::Extent::new(64));
                let mut out = vec![0xcd; 64 * 256 + 64];
                let mut control = out.clone();
                for (i, copy) in slots.iter().enumerate() {
                    let at = copy.dst_offset as usize;
                    let from = copy.src_offset as usize;
                    let n = copy.copy_len as usize;
                    control[at..at + n].copy_from_slice(&src[from..from + n]);
                    control[at + n..at + 256].fill(0);
                    let encoded = entry(copy).or_else(|| repairs.zero(i, copy)).unwrap();
                    assert_eq!((encoded[1], encoded[3]), (copy.dst_offset, 64));
                    let len = 4 * encoded[2] as usize;
                    let source = encoded[0] as usize;
                    if repairs.indices().contains(&(i as u16)) {
                        assert_eq!((source, len), (0, 0));
                    } else {
                        assert!(repairs.zero(i, copy).is_none());
                        assert_eq!((source, len), (from, n));
                    }
                    out[at..at + len].copy_from_slice(&src[source..source + len]);
                    out[at + len..at + 256].fill(0);
                }
                for &i in repairs.indices() {
                    let c = slots[usize::from(i)];
                    let (at, from, n) = (c.dst_offset as usize, c.src_offset as usize, c.copy_len as usize);
                    out[at..at + n].copy_from_slice(&src[from..from + n]);
                }
                assert_eq!(out, control);
            }
        }
    }
}
