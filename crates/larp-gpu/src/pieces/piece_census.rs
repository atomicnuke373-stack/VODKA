//! Count occupied and retired bytes without issuing new GPU operations.

use super::{CHUNK_TIGHT, Kind, LARGE, Rest, STATE, TAIL, UNIT};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

const TILE: u64 = 64 << 10;
const STEPS: [u64; 4] = [TILE, 256 << 10, 1 << 20, CHUNK_TIGHT];
const MAX_BUFFERS: usize = 64;
const MAX_ROWS: usize = 131_072;

#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
struct Occupied {
    held: u64,
    occupied: u64,
    pinned: u64,
    chunks: usize,
    placed: usize,
    retired: usize,
}

impl Occupied {
    // Count occupied units, including spaces that await retirement. This never
    // calls the sparse registry or attempts to settle a retired space.
    fn add(&mut self, units: u32, used: &[u32]) -> Option<()> {
        if u64::from(units) * UNIT != CHUNK_TIGHT || used.len() as u64 != LARGE / CHUNK_TIGHT {
            return None;
        }
        for (i, &n) in used.iter().enumerate() {
            let cap = CHUNK_TIGHT.min((LARGE - TAIL).saturating_sub(i as u64 * CHUNK_TIGHT));
            let bytes = u64::from(n) * UNIT;
            if bytes > cap {
                return None;
            }
            if n > 0 {
                self.occupied += bytes;
                self.pinned += CHUNK_TIGHT;
                self.chunks += 1;
            }
        }
        Some(())
    }

    fn valid(&self) -> bool {
        self.held.is_multiple_of(CHUNK_TIGHT)
            && self.pinned <= self.held
            && self.held <= MAX_BUFFERS as u64 * LARGE
            && self.occupied <= self.pinned
            && self.pinned == self.chunks as u64 * CHUNK_TIGHT
    }
}

#[derive(Clone, Copy)]
struct Row {
    buffer: u64, // Internal sparse generation, never logged.
    offset: u64,
    length: u64,
    start: u64, // Internal CPU source, never dereferenced, logged or retained.
    used: u64,
    retired: bool,
    simple: bool,
}

impl Row {
    fn end(self) -> u64 {
        // Bounds checked by model before any grouping.
        self.start + self.used
    }

