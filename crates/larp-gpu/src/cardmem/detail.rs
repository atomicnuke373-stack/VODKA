//! Optional evidence of the texture bands chosen during Play.
//! This observes the value returned to the title. It cannot prove which
//! bytes reached the screen, or replace frame and motion review.

use std::sync::atomic::{AtomicBool, Ordering::{Acquire, Relaxed}};

static COARSER: AtomicBool = AtomicBool::new(false);

// The caller subtracts the requested drop with saturation. Band zero
// cannot become coarser. A brief reduction between two reports still
// invalidates this process, even if the pressure level recovers.
#[inline]
pub(super) fn record(band: u32, drop: u32) {
    if !cfg!(feature = "continuation") {
        record_into(&COARSER, band, drop);
    }
}

#[inline]
fn record_into(flag: &AtomicBool, band: u32, drop: u32) {
    if drop != 0 && band != 0 && !flag.load(Relaxed) {
        flag.store(true, Relaxed);
    }
}

#[derive(Clone, Copy)]
struct State {
    hook: bool,
    manual: u32,
    choices: u64,
    reduced: bool,
    budget: u64,
}

fn state() -> State {
    State {
        hook: super::TEXTURE_DROP_PLACED.load(Relaxed),
        manual: super::texture_drop(),
        // The decision counter publishes all preceding flag changes.
        choices: super::BAND_CALLS.load(Acquire),
        reduced: COARSER.load(Relaxed),
        budget: super::ASKED.load(Relaxed),
    }
}

// Read the same sticky signal for interim trial diagnostics. Final
// evidence still has to go through Guard::finish on the Play stream.
#[cfg(all(feature = "diagnostics", not(feature = "continuation")))]
pub(crate) fn interim() -> (u64, bool, bool) {
    let s = state();
    (s.choices, s.reduced, !s.hook || s.manual != 0 || s.budget != 0)
}

/// One per opted-in Play session. A supplied budget and the private
/// donor trial cannot certify physical-card results.
#[derive(Default)]
pub struct Guard {
    samples: u64,
    first: Option<u64>,
    last: u64,
    manual: bool,
    reduced: bool,
    limited: bool,
    missing: bool,
    reset: bool,
}

pub struct Outcome {
    pub samples: u64,
    pub choices: u64,
    pub reason: &'static str,
}

impl Guard {
    pub fn requested() -> Option<Self> {
        if cfg!(feature = "continuation")
            || std::env::var("LARP_LOG_NATIVE_DETAIL").as_deref() != Ok("1")
        {
            return None;
        }
        let limited = std::env::var("VODKA_TEST_NATIVE_BANDS").as_deref() == Ok("1");
        Some(Self {
            limited,
            ..Self::default()
        })
    }

    fn observe(&mut self, s: State) {
        self.missing |= !s.hook;
        self.manual |= s.manual != 0;
        self.reduced |= s.reduced;
        self.limited |= s.budget != 0;
        self.reset |= s.choices < self.last;
        self.last = s.choices;
    }

    fn add(&mut self, s: State) {
        self.observe(s);
        self.first.get_or_insert(s.choices);
        self.samples += 1;
    }

    pub fn is_first(&self) -> bool {
        self.first.is_none()
    }

    pub fn sample(&mut self) {
        self.add(state());
    }

    // Require new decisions between two samples. Changes after the last
    // periodic sample may invalidate a run but cannot create coverage.
    fn close(mut self, end: State) -> Outcome {
        let choices = self.last.saturating_sub(self.first.unwrap_or(self.last));
        self.observe(end);
        let reason = if self.reduced {
            "coarser"
        } else if self.manual {
            "manual"
        } else if self.limited {
            "simulated"
        } else if self.missing {
            "hook"
        } else if self.reset {
            "reset"
        } else if self.samples < 2 || choices == 0 {
            "coverage"
        } else {
            "unchanged"
        };
        Outcome {
            samples: self.samples,
            choices,
            reason,
        }
    }

    pub fn finish(self) -> Outcome {
        self.close(state())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: State = State { hook: true, manual: 0, choices: 10, reduced: false, budget: 0 };

    #[test]
    fn reductions_match_the_band_returned_after_saturation() {
        for band in [0u32, 1, 2, 3] {
            for drop in [0, 1, 2, 3, 4, u32::MAX] {
                let changed = AtomicBool::new(false);
                record_into(&changed, band, drop);
                let expected = band.saturating_sub(drop) < band;
                assert_eq!(changed.load(Relaxed), expected);
                record_into(&changed, 3, 0);
                assert_eq!(changed.load(Relaxed), expected);
            }
        }
    }

    fn complete() -> Guard {
        let mut guard = Guard::default();
        guard.add(BASE);
        guard.add(State { choices: 13, ..BASE });
        guard
    }

    #[test]
    fn pressure_that_recovers_before_the_next_sample_still_counts() {
        let reduced = AtomicBool::new(false);
        for band in 0..=3 { record_into(&reduced, band, 1); }
        for _ in 0..128 { record_into(&reduced, 3, 0); }
        let end = State { choices: 142, reduced: reduced.load(Relaxed), ..BASE };
        assert_eq!(complete().close(end).reason, "coarser");
        let mut guard = Guard::default();
        guard.add(end);
        guard.add(State { choices: 160, ..BASE });
        assert_eq!(guard.close(State { choices: 161, ..BASE }).reason, "coarser");
    }

    #[test]
    fn inactive_hooks_overrides_and_simulated_limits_are_excluded() {
        let end = State { choices: 15, ..BASE };
        for (s, reason) in [
            (State { manual: 1, ..end }, "manual"),
            (State { budget: 8 << 30, ..end }, "simulated"),
            (State { hook: false, ..end }, "hook"),
            (State { choices: 12, ..end }, "reset"),
        ] {
            assert_eq!(complete().close(s).reason, reason);
            let mut guard = complete();
            guard.add(s);
            assert_eq!(guard.close(end).reason, reason);
        }
        let mut donor = complete();
        donor.limited = true;
        assert_eq!(donor.close(end).reason, "simulated");
    }

    #[test]
    fn only_changes_between_samples_establish_coverage() {
        let end = State { choices: 16, ..BASE };
        for count in 0..4 {
            let mut guard = Guard::default();
            for i in 0..count {
                assert_eq!(guard.is_first(), i == 0);
                guard.add(BASE);
            }
            assert_eq!(guard.close(end).reason, "coverage");
        }
        let good = complete().close(end);
        assert_eq!((good.samples, good.choices, good.reason), (2, 3, "unchanged"));
    }
}
