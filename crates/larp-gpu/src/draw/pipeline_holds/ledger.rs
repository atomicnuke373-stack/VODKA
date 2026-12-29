//! Track the two independent bits of per-list state with one entry.
//! The byte array covers a complete native address without padding
//! between it and the bit mask. Hash exactly the original usize.

use super::super::{HostList, State};
use super::{Admission, Recent};
use crate::host::{FastMap, Reuse};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use windows::core::IUnknown;

#[derive(Clone, Copy, Eq, PartialEq)]
struct Address([u8; std::mem::size_of::<usize>()]);

impl Hash for Address {
    fn hash<H: Hasher>(&self, hasher: &mut H) {
        usize::from_ne_bytes(self.0).hash(hasher);
    }
}

#[derive(Default)]
pub(super) struct Records(FastMap<Address, u8>);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Added {
    name: bool,
    hold: bool,
}

const NOTED: u8 = 1;
const HELD: u8 = 2;

impl Records {
    #[inline]
    fn record(&mut self, id: usize, name: bool, hold: bool) -> Added {
        debug_assert!(name || hold);
        let bits = u8::from(name) | (u8::from(hold) << 1);
        let seen = self.0.entry(Address(id.to_ne_bytes())).or_default();
        let add = bits & !*seen;
        if add != 0 {
            *seen |= bits;
        }
        Added { name: add & NOTED != 0, hold: add & HELD != 0 }
    }

    #[inline]
    fn has(&self, id: usize, flag: u8) -> bool {
        self.0.get(&Address(id.to_ne_bytes())).is_some_and(|&f| f & flag != 0)
    }

    pub(super) fn clear(&mut self) {
        self.0.reuse();
    }
}

impl Recent {
    #[inline]
    pub(in crate::draw) fn fused(&self) -> bool {
        self.mode == Admission::Fused
    }
}

impl State {
    // With diagnostics, consult the independent sets even for a repeated
    // lookup. Use their answers for actual lifetime and naming decisions.
    #[inline]
    fn record_binding(&mut self, id: usize, name: bool, hold: bool) -> Added {
        let add = self.pipeline_holds.records.record(id, name, hold);
        #[cfg(feature = "diagnostics")]
        {
            use crate::trial_counts as counts;
            let expected = Added {
                name: name && self.noted_pipelines.insert(id),
                hold: hold && self.kept_ptrs.insert(id),
            };
            if add != expected {
                counts::PH_MISMATCH.add(1);
            }
            if name && hold {
                counts::PH_DUAL.add(1);
                if expected.name && expected.hold {
                    counts::PH_FRESH.add(1);
                } else if expected.name || expected.hold {
                    counts::PH_UPGRADE.add(1);
                }
            } else if name {
                counts::PH_DIRECT.add(1);
            } else {
                counts::PH_ROOT.add(1);
            }
            return expected;
        }
        #[cfg(not(feature = "diagnostics"))]
        add
    }

    #[inline]
    pub(in crate::draw) fn recorded_hold(&self, id: usize) -> bool {
        let held = self.pipeline_holds.records.has(id, HELD);
        #[cfg(feature = "diagnostics")]
        {
            let expected = self.kept_ptrs.contains(&id);
            if held != expected { crate::trial_counts::PH_MISMATCH.add(1); }
            return expected;
        }
        #[cfg(not(feature = "diagnostics"))]
        held
    }

    #[inline]
    pub(in crate::draw) fn recorded_name(&self, id: usize) -> bool {
        let noted = self.pipeline_holds.records.has(id, NOTED);
        #[cfg(feature = "diagnostics")]
        {
            let expected = self.noted_pipelines.contains(&id);
            if noted != expected { crate::trial_counts::PH_MISMATCH.add(1); }
            return expected;
        }
        #[cfg(not(feature = "diagnostics"))]
        noted
    }

    #[cfg(feature = "diagnostics")]
    #[inline]
    pub(in crate::draw) fn confirm_record_hint(&self, id: usize, name: bool) -> bool {
        // This must run in optimized diagnostic builds too. Stale hints
        // fall through to the independently checked insertion path.
        if !self.fused_records() { return true; }
        if self.recorded_hold(id) && (!name || self.recorded_name(id)) {
            return true;
        }
        crate::trial_counts::PH_MISMATCH.add(1);
        false
    }

