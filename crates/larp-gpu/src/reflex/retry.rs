// Private trial for brief pauses in driver sleep. Observe only actual
// transitions, even when a change of mode races a driver's call. This
// module neither requests a mode nor delays resuming sleep.
use super::{CALM_FRAMES, Change, Frames, Keeps, Watch};
use std::sync::OnceLock;

const FLAG: &str = "VODKA_TEST_CAP_RETRY";
const FLOOR: u32 = CALM_FRAMES * 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Policy {
    Observe,
    Short,
}

fn decode(value: &str, isolated: bool) -> Option<Policy> {
    match (value, isolated) {
        ("observe", true) => Some(Policy::Observe),
        ("short", true) => Some(Policy::Short),
        _ => None,
    }
}

pub(super) fn policy() -> Option<Policy> {
    if crate::joint::rendering() {
        return Some(Policy::Short);
    }
    static POLICY: OnceLock<Option<Policy>> = OnceLock::new();
    *POLICY.get_or_init(|| {
        let request = std::env::var(FLAG).ok()?;
        let isolated = [
            ("VODKA_TEST_FOLLOW_PRIMARY", "1"),
            ("LARP_LOG_FRAME_INTERVALS", "1"),
            ("LARP_RESOLUTION", "3440x1440"),
            ("LARP_RT", "hardware"),
            ("LARP_NO_MODS", "1"),
            ("LARP_WINDOW_MEMORY", "0"),
            ("LARP_EVIDENCE_TELEMETRY", "1"),
        ]
        .iter()
        .all(|(key, value)| std::env::var(key).as_deref() == Ok(*value))
            && !std::env::vars_os().any(|(key, _)| {
                let k = key.to_string_lossy().to_ascii_uppercase();
                k.starts_with("VODKA_TEST_") && k != FLAG && k != "VODKA_TEST_FOLLOW_PRIMARY"
            })
            && [
                "LARP_REFLEX_CPU_SLEEP",
                "LARP_FRAME_PACING",
                "LARP_PRESENT_GATE",
                "LARP_CARD_TIMES",
                "LARP_CAPTURE_FRAMES",
                "LARP_CAPTURE_SCENE",
                "LARP_RECORD",
                "LARP_HITCH_MS",
                "LARP_ONE_QUEUE",
                "LARP_FRAME_WAITABLE_TIMER",
            ]
            .iter()
            .all(|k| std::env::var_os(k).is_none());
        let mode = decode(&request, isolated)?;
        tracing::info!(?mode, "Reflex trial: cap retry");
        Some(mode)
    })
}

/// A success on the frame that requested a mode change. A tick may
/// win the race to make the change. Leave that case unclassified.
pub(super) fn accepted(frames: &Frames, was_paused: bool) -> Option<(u64, bool)> {
    (frames.active && frames.paused != was_paused && frames.stamp.generation != 0)
        .then_some((frames.stamp.generation, frames.paused))
}

/// Apply a floor only after a confirmed pause and resume in this generation.
/// Count the presentation that ended the pause. Never feed the result into
/// the GPU-load penalty. A new stretch or normal easing clears this floor.
pub(super) fn record(
    watch: &mut Watch,
    policy: Policy,
    before: Option<u32>,
    change: Change,
    confirmed: Option<(u64, bool)>,
) -> Option<(u32, u32, u32)> {
    let agree =
        confirmed == Some((watch.generation, change == Change::Begins)) && watch.generation != 0;
    let bound = &mut watch.bound;
    if change == Change::Begins {
        bound.retry_entered = agree && bound.without == Some(0);
        return None;
    }
    let entered = std::mem::take(&mut bound.retry_entered);
    if !agree || !entered || change != Change::Ends(Keeps::Cap) || bound.without.is_some() {
        return None;
    }
    let elapsed = before?.saturating_add(1);
    if elapsed >= CALM_FRAMES {
        return None;
    }
    let normal = bound.need;
    if policy == Policy::Short {
        bound.retry_floor = FLOOR;
    }
    Some((elapsed, normal, bound.required()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_accepts_only_explicit_isolated_policies() {
        assert_eq!(decode("short", true), Some(Policy::Short));
        assert_eq!(decode("observe", true), Some(Policy::Observe));
        for value in ["observe", "short"] {
            assert_eq!(decode(value, false), None);
        }
        for value in ["", "1", " short", "always", "SHORT"] {
            assert_eq!(decode(value, true), None);
        }
    }
}
