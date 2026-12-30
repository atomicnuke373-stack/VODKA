//! A single long constant upload can reduce the lane packing for all
//! its neighbours. Flatten one validated run into 256-byte pieces and
//! put four independent pieces in each group. Fall back before changing
//! any GPU state if the compact plan or shader cannot be used.

use super::{FedSnapshot, FedSnapshots, Host, HostList, Run, Runs, Shader, entry, mixed, packed, plan_with};
use crate::host::CARD_CONST_FULL;
use std::mem::MaybeUninit;
use std::sync::OnceLock;

// Sixteen lanes write a full 256-byte piece. The low byte of each
// aligned destination carries the exact number of source dwords.
pub(super) const SOURCE: &str = r#"
cbuffer Params : register(b0) { uint first; uint count; };
ByteAddressBuffer entries : register(t0);
ByteAddressBuffer src : register(t1);
RWByteAddressBuffer dst : register(u0);

[numthreads(64, 1, 1)]
void main(uint3 group : SV_GroupID, uint thread : SV_GroupIndex) {
    uint local = group.x * 4u + (thread >> 4u);
    if (local >= count) return;
    uint2 e = entries.Load2((first + local) * 8u);
    uint word = (thread & 15u) * 4u;
    uint used = e.y & 255u;
    uint4 value = uint4(0, 0, 0, 0);
    [branch] if (word < used) {
        uint at = e.x + word * 4u;
        uint available = used - word;
        [branch] if (available >= 4u) {
            value = src.Load4(at);
        } else {
            value.x = src.Load(at);
            [branch] if (available >= 2u) value.y = src.Load(at + 4u);
            [branch] if (available >= 3u) value.z = src.Load(at + 8u);
        }
    }
    dst.Store4((e.y & 0xffffff00u) + word * 4u, value);
}
"#;

pub(super) fn shader(host: &Host) -> Option<&'static Shader> {
    static SHORT: OnceLock<Option<Shader>> = OnceLock::new();
    SHORT.get_or_init(|| match packed::build(&host.device, packed::Mode::Chunks) {
        Ok(program) => Some(program),
        Err(error) => {
            tracing::warn!(%error, "fed snapshots: using the mixed table");
            None
        }
    }).as_ref()
}

#[derive(Default)]
struct Layout {
    pieces: u32,
    end: u32,
    invalid: bool,
}

impl Layout {
    // A repaired run has already passed the stricter contiguous-slot
    // checks in mixed::plan_with_span. Its first slot may start above zero.
    fn repaired(span: std::ops::Range<u32>) -> Self {
        debug_assert!(span.start < span.end && (span.start | span.end) & 255 == 0);
        Self { pieces: (span.end - span.start) / 256, end: span.end, invalid: false }
    }

    // Called during the ordinary plan. All byte counts and exclusive
    // ends were checked by entry.
    fn observe(&mut self, copy: &FedSnapshot, words: u32) {
        let size = words * 4;
        let end = copy.dst_offset + size;
        if self.invalid || size == 0 || (size | copy.dst_offset) & 255 != 0
            || copy.dst_offset < self.end || u64::from(end) > CARD_CONST_FULL
        {
            self.invalid = true;
            return;
        }
        self.end = end;
        self.pieces += words >> 6;
    }

    fn choose(&self, runs: &[Run]) -> Option<Run> {
        let [run] = runs else { return None };
        if self.invalid || run.first != 0 || run.count < 32 || self.pieces < run.count
            || self.pieces * 2 > run.count * 3
        {
            return None;
        }
        // For 256-byte slots the group count stays fixed and the table
        // halves. For expansion require at least a quarter fewer groups
        // as well as at least a quarter fewer bytes in the table.
        let groups = self.pieces.div_ceil(4);
        if self.pieces != run.count && groups * 4 > packed::mixed_groups(run) * 3 {
            return None;
        }
        Some(Run { count: self.pieces, extent: packed::Extent::new(64), ..*run })
    }
}

