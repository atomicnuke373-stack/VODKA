//! Placement experiments for small GPU_UPLOAD slices. Neither pool,
//! the lifetime rule, the size budget nor the zeroing policy changes.
//! The address map is authoritative, including on a hint hit.

use super::{ALIGN, BTreeMap, FitIndex, FreeRuns, Hit, MAX_SLICE, Slab, SlabPool, SlabRanges, USABLE, ranked};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Off,
    Index,
    Join,
    Hint,
    Compact,
    Small,
}

fn select(request: Option<&str>, enabled: bool, exclusive: bool, native: bool) -> Mode {
    if !enabled || !exclusive || !native {
        return Mode::Off;
    }
    match request {
        Some("index") => Mode::Index,
        Some("join") => Mode::Join,
        Some("hint") => Mode::Hint,
        Some("compact") => Mode::Compact,
        Some("small") => Mode::Small,
        _ => Mode::Off,
    }
}

pub(super) fn mode(legacy: ranked::Mode) -> Mode {
    if legacy != ranked::Mode::Off {
        return Mode::Off;
    }
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let Ok(request) = crate::trial_env::var("LARP_DIRECT_SLAB_FIT") else { return Mode::Off };
        select(
            Some(&request),
            std::env::var("LARP_FED_DIRECT").as_deref() == Ok("1")
                && std::env::var("LARP_NO_MODS").as_deref() == Ok("1")
                && std::env::var("LARP_RT").as_deref() == Ok("hardware"),
            ["VODKA_TEST_JOINT", "VODKA_TEST_SLAB_INDEX", "VODKA_TEST_NATIVE_BANDS"]
                .iter().all(|k| std::env::var_os(k).is_none()) && !crate::joint::active(),
            cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
        )
    })
}

pub(super) fn empty(legacy: ranked::Mode, mode: Mode) -> FreeRuns {
    let mut free = FreeRuns::indexed(legacy != ranked::Mode::Off || mode != Mode::Off);
    if matches!(mode, Mode::Hint | Mode::Compact | Mode::Small) {
        free.index.as_mut().expect("indexed fit").hints = Some(Hints::default());
    }
    free
}

// One-based offsets fit in a u16. A hint may become empty when another
// run of the same size survives. The reversible total recovers the sole
// survivor without walking the free list. Neither value owns any bytes.
#[derive(Default)]
pub(super) struct Hints {
    last: [u16; 32],
    parity: [u16; 32],
}

impl Hints {
    fn tag(at: u64) -> u16 {
        const { assert!(USABLE / ALIGN < u16::MAX as u64) };
        debug_assert!(at < USABLE && at.is_multiple_of(ALIGN));
        (at / ALIGN + 1) as u16
    }

    pub(super) fn add(&mut self, k: usize, at: u64) {
        let tag = Self::tag(at);
        self.last[k] = tag;
        self.parity[k] ^= tag;
    }

    pub(super) fn remove(&mut self, k: usize, at: u64) {
        let tag = Self::tag(at);
        if self.last[k] == tag {
            self.last[k] = 0;
        }
        self.parity[k] ^= tag;
    }

    fn address(&self, index: &FitIndex, k: usize) -> Option<u64> {
        let tag = if index.counts[k] == 1 { self.parity[k] } else { self.last[k] };
        Some(u64::from(tag.checked_sub(1)?) * ALIGN)
    }
}

// The smallest requests frequently exhaust several equal-sized holes
// in succession. Keep first fit for these, with no secondary search.
const MINIMUM: u64 = crate::descriptor::host::VIEW_SLACK.next_multiple_of(ALIGN);

pub(super) fn preferred(free: &FreeRuns, len: u64) -> Option<(u64, u64)> {
    if !(MINIMUM < len && len <= MAX_SLICE) {
        return None;
    }
    let index = free.index.as_ref()?;
    let hints = index.hints.as_ref()?;
    let possible = index.mask & (u32::MAX << FitIndex::slot(len));
    if possible == 0 {
        return None;
    }
    let k = possible.trailing_zeros() as usize;
    if let Some(at) = hints.address(index, k)
        && let Some(&span) = free.spans.get(&at)
        && span >= len && FitIndex::slot(span) == k
    {
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::DS_CACHED.add(1);
        return Some((at, span));
    }
    // The final class includes all runs at least MAX_SLICE long.
    free.spans.iter().find_map(|(&at, &span)| {
        (span >= len && FitIndex::slot(span) == k).then_some((at, span))
    })
}

