//! Recorded work in the private, unscored GPU timestamp run only. Counters
//! are independent across the interval boundary. No GPU reads or new marks.
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use crate::descriptor::host::FedSourceRoute;

use crate::rt::DecodeRoute;

// Local to one DrawSample. Only a completed indirect issue contributes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum MeshCapture {
    #[default]
    Bypassed,
    QuadBypass,
    Declined,
    Ticket,
}

impl MeshCapture {
    pub(crate) fn after_bind(quad_changed: bool, attached: bool, ticket: bool) -> Self {
        match (attached, ticket, quad_changed) {
            (true, true, _) => Self::Ticket,
            (true, false, _) => Self::Declined,
            (false, _, true) => Self::QuadBypass,
            (false, _, false) => Self::Bypassed,
        }
    }
}

const ROUTES: [DecodeRoute; 14] = {
    use DecodeRoute::*;
    [Fixed, NoProgram, FewRequests, ManyRequests, NoScratch, ShortRoom, NoStaging,
        FewMisses, NoFit, Layout, ListType, Reservation, Grouped, NoOutput]
};

// Separate recording threads' frequent descriptor updates. Colliding lanes
// remain exact, and exiting workers leave their counts for the next report.
#[repr(align(64))]
pub(crate) struct Counts {
    splits: [[AtomicU64; 2]; 3],
    decodes: [[[AtomicU64; 8]; ROUTES.len()]; 2],
    mesh: [AtomicU64; 7],
    fed: [AtomicU64; 2],
    submission_ranges: [AtomicU64; 4],
    sources: [[AtomicU64; 6]; 2],
    // Swap each fill as a whole. Even a shared lane cannot leave the
    // numerator in one reporting interval and the denominator in another.
    roots: std::sync::Mutex<[u64; 10]>,
}

impl Counts {
    const fn new() -> Self {
        Self {
            splits: [const { [const { AtomicU64::new(0) }; 2] }; 3],
            decodes: [const { [const { [const { AtomicU64::new(0) }; 8] }; ROUTES.len()] }; 2],
            mesh: [const { AtomicU64::new(0) }; 7],
            fed: [const { AtomicU64::new(0) }; 2],
            submission_ranges: [const { AtomicU64::new(0) }; 4],
            sources: [const { [const { AtomicU64::new(0) }; 6] }; 2],
            roots: std::sync::Mutex::new([0; 10]),
        }
    }

    // One packed writer invocation, classified by its eventual issue path.
    pub(crate) fn split(&self, parts: u32, live_root: bool) {
        let slot = match parts {
            2..=4 => 0,
            5 => 1,
            6 => 2,
            _ => return,
        };
        self.splits[slot][usize::from(!live_root)].fetch_add(1, Relaxed);
    }

    // One update per nonempty phase. The direct buckets count rows by
    // the whole phase's actual miss count, never by the request bound.
    pub(crate) fn decode<const N: usize>(&self, route: DecodeRoute, requests: usize, misses: usize, grouped: usize) {
        if requests == 0 {
            return;
        }
        let slot = match N {
            5 => 0, // indices
            4 => 1, // positions
            _ => return,
        };
        debug_assert!(grouped <= misses && misses <= requests);
        debug_assert_eq!(route == DecodeRoute::Grouped, grouped > 0);
        let row = &self.decodes[slot][route as usize];
        let [phases, hits, skipped, indirect, ..] = row;
        phases.fetch_add(1, Relaxed);
        if route == DecodeRoute::NoOutput {
            debug_assert_eq!(misses, 0);
            skipped.fetch_add(requests as u64, Relaxed);
            return;
        }
        if requests > misses {
            hits.fetch_add((requests - misses) as u64, Relaxed);
        }
        if grouped != 0 {
            indirect.fetch_add(grouped as u64, Relaxed);
        }
        if misses > grouped {
            let bucket = match misses { 0..=7 => 4, 8..=31 => 5, 32..=63 => 6, _ => 7 };
            row[bucket].fetch_add((misses - grouped) as u64, Relaxed);
        }
    }