    #[inline]
    pub(in crate::draw) fn record_root(&mut self, list: &HostList, id: usize, unk: &IUnknown) {
        if self.record_binding(id, false, true).hold {
            self.queue_unk(list, id, unk);
        }
    }

    #[inline]
    pub(in crate::draw) fn record_pipeline(
        &mut self, list: &HostList, id: usize, name: &Arc<str>, unk: Option<&IUnknown>,
    ) -> bool {
        let add = self.record_binding(id, true, unk.is_some());
        if add.name {
            list.used_pipeline(name);
        }
        // A raw variant has a direct list hold. Never infer a buffered
        // reference from its name. A later cached owner must still queue.
        if add.hold && let Some(unk) = unk {
            self.queue_unk(list, id, unk);
        }

        add.name
    }
}

// Reuse the existing WARP host fixture. Three distinct buffer interfaces
// stand in for the two pipeline objects and the root. The test covers COM
// retention, names and list resets. It doesn't issue any rendering calls.
#[cfg(all(test, windows))]
impl State {
    pub(crate) fn check_pipeline_records(
        &mut self, list: &HostList, objects: &[windows::Win32::Graphics::Direct3D12::ID3D12Resource; 3],
    ) {
        use windows::core::Interface;
        assert!(self.fused_records());
        self.select_kept_list(list.id());
        let [root, base, raw] = objects;
        let r = root.as_raw() as usize;
        let p = base.as_raw() as usize;
        let v = raw.as_raw() as usize;
        let root_owner = root.cast::<IUnknown>().unwrap();
        let base_owner = base.cast::<IUnknown>().unwrap();
        let raw_owner = raw.cast::<IUnknown>().unwrap();
        let name: Arc<str> = "fixture pipeline".into();
        let variant: Arc<str> = "fixture alternative".into();
        for id in [r, p, v] {
            assert!(!self.held_object(id) && !self.named_pipeline(id));
        }
        self.record_root(list, r, &root_owner);
        self.record_root(list, r, &root_owner);
        assert!(self.record_pipeline(list, p, &name, Some(&base_owner)));
        self.retain_variant(list, p, &name, &base_owner);
        assert!(self.record_pipeline(list, v, &variant, None));
        list.keep(raw);
        assert!(self.named_pipeline(v) && !self.held_object(v));
        assert!(self.held_object(r) && !self.named_pipeline(r));
        assert!(self.held_object(p) && self.named_pipeline(p));
        assert_eq!(self.kept_unk.len(), 2);
        assert!(!list.kept_for_test(root) && !list.kept_for_test(base) && list.kept_for_test(raw));
        self.flush_kept(list);
        assert!(self.kept_unk.is_empty());
        assert!(objects.iter().all(|o| list.kept_for_test(o)));
        self.retain_variant(list, v, &variant, &raw_owner);
        self.retain_variant(list, v, &variant, &raw_owner);
        assert!(self.held_object(v));
        assert_eq!(self.kept_unk.len(), 1);
        self.flush_kept(list);
        self.flush_kept(list);
        assert!(!self.record_pipeline(list, p, &name, Some(&base_owner)));
        assert!(self.kept_unk.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::FastSet;

    fn recording() -> Box<State> {
        let mut state = Box::<State>::default();
        state.pipeline_holds = Recent::new(Admission::Fused);
        state
    }

    #[test]
    fn exact_address_keys_keep_all_bits_and_hash_the_native_value() {
        use std::hash::BuildHasher;
        assert_eq!(std::mem::size_of::<(Address, u8)>(), std::mem::size_of::<usize>() + 1);
        let mut r = Records::default();
        let hash = crate::host::FastHash::default();
        let values = [0, 1, 2, 3, 4, 4096, 4097, (1usize << (usize::BITS - 1)) | 1, usize::MAX];
        for id in values {
            assert_eq!(hash.hash_one(id), hash.hash_one(Address(id.to_ne_bytes())));
            assert_eq!(r.record(id, true, true), Added { name: true, hold: true });
        }
        assert_eq!(r.0.len(), values.len());
        assert!(values.into_iter().all(|id| r.has(id, HELD) && r.has(id, NOTED)));
    }

    #[test]
    fn one_bit_never_implies_the_other_even_when_an_address_changes_role() {
        for first in [HELD, NOTED, HELD | NOTED] {
            for second in [HELD, NOTED, HELD | NOTED] {
                let mut r = Records::default();
                let call = |r: &mut Records, bits: u8| r.record(17, bits & NOTED != 0, bits & HELD != 0);
                assert_eq!(call(&mut r, first), Added { name: first & NOTED != 0, hold: first & HELD != 0 });
                assert_eq!(call(&mut r, second), Added {
                    name: second & !first & NOTED != 0, hold: second & !first & HELD != 0,
                });
                assert_eq!(call(&mut r, first), Added { name: false, hold: false });
                assert_eq!(call(&mut r, second), Added { name: false, hold: false });
                assert_eq!(r.has(17, HELD), (first | second) & HELD != 0);
                assert_eq!(r.has(17, NOTED), (first | second) & NOTED != 0);
                r.clear();
                assert!(!r.has(17, HELD) && !r.has(17, NOTED));
            }
        }
    }

    #[test]
    fn merged_switches_preserve_order_lifetime_and_variant_exceptions() {
        let mut state = recording();
        let mut names = FastSet::default();
        let mut holds = FastSet::default();
        let mut hits = 0;
        for list in 1..=12 {
            state.select_kept_list(list);
            names.clear();
            holds.clear();
            for i in 0..2048usize {
                let id = (1 + ((i ^ (i / 7)) % 37)) << 12;
                let root = i % 11 == 0;
                let raw = !root && i % 13 == 0;
                let base = !raw && !root && i % 7 != 0;
                let expected = Added { name: !root && names.insert(id), hold: !raw && holds.insert(id) };
                let recent = &state.pipeline_holds;
                let got = if (base && recent.contains(id)) || (root && recent.has_root(id)) {
                    hits += 1;
                    Added { name: false, hold: false }
                } else {
                    let recorded = state.record_binding(id, !root, !raw);
                    if base { state.pipeline_holds.recorded(id, recorded.name); }
                    if root { state.pipeline_holds.recorded_root(id); }
                    recorded
                };
                assert_eq!(got, expected, "list {list} item {i}");
                assert_eq!(state.held_object(id), holds.contains(&id));
                assert_eq!(state.named_pipeline(id), names.contains(&id));
            }
        }
        assert!(hits > 0);
    }

    #[test]
    fn selecting_a_new_list_and_recording_reset_forget_all_proofs() {
        let mut state = recording();
        for list in [1, 2, 1] {
            state.select_kept_list(list);
            assert!(!state.held_object(77) && !state.named_pipeline(77));
            #[cfg(feature = "diagnostics")]
            assert!(!state.confirm_record_hint(77, true));
            assert!(!state.pipeline_holds.has_root(99) && !state.pipeline_holds.contains(77));
            assert!(state.record_binding(77, true, true).hold);
            state.pipeline_holds.recorded(77, false);
            state.record_binding(99, false, true);
            state.pipeline_holds.recorded_root(99);
            state.select_kept_list(list);
            assert!(state.held_object(77) && state.named_pipeline(77));
            #[cfg(feature = "diagnostics")]
            {
                assert!(state.confirm_record_hint(77, true));
                assert!(state.confirm_record_hint(99, false));
                assert!(!state.confirm_record_hint(99, true));
            }
            assert!(state.pipeline_holds.has_root(99) && state.pipeline_holds.contains(77));
        }
        state.reset(std::ptr::null());
        assert!(!state.held_object(77) && !state.named_pipeline(77) && !state.held_object(99));
    }

    #[test]
    fn normal_scratch_is_reused_but_an_oversized_map_is_released() {
        let mut r = Records::default();
        for id in 0..31 {
            r.record(id, true, true);
        }
        let small = r.0.capacity();
        r.clear();
        assert_eq!(r.0.capacity(), small);
        let limit = crate::host::KEEP_BYTES / std::mem::size_of::<(Address, u8)>();
        r.0.reserve(limit + 1);
        r.record(2, true, true);
        r.clear();
        assert_eq!(r.0.capacity(), 0);
        assert!(!r.has(2, HELD));
    }
}