pub(super) fn plan(batch: &FedSnapshots) -> Option<(Runs, mixed::Repairs, Option<Run>)> {
    let mut layout = Layout::default();
    let (runs, repairs) = match plan_with(&batch.copies, |c, words| layout.observe(c, words)) {
        Some(runs) => (runs, mixed::Repairs::default()),
        None => {
            let (runs, repairs, span) = mixed::plan_with_span(batch)?;
            // Discard the partial ordinary scan. The validated span
            // includes the zeroed part of every repaired slot.
            layout = Layout::repaired(span);
            (runs, repairs)
        }
    };
    let compact = layout.choose(&runs);
    Some((runs, repairs, compact))
}

// Never read upload memory, including on fallback. A short or oversized
// output fails before a dispatch can see any partial table.
fn emit(
    to: &mut [MaybeUninit<[u32; 2]>], copies: &[FedSnapshot], repairs: &mixed::Repairs,
) -> Option<()> {
    let mut out = to.iter_mut();
    for (i, copy) in copies.iter().enumerate() {
        let [src, dst, used, words] = entry(copy).or_else(|| repairs.zero(i, copy))?;
        if dst & 255 != 0 || words == 0 || words & 63 != 0 {
            return None;
        }
        if words == 64 {
            out.next()?.write([src, dst | used]);
            continue;
        }
        for part in 0..words / 64 {
            let take = used.saturating_sub(part * 64).min(64);
            // Never advance a source pointer through the padding.
            let address = if take == 0 { 0 } else { src + part * 256 };
            out.next()?.write([address, (dst + part * 256) | take]);
        }
    }
    out.next().is_none().then_some(())
}

pub(super) fn upload(
    list: &HostList, batch: &FedSnapshots, repairs: &mixed::Repairs, compact: &Run,
) -> Option<u64> {
    let (gpu, data) = list.scratch(u64::from(compact.count) * 8)?;
    // SAFETY: this call owns exactly the requested bytes, aligned to 256.
    // The list keeps them live until reset. No byte is read here.
    let table = unsafe {
        std::slice::from_raw_parts_mut(data.cast::<MaybeUninit<[u32; 2]>>(), compact.count as usize)
    };
    emit(table, &batch.copies, repairs)?;
    Some(gpu)
}

#[cfg(test)]
pub(super) static DISPATCHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
mod tests {
    use super::*;

    fn series(units: &[u32]) -> Vec<FedSnapshot> {
        let mut dst = 0;
        units.iter().map(|&n| {
            let copy = FedSnapshot {
                src_offset: u64::from(dst) + 4, src_idx: 0, slab_idx: 0,
                dst_offset: dst, copy_len: 12, pad_len: n * 256 - 12,
            };
            dst += n * 256;
            copy
        }).collect()
    }

    fn layout(copies: &[FedSnapshot]) -> Option<Run> {
        let mut candidate = Layout::default();
        let runs = plan_with(copies, |c, n| candidate.observe(c, n))?;
        candidate.choose(&runs)
    }

    #[test]
    fn repaired_span_matches_full_slot_scan_at_nonzero_offsets_and_expansion_limits() {
        for long in [1, 2, 3, 33, 34] {
            let mut units = [1; 64];
            units[32] = long;
            let end = CARD_CONST_FULL as u32;
            let start = end - units.iter().sum::<u32>() * 256;
            for odd in [0, 32, 63] {
                let mut copies = series(&units);
                for c in &mut copies {
                    c.dst_offset += start;
                }
                copies[1].src_offset = u64::MAX;
                copies[1].copy_len = 0;
                copies[1].pad_len = 256;
                copies[odd].copy_len -= 1;
                copies[odd].pad_len += 1;
                assert!(super::super::plan(&copies).is_none());
                let (runs, repairs, span) = mixed::split_for_test(&copies).unwrap();
                assert_eq!(span, start..end);
                assert!(repairs.zero(odd, &copies[odd]).is_some());
                let actual = Layout::repaired(span);
                let mut control = Layout::default();
                for c in &copies {
                    control.observe(c, (c.copy_len + c.pad_len) / 4);
                }
                assert_eq!((actual.pieces, actual.end, actual.invalid), (control.pieces, control.end, control.invalid));
                assert_eq!(actual.choose(&runs), control.choose(&runs));
                assert_eq!(actual.choose(&runs).is_some(), matches!(long, 1 | 3 | 33));

                // A bad final slot invalidates the entire earlier prefix.
                copies[63].pad_len += 1;
                assert!(mixed::split_for_test(&copies).is_none());
            }
        }
    }