    fn phase(self) -> u64 {
        self.start.wrapping_sub(self.offset) % TILE
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Details {
    covered: [u64; 4],
    live: u64,
    retired: u64,
    logical: u64,
    duplicate: u64,
    overlapping: u64,
    mixed: u64,
    aligned: u64,
    exact: u64,
}

// Every input interval contributes its already covered part once. A triple
// overlap counts the two extra copies, never all three pairwise intersections.
fn charge(frontier: &mut u64, start: u64, end: u64) -> u64 {
    let covered = end.min(*frontier).saturating_sub(start);
    *frontier = (*frontier).max(end);
    covered
}

fn model(info: Occupied, rows: &mut [Row]) -> Option<Details> {
    if !info.valid()
        || rows.len() > MAX_ROWS
        || rows.len() != info.placed.checked_add(info.retired)?
    {
        return None;
    }
    let mut d = Details::default();
    let mut retired = 0usize;
    let mut previous = None;
    let mut reached = [0u64; 4];
    rows.sort_unstable_by_key(|r| (r.buffer, r.offset));
    for &r in rows.iter() {
        let end = r.offset.checked_add(r.length)?;
        if r.length == 0
            || end > LARGE - TAIL
            || !r.offset.is_multiple_of(UNIT)
            || !r.length.is_multiple_of(UNIT)
            || r.used > r.length
        {
            return None;
        }
        if let Some((id, last)) = previous {
            if id != r.buffer {
                reached = [0; 4];
            } else if last > r.offset {
                return None;
            }
        }
        previous = Some((r.buffer, end));
        for (i, step) in STEPS.into_iter().enumerate() {
            let first = (r.offset / step).max(reached[i]);
            let next = end.div_ceil(step);
            d.covered[i] += next.saturating_sub(first) * step;
            reached[i] = reached[i].max(next);
        }
        if r.retired {
            if r.start != 0 || r.used != 0 || r.simple {
                return None;
            }
            d.retired += r.length;
            retired += 1;
        } else {
            if r.start == 0 || r.used.max(1).next_multiple_of(UNIT) != r.length {
                return None;
            }
            r.start.checked_add(r.used)?;
            d.live += r.length;
            d.logical += r.used;
        }
    }
    if retired != info.retired
        || d.live + d.retired != info.occupied
        || d.covered[3] != info.pinned
        || d.covered[0] < info.occupied
        || !d.covered.windows(2).all(|v| v[0] <= v[1])
    {
        return None;
    }
    // Zero-length live pieces pin their assigned units above but have no
    // source bytes. A retired row also has no source payload to compare.
    rows.sort_unstable_by_key(|r| (r.used == 0, r.start, r.used));
    let mut i = 0;
    while i < rows.len() && rows[i].used != 0 {
        let lead = rows[i];
        let mut j = i + 1;
        let mut last = lead.end();
        let mut simple = lead.simple;
        let mut exact = true;
        while j < rows.len() && rows[j].used != 0 && rows[j].start < last {
            let r = rows[j];
            d.duplicate += charge(&mut last, r.start, r.end());
            simple &= r.simple && r.phase() == lead.phase();
            exact &= r.start == lead.start && r.used == lead.used;
            j += 1;
        }
        if j - i > 1 {
            d.overlapping += 1;
            if !simple {
                d.mixed += 1;
            } else {
                // A whole 64 KiB physical tile strictly inside each live
                // payload, with the same byte-to-tile displacement. Members
                // of a common phase have monotone rounded source starts.
                let mut frontier = 0;
                for &r in &rows[i..j] {
                    let left = r.offset.next_multiple_of(TILE) - r.offset;
                    let right = (r.offset + r.used) % TILE;
                    if r.used <= left + right {
                        continue;
                    }
                    let extra = charge(&mut frontier, r.start + left, r.end() - right);
                    d.aligned += extra;
                    if exact {
                        d.exact += extra;
                    }
                }
            }
        }
        i = j;
    }
    (d.aligned <= d.duplicate
        && d.exact <= d.aligned
        && d.aligned.is_multiple_of(TILE)
        && d.exact.is_multiple_of(TILE))
    .then_some(d)
}

fn counts(s: &super::State) -> Result<Occupied, u32> {
    if s.buffers.len() > MAX_BUFFERS {
        return Err(3);
    }
    let mut info = Occupied {
        placed: s.pieces.len(),
        retired: s.resting.len(),
        ..Default::default()
    };
    for b in s.buffers.values() {
        if b.sparse.is_none() || b.slots != 1 {
            return Err(4);
        }
        let space = b.space.as_ref().ok_or(4u32)?;
        info.add(space.chunk_units, &space.chunk_used).ok_or(5u32)?;
    }
    info.held = crate::sparse::held(crate::sparse::Class::Geometry);
    info.valid().then_some(info).ok_or(6)
}

fn capture() -> Result<Occupied, u32> {
    let table = STATE.try_lock().map_err(|_| 1u32)?;
    counts(table.as_ref().ok_or(2u32)?)
}

fn span_id(chunks: (u64, u32, u32), offset: u64, length: u64) -> Result<u64, u32> {
    let (buffer, first, last) = chunks;
    let end = offset.checked_add(length).ok_or(10u32)?;
    if length == 0
        || end > LARGE - TAIL
        || u64::from(first) != offset / CHUNK_TIGHT
        || u64::from(last) != (end - 1) / CHUNK_TIGHT
    {
        return Err(10);
    }
    Ok(buffer)
}

fn simple_class(ready: bool, written: bool, kind: Kind, bind: u16, owners: usize) -> bool {
    ready && !written && kind == Kind::Placed && matches!(bind, 1 | 2 | 8 | 9 | 10) && owners == 1
}

fn deep() -> Result<(Occupied, Vec<Row>), u32> {
    let size = {
        let table = STATE.try_lock().map_err(|_| 1u32)?;
        let s = table.as_ref().ok_or(2u32)?;
        s.pieces
            .len()
            .checked_add(s.resting.len())
            .filter(|n| *n <= MAX_ROWS)
            .ok_or(7u32)?
    };
    let cap = size.saturating_add(256).min(MAX_ROWS);
    let mut rows = Vec::new();
    rows.try_reserve_exact(cap).map_err(|_| 8u32)?;
    let table = STATE.try_lock().map_err(|_| 1u32)?;
    let s = table.as_ref().ok_or(2u32)?;
    let info = counts(s)?;
    if info
        .placed
        .checked_add(info.retired)
        .is_none_or(|n| n > cap)
    {
        return Err(9);
    }
    for p in s.pieces.values() {
        let held = p.span.as_ref().ok_or(10u32)?;
        let buffer = span_id(held.chunks(), p.offset, p.len)?;
        rows.push(Row {
            buffer,
            offset: p.offset,
            length: p.len,
            start: p.system as u64,
            used: p.used as u64,
            retired: false,
            // This is only a screen. A plain-looking bind cannot prove
            // immutable ranges, safe padding or future command behaviour.
            simple: simple_class(p.ready, p.written, p.kind, p.bind, Arc::strong_count(held)),
        });
    }
    for (_, rest) in &s.resting {
        let Rest::Units(_, first, n, Some(held)) = rest else {
            return Err(10);
        };
        let offset = u64::from(*first) * UNIT;
        let length = u64::from(*n) * UNIT;
        let buffer = span_id(held.chunks(), offset, length)?;
        rows.push(Row {
            buffer,
            offset,
            length,
            start: 0,
            used: 0,
            retired: true,
            simple: false,
        });
    }
    drop(table);
    Ok((info, rows))
}

fn mode() -> u8 {
    if crate::joint::memory() {
        return 2;
    }
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("VODKA_TEST_PIECE_CENSUS").as_deref() {
            Ok("occupancy") => 1,
            Ok("overlap") => 2,
            _ => 0,
        },
    )
}

fn matching_tiles(
    armed: Option<bool>,
    own: Option<&std::ffi::OsStr>,
    trial: Option<&std::ffi::OsStr>,
) -> bool {
    match armed {
        None => own.is_none() && trial.is_none(),
        Some(defer) => {
            let expected = if defer { "1" } else { "observe" };
            own.is_some_and(|s| s == "26") && trial.is_some_and(|s| s == expected)
        }
    }
}

fn isolated() -> bool {
    [
        "LARP_FED_DIRECT",
        "LARP_MEM_LOG",
        "VODKA_TEST_NATIVE_BANDS",
        "LARP_NO_MODS",
        "LARP_CARD_TIMES",
        "LARP_EVIDENCE_TELEMETRY",
    ]
    .into_iter()
    .all(|name| std::env::var(name).as_deref() == Ok("1"))
        && (if crate::joint::memory() {
            std::env::var("LARP_CARD_HEAP_MB").as_deref() == Ok("32")
        } else {
            std::env::var_os("LARP_CARD_HEAP_MB").is_none()
        })
        && match (crate::joint::texture_donor(), std::env::var_os("VODKA_TEST_TEXTURE_DONOR")) {
            (None, None) => true,
            (Some(on), Some(raw)) => raw == if on { "1" } else { "observe" },
            _ => false,
        }
        && matching_tiles(
            crate::joint::private_tiles(),
            std::env::var_os("LARP_ALIAS_OWN").as_deref(),
            std::env::var_os("VODKA_TEST_PRIVATE_TILES").as_deref(),
        )
        && [
            "LARP_GEOMETRY_CHUNK_MB",
            "LARP_GEOMETRY_FULLEST_FIRST",
            "LARP_TEX_BLOCK_MB",
            "LARP_ALIAS_SHARE",
            "LARP_ALLOCATOR_RESETS",
            "LARP_COPY_ADMIT_RESERVE_MB",
            "LARP_TILES_AFTER_COPIES",
            "VODKA_TEST_GEOMETRY_POOL",
            "VODKA_TEST_RESIDENCY_MAP",
            "VODKA_TEST_SLAB_INDEX",
            "VODKA_TEST_IDLE_WINDOW",
            "VODKA_TEST_ALIAS_GROUPS",
        ]
        .into_iter()
        .all(|name| std::env::var_os(name).is_none())
}

pub(crate) fn report(frame: u64, used: u64, high: bool, periodic: bool, seven: bool) {
    if used < 7 << 30 || !(high || periodic) || mode() == 0 {
        return;
    }
    if !seven
        || !crate::cardmem::budget_trial::observing()
        || !crate::cardmem::budget_trial::simulating()
        || !crate::dlss::survey_native_now()
        || !isolated()
    {
        tracing::info!(
            frame,
            used,
            high,
            periodic,
            reason = 0u32,
            "piece census unavailable"
        );
        return;
    }
    // No piece-table lock has been taken. The separate bounded snapshot
    // releases STATE before the ordinary piece timer and capture below.
    if high && let Some(defer) = crate::joint::private_tiles() {
        crate::poolheap::report_joint_tile_peak(frame, used, defer);
    }
    let start = Instant::now();
    // At exact high-water crossings only count the existing chunk counters.
    // A separate deep run adds source grouping only at the normal cadence.
    let detailed = mode() == 2 && periodic;
    let snapshot = if detailed {
        deep()
    } else {
        capture().map(|n| (n, Vec::new()))
    };
    let (s, mut rows) = match snapshot {
        Ok(x) => x,
        Err(reason) => {
            tracing::info!(
                frame,
                used,
                high,
                periodic,
                reason,
                "piece census unavailable"
            );
            return;
        }
    };
    tracing::info!(
        frame,
        used,
        high,
        periodic,
        detailed,
        held = s.held,
        occupied = s.occupied,
        pinned = s.pinned,
        pieces = s.placed,
        retiring = s.retired,
        capture_us = start.elapsed().as_micros() as u64,
        "piece census occupancy"
    );
    if detailed {
        if let Some(d) = model(s, &mut rows) {
            tracing::info!(
                frame, used, live = d.live, retired = d.retired, logical = d.logical,
                covered = ?d.covered, duplicate = d.duplicate, overlapping = d.overlapping,
                mixed = d.mixed, aligned = d.aligned, exact = d.exact,
                total_us = start.elapsed().as_micros() as u64, "piece census overlap"
            );
        } else {
            tracing::info!(
                frame,
                used,
                high,
                periodic,
                reason = 11u32,
                "piece census unavailable"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = TILE;
    const M: u64 = CHUNK_TIGHT;

    fn live(buffer: u64, offset: u64, start: u64, used: u64) -> Row {
        Row {
            buffer,
            offset,
            start,
            used,
            length: used.max(1).next_multiple_of(UNIT),
            simple: true,
            retired: false,
        }
    }

    fn snapshot(placed: usize, retired: usize, bytes: u64, chunks: usize) -> Occupied {
        let pinned = chunks as u64 * M;
        Occupied {
            placed,
            retired,
            occupied: bytes,
            pinned,
            held: pinned + M,
            chunks,
        }
    }

    #[test]
    fn piece_census_keeps_alias_isolation_except_for_the_exact_armed_memory_pair() {
        use std::ffi::OsStr;
        let own = Some(OsStr::new("26"));
        assert!(matching_tiles(None, None, None));
        assert!(!matching_tiles(None, own, None));
        for (tag, defer) in [("observe", false), ("1", true)] {
            let flag = Some(OsStr::new(tag));
            assert!(matching_tiles(Some(defer), own, flag));
            assert!(!matching_tiles(None, own, flag));
            assert!(!matching_tiles(Some(!defer), own, flag));
            assert!(!matching_tiles(Some(defer), None, flag));
            assert!(!matching_tiles(Some(defer), own, None));
            assert!(!matching_tiles(
                Some(defer),
                Some(OsStr::new("26,28")),
                flag
            ));
        }
    }

    #[test]
    fn piece_census_chunks_charge_the_final_unavailable_tail_without_overfilling() {
        let mut units = [0; (LARGE / M) as usize];
        let n = (M / UNIT) as u32;
        let last = units.len() - 1;
        units[0] = n;
        units[last] = n / 2;
        let mut snap = Occupied::default();
        assert_eq!(snap.add(n, &units), Some(()));
        assert_eq!(snap.occupied, M + M / 2);
        assert_eq!(snap.pinned, M * 2);
        assert!(!snap.valid());
        snap.held = 3 * M;
        assert!(snap.valid());
        let mut bad = Occupied::default();
        assert_eq!(bad.add(n / 2, &units), None);
        assert_eq!(bad.add(n, &units[..units.len() - 1]), None);
        units[last] += 1;
        assert_eq!(bad.add(n, &units), None);
    }

    #[test]
    fn piece_census_sparse_chunks_must_match_both_ends() {
        assert_eq!(span_id((17, 0, 1), M - UNIT, 2 * UNIT), Ok(17));
        assert_eq!(span_id((17, 0, 0), M - UNIT, UNIT), Ok(17));
        assert_eq!(span_id((17, 0, 0), M - UNIT, 2 * UNIT), Err(10));
        assert_eq!(span_id((17, 1, 1), M - UNIT, 2 * UNIT), Err(10));
        assert_eq!(span_id((17, 0, 0), 0, 0), Err(10));
        assert_eq!(span_id((17, 0, 0), u64::MAX, UNIT), Err(10));
    }

    #[test]
    fn piece_census_triples_count_extras_once_and_keep_generations_distinct() {
        let mut v = [
            live(3, 0, 8 * T, 3 * T),
            live(2, 0, 8 * T, 3 * T),
            live(1, 0, 8 * T, 3 * T),
        ];
        let d = model(snapshot(3, 0, 9 * T, 3), &mut v).unwrap();
        assert_eq!(d.covered, [9 * T, 12 * T, 48 * T, 3 * M]);
        assert_eq!(
            (d.logical, d.duplicate, d.aligned, d.exact),
            (9 * T, 6 * T, 6 * T, 6 * T)
        );
        assert_eq!((d.overlapping, d.mixed), (1, 0));
    }

    #[test]
    fn piece_census_live_resident_retirees_and_queued_holds_are_never_reclaimed() {
        let mut v = [
            live(1, M - UNIT, 8 * T, 2 * UNIT),
            Row {
                buffer: 1,
                offset: 2 * M,
                length: UNIT,
                start: 0,
                used: 0,
                retired: true,
                simple: false,
            },
            live(1, 0, 12 * T, 0),
        ];
        let s = snapshot(2, 1, 4 * UNIT, 3);
        let d = model(s, &mut v).unwrap();
        assert_eq!((d.live, d.retired, d.logical), (3 * UNIT, UNIT, 2 * UNIT));
        assert_eq!(d.covered, [4 * T, 16 * T, 64 * T, 3 * M]);
        assert_eq!(s.held - d.covered[3], M);
        assert_eq!(d.duplicate, 0);
    }

    #[test]
    fn piece_census_phase_partial_overlap_and_independent_touches() {
        let mut v = [
            live(1, 0, 8 * T, 3 * T),
            live(2, 0, 10 * T, 3 * T),
            live(3, UNIT, 13 * T, 3 * T),
        ];
        let s = snapshot(3, 0, 9 * T, 3);
        let d = model(s, &mut v).unwrap();
        assert_eq!((d.duplicate, d.aligned, d.exact, d.mixed), (T, T, 0, 0));
        v[1].offset += UNIT;
        let d = model(s, &mut v).unwrap();
        assert_eq!((d.duplicate, d.aligned, d.exact, d.mixed), (T, 0, 0, 1));
    }

    #[test]
    fn piece_census_one_unproven_member_blocks_the_entire_transitive_component() {
        let mut v = [
            live(1, 0, 8 * T, 3 * T),
            live(2, 0, 10 * T, 3 * T),
            live(3, 0, 12 * T, 3 * T),
        ];
        v[2].simple = false;
        let d = model(snapshot(3, 0, 9 * T, 3), &mut v).unwrap();
        assert_eq!((d.duplicate, d.aligned, d.exact, d.mixed), (2 * T, 0, 0, 1));
    }

    #[test]
    fn piece_census_excludes_payload_ends_and_padding() {
        let mut v = [
            live(1, UNIT, 10 * T, 3 * T - 1),
            live(2, UNIT, 10 * T, 3 * T - 1),
        ];
        let d = model(snapshot(2, 0, 6 * T, 2), &mut v).unwrap();
        assert_eq!((d.duplicate, d.aligned, d.exact), (3 * T - 1, 2 * T, 2 * T));
        let mut v = [live(1, 0, 10 * T, T - 1), live(1, T, 10 * T, T - 1)];
        let d = model(snapshot(2, 0, 2 * T, 1), &mut v).unwrap();
        assert_eq!((d.duplicate, d.aligned), (T - 1, 0));
    }

    #[test]
    fn piece_census_invalid_counts_physical_overlap_tail_and_wrap_fail_closed() {
        let s = snapshot(2, 0, 2 * T, 1);
        let mut v = [live(1, 0, T, T), live(1, T, T, T)];
        assert!(model(s, &mut v).is_some());
        for bad in [
            Occupied { retired: 1, ..s },
            Occupied { held: 0, ..s },
            Occupied { occupied: T, ..s },
            Occupied { pinned: 0, ..s },
        ] {
            assert_eq!(model(bad, &mut v), None);
        }
        for bad in [
            live(1, 0, T, T),
            live(1, LARGE - TAIL, T, T),
            live(1, T, u64::MAX, T),
            live(1, T + 1, T, T),
            live(1, T, 0, T),
        ] {
            assert_eq!(model(s, &mut [live(1, 0, T, T), bad]), None);
        }
    }

    #[test]
    fn piece_census_declared_write_mutable_pending_and_unknown_binds_excluded() {
        for bind in [1, 2, 8, 9, 10] {
            assert!(simple_class(true, false, Kind::Placed, bind, 1));
            assert!(!simple_class(false, false, Kind::Placed, bind, 1));
            assert!(!simple_class(true, true, Kind::Placed, bind, 1));
            assert!(!simple_class(true, false, Kind::VertexCopy, bind, 1));
            assert!(!simple_class(true, false, Kind::Other, bind, 1));
            assert!(!simple_class(true, false, Kind::Placed, bind, 2));
        }
        for bind in [0, 3, 4, 12, 0x80, 0x88, 0xffff] {
            assert!(!simple_class(true, false, Kind::Placed, bind, 1));
        }
    }
}