    // Count maximal same-slot runs with consecutive source and destination
    // indices. Unset and short sources keep the scalar zero fallback. Check
    // availability only, never read, retain, or log any constant values.
    #[inline(never)]
    pub(crate) fn root_inputs(&self, fields: &[larp_shader::emit::UserData], bound: impl Fn(u8) -> usize) {
        use larp_shader::RootType::Constants;
        let mut row = [0; 10];
        row[0] = 1;
        row[1] = fields.len() as u64;
        let mut i = 0;
        while i < fields.len() {
            let first = &fields[i];
            i += 1;
            if first.root != Constants {
                continue;
            }
            let start = i - 1;
            while i < fields.len() {
                let (a, b) = (&fields[i - 1], &fields[i]);
                if b.root != Constants || first.slot != b.slot || a.dword.checked_add(1) != Some(b.dword)
                    || a.index.checked_add(1) != Some(b.index)
                {
                    break;
                }
                i += 1;
            }
            let words = (i - start) as u64;
            row[2] += words;
            if words >= 2 {
                let bin = match words { 2 => 4, 3 => 6, _ => 8 };
                row[bin] += words;
                if (fields[i - 1].dword as usize) < bound(first.slot) {
                    row[bin + 1] += words;
                    if words >= 3 {
                        row[3] = 1;
                    }
                }
            }
        }
        let mut counts = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        for (total, value) in counts.iter_mut().zip(row) {
            *total += value;
        }
    }

    pub(crate) fn mesh(&self, switched: bool, grouped: bool, capture: MeshCapture, prepared: bool) {
        // Keep the original issue outcome authoritative. Preparation alone
        // never counts as a switch. Every miss belongs to exactly one phase.
        let bin = if switched {
            usize::from(grouped)
        } else if prepared {
            6
        } else {
            match capture {
                MeshCapture::QuadBypass => 2,
                MeshCapture::Bypassed => 3,
                MeshCapture::Declined => 4,
                MeshCapture::Ticket => 5,
            }
        };
        self.mesh[bin].fetch_add(1, Relaxed);
    }

    pub(crate) fn fed(&self, hit: bool) {
        self.fed[usize::from(!hit)].fetch_add(1, Relaxed);
    }

    // Submissions only. Landings always rebuild. Row counts describe
    // the existing vectors that a skipped publication would have copied.
    pub(crate) fn submission_ranges(&self, published: bool, ranges: usize, owners: usize) {
        let [sent, skipped, rows, owner_rows] = &self.submission_ranges;
        if published {
            sent.fetch_add(1, Relaxed);
        } else {
            skipped.fetch_add(1, Relaxed);
            rows.fetch_add(ranges as u64, Relaxed);
            owner_rows.fetch_add(owners as u64, Relaxed);
        }
    }

    // The first five bins partition permanent-buffer writes after both
    // list caches. A missing pool or an unadmitted hint uses Direct.
    // Refused counts a failed scratch write. Null counts failed retries.
    pub(crate) fn fed_source(&self, shadow: bool, route: FedSourceRoute, made: bool) {
        let row = &self.sources[usize::from(shadow)];
        let index = match route {
            FedSourceRoute::Hit => 0,
            FedSourceRoute::Filled => 1,
            FedSourceRoute::Busy => 2,
            FedSourceRoute::Refused => 3,
            FedSourceRoute::Direct => 4,
        };
        row[index].fetch_add(1, Relaxed);
        if !made {
            row[5].fetch_add(1, Relaxed);
        }
    }
}

static LANES: [Counts; 16] = [const { Counts::new() }; 16];

#[inline]
pub(crate) fn record(update: impl FnOnce(&Counts)) {
    if super::combined::profiling() {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        thread_local! {
            static LANE: usize = NEXT.fetch_add(1, Relaxed) % LANES.len();
        }
        LANE.with(|&i| update(&LANES[i]));
    }
}

fn take_roots(lanes: &[Counts]) -> [u64; 10] {
    let mut sum = [0; 10];
    for lane in lanes {
        let row = std::mem::take(&mut *lane.roots.lock().unwrap_or_else(|e| e.into_inner()));
        for (total, n) in sum.iter_mut().zip(row) {
            *total += n;
        }
    }
    sum
}

fn take<const N: usize>(lanes: &[Counts], field: impl Fn(&Counts) -> &[AtomicU64; N]) -> [u64; N] {
    let mut sum = [0; N];
    for lane in lanes {
        for (total, count) in sum.iter_mut().zip(field(lane)) {
            *total += count.swap(0, Relaxed);
        }
    }
    sum
}

// Derive the original totals from these same swaps. Even if a worker
// crosses a reporting boundary, the two reports cannot disagree on rows.
fn decodes(lanes: &[Counts], slot: usize, mut report: impl FnMut(DecodeRoute, [u64; 8])) -> [u64; 3] {
    let mut totals = [0; 3];
    for route in ROUTES {
        let row = take(lanes, |l| &l.decodes[slot][route as usize]);
        if row == [0; 8] {
            continue;
        }
        totals[0] += row[3];
        totals[1] += row[4..].iter().sum::<u64>();
        if route == DecodeRoute::Grouped {
            totals[2] += row[0];
        }
        report(route, row);
    }
    totals
}

