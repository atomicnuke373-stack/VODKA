//! Positive hints for per-list names and holds, optionally stored together.
//! It never identifies a pipeline to bind or owns a COM object.

use std::sync::OnceLock;

mod ledger;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Admission {
    Off,
    Eager,
    Repeat,
    Paired,
    Roots,
    Combined,
    Fused,
}

fn select(value: Option<&str>, no_mods: Option<&str>, joint: bool) -> Admission {
    match (value, no_mods, joint) {
        (Some("eager"), Some("1"), false) => Admission::Eager,
        (Some("repeat"), Some("1"), false) => Admission::Repeat,
        (Some("paired"), Some("1"), false) => Admission::Paired,
        (Some("roots"), Some("1"), false) => Admission::Roots,
        (Some("combined"), Some("1"), false) => Admission::Combined,
        (Some("fused"), Some("1"), false) => Admission::Fused,
        _ => Admission::Off,
    }
}

pub(super) struct Recent {
    mode: Admission,
    records: ledger::Records,
    used: bool,
    // Two full identities per bucket. A collision only causes a missed hint.
    ids: [[usize; 2]; 16],
    // Conservative exceptions to the pairing of a noted name and a
    // kept pointer. A set bit always requires the ordinary lookup.
    exceptions: u64,
    roots: [usize; 4],
    next_root: u8,
}

impl Default for Recent {
    fn default() -> Self {
        static MODE: OnceLock<Admission> = OnceLock::new();
        let mode = *MODE.get_or_init(|| {
            let Ok(value) = crate::trial_env::var("LARP_PSO_HOLD_REUSE") else { return Admission::Off };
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
        Self { mode, records: ledger::Records::default(), used: false, ids: [[0; 2]; 16], exceptions: 0, roots: [0; 4], next_root: 0 }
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

    #[inline]
    fn exception(id: usize) -> u64 {
        1u64 << ((id as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58)
    }

    /// A raw variant may put the COM reference directly on the list
    /// without recording its pointer in the hold set. Mark all non-base
    /// first notes from bind_selected, including missing interfaces.
    #[inline]
    pub(super) fn separate(&mut self, id: usize) {
        if matches!(self.mode, Admission::Paired | Admission::Combined) {
            self.exceptions |= Self::exception(id);
        }
    }

    /// A duplicate name implies a prior hold-set insertion unless the
    /// original note could have been separate. Alternative draw paths
    /// always call keep_unk after noting the pipeline. A collision just
    /// loses a shortcut for the rest of this host list.
    #[inline]
    pub(super) fn paired(&self, id: usize, first_name: bool) -> bool {
        !first_name && id != 0
            && matches!(self.mode, Admission::Paired | Admission::Combined)
            && (self.exceptions == 0 || self.exceptions & Self::exception(id) == 0)
    }

    #[inline]
    pub(super) fn has_root(&self, id: usize) -> bool {
        matches!(self.mode, Admission::Roots | Admission::Combined | Admission::Fused) && id != 0 && self.roots.contains(&id)
    }

    #[inline]
    pub(super) fn recorded_root(&mut self, id: usize) {
        if matches!(self.mode, Admission::Roots | Admission::Combined | Admission::Fused) && id != 0 {
            self.roots[self.next_root as usize] = id;
            self.next_root = (self.next_root + 1) & 3;
        }
    }

    /// Only with both sets populated for this base PSO and host list.
    #[inline]
    pub(super) fn recorded(&mut self, id: usize, first_name: bool) {
        if self.mode == Admission::Off || (first_name && self.mode != Admission::Eager) || id == 0 {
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
        if self.fused() { self.records.clear(); }
        self.exceptions = 0;
        if matches!(self.mode, Admission::Roots | Admission::Combined | Admission::Fused) {
            self.roots = [0; 4];
            self.next_root = 0;
        }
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
        for (raw, expected) in [
            ("eager", Admission::Eager), ("repeat", Admission::Repeat),
            ("paired", Admission::Paired), ("roots", Admission::Roots), ("combined", Admission::Combined),
            ("fused", Admission::Fused),
        ] {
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
        for mode in [
            Admission::Off, Admission::Eager, Admission::Repeat,
            Admission::Paired, Admission::Roots, Admission::Combined,
        ] {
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
                        if first && !ordinary {
                            recent.separate(id);
                        }
                        let covered = (ordinary && recent.paired(id, first)) || (root && recent.has_root(id));
                        if covered {
                            assert!(holds.contains(&id));
                        }
                        let new_hold = !raw && !covered && holds.insert(id);
                        if root && !covered {
                            recent.recorded_root(id);
                        }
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
        s.pipeline_holds = Recent::new(Admission::Combined);
        for list in [1, 2, 1] {
            s.select_kept_list(list);
            assert!(!s.pipeline_holds.contains(0x1234));
            assert!(!s.pipeline_holds.has_root(0x9876));
            assert_eq!(s.pipeline_holds.exceptions, 0);
            s.pipeline_holds.separate(0x5555);
            s.pipeline_holds.recorded_root(0x9876);
            assert!(s.noted_pipelines.insert(0x1234));
            assert!(s.kept_ptrs.insert(0x1234));
            s.pipeline_holds.recorded(0x1234, false);
            s.select_kept_list(list);
            assert!(s.pipeline_holds.contains(0x1234));
            assert!(s.pipeline_holds.has_root(0x9876));
            assert!(!s.pipeline_holds.paired(0x5555, false));
        }
        s.reset(std::ptr::null());
        assert!(!s.pipeline_holds.contains(0x1234));
        assert!(!s.pipeline_holds.has_root(0x9876));
        assert_eq!(s.pipeline_holds.exceptions, 0);
        assert!(s.noted_pipelines.is_empty() && s.kept_ptrs.is_empty());
    }

    #[test]
    fn separate_notes_can_only_disable_the_paired_lookup() {
        let mut recent = Recent::new(Admission::Paired);
        let id = 0x1000;
        let same = (2..2048).map(|n| n * 4096).find(|&key| Recent::exception(key) == Recent::exception(id)).unwrap();
        let other = (2..2048).map(|n| n * 4096).find(|&key| Recent::exception(key) != Recent::exception(id)).unwrap();
        assert!(!recent.paired(id, true) && !recent.paired(0, false));
        recent.separate(id);
        assert!(!recent.paired(id, false) && !recent.paired(same, false));
        assert!(recent.paired(other, false));
        for key in 1..16384 {
            recent.separate(key);
        }
        assert_eq!(recent.exceptions, u64::MAX);
        assert!(!recent.paired(other, false));
        recent.clear();
        assert_eq!(recent.exceptions, 0);
        assert!(recent.paired(other, false));
        assert!(!Recent::new(Admission::Roots).paired(other, false));
    }

    #[test]
    fn recent_roots_preserve_high_bits_and_never_imply_a_pipeline_hold() {
        let mut recent = Recent::new(Admission::Roots);
        for id in [1usize, 2, 3, 4] {
            let key = (id << 32) | 64;
            assert!(!recent.has_root(key));
            recent.recorded_root(key);
            assert!(recent.has_root(key));
            assert!(!recent.contains(key));
        }
        assert!(!recent.has_root(0) && !recent.has_root(64));
        recent.recorded_root(64);
        assert!(!recent.has_root((1usize << 32) | 64));
        assert!(recent.has_root((2usize << 32) | 64));
        recent.clear();
        assert!(!recent.has_root(64) && recent.next_root == 0);
        let mut other = Recent::new(Admission::Paired);
        other.recorded_root(64);
        assert!(!other.has_root(64));
    }
}
