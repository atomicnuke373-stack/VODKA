//! One tally per promoted title lookup, only on the scripted GPU profile.
//! Record search route and cache outcome together so interval totals agree
//! even if recording threads cross the report boundary.
use super::{MODE, Outcome, Probe};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

const OUTCOMES: usize = Outcome::SourceDenied as usize + 1;
const ROUTES: usize = Probe::Sorted as usize + 1;

#[repr(align(64))]
struct Counts([[AtomicU64; OUTCOMES]; ROUTES]);

impl Counts {
    const fn new() -> Self {
        Self([const { [const { AtomicU64::new(0) }; OUTCOMES] }; ROUTES])
    }

    fn add(&self, probe: Probe, outcome: Outcome) {
        self.0[probe as usize][outcome as usize].fetch_add(1, Relaxed);
    }
}

static LANES: [Counts; 16] = [const { Counts::new() }; 16];

#[inline]
pub(super) fn record(probe: Probe, outcome: Outcome) {
    // Only ProfiledIndex reaches here. The ordinary path never touches the
    // lane selector, counters or process-wide profiling flag.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    thread_local! {
        static LANE: usize = NEXT.fetch_add(1, Relaxed) % LANES.len();
    }
    LANE.with(|&i| LANES[i].add(probe, outcome));
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Summary {
    outcomes: [u64; OUTCOMES],
    routes: [u64; ROUTES],
    sorted_revalidated: u64,
}

fn take(lanes: &[Counts]) -> Summary {
    let mut summary = Summary::default();
    for lane in lanes {
        for (route, row) in lane.0.iter().enumerate() {
            for (outcome, count) in row.iter().enumerate() {
                let n = count.swap(0, Relaxed);
                summary.outcomes[outcome] += n;
                summary.routes[route] += n;
                if route == Probe::Sorted as usize && outcome == Outcome::Revalidated as usize {
                    summary.sorted_revalidated += n;
                }
            }
        }
    }
    summary
}

pub(in crate::draw) fn report() {
    if !crate::local_performance::combined::profiling() {
        return;
    }
    // A timing report before the first State must not select a policy.
    let Some(&mode) = MODE.get() else { return };
    let summary = take(&LANES);
    let [same_epoch_hits, revalidated, cold, range_blocked, not_deferred, source_denied] = summary.outcomes;
    let [_, index_tail_only, index_recent, index_sorted] = summary.routes;
    let stale_fallbacks = range_blocked + not_deferred + source_denied;
    let stale_attempts = revalidated + stale_fallbacks;
    tracing::info!(
        ?mode, policy = ?mode.policy(), indexed = mode.indexed(),
        lookups = same_epoch_hits + cold + stale_attempts, same_epoch_hits, cold,
        stale_attempts, cpu_checks = revalidated + source_denied, revalidated, stale_fallbacks,
        range_blocked, not_deferred, source_denied, fallbacks = cold + stale_fallbacks,
        index_probes = index_tail_only + index_recent + index_sorted,
        index_tail_only, index_recent, index_sorted, sorted_revalidated = summary.sorted_revalidated,
        "local CBV scratch coverage v1"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{CachedCbv, CbvFill, Decision, FastMap, Mode, UploadBlock, Window, lookup_with};

    #[test]
    fn cbv_coverage_only_observes_the_existing_scripted_index_policy() {
        for mode in [Mode::Original, Mode::Local, Mode::Checked, Mode::Repeat, Mode::Window,
            Mode::WindowLocal, Mode::WindowRepeat, Mode::Index, Mode::IndexLocal, Mode::IndexRepeat] {
            assert_eq!(mode.for_recording(false), mode);
            let profiled = mode.for_recording(true);
            assert_eq!(profiled == Mode::ProfiledIndex, mode == Mode::Index);
            assert_eq!(profiled.policy(), mode.policy());
            assert_eq!(profiled.indexed(), mode.indexed());
            assert_eq!(profiled.has_window(), mode.has_window());
        }
        assert!(Mode::Original.revalidates(true));
        assert!(!Mode::Original.revalidates(false));
        assert!(Mode::Index.revalidates(false));
        assert!(!Mode::IndexLocal.revalidates(false));
        assert!(Mode::IndexRepeat.revalidates(false));
    }

    #[test]
    fn cbv_coverage_never_rechecks_a_current_hit_or_counts_an_unsafe_reuse() {
        let mut cache = FastMap::default();
        let mut window = Window::default();
        let range = (0x1000, 16);
        let mut calls = 0;
        let title = Some(CbvFill::Title);
        let overlap = [UploadBlock { start: 0x100f, len: 1, copy: None }];
        for (epoch, fill, blocked, cpu, expected) in [
            (2, title, false, false, Outcome::SameEpoch),
            (1, title, false, true, Outcome::Revalidated),
            (1, title, true, true, Outcome::RangeBlocked),
            (1, None, false, true, Outcome::NotDeferred),
            (1, Some(CbvFill::Fed), false, true, Outcome::NotDeferred),
            (1, title, false, false, Outcome::SourceDenied),
            (0, None, false, false, Outcome::Cold),
        ] {
            if epoch != 0 {
                cache.insert(range, CachedCbv { gpu: 42, epoch, fill });
            }
            let before = calls;
            let (decision, outcome) = lookup_with(Mode::Index, &mut cache, 2,
                if blocked { &overlap } else { &[] }, &mut window, range,
                || { calls += 1; cpu }, |_| panic!("no indexed group here"));
            assert_eq!(outcome, expected);
            let checked = matches!(expected, Outcome::Revalidated | Outcome::SourceDenied);
            assert_eq!(calls - before, i32::from(checked));
            if matches!(expected, Outcome::SameEpoch | Outcome::Revalidated) {
                assert_eq!(decision, Decision::Hit(42));
                assert_eq!(cache[&range].epoch, 2);
            } else {
                assert_eq!(decision, Decision::Miss(None, !blocked));
                assert!(cache.is_empty());
            }
        }
    }

    #[test]
    fn cbv_coverage_keeps_routes_and_outcomes_together_across_workers_and_resets() {
        let lanes = [Counts::new(), Counts::new()];
        lanes[0].add(Probe::Other, Outcome::SameEpoch);
        lanes[0].add(Probe::TailOnly, Outcome::Revalidated);
        lanes[1].add(Probe::Sorted, Outcome::Revalidated);
        lanes[0].add(Probe::Sorted, Outcome::SourceDenied);
        lanes[1].add(Probe::Recent, Outcome::Cold);
        lanes[0].add(Probe::Other, Outcome::RangeBlocked);
        lanes[1].add(Probe::Other, Outcome::NotDeferred);
        assert_eq!(take(&lanes), Summary {
            outcomes: [1, 2, 1, 1, 1, 1], routes: [3, 1, 1, 2], sorted_revalidated: 1,
        });
        assert_eq!(take(&lanes), Summary::default());
    }
}