// At most one free run can touch the unused suffix. Both must be too
// short separately. Never bridge a live or fence-pending slice.
fn joined(r: &SlabRanges, len: u64) -> Option<(u64, u64)> {
    let tail = USABLE.checked_sub(r.bump)?;
    if tail == 0 || tail >= len {
        return None;
    }
    let (&at, &span) = r.free.spans.last_key_value()?;
    (span < len && at.checked_add(span)? == r.bump && at.checked_add(len)? <= USABLE)
        .then_some((at, span))
}

fn take_joined(r: &mut SlabRanges, len: u64) -> Option<(u64, bool)> {
    let (at, span) = joined(r, len)?;
    r.free.consume(at, span, span);
    r.bump = at + len;
    r.live += 1;
    // Zero the entire allocation with the usual WC fence after unlocking.
    Some((at, true))
}

fn pick<'a, T>(
    slabs: &'a mut BTreeMap<u64, T>, len: u64, small: bool, ranges: impl Fn(&T) -> &SlabRanges,
) -> Option<(u64, &'a mut T, bool)> {
    let prefer_exact = small && len > MINIMUM && len <= MAX_SLICE / 2;
    let mut best = None;
    let mut limit = (true, u64::MAX);
    for (&id, slab) in slabs.iter_mut() {
        let r = ranges(slab);
        let tail = USABLE - r.bump;
        let free = tail + r.free.bytes;
        if free < len {
            continue;
        }
        let exact = prefer_exact && r.free.index.as_ref()
            .is_some_and(|i| i.counts[FitIndex::slot(len)] != 0);
        let score = (prefer_exact && !exact, free);
        if score >= limit {
            continue;
        }
        let together = tail < len && !r.free.can_fit(len);
        if together && joined(r, len).is_none() {
            continue;
        }
        // Preserve ascending id for equal scores, as in the ranked search.
        best = Some((id, slab, together));
        limit = score;
        if limit == (false, len) {
            break;
        }
    }
    best
}

pub(super) fn take(slabs: &mut BTreeMap<u64, Slab>, len: u64, mode: Mode) -> Option<Hit> {
    if matches!(mode, Mode::Index | Mode::Hint) {
        return ranked::take(slabs, len);
    }
    let (id, slab, together) = pick(slabs, len, mode == Mode::Small, |s| &s.ranges)?;
    if !together {
        return SlabPool::place(id, slab, len);
    }
    let (offset, needs_zero) = take_joined(&mut slab.ranges, len)?;
    #[cfg(feature = "diagnostics")]
    crate::trial_counts::DS_JOINED.add(1);
    Some(SlabPool::hit(id, slab, offset, needs_zero))
}