    #[test]
    fn short_tables_require_one_valid_run_and_both_expansion_limits() {
        assert!(layout(&series(&[1; 31])).is_none());
        assert_eq!(layout(&series(&[1; 32])).unwrap().count, 32);
        let mut units = [1; 64];
        units[0] = 2; // would need seventeen groups instead of sixteen
        assert!(layout(&series(&units)).is_none());
        units[0] = 3;
        assert_eq!(layout(&series(&units)).unwrap().count, 66);
        units[0] = 33;
        assert_eq!(layout(&series(&units)).unwrap().count, 96);
        units[0] += 1;
        assert!(layout(&series(&units)).is_none());
        assert!(layout(&series(&[2; 64])).is_none());
        assert_eq!(layout(&series(&[1; 4096])).unwrap().count, 4096);
        assert!(layout(&series(&[1; 4097])).is_none());
        for change in 0..7 {
            let mut copies = series(&[1; 64]);
            match change {
                0 => copies[32].dst_offset += 4,
                1 => copies[32].pad_len -= 4,
                2 => copies[32].dst_offset -= 256,
                3 => copies[32].src_idx = 1,
                4 => copies[32].slab_idx = 1,
                5 => { copies[32].pad_len = 0; copies[32].copy_len = 0; }
                _ => copies[32].src_offset = 1,
            }
            assert!(layout(&copies).is_none(), "{change}");
        }
    }

    #[test]
    fn compact_rows_round_trip_payloads_and_never_advance_into_padding() {
        for parts in [1, 2, 3, 5, 17] {
            for words in 0..=parts * 64 {
                let mut copy = series(&[parts])[0];
                copy.copy_len = words * 4;
                copy.pad_len = parts * 256 - copy.copy_len;
                copy.dst_offset = (4096 - parts) * 256;
                copy.src_offset = if words == 0 { u64::MAX } else { u64::from(u32::MAX - 3 - words * 4) };
                let mut out = vec![MaybeUninit::uninit(); parts as usize];
                emit(&mut out, &[copy], &mixed::Repairs::default()).expect("all rows");
                let mut seen = 0;
                for (i, row) in out.into_iter().enumerate() {
                    // SAFETY: emit returned success for the exact length.
                    let [src, dst] = unsafe { row.assume_init() };
                    let at = i as u32 * 64;
                    let take = (dst & 255).min(64);
                    assert_eq!(dst & 255, words.saturating_sub(at).min(64));
                    assert_eq!(dst & !255, copy.dst_offset + at * 4);
                    if take != 0 {
                        assert_eq!(u64::from(src), copy.src_offset + u64::from(at * 4));
                        assert!(u64::from(src + take * 4) <= copy.src_offset + u64::from(copy.copy_len));
                    } else {
                        assert_eq!(src, 0);
                    }
                    seen += take;
                }
                assert_eq!(seen, words);
            }
        }
    }

    #[test]
    fn malformed_short_table_never_claims_success() {
        let mut copies = series(&[1, 2, 4, 1]);
        let repairs = mixed::Repairs::default();
        let mut out = [MaybeUninit::uninit(); 9];
        for n in 0..=9 {
            assert_eq!(emit(&mut out[..n], &copies, &repairs).is_some(), n == 8);
        }
        copies[2].copy_len -= 1;
        assert!(emit(&mut out[..8], &copies, &repairs).is_none());
        copies[2].copy_len -= 3;
        assert!(emit(&mut out[..8], &copies, &repairs).is_none());
        copies[2].copy_len += 4;
        copies[2].dst_offset += 4;
        assert!(emit(&mut out[..8], &copies, &repairs).is_none());
    }
}
