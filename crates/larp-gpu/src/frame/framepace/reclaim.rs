//! Optional experiment on the *additional* hold of a successful flip.
//! No change to the title's wait, present order, queueing, or clock rate.
//! Keep acceleration gradual and re-anchor exactly as for the fixed trial.
use super::{Pacer, RECENT, RUN, WINDOW};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const FLAG: &str = "VODKA_TEST_RECLAIM_US";
const GUARD: u32 = 250;
const STEP: u32 = 125;
const EXPECTED: u32 = 8_333;

fn request(mode: Option<&str>, isolated: bool) -> Option<u32> {
    if !isolated {
        return None;
    }
    match mode {
        Some("0") => Some(0), // Observe the widest proposal without moving a deadline.
        Some("600") => Some(600),
        Some("1350") => Some(1350),
        Some("2000") => Some(2000),
        _ => None,
    }
}

fn setting() -> Option<u32> {
    if crate::joint::rendering() {
        return Some(1350);
    }
    static VALUE: OnceLock<Option<u32>> = OnceLock::new();
    *VALUE.get_or_init(|| {
        let mode = std::env::var(FLAG).ok()?;
        let required = [
            ("VODKA_TEST_FOLLOW_PRIMARY", "1"),
            ("LARP_LOG_FRAME_INTERVALS", "1"),
            ("LARP_RESOLUTION", "3440x1440"),
            ("LARP_RT", "hardware"),
            ("LARP_NO_MODS", "1"),
            ("LARP_WINDOW_MEMORY", "0"),
            ("LARP_EVIDENCE_TELEMETRY", "1"),
        ];
        let mut isolated = required
            .iter()
            .all(|(key, value)| std::env::var(key).as_deref() == Ok(*value));
        isolated &= !std::env::vars_os().any(|(key, _)| {
            let key = key.to_string_lossy().to_ascii_uppercase();
            key.starts_with("VODKA_TEST_") && key != FLAG && key != "VODKA_TEST_FOLLOW_PRIMARY"
        });
        isolated &= [
            "LARP_FRAME_PACING",
            "LARP_PRESENT_GATE",
            "LARP_CARD_TIMES",
            "LARP_CAPTURE_FRAMES",
            "LARP_CAPTURE_SCENE",
            "LARP_FRAME_WAITABLE_TIMER",
            "LARP_RECORD",
            "LARP_REFLEX_CPU_SLEEP",
            "LARP_ONE_QUEUE",
            "LARP_NATIVE_ASYNC_RECORDING",
            "LARP_HITCH_MS",
        ]
        .iter()
        .all(|k| std::env::var_os(k).is_none());
        request(Some(&mode), isolated)
    })
}

#[derive(Default)]
struct Counts {
    samples: u32,
    original: u32,
    old_steady: u32,
    warming: u32,
    unstable: u32,
    narrow: u32,
    bounded: u32,
    planned: u32,
    shifted: u32,
    proposed_us: u64,
    moved_us: u64,
    misses: u32,
    lost: u32,
    suppressed: u32,
}

#[derive(Default)]
pub(super) struct State {
    step: u32,
    pending: Option<Instant>,
    cooldown: u32,
    counts: Counts,
    // The final suppressed sample has cooldown == 0 after paused().
    // Only a positive hold from this same sample may consult the marker.
    watch_paused: bool,
}

impl State {
    pub(super) fn clear(&mut self) {
        self.step = 0;
        self.pending = None;
        self.cooldown = 0;
    }

    pub(super) fn settled(&mut self, anchor: Instant) {
        if let Some(target) = self.pending.take() {
            if anchor < target
                || anchor.saturating_duration_since(target) > Duration::from_micros(250)
            {
                self.step = 0;
                self.cooldown = RUN;
                self.counts.misses += 1;
            }
        }
    }

    // A retired or occluded gate supplies no accepted presentation.
    // Preserve this loss and require new visible samples before ramping.
    fn unavailable(&mut self) {
        self.counts.lost += u32::from(self.pending.take().is_some());
        self.step = 0;
        self.cooldown = RUN;
    }

    fn paused(&mut self) -> bool {
        if self.pending.take().is_some() {
            self.counts.lost += 1;
            self.cooldown = RUN;
        }
        if self.cooldown == 0 {
            return false;
        }
        self.step = 0;
        self.cooldown -= 1;
        self.counts.suppressed += 1;
        true
    }

