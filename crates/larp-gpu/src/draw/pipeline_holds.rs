//! A positive hint for two monotone sets of one host list.
//! It never identifies a pipeline to bind or owns a COM object.

use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Admission {
    Off,
    Eager,
    Repeat,
}

fn select(value: Option<&str>, no_mods: Option<&str>, joint: bool) -> Admission {
    match (value, no_mods, joint) {
        (Some("eager"), Some("1"), false) => Admission::Eager,
        (Some("repeat"), Some("1"), false) => Admission::Repeat,
        _ => Admission::Off,
    }
}

pub(super) struct Recent {
    mode: Admission,
    used: bool,
    // Two full identities per bucket. A collision only causes a missed hint.
    ids: [[usize; 2]; 16],
}

impl Default for Recent {
    fn default() -> Self {
        static MODE: OnceLock<Admission> = OnceLock::new();
        let mode = *MODE.get_or_init(|| {
            let Ok(value) = std::env::var("LARP_PSO_HOLD_REUSE") else { return Admission::Off };
            select(
                Some(&value),
                std::env::var("LARP_NO_MODS").ok().as_deref(),
                std::env::var_os("VODKA_TEST_JOINT").is_some(),
            )
        });
        Self::new(mode)
    }
}

impl Recent {
    fn new(mode: Admission) -> Self {
        Self { mode, used: false, ids: [[0; 2]; 16] }
    }

    // Aligned objects tend to have the same low bits.
    #[inline]
    fn bucket(id: usize) -> usize {
        ((id as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 60) as usize
    }

    #[inline]
    pub(super) fn contains(&self, id: usize) -> bool {
        if !self.used || id == 0 {
            return false;
        }
        let [a, b] = self.ids[Self::bucket(id)];
        id == a || id == b
    }

    /// Only after the two ordinary set insertions for the same base PSO.
    #[inline]
    pub(super) fn recorded(&mut self, id: usize, first_name: bool) {
        if self.mode == Admission::Off || (first_name && self.mode == Admission::Repeat) || id == 0 {
            return;
        }
        let pair = &mut self.ids[Self::bucket(id)];
        *pair = [id, pair[0]];
        self.used = true;
    }

    /// Clear when either backing set is cleared. Flushing buffered holds
    /// to the host list leaves both sets and the actual holds intact.
    #[inline]
    pub(super) fn clear(&mut self) {
        if self.used {
            self.ids.fill([0; 2]);
            self.used = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::FastSet;

    #[test]
    fn only_explicit_unmodified_independent_trials() {
        for (raw, expected) in [("eager", Admission::Eager), ("repeat", Admission::Repeat)] {
            assert_eq!(select(Some(raw), Some("1"), false), expected);
            for mods in [None, Some("0"), Some("yes")] {
                assert_eq!(select(Some(raw), mods, false), Admission::Off);
            }
            assert_eq!(select(Some(raw), Some("1"), true), Admission::Off);
        }
        for raw in [None, Some(""), Some("0"), Some("on"), Some("REPEAT")] {
            assert_eq!(select(raw, Some("1"), false), Admission::Off);
        }
    }

    #[test]
    fn cold_streams_stay_empty_and_collisions_require_full_identity() {
        let mut recent = Recent::new(Admission::Repeat);
        for id in 1..1024 {
            recent.recorded(id * 4096, true);
        }
        assert!(!recent.used);
        let keys: Vec<_> = (1..1024usize).map(|i| i * 4096)
            .filter(|&id| Recent::bucket(id) == 0).take(3).collect();
        let [a, b, c] = <[usize; 3]>::try_from(keys).unwrap();
        recent.recorded(a, false);
        recent.recorded(b, false);
        assert!(recent.contains(a) && recent.contains(b));
        assert!(!recent.contains(0) && !recent.contains(c));
        recent.recorded(c, false);
        assert!(!recent.contains(a) && recent.contains(b) && recent.contains(c));
        recent.clear();
        assert!(!recent.contains(b) && !recent.contains(c));
    }

    #[test]
    fn ordinary_reads_and_com_holds_are_unchanged_across_mixed_bindings() {
        for mode in [Admission::Off, Admission::Eager, Admission::Repeat] {
            let mut recent = Recent::new(mode);
            let mut notes = FastSet::default();
            let mut holds = FastSet::default();
            let mut control_notes = FastSet::default();
            let mut control_holds = FastSet::default();
            let mut skipped = 0;
            for list in 0..8 {
                for turn in 0..2048usize {
                    let id = ((turn % 7 + 1) << (if turn % 11 == 0 { 32 } else { 12 })) | 16;
                    // Some variant paths only note a pipeline and keep its
                    // object directly on the list. Roots only use the hold set.
                    let root = turn % 13 == 0;
                    let raw = !root && turn % 17 == 0;
                    let ordinary = !root && !raw && turn % 5 != 0;
                    let expected = (!root && control_notes.insert(id), !raw && control_holds.insert(id));
                    let actual = if ordinary && recent.contains(id) {
                        skipped += 1;
                        (false, false)
                    } else {
                        let first = !root && notes.insert(id);
                        let new_hold = !raw && holds.insert(id);
                        if ordinary {
                            recent.recorded(id, first);
                        }
                        (first, new_hold)
                    };
                    assert_eq!(actual, expected, "{mode:?} list {list}, bind {turn}");
                }
                assert_eq!(notes, control_notes);
                assert_eq!(holds, control_holds);
                notes.clear();
                holds.clear();
                control_notes.clear();
                control_holds.clear();
                recent.clear();
            }
            assert_eq!(skipped != 0, mode != Admission::Off);
        }
    }

    #[test]
    fn real_state_invalidates_on_list_change_and_recording_reset() {
        let mut s = Box::<super::super::State>::default();
        s.pipeline_holds = Recent::new(Admission::Repeat);
        for list in [1, 2, 1] {
            s.select_kept_list(list);
            assert!(!s.pipeline_holds.contains(0x1234));
            assert!(s.noted_pipelines.insert(0x1234));
            assert!(s.kept_ptrs.insert(0x1234));
            s.pipeline_holds.recorded(0x1234, false);
            s.select_kept_list(list);
            assert!(s.pipeline_holds.contains(0x1234));
        }
        s.reset(std::ptr::null());
        assert!(!s.pipeline_holds.contains(0x1234));
        assert!(s.noted_pipelines.is_empty() && s.kept_ptrs.is_empty());
    }
}
