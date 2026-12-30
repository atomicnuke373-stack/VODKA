//! Publish one mask per comparison part in its existing scan order.
//! Workers never append to a shared output list on the slots path.

use super::{PIECE, ScanFound, ScanPart, WIDE_JOB, found_in_order, visit_differences, wide_for_each};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Original,
    Fenced,
    Slots,
    Check,
}

fn select(value: &str, no_mods: bool, mixed: bool) -> Mode {
    if !no_mods || mixed {
        return Mode::Original;
    }
    match value {
        "fenced" => Mode::Fenced,
        "slots" => Mode::Slots,
        "check" => Mode::Check,
        _ => Mode::Original,
    }
}

pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let Ok(value) = crate::trial_env::var("LARP_SNAPSHOT_SCAN") else {
            return Mode::Original;
        };
        select(
            &value,
            std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
            std::env::var_os("VODKA_TEST_JOINT").is_some() || crate::joint::active(),
        )
    })
}

// Each part has at most a job's bytes. An unaligned first piece adds
// at most one bit. Reserve the all-ones value for a missing worker.
const _: () = assert!(WIDE_JOB >= PIECE && WIDE_JOB.div_ceil(PIECE) + 1 < u32::BITS as usize);
const MISSING: u32 = u32::MAX;

struct Batch {
    groups: Vec<Vec<ScanPart>>,
    masks: Vec<AtomicU32>,
}

fn expand(out: &mut Vec<(usize, usize)>, part: ScanPart, mut bits: u32) {
    let (_, _, start, from, to, _, _) = part;
    #[cfg(feature = "diagnostics")]
    if bits == MISSING {
        crate::trial_counts::SCAN_MISMATCH.add(1);
    }
    assert_ne!(bits, MISSING, "missing snapshot comparison result");
    if bits == 0 {
        return;
    }
    let first = (PIECE - (start + from) % PIECE).min(to - from);
    while bits != 0 {
        let i = bits.trailing_zeros() as usize;
        if i == 0 {
            out.push((from, first));
        } else {
            let at = from + first + (i - 1) * PIECE;
            out.push((at, PIECE.min(to - at)));
        }
        bits &= bits - 1;
    }
}

fn assemble(batch: &Batch, count: usize) -> Vec<Vec<(usize, usize)>> {
    let mut out = vec![Vec::new(); count];
    let mut index = 0;
    for group in &batch.groups {
        for &part in group {
            let bits = batch.masks[index].load(Ordering::Acquire);
            if bits != 0 {
                expand(&mut out[part.5], part, bits);
            }
            index += 1;
        }
    }
    debug_assert_eq!(index, batch.masks.len());
    out
}