    pub(super) fn report(&mut self) {
        if let Some(budget_us) = setting() {
            let Counts {
                samples,
                original,
                old_steady,
                warming,
                unstable,
                narrow,
                bounded,
                planned,
                shifted,
                proposed_us,
                moved_us,
                misses,
                lost,
                suppressed,
            } = std::mem::take(&mut self.counts);
            tracing::info!(
                budget_us,
                samples,
                original,
                old_steady,
                warming,
                unstable,
                narrow,
                bounded,
                planned,
                shifted,
                proposed_us,
                moved_us,
                misses,
                lost,
                suppressed,
                "frame pacer trial: rolling margin"
            );
        }
    }
}

// Reject distinctly alternating arrivals. A noisy one-way change of
// scene is handled separately by the arrival envelope and late history.
fn alternating(samples: &[u32]) -> bool {
    let mut previous = None;
    let mut reversals = 0u32;
    for pair in samples.windows(2) {
        let [a, b] = [pair[0], pair[1]];
        if a.abs_diff(b) <= 1000 {
            continue;
        }
        let rising = a < b;
        if previous.is_some_and(|was| was != rising) {
            reversals += 1;
        }
        previous = Some(rising);
    }
    reversals >= 3
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Denial {
    Warming,
    Unstable,
    Narrow,
    Bounded,
}

// The 15th shortest of 24 release-to-arrival samples must leave a
// positive margin. Insist on good lead in both the longer and short
// windows and on a recent absence of severe misses.
fn margin(p: &Pacer) -> Result<u32, Denial> {
    let n = RUN as usize;
    if !p.holding() || p.natural.len() < WINDOW || p.between.len() != n || p.recent.len() != RECENT
    {
        return Err(Denial::Warming);
    }
    let mut work = [0u32; WINDOW];
    let mut arrivals = [0u32; RUN as usize];
    for (slot, &v) in work.iter_mut().zip(p.natural.iter().rev()) {
        *slot = v;
    }
    for (slot, &v) in arrivals.iter_mut().zip(p.between.iter().rev()) {
        *slot = v;
    }
    if !(16_000..=45_000).contains(&p.interval_us)
        || p.recent.iter().filter(|&&late|late).count()>super::FALL_LATES
        || p.recent.iter().rev().take(3).any(|&late|late)
        || p.since_rise<6
        || work[..n].iter().chain(arrivals.iter()).any(|&v|v==0||v>p.interval_us+p.interval_us/3)
        // Two exhausted holds in eight arrivals catch slower periodic
        // jitter even if neither six-sample series alternates regularly.
        || work[..8].iter().filter(|&&v|v.saturating_add(GUARD)>=p.interval_us).count()>=2
        || alternating(&work[..n]) || alternating(&arrivals)
    {
        return Err(Denial::Unstable);
    }
    let short = super::ranked(&work[..n], 3);
    let long = super::ranked(&work, 14);
    if short < long / 2 || short < EXPECTED {
        return Err(Denial::Unstable);
    }
    // One outlier can pass. Periodic partial holds still bound the ramp.
    let recent = super::ranked(&work[..8], 6);
    let headroom = p
        .interval_us
        .saturating_sub(short.max(long).max(recent))
        .saturating_sub(GUARD);
    if headroom < STEP {
        Err(Denial::Narrow)
    } else {
        Ok(headroom)
    }
}

impl Pacer {
    pub(in crate::frame) fn trim_optional(
        &mut self,
        now: Instant,
        interval: u32,
        requested: Duration,
        native: Duration,
        limit: Duration,
        direct: bool,
    ) -> Duration {
        let Some(budget) = setting() else {
            return requested;
        };
        if !direct {
            self.reclaim.unavailable();
            return requested;
        }
        self.reclaim_for(now, interval, requested, native, limit, budget)
    }

    fn reclaim_for(
        &mut self,
        now: Instant,
        interval: u32,
        requested: Duration,
        native: Duration,
        limit: Duration,
        budget: u32,
    ) -> Duration {
        let available = requested.min(limit).saturating_sub(native);
        let paused = self.reclaim.paused();
        if crate::joint::gate_watch() {
            self.reclaim.watch_paused = paused;
        }
        if paused {
            return requested;
        }
        let old = available > Duration::from_millis(1) && self.stable_for_trial();
        let candidate = if interval != EXPECTED || !native.is_zero() || requested > limit {
            Err(Denial::Bounded)
        } else {
            margin(self)
        };
        let state = &mut self.reclaim;
        let counters = &mut state.counts;
        counters.samples += 1;
        counters.original += u32::from(!available.is_zero());
        counters.old_steady += u32::from(old);
        let room = match candidate {
            Err(cause) => {
                match cause {
                    Denial::Warming => counters.warming += 1,
                    Denial::Bounded => counters.bounded += 1,
                    Denial::Narrow => counters.narrow += 1,
                    Denial::Unstable => counters.unstable += 1,
                }
                state.step = 0;
                return requested;
            }
            Ok(v) => v,
        };
        let max = if budget == 0 { 2000 } else { budget };
        let next = (state.step + STEP).min(room).min(max);
        state.step = 0;
        let advance = Duration::from_micros(u64::from(next))
            .min(available.saturating_sub(Duration::from_micros(u64::from(GUARD))));
        if advance.as_micros() == 0
            || self.target.is_none()
            || now.checked_add(requested) != self.target
        {
            return requested;
        }
        let kept = requested - advance;
        let Some(target) = now.checked_add(kept) else {
            return requested;
        };
        state.step = advance.as_micros() as u32;
        counters.planned += 1;
        counters.proposed_us += advance.as_micros() as u64;
        if budget == 0 {
            return requested;
        }
        self.target = Some(target);
        state.pending = Some(target);
        counters.shifted += 1;
        counters.moved_us += advance.as_micros() as u64;
        kept
    }

    // Observation only, made while the original flip still owns its pacer.
    // Return [reason mask, current adaptive interval, advance already taken].
    // Never change the original short circuit, ramp or settlement logic.
    pub(in crate::frame) fn gate_reason(
        &self,
        now: Instant,
        title: u32,
        deadline: Instant,
        planned: Duration,
        extra: Duration,
        visible: bool,
    ) -> [u64; 3] {
        let row = |mask, shifted| [mask, u64::from(self.interval_us), shifted];
        if extra.is_zero() {
            return row(0, 0);
        }
        if !visible || title != EXPECTED || extra != planned
            || self.target != Some(deadline) || now.checked_add(planned) != self.target
        {
            return row(1, 0);
        }
        if self.reclaim.watch_paused {
            return row(2, 0);
        }
        if let Some(pending) = self.reclaim.pending {
            if pending == deadline && (1..=1350).contains(&self.reclaim.step) {
                return row(4, u64::from(self.reclaim.step));
            }
            return row(32768, 0);
        }
        let reason = match margin(self) {
            Err(Denial::Warming) => 8,
            Err(Denial::Narrow) => 16,
            Err(Denial::Unstable) => self.watch_instability(),
            Ok(_) if extra.as_micros() <= u128::from(GUARD) => 16384,
            _ => 32768,
        };
        row(reason, 0)
    }

    // Multiple bits may be present on one rejected sample. The caller
    // has already checked eligibility and the full history via margin().
    fn watch_instability(&self) -> u64 {
        let n = RUN as usize;
        let mut work = [0u32; WINDOW];
        let mut arrivals = [0u32; RUN as usize];
        for (slot, &v) in work.iter_mut().zip(self.natural.iter().rev()) {
            *slot = v;
        }
        for (slot, &v) in arrivals.iter_mut().zip(self.between.iter().rev()) {
            *slot = v;
        }
        let short = super::ranked(&work[..n], 3);
        let long = super::ranked(&work, 14);
        let flags = [
            !(16_000..=45_000).contains(&self.interval_us),
            self.recent.iter().filter(|&&late| late).count() > super::FALL_LATES,
            self.recent.iter().rev().take(3).any(|&late| late),
            self.since_rise < 6,
            work[..n].iter().chain(&arrivals).any(|&v| {
                v == 0 || v > self.interval_us.saturating_add(self.interval_us / 3)
            }),
            work[..8].iter().filter(|&&v| v.saturating_add(GUARD) >= self.interval_us).count() >= 2,
            alternating(&work[..n]),
            alternating(&arrivals),
            short < long / 2 || short < EXPECTED,
        ];
        let mask = flags.into_iter().enumerate().fold(0u64, |mask, (i, set)| {
            mask | (u64::from(set) << (5 + i))
        });
        if mask == 0 { 32768 } else { mask }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn us(v: u64) -> Duration {
        Duration::from_micros(v)
    }
    fn fixture() -> Pacer {
        let natural = VecDeque::from([22500, 23200, 24000, 23600, 23000, 22600].repeat(4));
        Pacer {
            interval_us: 26_000,
            natural,
            between: VecDeque::from([25_700, 26_250, 26_000, 25_950, 26_100, 26_000]),
            recent: VecDeque::from([false; RECENT]),
            ..Pacer::default()
        }
    }

    fn request_at(
        p: &mut Pacer,
        budget: u32,
        interval: u32,
        wait: u64,
        native: u64,
        limit: u64,
    ) -> u64 {
        let now = Instant::now();
        p.target = Some(now + us(wait));
        let kept = p.reclaim_for(now, interval, us(wait), us(native), us(limit), budget);
        assert_eq!(p.target, Some(now + kept));
        p.reclaim.settled(now + kept);
        kept.as_micros() as u64
    }

    #[test]
    fn gate_watch_observes_current_reclaim_without_spending_or_banking_it() {
        let mut p = fixture();
        let now = Instant::now();
        p.target = Some(now + us(3000));
        let kept = p.reclaim_for(now, EXPECTED, us(3000), us(0), us(50000), 1350);
        let witness = |p: &Pacer| p.gate_reason(now, EXPECTED, now + kept, kept, kept, true);
        assert_eq!(witness(&p), [4, 26000, 125]);
        assert_eq!(witness(&p), [4, 26000, 125]);
        assert_eq!((p.reclaim.pending, p.reclaim.step), (p.target, 125));
        assert_eq!((p.reclaim.counts.samples, p.reclaim.counts.shifted), (1, 1));
        for (title, deadline, planned, visible) in [
            (16667, now + kept, kept, true),
            (EXPECTED, now + kept, kept + us(1), true),
            (EXPECTED, now + kept - us(1), kept, true),
            (EXPECTED, now + kept, kept, false),
        ] {
            assert_eq!(p.gate_reason(now, title, deadline, planned, kept, visible), [1, 26000, 0]);
        }
        p.presented(now + kept);
        assert_eq!(witness(&p), [1, 26000, 0]);
        assert_eq!(p.reclaim.counts.misses, 0);
    }

    #[test]
    fn gate_watch_exposes_coincident_guards_and_period_four() {
        let mut p = fixture();
        let t = Instant::now();
        let reason = |p: &Pacer| p.gate_reason(t, EXPECTED, t + us(2000), us(2000), us(2000), true)[0];
        p.target = Some(t + us(2000));
        p.natural = VecDeque::from([22_000, 22_000, 25_990, 22_000].repeat(6));
        p.between = VecDeque::from([26_000; 6]);
        assert_eq!(reason(&p), 1024);
        p.recent = VecDeque::from([true; RECENT]);
        p.since_rise = 1;
        p.between = VecDeque::from([25_000, 27_000].repeat(3));
        assert_eq!(reason(&p), 64 | 128 | 256 | 1024 | 4096);
        p.reclaim.watch_paused = true;
        assert_eq!(reason(&p), 2);
        assert_eq!(p.gate_reason(t, EXPECTED, t, us(0), us(0), true), [0, 26000, 0]);
    }

    #[test]
    fn reclaim_empty_or_clipped_holds_cannot_bank_later_steps() {
        let mut p = fixture();
        for _ in 0..5 {
            assert_eq!(request_at(&mut p, 2000, EXPECTED, 0, 0, 50000), 0);
        }
        assert_eq!(request_at(&mut p, 2000, EXPECTED, 3000, 0, 50000), 2875);
        assert_eq!(request_at(&mut p, 2000, EXPECTED, 300, 0, 50000), 250);
        assert_eq!(request_at(&mut p, 2000, EXPECTED, 3000, 0, 50000), 2825);
        p.natural = VecDeque::from([22000, 22000, 22000, 23990].repeat(6));
        p.between = VecDeque::from([24000, 25990, 22010, 24000, 24000, 25990]);
        p.interval_us = 24000;
        assert_eq!(margin(&p), Err(Denial::Unstable));
    }

    #[test]
    fn reclaim_late_and_lost_gates_suspend_actual_shifts() {
        for lost in [false, true] {
            let mut p = fixture();
            let t = Instant::now();
            p.target = Some(t + us(3000));
            let kept = p.reclaim_for(t, EXPECTED, us(3000), us(0), us(50000), 600);
            assert_eq!(kept, us(2875));
            if !lost {
                p.presented(t + kept + us(999));
            }
            for _ in 0..RUN {
                assert_eq!(request_at(&mut p, 600, EXPECTED, 3000, 0, 50000), 3000);
            }
            assert_eq!(request_at(&mut p, 600, EXPECTED, 3000, 0, 50000), 2875);
            assert_eq!(
                (p.reclaim.counts.lost, p.reclaim.counts.misses),
                (u32::from(lost), u32::from(!lost))
            );
            assert_eq!(p.reclaim.counts.suppressed, RUN);
        }
    }

    #[test]
    fn reclaim_abandoned_gate_survives_visibility_transitions() {
        let mut p = fixture();
        let now = Instant::now();
        p.target = Some(now + us(3400));
        assert_eq!(
            p.reclaim_for(now, EXPECTED, us(3400), us(0), us(50000), 600),
            us(3275)
        );
        p.reclaim.unavailable();
        p.reclaim.unavailable();
        assert_eq!((p.reclaim.counts.lost, p.reclaim.step), (1, 0));
        for _ in 0..RUN {
            assert_eq!(request_at(&mut p, 600, EXPECTED, 3400, 0, 50000), 3400);
        }
        assert_eq!(request_at(&mut p, 600, EXPECTED, 3400, 0, 50000), 3275);
    }

    #[test]
    fn reclaim_repeated_partial_holds_bound_the_ramp() {
        let mut p = fixture();
        p.natural = VecDeque::from([22000, 22000, 22000, 23600].repeat(6));
        p.between = VecDeque::from([24000, 25600, 22400, 24000, 24000, 25600]);
        p.interval_us = 24000;
        for i in 0..24 {
            let wanted = if i % 4 == 0 { 400 } else { 2000 };
            let kept = request_at(&mut p, 2000, EXPECTED, wanted, 0, 50000);
            assert!(wanted - kept <= 150);
            p.natural.rotate_right(1);
        }
    }

    #[test]
    fn reclaim_modes_require_isolation_and_explicit_values() {
        for v in ["0", "600", "1350", "2000"] {
            assert_eq!(request(Some(v), true), Some(v.parse().unwrap()));
            assert_eq!(request(Some(v), false), None);
        }
        for v in [
            None,
            Some("1"),
            Some("250"),
            Some("2001"),
            Some("+600"),
            Some(" 0"),
        ] {
            assert_eq!(request(v, true), None);
        }
    }

    #[test]
    fn reclaim_gradual_with_natural_variance_and_no_shadow_movement() {
        let mut p = fixture();
        assert!(!p.stable_for_trial());
        assert!(margin(&p).is_ok());
        for frame in 1..=25u64 {
            let value = request_at(&mut p, 1350, EXPECTED, 3400, 0, 50000);
            assert_eq!(3400 - value, (frame * 125).min(1350));
        }
        let c = &p.reclaim.counts;
        assert_eq!(
            (c.original, c.old_steady, c.planned, c.shifted),
            (25, 0, 25, 25)
        );
        assert_eq!(c.proposed_us, c.moved_us);
        for budget in [0, 600, 2000] {
            let mut p = fixture();
            for _ in 0..28 {
                let kept = request_at(&mut p, budget, EXPECTED, 3500, 0, 50000);
                assert!(kept >= 3500 - u64::from(budget));
                if budget == 0 {
                    assert_eq!(kept, 3500);
                }
            }
            assert_eq!(p.reclaim.counts.planned, 28);
            assert_eq!(p.reclaim.counts.shifted, if budget == 0 { 0 } else { 28 });
        }
    }

    #[test]
    fn reclaim_retains_native_wait_and_timeout_and_target_ownership() {
        for (title, native, limit, wanted) in [
            (16667, 0, 40000, 2400),
            (EXPECTED, 1, 40000, 2400),
            (EXPECTED, 200, 2400, 2400),
            (EXPECTED, 0, 2100, 2400),
            (EXPECTED, 0, 0, 2400),
            (EXPECTED, 0, 40000, 250),
            (EXPECTED, 0, 40000, 0),
        ] {
            let mut p = fixture();
            assert_eq!(
                request_at(&mut p, 2000, title, wanted, native, limit),
                wanted
            );
            assert_eq!(p.reclaim.counts.shifted, 0);
        }
        let mut p = fixture();
        let now = Instant::now();
        for target in [None, Some(now + us(6000))] {
            p.target = target;
            assert_eq!(
                p.reclaim_for(now, EXPECTED, us(4000), us(0), us(10000), 2000),
                us(4000)
            );
            assert_eq!(p.target, target);
        }
        let mut p = fixture();
        assert_eq!(request_at(&mut p, 2000, EXPECTED, 300, 0, 10000), 250);
    }

    #[test]
    fn reclaim_backs_off_on_instability_and_a_scene_change() {
        for mode in 0..10 {
            let mut p = fixture();
            assert!(request_at(&mut p, 600, EXPECTED, 4000, 0, 50000) < 4000);
            match mode {
                0 => p.natural = VecDeque::from([14000, 27000].repeat(12)),
                1 => p.between = VecDeque::from([17000, 33000, 17000, 33000, 17000, 33000]),
                2 => p.since_rise = 0,
                3 => {
                    p.recent.pop_back();
                }
                4 => *p.recent.back_mut().unwrap() = true,
                5 => {
                    p.natural.pop_front();
                }
                6 => p.natural = VecDeque::from([25800; WINDOW]),
                7 => p.natural = VecDeque::from([6600; WINDOW]),
                8 => *p.between.back_mut().unwrap() = 48000,
                _ => p.stop(),
            }
            assert_eq!(request_at(&mut p, 600, EXPECTED, 4000, 0, 50000), 4000);
            assert_eq!(p.reclaim.step, 0);
            assert_eq!(p.reclaim.counts.shifted, 1);
        }
    }

    #[test]
    fn reclaim_subguard_holds_keep_their_exact_deadline_and_reset_the_ramp() {
        for budget in [600, 1350, 2000] {
            for request in [0, 1, 49, 125, 249, 250] {
                let mut p = fixture();
                assert_eq!(request_at(&mut p, budget, EXPECTED, 3000, 0, 50000), 2875);
                assert_eq!(
                    request_at(&mut p, budget, EXPECTED, request, 0, 50000),
                    request
                );
                assert_eq!(p.reclaim.step, 0);
                assert_eq!(p.reclaim.counts.shifted, 1);
                assert_eq!(request_at(&mut p, budget, EXPECTED, 3000, 0, 50000), 2875);
            }
        }
    }

    #[test]
    fn reclaim_release_and_gate_anchor_once_and_forget_after_hitch() {
        let mut p = fixture();
        let mut t = Instant::now();
        p.anchor = Some(t);
        let mut narrow = 0;
        for i in 0..12 {
            let now = t + us(23_000);
            let wait = p.arrived(now, EXPECTED).unwrap();
            let kept = p.reclaim_for(now, EXPECTED, wait, us(0), us(50_000), 600);
            // The base pacer shortens its *own* interval on steady
            // arrivals. When it requests less than the guard, preserve
            // that request exactly. Never add a delay to meet a floor.
            if wait <= us(250) {
                narrow += 1;
                assert_eq!(kept, wait, "step {i} with an already short hold");
            } else {
                assert!(kept <= wait && kept >= us(250));
            }
            assert!(wait - kept <= us(600));
            t = now + kept;
            assert_eq!(p.target, Some(t));
            if i % 2 == 0 {
                p.released(t);
            } else {
                p.presented(t);
            }
            assert_eq!((p.anchor, p.target), (Some(t), None));
        }
        assert!(narrow > 0, "the base pacer must reach a short hold");
        assert!(p.reclaim.counts.shifted > 6);
        assert_eq!(p.arrived(t + us(300_000), EXPECTED), None);
        assert_eq!((p.reclaim.step, p.target), (0, None));
        assert_eq!(margin(&p), Err(Denial::Warming));
    }
}
