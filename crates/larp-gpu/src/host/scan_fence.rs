//! Canonical ranges used when checking prior shader writes to CPU mirrors.
//! The planner still consumes every original (list, start, end) in order.

type Write = (usize, usize, usize);
type Range = (usize, usize);

// Bound the cost of moving earlier entries when a short list changes
// direction. Long irregular lists use the existing general sort.
const INSERT_LIMIT: usize = 16;

// An earlier gap can have just grown a short batch past the limit.
// A bridge or a repeated write within its sorted tail can still be folded
// without growing the list or moving more than INSERT_LIMIT entries.
fn insert(ranges: &mut Vec<Range>, from: usize, to: usize, descending: bool) -> bool {
    let prefix = ranges.len().saturating_sub(INSERT_LIMIT);
    if prefix != 0 && (descending || ranges[prefix - 1].1 >= from) {
        return false;
    }
    if descending {
        ranges.reverse();
    }
    let lo = prefix + ranges[prefix..].partition_point(|&(_, end)| end < from);
    let hi = lo + ranges[lo..].partition_point(|&(start, _)| start <= to);
    if lo == hi {
        if prefix != 0 {
            return false;
        }
        ranges.insert(lo, (from, to));
    } else {
        ranges[lo] = (ranges[lo].0.min(from), ranges[hi - 1].1.max(to));
        ranges.drain(lo + 1..hi);
    }
    true
}

/// Returns whether this batch required the general sort.
fn fold(ranges: &mut Vec<Range>, writes: &[Write]) -> bool {
    ranges.clear();
    let mut mixed = false;
    for &(_, mut from, mut to) in writes {
        if from >= to || ranges.last().is_some_and(|&(a, b)| a <= from && to <= b) {
            continue;
        }
        // The incoming write can bridge more than one earlier range.
        // This reduction also preserves the exact union after disorder.
        while let Some(&(a, b)) = ranges.last() {
            if b < from || to < a {
                break;
            }
            from = from.min(a);
            to = to.max(b);
            ranges.pop();
        }
        let n = ranges.len();
        if !mixed && n >= 2 {
            let last = ranges[n - 1].0;
            let descending = ranges[0].0 > last;
            if (from < last) != descending {
                if insert(ranges, from, to, descending) {
                    continue;
                }
                mixed = true;
            }
        }
        ranges.push((from, to));
    }
    if mixed {
        super::join_ranges(ranges, std::iter::empty());
    } else if ranges.len() >= 2 && ranges[0].0 > ranges[ranges.len() - 1].0 {
        ranges.reverse();
    }
    mixed
}

fn restore(ranges: &mut Vec<Range>, writes: &[Write]) -> bool {
    let mut reference = Vec::new();
    super::join_ranges(&mut reference, writes.iter().map(|&(_, a, b)| (a, b)));
    if *ranges == reference {
        return false;
    }
    *ranges = reference;
    true
}