pub(super) fn ordered<const CHECK: bool>(
    mut groups: Vec<Vec<ScanPart>>,
    count: usize,
) -> Vec<Vec<(usize, usize)>> {
    if !CHECK && groups.len() < 2 {
        let mut out = vec![Vec::new(); count];
        let parts = groups.pop().unwrap_or_default();
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::SCAN_SMALL.add(parts.len() as u64);
        for part in parts {
            visit_differences(part, |_, at, n| out[part.5].push((at, n)));
        }
        return out;
    }

    let mut total = 0usize;
    let jobs: Vec<(usize, usize)> = groups.iter().enumerate().map(|(index, group)| {
        let first = total;
        total += group.len();
        (index, first)
    }).collect();
    let batch = Arc::new(Batch {
        groups,
        masks: (0..total).map(|_| AtomicU32::new(MISSING)).collect(),
    });
    let worker = batch.clone();
    let reference = CHECK.then(|| Arc::new(Mutex::new(ScanFound::new())));
    let ordinary = reference.clone();
    // No Arc uniqueness assumption. A worker can retain its completed
    // batch until the queue advances. All comparisons finish before the
    // pool returns, just as on the original path.
    wide_for_each(jobs, move |(index, first)| {
        let group = &worker.groups[index];
        let mut mine = CHECK.then(|| ScanFound::with_capacity(group.len()));
        for (i, &part) in group.iter().enumerate() {
            let mut bits = 0u32;
            let mut pieces = Vec::new();
            visit_differences(part, |bit, at, n| {
                bits |= 1u32 << bit;
                if CHECK {
                    pieces.push((at, n));
                }
            });
            if let Some(mine) = mine.as_mut() {
                mine.push((part.5, part.6, pieces));
            }
            worker.masks[first + i].store(bits, Ordering::Release);
        }
        if let (Some(reference), Some(mine)) = (&ordinary, mine) {
            reference.lock().unwrap_or_else(|e| e.into_inner()).extend(mine);
        }
    });
    let candidate = assemble(&batch, count);
    if let Some(reference) = reference {
        let found = std::mem::take(&mut *reference.lock().unwrap_or_else(|e| e.into_inner()));
        let reference = found_in_order(found, count);
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::SCAN_CHECK.add(1);
        if candidate != reference {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::SCAN_MISMATCH.add(1);
            tracing::error!("snapshot comparison order mismatch");
        }
        return reference;
    }
    #[cfg(feature = "diagnostics")]
    crate::trial_counts::SCAN_PARTS.add(total as u64);
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{original_pieces, piece_groups};

    #[test]
    fn scan_modes_require_no_mods_and_exclude_joint_runs() {
        for (name, value) in [("slots", Mode::Slots), ("check", Mode::Check), ("fenced", Mode::Fenced)] {
            assert_eq!(select(name, true, false), value);
            assert_eq!(select(name, false, false), Mode::Original);
            assert_eq!(select(name, true, true), Mode::Original);
        }
        assert_eq!(select("1", true, false), Mode::Original);
    }

    #[test]
    fn every_mask_including_the_seventeenth_bit_keeps_partial_edges() {
        let part: ScanPart = (0, 0, PIECE - 4, 3, WIDE_JOB + 3, 0, 0);
        let mut blocks = Vec::new();
        let mut at = part.3;
        while at < part.4 {
            let next = ((part.2 + at) / PIECE + 1) * PIECE - part.2;
            let to = next.min(part.4);
            blocks.push((at, to - at));
            at = to;
        }
        assert_eq!(blocks.len(), 17);
        assert_eq!(blocks[0].1, 1);
        assert_eq!(blocks[16].1, PIECE - 1);
        let mut out = Vec::new();
        for bits in 0..(1u32 << blocks.len()) {
            out.clear();
            expand(&mut out, part, bits);
            let expected = blocks.iter().enumerate().filter_map(|(i, &span)| (bits & (1 << i) != 0).then_some(span));
            assert!(out.iter().copied().eq(expected));
        }
    }

    #[test]
    fn reverse_publication_retains_scan_order_and_empty_rows() {
        let batch = Batch {
            groups: vec![
                vec![(0, 0, 0, 1, PIECE, 1, 0)],
                vec![(0, 0, 0, PIECE, 2 * PIECE, 1, 1), (0, 0, 0, 7, 13, 3, 0)],
                vec![(0, 0, 0, 2, 4, 4, 0)],
            ],
            masks: (0..4).map(|_| AtomicU32::new(MISSING)).collect(),
        };
        for (i, mask) in [1, 1, 0, 1].into_iter().enumerate().rev() {
            batch.masks[i].store(mask, Ordering::Release);
        }
        let out = assemble(&batch, 6);
        assert_eq!(out, [
            vec![], vec![(1, PIECE - 1), (PIECE, PIECE)], vec![], vec![], vec![(2, 2)], vec![],
        ]);
    }

    #[test]
    fn an_unpublished_slot_cannot_mean_no_changes() {
        let batch = Batch {
            groups: vec![vec![(0, 0, 0, 0, 8, 0, 0)]],
            masks: vec![AtomicU32::new(MISSING)],
        };
        assert!(std::panic::catch_unwind(|| assemble(&batch, 1)).is_err());
    }

    fn compare(now: &[u8], old: &[u8], views: &[(usize, usize, usize)]) {
        assert_eq!(now.len(), old.len());
        let scans = views.iter().map(|&(start, from, to)| {
            assert!(from <= to && to <= now.len());
            (now.as_ptr() as usize, old.as_ptr() as usize, start, from, to)
        }).collect();
        let groups = piece_groups(scans);
        let mut expected = Vec::new();
        for &(start, from, to) in views {
            let mut at = from;
            let mut row = Vec::new();
            while at < to {
                let next = (((at + start) / PIECE + 1) * PIECE - start).min(to);
                if now[at..next] != old[at..next] {
                    row.push((at, next - at));
                }
                at = next;
            }
            expected.push(row);
        }
        // These vectors stay live and immutable through all worker joins.
        assert_eq!(original_pieces(groups.clone(), views.len()), expected);
        assert_eq!(ordered::<true>(groups.clone(), views.len()), expected);
        assert_eq!(ordered::<false>(groups, views.len()), expected);
    }

    #[test]
    fn unaligned_and_empty_scans_use_the_same_bytes_on_the_worker_pool() {
        let size = WIDE_JOB * 3 + 211;
        let mut now = vec![0u8; size];
        let old = now.clone();
        let cases = [
            (0, 0, 0), (PIECE - 1, 0, WIDE_JOB), (0, 0, size),
            (13, PIECE - 15, 2 * WIDE_JOB + 45), (9, size - 1, size), (19, size, size),
        ];
        compare(&now, &old, &[]);
        compare(&now, &old, &cases[..1]);
        compare(&now, &old, &cases);
        for i in [0, 1, PIECE, WIDE_JOB - 1, WIDE_JOB, size - 1] {
            now[i] = 17;
        }
        compare(&now, &old, &cases[1..2]);
        compare(&now, &old, &cases);
        now.fill(71);
        compare(&now, &old, &cases);
    }

    #[test]
    fn many_tiny_scans_and_empty_gaps_share_jobs_without_sharing_masks() {
        let mut now = vec![0u8; WIDE_JOB * 2 + 64];
        let old = now.clone();
        let mut views = Vec::new();
        for i in 0..4096 {
            let at = i * 512;
            let n = if i % 11 == 0 { 0 } else { 512 };
            if i % 17 == 0 {
                now[at + 1] = 19;
            }
            views.push((PIECE - 5, at, at + n));
        }
        compare(&now, &old, &views);
    }

    #[test]
    fn overlapping_writes_wait_for_the_last_holder_on_that_copy_only() {
        let mut first = super::super::Flights::default();
        let mut other = super::super::Flights::default();
        first.declare((10, 20), 2);
        first.declare((10, 20), 2);
        first.declare((12, 16), 5);
        first.declare((10, 20), 8);
        first.declare((21, 22), 9);
        other.declare((10, 20), 11);
        let writes = [(0, 9), (12, 14), (20, 21), (23, 31)];
        assert_eq!(first.latest_in(&writes), 8);
        assert_eq!(other.latest_in(&writes), 11);
        assert_eq!(first.latest_in(&[(20, 21)]), 0);
        assert_eq!(first.latest_in(&[(8, 10), (22, 23)]), 0);
        assert!(first.done(&[(10, 20)]).is_empty());
        assert_eq!(first.latest_in(&writes), 8);
        assert_eq!(first.done(&[(12, 16)]), [(12, 16)]);
        assert_eq!(first.done(&[(10, 20)]), [(10, 20)]);
        assert_eq!(first.latest_in(&writes), 0);
        assert_eq!(first.latest_in(&[(21, 23)]), 9);
        assert_eq!(first.latest_in(&[]), 0);
    }

    #[test]
    fn latest_in_matches_a_fifo_with_closed_and_repeated_declarations() {
        let mut seed = 0x276358dbusize;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 12) % n
        };
        let mut flights = super::super::Flights::default();
        let mut fifo = std::collections::VecDeque::new();
        for number in 1..=4096u64 {
            let mut row = Vec::new();
            for _ in 0..next(14) {
                let a = next(200);
                let span = (a, a + next(8));
                flights.declare(span, number);
                // Both closing and writing declare the same way.
                flights.declare(span, number);
                if !row.contains(&span) {
                    row.push(span);
                }
            }
            fifo.push_back((number, row));
            if fifo.len() > 9 || next(3) == 0 {
                let (_, old) = fifo.pop_front().unwrap();
                let _ = flights.done(&old);
            }
            let mut query = Vec::new();
            for _ in 0..next(12) {
                let a = next(210);
                query.push((a, a + 1 + next(7)));
            }
            let expected = fifo.iter().rev().find(|(_, row)| {
                row.iter().any(|&(a, b)| a < b && query.iter().any(|&(lo, hi)| a < hi && lo < b))
            }).map_or(0, |(k, _)| *k);
            assert_eq!(flights.latest_in(&super::super::joined(query)), expected);
        }
        for (_, row) in fifo {
            let _ = flights.done(&row);
        }
        assert_eq!(flights.latest_in(&[(0, usize::MAX)]), 0);
    }
}
