//! Assign the largest entries first. A short copy can fill an unused
//! slot in a group for longer copies. The converse would lose work.

use super::{Dispatch, MIXED, Mode, ScatterEntry, histogram, width};

struct Schedule {
    // Exclusive end of the groups serving each width, in ascending order.
    ends: [u32; 5],
    // Exclusive end of the corresponding table entries, capped on the tail.
    stops: [usize; 5],
}

fn schedule(counts: [u32; 5], n: usize) -> Schedule {
    let mut plan = Schedule { ends: [0; 5], stops: [0; 5] };
    let (mut needed, mut covered, mut groups) = (0u32, 0u32, 0u32);
    for (shift, count) in counts.into_iter().enumerate() {
        // Earlier groups already cover some short entries. For the
        // remainder, no wider group could serve this class. Round up
        // once and lend any spare capacity to the following classes.
        needed += count;
        let extra = needed.saturating_sub(covered).div_ceil(1 << shift);
        groups += extra;
        covered += extra << shift;
        plan.ends[shift] = groups;
        plan.stops[shift] = n.min(covered as usize);
    }
    plan
}

fn arrange(page: &mut [ScatterEntry], stops: [usize; 5]) {
    // Fill the most restrictive region first. With the suffix fixed,
    // every entry too long for this region has a valid exchange in the
    // prefix. Each cursor only scans the prefix once per size class.
    for shift in (1..=4).rev() {
        let start = stops[shift - 1];
        let mut from = 0;
        for to in start..stops[shift] {
            if width(page[to].len_dw) < shift as u32 {
                while width(page[from].len_dw) < shift as u32 {
                    from += 1;
                }
                debug_assert!(from < start);
                page.swap(from, to);
                from += 1;
            }
        }
    }
}

pub(super) fn plan(page: &mut [ScatterEntry], base: u32, mode: Mode) -> Dispatch {
    let (counts, low) = histogram(page);
    let n = page.len() as u32;
    let uniform = n.div_ceil(1 << low);
    let Schedule { ends, stops } = schedule(counts, page.len());
    let groups = ends[4];
    let words = mode.root_words();
    if groups * 8 > uniform * 7 {
        return Dispatch { constants: [base, n | (low << 16), 0, 0], groups: uniform, words };
    }
    arrange(page, stops);
    let mut constants = [base, n | (MIXED << 16), 0, 0];
    if mode == Mode::Bands {
        constants[2] = ends[0] | (ends[1] << 16);
        constants[3] = ends[2] | (ends[3] << 16);
    } else {
        debug_assert_eq!(mode, Mode::Fill);
        let (mut group, mut first) = (0usize, 0u32);
        for (shift, end) in ends.into_iter().enumerate() {
            while group < end as usize {
                page[group]._pad = (first << 3) | shift as u32;
                group += 1;
                first += 1 << shift;
            }
        }
    }
    Dispatch { constants, groups, words }
}