pub(super) fn prepare(ranges: &mut Vec<Range>, writes: &[Write], check: bool) {
    let _sorted = fold(ranges, writes);
    #[cfg(feature = "diagnostics")]
    {
        use crate::trial_counts as c;
        c::SCAN_INPUT.add(writes.len() as u64);
        c::SCAN_OUTPUT.add(ranges.len() as u64);
        if check {
            c::SCAN_REFERENCE.add(1);
        } else if _sorted {
            c::SCAN_SORT.add(1);
        } else if writes.len() >= 2 {
            c::SCAN_LINEAR.add(1);
        }
    }
    if check && restore(ranges, writes) {
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::SCAN_MISMATCH.add(1);
        tracing::error!("snapshot wait range mismatch, using the original union");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::SubmitCopies;

    fn same(writes: &[Write], ranges: &mut Vec<Range>) -> bool {
        let sorted = fold(ranges, writes);
        assert!(!restore(ranges, writes), "wrong union for {writes:?}");
        assert!(ranges.windows(2).all(|pair| pair[0].1 < pair[1].0));
        sorted
    }

    #[test]
    fn ordered_lists_reverse_lists_duplicates_and_bridges_avoid_sorting() {
        let mut ranges = Vec::new();
        let mut writes = (0..4096).map(|i| (i / 8, 4 * i, 4 * i + 2)).collect::<Vec<_>>();
        assert!(!same(&writes, &mut ranges));
        assert_eq!(ranges.len(), writes.len());
        writes.reverse();
        assert!(!same(&writes, &mut ranges));
        writes.push((600, 2, 4 * 4095));
        assert!(!same(&writes, &mut ranges));
        assert_eq!(ranges, [(0, 4 * 4095 + 2)]);
        writes.fill((0, 3, usize::MAX));
        assert!(!same(&writes, &mut ranges));
        assert_eq!(ranges, [(3, usize::MAX)]);
        assert!(!same(&[], &mut ranges));
        assert!(ranges.is_empty());
    }

    #[test]
    fn every_order_of_four_small_writes_matches_the_original_union() {
        let mut ranges = Vec::new();
        for mut code in 0..25usize.pow(4) {
            let writes: [Write; 4] = std::array::from_fn(|i| {
                let pair = code % 25;
                code /= 25;
                (i % 2, pair / 5, pair % 5)
            });
            assert!(!same(&writes, &mut ranges));
        }
    }

    #[test]
    fn out_of_order_changes_cross_the_insertion_limit_without_losing_gaps() {
        let mut ranges = Vec::new();
        for n in [INSERT_LIMIT - 1, INSERT_LIMIT, INSERT_LIMIT + 1, 128] {
            for reverse in [false, true] {
                let mut writes = (0..n).map(|i| (0, i * 8, i * 8 + 2)).collect::<Vec<_>>();
                if reverse {
                    writes.reverse();
                }
                writes.extend([(1, 11, 13), (1, 20, 32), (2, 1, 8), (2, 20, 20)]);
                assert_eq!(same(&writes, &mut ranges), n > INSERT_LIMIT);
                assert!(ranges.contains(&(11, 13)));
                assert!(ranges.contains(&(0, 10)));
            }
        }
    }

    #[test]
    fn long_sorted_tails_absorb_overlaps_but_preserve_the_prefix_and_gaps() {
        let mut ranges = Vec::new();
        for n in [INSERT_LIMIT + 1, INSERT_LIMIT * 4, 4096] {
            let start = (n - INSERT_LIMIT) * 8;
            let mut writes = (0..n).map(|i| (i % 5, i * 8, i * 8 + 2)).collect::<Vec<_>>();
            for (left, right, sorted) in [
                (start, start + 1, false),         // contained
                (start - 5, start + 8, false),     // touches the next write
                (start - 6, start + 8, true),      // also touches the prefix
                (start + 3, start + 4, true),      // needs a new entry
                (0, 2, true),                      // outside the bounded search
            ] {
                writes.push((8, left, right));
                assert_eq!(same(&writes, &mut ranges), sorted, "n={n} [{left}, {right})");
                writes.pop();
            }
            writes.reverse();
            writes.push((9, start, start + 2));
            assert!(same(&writes, &mut ranges));
        }
    }

    #[test]
    fn checked_wait_restores_missing_and_wrong_owner_ranges() {
        let writes = [(3, 31, 33), (2, 8, 16), (4, 8, 12), (7, 18, 18)];
        for mut ranges in [vec![], vec![(8, 33)], vec![(8, 16)], vec![(8, 16), (32, 33)]] {
            assert!(restore(&mut ranges, &writes));
            assert_eq!(ranges, [(8, 16), (31, 33)]);
            assert!(!restore(&mut ranges, &writes));
        }
    }

    #[test]
    fn scratch_reuses_normal_storage_and_releases_oversized_batches() {
        let mut copies = SubmitCopies::default();
        let writes = [(0, 0, 3), (0, 6, 8), (1, 9, 15)];
        prepare(&mut copies.scan_ranges, &writes, true);
        let capacity = copies.scan_ranges.capacity();
        copies.reset();
        assert!(copies.scan_ranges.is_empty());
        assert_eq!(copies.scan_ranges.capacity(), capacity);
        copies.scan_ranges.reserve(super::super::KEEP_BYTES / std::mem::size_of::<Range>() + 1);
        copies.reset();
        assert_eq!(copies.scan_ranges.capacity(), 0);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires the D3D12 software adapter and an isolated process"]
    fn warp_checks_the_submit_path_for_repeated_and_aliased_writes() {
        use super::super::{Line, Step};
        use crate::shadow::Shadow;
        use std::sync::Arc;

        let device = crate::device_test::warp().expect("D3D12 WARP");
        for check in [false, true] {
            let first = Shadow::mirror_for_scan_test(&device, &[
                (2, 4, 12), (5, 4, 12), (17, 48, 56), (31, 80, 96),
            ]);
            let other = Shadow::mirror_for_scan_test(&device, &[(8, 4, 12), (23, 64, 72)]);
            let alias = Shadow::mirror_for_scan_test(&device, &[(42, 40, 44)]);
            let idle = Shadow::mirror_for_scan_test(&device, &[]);
            let steps = [
                Step::GpuWrite(first.clone(), 48, 4),
                Step::GpuWrite(first.clone(), 4, 8),
                Step::GpuWrite(first.clone(), 56, 8),
                Step::GpuWrite(first.clone(), 81, 0),
                Step::GpuWrite(other.clone(), 6, 3),
                Step::GpuWrite(alias.clone(), 4, 8),
                Step::GpuWrite(idle, 4, 8),
            ];
            let before = Arc::strong_count(&first);
            let original = [(4, 12), (40, 44), (48, 56), (64, 72), (80, 96)];
            let after = Line {
                line: Vec::new(),
                written: vec![(40, 44), (64, 72), (80, 96)],
                by_copy: vec![
                    (Arc::as_ptr(&alias) as usize, 40, 44),
                    (Arc::as_ptr(&other) as usize, 64, 72),
                    (Arc::as_ptr(&first) as usize, 80, 96),
                ],
                lists: 0, settling: false, poke: false,
                landed: Vec::new(), in_hand: Vec::new(),
            };
            let mut copies = SubmitCopies::default();
            copies.gather_steps(0, &steps, true);
            assert!(copies.scan_owners.is_empty());
            copies.reset();
            copies.written.extend(original);
            copies.gather_steps(0, &steps, false);
            assert!(copies.scan_owners.is_empty());
            copies.reset();
            copies.written.extend(original);
            copies.gather_steps(1, &steps, true);
            copies.gather_steps(3, &steps, true);
            assert_eq!(copies.scan_owners.len(), 3);
            assert_eq!(Arc::strong_count(&first), before + 1);
            assert_eq!(copies.writes.len(), 2 * steps.len());
            let key = Arc::as_ptr(&first) as usize;
            let writes = copies.gpu_writes[&key].clone();
            assert_eq!(writes.len(), 8);
            assert_eq!((writes[0].0, writes[4].0), (1, 3));

            // The completion callback replaces just the relay wait. It
            // acquires the same locks as the relay while retiring work.
            let mut waited = None;
            copies.settle_scans(check, || 7, |last| {
                waited = Some(last);
                first.copy_back_done(&[(4, 12)]);
                assert_eq!(first.scan_through(&[(4, 12)]), 5);
                first.copy_back_done(&[(4, 12)]);
                other.copy_back_done(&[(4, 12)]);
                first.copy_back_done(&[(48, 56)]);
                &after
            });
            assert_eq!(waited, Some(17));
            assert!(copies.scan_owners.is_empty());
            assert_eq!(Arc::strong_count(&first), before);
            assert_eq!(copies.gpu_writes[&key], writes);
            assert_eq!(copies.written, after.written);
            assert_eq!(copies.by_copy, after.by_copy);
            assert_eq!(first.scan_through(&[(4, 12), (48, 56)]), 0);
            assert_eq!(first.scan_through(&[(80, 96)]), 31);

            copies.reset();
            copies.snapshot(&after);
            copies.gather_steps(5, &steps, true);
            assert!(copies.scan_owners.is_empty());
            let later = [Step::GpuWrite(first.clone(), 91, 1)];
            copies.gather_steps(6, &later, true);
            assert_eq!(copies.scan_owners.len(), 1);
            copies.settle_scans(check, || 31, |_| -> &'static Line { panic!("already complete") });
            assert!(copies.scan_owners.is_empty());
            copies.gather_steps(7, &later, true);
            first.copy_back_done(&[(80, 96)]);
            assert!(!first.scan_pending());
            copies.settle_scans(check, || 17, |_| -> &'static Line { panic!("retired during gather") });
            assert!(copies.scan_owners.is_empty());
            other.copy_back_done(&[(64, 72)]);
            alias.copy_back_done(&[(40, 44)]);
            copies.reset();
        }
        eprintln!("WARP scan fence verified repeated lists, distinct mirrors, retirement and refresh");
    }
}