#[cfg(feature = "diagnostics")]
pub(super) fn placed(mode: Mode) {
    use crate::trial_counts as c;
    let slot = match mode {
        Mode::Off => &c::DS_ORIGINAL,
        Mode::Index => &c::DS_INDEX,
        Mode::Join => &c::DS_JOIN,
        Mode::Hint => &c::DS_HINT,
        Mode::Compact => &c::DS_COMPACT,
        Mode::Small => &c::DS_SMALL,
    };
    slot.add(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges(mode: Mode, tail: u64) -> SlabRanges {
        SlabRanges {
            bump: USABLE - tail,
            free: empty(ranked::Mode::Off, mode),
            live: 1,
            ..Default::default()
        }
    }

    fn check(r: &SlabRanges) {
        let mut bytes = 0;
        let mut end = None;
        let mut counts = [0u16; 32];
        let mut mask = 0u32;
        let mut parity = [0u16; 32];
        for (&at, &span) in &r.free.spans {
            assert!(end.is_none_or(|e| e < at));
            assert!(span > 0 && span.is_multiple_of(ALIGN) && at.is_multiple_of(ALIGN));
            end = Some(at + span);
            assert!(at + span <= r.bump && r.bump <= USABLE);
            let k = (span.min(MAX_SLICE) / ALIGN - 1) as usize;
            mask |= 1u32 << k;
            counts[k] += 1;
            parity[k] ^= (at / ALIGN + 1) as u16;
            bytes += span;
        }
        assert_eq!(bytes, r.free.bytes);
        let index = r.free.index.as_ref().unwrap();
        assert_eq!((index.counts, index.mask), (counts, mask));
        if let Some(hints) = index.hints.as_ref() {
            assert_eq!(hints.parity, parity);
            for (k, &count) in counts.iter().enumerate() {
                if let Some(at) = hints.address(index, k) {
                    assert!(count > 0);
                    assert_eq!(FitIndex::slot(r.free.spans[&at]), k);
                } else {
                    assert_ne!(count, 1);
                }
            }
        }
    }

    #[test]
    fn placement_is_explicit_and_preserves_the_older_index() {
        for (text, mode) in [
            ("index", Mode::Index), ("join", Mode::Join), ("hint", Mode::Hint),
            ("compact", Mode::Compact), ("small", Mode::Small),
        ] {
            assert_eq!(select(Some(text), true, true, true), mode);
            for mask in 0..7 {
                assert_eq!(select(Some(text), mask & 1 != 0, mask & 2 != 0, mask & 4 != 0), Mode::Off);
            }
            let free = empty(ranked::Mode::Off, mode);
            assert_eq!(free.index.unwrap().hints.is_some(), matches!(mode, Mode::Hint | Mode::Compact | Mode::Small));
        }
        for name in [None, Some(""), Some("1"), Some("Hint"), Some("compact ")] {
            assert_eq!(select(name, true, true, true), Mode::Off);
        }
        assert!(empty(ranked::Mode::Off, Mode::Off).index.is_none());
        for legacy in [ranked::Mode::Index, ranked::Mode::Rank, ranked::Mode::Audit] {
            assert_eq!(mode(legacy), Mode::Off);
            assert!(empty(legacy, Mode::Off).index.unwrap().hints.is_none());
        }
    }

    #[test]
    fn combined_fit_accepts_only_an_adjacent_complete_retirement() {
        for tail in 0..32 {
            for hole in 1..=32 {
                let len = MAX_SLICE;
                let mut r = ranges(Mode::Compact, tail * ALIGN);
                let at = r.bump - hole * ALIGN;
                r.live += 1;
                r.retire();
                assert_eq!(joined(&r, len), None);
                let entry = super::super::Retired { slab_id: 1, offset: at, len: hole * ALIGN, retired_at: 42 };
                assert!(!entry.ready(41));
                assert!(entry.ready(42));
                assert!(!r.reclaim(entry.offset, entry.len));
                let expected = tail > 0 && hole < 32 && tail + hole >= 32;
                let old = r.bump;
                assert_eq!(take_joined(&mut r, len), expected.then_some((at, true)));
                if expected {
                    assert_eq!(r.live, 2);
                    assert_eq!(r.bump, at + len);
                    assert_eq!(r.free.bytes, 0);
                    r.retire();
                    assert!(!r.reclaim(at, len));
                    assert_eq!(r.free.take(len), Some(at));
                } else {
                    assert_eq!(r.live, 1);
                    assert_eq!(r.bump, old);
                    assert_eq!(r.free.bytes, hole * ALIGN);
                }
                check(&r);
                let mut gap = ranges(Mode::Compact, tail * ALIGN);
                gap.free.give(at - ALIGN, hole * ALIGN);
                assert_eq!(take_joined(&mut gap, len), None);
                check(&gap);
            }
        }
    }

    #[test]
    fn cached_runs_follow_both_neighbours_and_recover_the_only_survivor() {
        let mut r = ranges(Mode::Hint, 0);
        let n = 8 * ALIGN;
        for i in 0..3 {
            r.free.give(i * 2 * n, n);
            check(&r);
        }
        assert_eq!(r.free.take(n), Some(4 * n));
        check(&r);
        // Two remaining members and no recent hint. Restart by address.
        assert_eq!(r.free.take(n), Some(0));
        check(&r);
        assert_eq!(preferred(&r.free, n), Some((2 * n, n)));
        r.free.give(0, n);
        r.free.give(n, n);
        check(&r);
        r.free.give(3 * n, 3 * n);
        check(&r);
        assert_eq!(r.free.take(MAX_SLICE), Some(0));
        assert_eq!(preferred(&r.free, n), Some((MAX_SLICE, 2 * n)));
        check(&r);
    }

    #[test]
    fn cached_position_is_revalidated_against_address_and_size() {
        let mut r = ranges(Mode::Compact, 0);
        r.free.give(0, 4 * ALIGN);
        r.free.give(6 * ALIGN, 8 * ALIGN);
        r.free.give(23 * ALIGN, 18 * ALIGN);
        for bad in [0, 1, 4, 24, u16::MAX] {
            let hints = r.free.index.as_mut().unwrap().hints.as_mut().unwrap();
            hints.parity[7] = bad;
            assert_eq!(preferred(&r.free, 7 * ALIGN), Some((6 * ALIGN, 8 * ALIGN)));
        }
        assert_eq!(preferred(&r.free, MINIMUM), None);
        assert_eq!(r.free.take(MINIMUM), Some(0));
    }

    #[test]
    fn priority_is_bounded_and_keeps_id_order_and_minimum_requests() {
        let mut slabs = BTreeMap::new();
        for id in [7, 5, 1] {
            let mut r = ranges(Mode::Small, if id == 1 { 20 * ALIGN } else { 24 * ALIGN });
            if id != 1 {
                r.free.give(0, 8 * ALIGN);
            }
            slabs.insert(id, r);
        }
        fn id(r: &SlabRanges) -> &SlabRanges { r }
        assert_eq!(pick(&mut slabs, 8 * ALIGN, false, id).unwrap().0, 1);
        assert_eq!(pick(&mut slabs, 8 * ALIGN, true, id).unwrap().0, 5);
        assert_eq!(pick(&mut slabs, MINIMUM, true, id).unwrap().0, 1);
        assert_eq!(pick(&mut slabs, 17 * ALIGN, true, id).unwrap().0, 1);
        let mut split = ranges(Mode::Compact, 5 * ALIGN);
        split.free.give(split.bump - 3 * ALIGN, 3 * ALIGN);
        slabs.insert(2, split);
        let (key, _, together) = pick(&mut slabs, 8 * ALIGN, false, id).unwrap();
        assert_eq!((key, together), (2, true));
        assert_eq!(pick(&mut slabs, 8 * ALIGN, true, id).unwrap().0, 5);
    }

    #[test]
    fn fragment_search_matches_physical_occupancy_until_delayed_reuse() {
        let units = (USABLE / ALIGN) as usize;
        for mode in [Mode::Join, Mode::Compact, Mode::Small] {
            let mut r = ranges(mode, USABLE);
            r.live = 0;
            let mut live: Vec<(u64, u64)> = Vec::new();
            let mut pending = std::collections::VecDeque::<(usize, u64, u64)>::new();
            let mut used = vec![false; units];
            let mut state = 7u32;
            let mut next = || {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 7) as usize
            };
            for tick in 0..4096 {
                while pending.front().is_some_and(|&(due, _, _)| due <= tick) {
                    let (_, at, n) = pending.pop_front().unwrap();
                    r.reclaim(at, n);
                    let cells = &mut used[(at / ALIGN) as usize..((at + n) / ALIGN) as usize];
                    assert!(cells.iter().all(|x| *x));
                    cells.fill(false);
                }
                if !live.is_empty() && (live.len() > 100 || next() % 4 == 0) {
                    let (at, n) = live.swap_remove(next() % live.len());
                    r.retire();
                    pending.push_back((tick + 4, at, n));
                }
                let count = 3 + next() % 30;
                let len = count as u64 * ALIGN;
                let mut room = 0;
                let available = used.iter().any(|taken| {
                    room = if *taken { 0 } else { room + 1 };
                    room >= count
                });
                let old_bump = r.bump;
                let result = r.take(len).or_else(|| take_joined(&mut r, len));
                assert_eq!(result.is_some(), available, "{mode:?} tick {tick}");
                if let Some((at, zero)) = result {
                    assert_eq!(zero, at < old_bump);
                    let cells = &mut used[(at / ALIGN) as usize..((at + len) / ALIGN) as usize];
                    assert!(cells.iter().all(|x| !*x));
                    cells.fill(true);
                    live.push((at, len));
                }
                assert_eq!((r.live as usize, r.retiring as usize), (live.len(), pending.len()));
                assert_eq!(used.iter().filter(|&&x| x).count() as u64 * ALIGN + r.free.bytes, r.bump);
                check(&r);
            }
        }
    }

    #[test]
    fn reclaimed_and_fresh_parts_are_fully_zeroed_without_touching_neighbours() {
        let mut r = ranges(Mode::Compact, 9 * ALIGN);
        let at = r.bump - 6 * ALIGN;
        r.free.give(at, 6 * ALIGN);
        let len = 12 * ALIGN;
        assert_eq!(take_joined(&mut r, len), Some((at, true)));
        let mut data = vec![0xadu8; len as usize + 128];
        // SAFETY: private writable range, 64 guard bytes at either end.
        unsafe { super::super::zero_slice(data.as_mut_ptr().add(64), len as usize) };
        assert_eq!(&data[..64], &[0xad; 64]);
        assert_eq!(&data[data.len() - 64..], &[0xad; 64]);
        assert!(data[64..data.len() - 64].iter().all(|&b| b == 0));
        check(&r);
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a native GPU_UPLOAD adapter and the compact placement trial in a fresh process"]
fn gpu_checks_the_joined_slice_and_its_neighbour() {
    use super::{MAX_PAYLOAD, PoolKind, alloc};
    use super::tests::{finish_submission, gpu_reads_pattern};

    assert_eq!(mode(super::indexed_trial()), Mode::Compact);
    let host = crate::host::host().expect("D3D12 host");
    assert!(host.card_mapped_supported());
    // 84 full slices leave 42 units. A final 12-unit allocation leaves 30.
    // Only the retired 12 and the adjacent 30 together can serve 32.
    assert_eq!(USABLE / ALIGN, 2730);
    let anchors: Vec<_> = (0..84)
        .map(|_| alloc(PoolKind::Uploaded, MAX_PAYLOAD, false).unwrap())
        .collect();
    let neighbour = anchors.last().unwrap();
    let first = alloc(PoolKind::Uploaded, 12 * ALIGN - crate::descriptor::host::VIEW_SLACK, false).unwrap();
    let at = first.base_offset;
    assert_eq!(at, 84 * MAX_SLICE);
    assert_eq!(first.buffer, neighbour.buffer);
    let mut data = std::ptr::null_mut();
    // SAFETY: both leases are live and contiguous, and this process owns
    // both slices. Write only the neighbour's final unit and the old slice.
    unsafe {
        first.buffer.Map(0, None, Some(&mut data)).expect("GPU_UPLOAD mapping");
        std::ptr::write_bytes(data.cast::<u8>().add((at - ALIGN) as usize), 0xAD, 13 * ALIGN as usize);
        #[cfg(target_arch = "x86_64")]
        std::arch::x86_64::_mm_sfence();
        first.buffer.Unmap(0, None);
    }
    gpu_reads_pattern(host, &first.buffer, at, 0xad);
    drop(first);
    finish_submission(host);
    let whole = alloc(PoolKind::Uploaded, MAX_PAYLOAD, false).unwrap();
    assert_eq!(whole.buffer, neighbour.buffer);
    assert_eq!(whole.base_offset, at);
    for offset in (0..MAX_SLICE).step_by(ALIGN as usize) {
        gpu_reads_pattern(host, &whole.buffer, at + offset, 0);
    }
    gpu_reads_pattern(host, &neighbour.buffer, at - ALIGN, 0xad);
    drop((whole, anchors));
    finish_submission(host);
    super::reclaim();
    eprintln!("GPU_UPLOAD compact placement verified on 32 units with a live neighbour");
}
