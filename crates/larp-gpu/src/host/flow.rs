//! Audit only the original, initial submission check. The reference result
//! always wins here. Live relay waits and post-watch checks never enter.

use super::{SubmitCopies, late_blocked};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

pub(super) const MIN_ITEMS: usize = 64;

static BATCHES: AtomicU64 = AtomicU64::new(0);
static ITEMS: AtomicU64 = AtomicU64::new(0);
static VERIFIED: AtomicU64 = AtomicU64::new(0);
static VERIFIED_ITEMS: AtomicU64 = AtomicU64::new(0);
static STOCK_NS: AtomicU64 = AtomicU64::new(0);
static CONFLICTS: AtomicU64 = AtomicU64::new(0);

pub(super) fn audit(copies: &SubmitCopies, clear: bool) -> Option<usize> {
    let started = clear.then(Instant::now);
    let reference = late_blocked(copies);
    let elapsed = started.map(|t| t.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64);
    let count = copies.items.len();
    if count >= MIN_ITEMS && !copies.has_run && !copies.written.is_empty() {
        BATCHES.fetch_add(1, Relaxed);
        ITEMS.fetch_add(count as u64, Relaxed);
    }
    if let Some(ns) = elapsed {
        if reference.is_some() || count < MIN_ITEMS || copies.has_run || copies.written.is_empty() {
            CONFLICTS.fetch_add(1, Relaxed);
        } else {
            VERIFIED.fetch_add(1, Relaxed);
            VERIFIED_ITEMS.fetch_add(count as u64, Relaxed);
            STOCK_NS.fetch_add(ns, Relaxed);
        }
    }
    reference
}

// Cumulative, potentially straddling the frame boundary. The duration
// includes the clock and possible descheduling. It is not a frame saving.
pub(super) fn report() {
    tracing::info!(
        batches = BATCHES.load(Relaxed),
        items = ITEMS.load(Relaxed),
        verified = VERIFIED.load(Relaxed),
        verified_items = VERIFIED_ITEMS.load(Relaxed),
        stock_ns = STOCK_NS.load(Relaxed),
        conflicts = CONFLICTS.load(Relaxed),
        "initial flight check v1"
    );
}

#[cfg(test)]
mod tests {
    use super::super::{
        CardKind, CardStep, FastMap, PLANNED, Planned, SubmitCopies, WHY_READ, WHY_RUN,
        blocked_by_steps, fill_late, plan_card_order, replay_plans,
    };
    use super::MIN_ITEMS;

    fn step(kind: CardKind, from: usize, to: usize) -> CardStep {
        CardStep { list: 0, step_idx: 0, at: 1, kind, from, to, src: 0, shadow_ptr: 0 }
    }

    fn fixture() -> SubmitCopies {
        let mut copies = SubmitCopies::default();
        copies.written.push((80, 96));
        copies.items = vec![step(CardKind::GpuWrite, 80, 96); MIN_ITEMS];
        copies
    }

    // No host lists or device. The reads below never require a shadow
    // lookup. Overlapping fills have no owner and must enter the wait plan.
    fn compare(copies: &SubmitCopies, prove: bool) -> (bool, Option<(usize, Option<usize>)>) {
        let saved = PLANNED.take();
        let clear = plan_card_order(&[], copies, &FastMap::default(), prove);
        let plan = PLANNED.take();
        PLANNED.set(saved);
        let stock = blocked_by_steps(&copies.written, &copies.by_copy, &copies.items, &plan);
        assert!(!clear || stock.is_none());
        (clear, stock)
    }

    #[test]
    fn initial_proof_respects_half_open_reads_and_every_occurrence() {
        let mut copies = fixture();
        for pos in [0, MIN_ITEMS / 2, MIN_ITEMS - 1] {
            for from in 69..=98 {
                for len in [0, 1, 2, 8, 32] {
                    copies.items[pos] = step(CardKind::Read, from, from + len);
                    let hit = len != 0 && from < 96 && from + len > 80;
                    let stock = hit.then_some((WHY_READ, Some(16)));
                    assert_eq!(compare(&copies, true), (!hit, stock));
                    assert_eq!(compare(&copies, false), (false, stock));
                }
            }
            copies.items[pos] = step(CardKind::GpuWrite, 80, 96);
        }
    }

    #[test]
    fn an_unresolved_or_same_owner_read_keeps_the_original_check() {
        let mut copies = fixture();
        copies.items[0] = CardStep { shadow_ptr: 9, ..step(CardKind::Read, 84, 92) };
        copies.by_copy.push((9, 80, 96));
        assert_eq!(compare(&copies, true), (false, None));
        copies.by_copy.push((10, 90, 96));
        assert_eq!(compare(&copies, true), (false, Some((WHY_READ, Some(17)))));
        copies.items[1] = step(CardKind::Read, 82, 88);
        assert_eq!(compare(&copies, true), (false, Some((WHY_READ, Some(17)))));
        copies.items[MIN_ITEMS - 1] = step(CardKind::Run, 0, 0);
        copies.has_run = true;
        assert_eq!(compare(&copies, true), (false, Some((WHY_RUN, None))));
    }

    #[test]
    fn missing_or_invalid_refresh_metadata_never_proves_clear() {
        let mut copies = fixture();
        copies.by_copy.push((7, 80, 96));
        for shadow_ptr in [0, 6] {
            copies.items[5] = CardStep { shadow_ptr, ..step(CardKind::Refresh, 80, 96) };
            assert_eq!(compare(&copies, true), (false, Some((WHY_READ, Some(17)))));
        }
    }

    #[test]
    fn overlapping_repeated_fill_keeps_its_wait_and_fresh_snapshots_recheck() {
        let mut copies = fixture();
        copies.items[0] = CardStep { list: 1, ..step(CardKind::Fill, 76, 84) };
        copies.items[1] = CardStep { list: 3, ..copies.items[0] };
        let saved = PLANNED.take();
        let clear = plan_card_order(&[], &copies, &FastMap::default(), true);
        let plan = PLANNED.take();
        PLANNED.set(saved);
        assert_eq!(clear, fill_late());
        if clear {
            assert!(matches!(plan.get(&1), Some(Planned::Wait(1, 76, 84))));
            let (waits, has_plans) = replay_plans(&plan);
            assert!(!has_plans);
            assert_eq!(waits[&1], [(76, 84)]);
            assert!(!waits.contains_key(&3));
            assert_eq!(blocked_by_steps(&copies.written, &[], &copies.items, &plan), None);
        }
        // A later plan without the entry must still discover the read.
        assert_eq!(blocked_by_steps(&[(78, 80)], &[], &copies.items, &FastMap::default()),
            Some((WHY_READ, Some(16))));
    }
}