// Interval totals, except for the two gauges from the host's existing
// shadow::card_stats snapshot. Neither gauge measures traffic this second.
pub(crate) fn line(frames: u32, card: &[u64; 10]) {
    if !super::combined::profiling() {
        return;
    }
    let [fills, fields, constants, filled_ge3, pairs, live_pairs, triples, live_triples, longer, live_longer] =
        take_roots(&LANES);
    tracing::info!(
        frames, fills, fields, constants, filled_ge3, pairs, live_pairs, triples, live_triples, longer,
        live_longer, "local constant words v1"
    );
    let [packed_short, root_fallback_short] = take(&LANES, |l| &l.splits[0]);
    let [packed_5, root_fallback_5] = take(&LANES, |l| &l.splits[1]);
    let [packed_6, root_fallback_6] = take(&LANES, |l| &l.splits[2]);
    let decoder = |slot, phase: &'static str| decodes(&LANES, slot, |route, row| {
        let [phases, cache_hits, skipped_rows, grouped_rows, direct_lt8, direct_8_31, direct_32_63, direct_ge64] = row;
        let direct_rows = direct_lt8 + direct_8_31 + direct_32_63 + direct_ge64;
        let misses = direct_rows + grouped_rows;
        let requests = misses + cache_hits + skipped_rows;
        tracing::info!(
            frames, phase, ?route, phases, requests, cache_hits, skipped_rows, misses, grouped_rows, direct_rows,
            direct_lt8, direct_8_31, direct_32_63, direct_ge64, "local RT decoder coverage v1"
        );
    });
    let [index_grouped_rows, index_direct_rows, index_groups] = decoder(0, "indices");
    let [position_grouped_rows, position_direct_rows, position_groups] = decoder(1, "positions");
    let mesh = take(&LANES, |l| &l.mesh);
    let [original_pixel, road_grouped_issued, quad_bypass, other_bypass, capture_declined,
        ticket_declined, prepared_not_issued] = mesh;
    let mesh_fixed_switched = original_pixel + road_grouped_issued;
    let mesh_fixed_missed = mesh[2..].iter().sum::<u64>();
    let mesh_fixed_prepared = mesh_fixed_switched + prepared_not_issued;
    tracing::info!(
        frames, mesh_fixed_prepared, quad_bypass, other_bypass,
        capture_declined, ticket_declined, prepared_not_issued, "local mesh fallback v1"
    );
    let [fed_table_hits, fed_table_misses] = take(&LANES, |l| &l.fed);
    let [range_publications, range_skips, skipped_range_rows, skipped_owner_rows] =
        take(&LANES, |l| &l.submission_ranges);
    let [fed_direct_hit, fed_direct_fill, fed_direct_busy, fed_direct_refused, fed_direct_fallback, fed_direct_null] =
        take(&LANES, |l| &l.sources[0]);
    let [fed_shadow_hit, fed_shadow_fill, fed_shadow_busy, fed_shadow_refused, fed_shadow_fallback, fed_shadow_null] =
        take(&LANES, |l| &l.sources[1]);
    tracing::info!(
        frames, packed_short, root_fallback_short, packed_5, root_fallback_5, packed_6, root_fallback_6,
        index_grouped_rows, index_direct_rows, index_groups,
        position_grouped_rows, position_direct_rows, position_groups,
        mesh_fixed_switched, mesh_fixed_missed, road_grouped_issued, fed_table_hits, fed_table_misses,
        range_publications, range_skips, skipped_range_rows, skipped_owner_rows,
        fed_direct_hit, fed_direct_fill, fed_direct_busy, fed_direct_refused, fed_direct_fallback, fed_direct_null,
        fed_shadow_hit, fed_shadow_fill, fed_shadow_busy, fed_shadow_refused, fed_shadow_fallback, fed_shadow_null,
        card_count = card[7], card_hash_bytes = card[9], "local work coverage v1"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_inputs_keep_maximal_runs_separate_and_require_the_entire_source() {
        use larp_shader::{RootType, emit::UserData};
        let slots = [Counts::new(), Counts::new()];
        let field = |index, slot, dword| UserData { index, slot, dword, root: RootType::Constants };
        let data = [
            field(0, 1, 2), field(1, 1, 3), field(2, 1, 4),
            field(3, 2, 5), field(4, 2, 6),
            UserData { root: RootType::Table, ..field(5, 2, 7) },
            field(6, 2, 8), field(7, 2, 9), field(8, 2, 10), field(9, 2, 11),
            field(11, 2, 12), field(12, 2, 14),
        ];
        slots[0].root_inputs(&data, |slot| if slot == 1 { 5 } else { 11 });
        slots[1].root_inputs(&data, |slot| if slot == 1 { 0 } else { 12 });
        assert_eq!(take_roots(&slots), [2, 24, 22, 2, 4, 4, 6, 3, 8, 4]);
        assert_eq!(take_roots(&slots), [0; 10]);
        slots[0].root_inputs(&data, |_| 0);
        assert_eq!(take_roots(&slots), [1, 12, 11, 0, 2, 0, 3, 0, 4, 0]);
    }

    #[test]
    fn root_inputs_do_not_wrap_indices_or_split_one_fill_at_a_reporting_boundary() {
        use larp_shader::{RootType, emit::UserData};
        let lanes = [Counts::new()];
        let field = |index, dword| UserData { index, slot: 0, root: RootType::Constants, dword };
        let data = [
            field(u32::MAX, u32::MAX), field(0, 0), field(1, 1), field(2, 2),
            field(3, u32::MAX), field(4, 0), field(u32::MAX, 1), field(0, 2),
        ];
        let check = |row: [u64; 10]| {
            let n = row[0];
            assert_eq!(row, [n, 8*n, 8*n, n, 0, 0, 3*n, 3*n, 0, 0]);
            n
        };
        let mut total = 0;
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    for _ in 0..512 {
                        lanes[0].root_inputs(&data, |_| 3);
                    }
                });
            }
            for _ in 0..256 {
                total += check(take_roots(&lanes));
            }
        });
        assert_eq!(total + check(take_roots(&lanes)), 1024);
    }

    #[test]
    fn fed_source_routes_separate_shadow_and_direct_and_count_only_final_nulls() {
        use FedSourceRoute::*;
        let lanes = [Counts::new(), Counts::new()];
        for route in [Hit, Filled, Busy, Refused, Direct] {
            lanes[0].fed_source(true, route, true);
        }
        lanes[1].fed_source(true, Hit, true);
        lanes[1].fed_source(true, Refused, false);
        lanes[1].fed_source(false, Filled, true);
        lanes[0].fed_source(false, Busy, false);
        lanes[1].fed_source(false, Direct, false);
        assert_eq!(take(&lanes, |l| &l.sources[0]), [0, 1, 1, 0, 1, 2]);
        assert_eq!(take(&lanes, |l| &l.sources[1]), [2, 1, 1, 2, 1, 1]);
        assert_eq!(take(&lanes, |l| &l.sources[1]), [0; 6]);
        assert_eq!(take(&lanes, |l| &l.fed), [0, 0]);
    }

    #[test]
    fn split_fallback_and_lookup_outcomes_survive_lane_merge_and_clear() {
        let lanes = [Counts::new(), Counts::new()];
        lanes[0].split(2, true);
        lanes[1].split(4, true);
        lanes[0].split(5, false);
        lanes[0].split(6, true);
        lanes[1].split(6, false);
        lanes[1].split(6, false);
        lanes[0].fed(true);
        lanes[1].mesh(false, false, MeshCapture::Bypassed, false);
        assert_eq!(take(&lanes, |l| &l.splits[0]), [2, 0]);
        assert_eq!(take(&lanes, |l| &l.splits[1]), [0, 1]);
        assert_eq!(take(&lanes, |l| &l.splits[2]), [1, 2]);
        assert_eq!(take(&lanes, |l| &l.splits[2]), [0, 0]);
        assert_eq!(take(&lanes, |l| &l.fed), [1, 0]);
        assert_eq!(take(&lanes, |l| &l.mesh), [0, 0, 0, 1, 0, 0, 0]);
    }

    #[test]
    fn grouped_road_counts_only_actual_switches_in_the_fixed_total() {
        let lanes = [Counts::new(), Counts::new()];
        lanes[0].mesh(false, true, MeshCapture::Ticket, false);
        lanes[0].mesh(true, false, MeshCapture::Ticket, true);
        lanes[1].mesh(true, true, MeshCapture::Ticket, true);
        lanes[0].mesh(true, true, MeshCapture::Ticket, true);
        let row = take(&lanes, |l| &l.mesh);
        assert_eq!((row[0] + row[1], row[2..].iter().sum::<u64>(), row[1]), (3, 1, 2));
        assert_eq!(take(&lanes, |l| &l.mesh), [0; 7]);
    }

    #[test]
    fn mesh_fallback_distinguishes_quad_bypass_from_capture_and_issue_declines() {
        use MeshCapture::*;
        let lanes = [Counts::new(), Counts::new()];
        assert_eq!(MeshCapture::default(), Bypassed);
        for (i, (quad, attached, ticket, expected)) in [
            (true, false, false, QuadBypass),
            (false, false, false, Bypassed),
            (false, true, false, Declined),
            (false, true, true, Ticket),
        ].into_iter().enumerate() {
            let capture = MeshCapture::after_bind(quad, attached, ticket);
            assert_eq!(capture, expected);
            for _ in 0..=i {
                lanes[i % 2].mesh(false, true, capture, false);
            }
        }
        // A substituted pipeline with its own ticket is not a bypass.
        assert_eq!(MeshCapture::after_bind(true, true, true), Ticket);
        lanes[0].mesh(false, true, Ticket, true);
        lanes[1].mesh(true, true, Ticket, true);
        let row = take(&lanes, |l| &l.mesh);
        assert_eq!(row, [0, 1, 1, 2, 3, 4, 1]);
        assert_eq!(row[2..].iter().sum::<u64>(), 11);
        assert_eq!(take(&lanes, |l| &l.mesh), [0; 7]);
    }

    #[test]
    fn only_skipped_submissions_count_saved_rows() {
        let lanes = [Counts::new(), Counts::new()];
        lanes[0].submission_ranges(true, 30, 45);
        lanes[0].submission_ranges(false, 3, 5);
        lanes[1].submission_ranges(false, 0, 0);
        assert_eq!(take(&lanes, |l| &l.submission_ranges), [1, 2, 3, 5]);
        assert_eq!(take(&lanes, |l| &l.submission_ranges), [0; 4]);
    }

    #[test]
    fn decoder_rows_separate_direct_prefix_replay_and_bypass_from_actual_groups() {
        use DecodeRoute::*;
        let lanes = [Counts::new()];
        lanes[0].decode::<5>(Grouped, 15, 12, 8);
        lanes[0].decode::<5>(Grouped, 8, 8, 8);
        lanes[0].decode::<5>(FewMisses, 32, 7, 0);
        lanes[0].decode::<4>(FewRequests, 1, 1, 0);
        lanes[0].decode::<4>(FewRequests, 0, 0, 0);
        let totals = decodes(&lanes, 0, |route, row| match route {
            Grouped => assert_eq!(row, [2, 3, 0, 16, 0, 4, 0, 0]),
            FewMisses => assert_eq!(row, [1, 25, 0, 0, 7, 0, 0, 0]),
            _ => panic!("unexpected {route:?}"),
        });
        assert_eq!(totals, [16, 11, 2]);
        assert_eq!(decodes(&lanes, 1, |_, row| assert_eq!(row[0], 1)), [0, 1, 0]);
    }

    #[test]
    fn decoder_reasons_conserve_rows_across_lanes_hits_and_refusal() {
        use DecodeRoute::*;
        let lanes = [Counts::new(), Counts::new()];
        for (i, route) in ROUTES.into_iter().enumerate() {
            assert_eq!(route as usize, i);
        }
        lanes[0].decode::<5>(NoScratch, 80, 7, 0);
        lanes[0].decode::<5>(NoScratch, 80, 8, 0);
        lanes[1].decode::<5>(NoScratch, 80, 32, 0);
        lanes[1].decode::<5>(NoScratch, 80, 64, 0);
        lanes[1].decode::<5>(Reservation, 80, 70, 0);
        lanes[0].decode::<5>(FewMisses, 20, 0, 0);
        lanes[1].decode::<5>(NoOutput, 19, 0, 0);
        let mut requests = 0;
        let totals = decodes(&lanes, 0, |route, row| {
            requests += row[1..].iter().sum::<u64>();
            match route {
                NoScratch => assert_eq!(row, [4, 209, 0, 0, 7, 8, 32, 64]),
                Reservation => assert_eq!(row, [1, 10, 0, 0, 0, 0, 0, 70]),
                FewMisses => assert_eq!(row, [1, 20, 0, 0, 0, 0, 0, 0]),
                NoOutput => assert_eq!(row, [1, 0, 19, 0, 0, 0, 0, 0]),
                _ => panic!("unexpected {route:?}"),
            }
        });
        assert_eq!(totals, [0, 181, 0]);
        assert_eq!(requests, 439);
        assert_eq!(decodes(&lanes, 0, |_, _| panic!("stale counts")), [0, 0, 0]);
    }
}
