//! Keep the first owning reference to each upload or scratch buffer.
//! Both tables live on a single submission. Source and output holds never mix.

use super::FastSet;
use std::sync::OnceLock;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Mode {
    early: bool,
    inline: bool,
    pub(super) transfer: bool,
    pub(super) release: super::release_steps::Mode,
    omit: bool,
}

fn select(raw: Option<&str>, allowed: impl FnOnce() -> bool) -> Mode {
    let mut mode = Mode::default();
    match raw {
        Some("refs") => mode.early = true,
        Some("small") => { mode.early = true; mode.inline = true; }
        Some("move") => mode.transfer = true,
        Some("widths") => mode.omit = true,
        Some("combined" | "staged" | "busy") => {
            use super::release_steps::Mode as Release;
            let release = match raw {
                Some("staged") => Release::Staged,
                Some("busy") => Release::Busy,
                _ => Release::Off,
            };
            mode = Mode { early: true, inline: true, transfer: true, omit: true, release };
        }
        _ => return Mode::default(),
    }
    if allowed() { mode } else { Mode::default() }
}

pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| select(crate::trial_env::var("LARP_UPLOAD_HOLDS").ok().as_deref(), || {
        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine()
            && std::env::var("LARP_NO_MODS").as_deref() == Ok("1")
            && std::env::var("LARP_RT").as_deref() == Ok("hardware")
            && std::env::var_os("VODKA_TEST_JOINT").is_none()
            && !crate::joint::active()
    }))
}

impl Mode {
    // Only the local, unused width sum in the upload grouping pass.
    // The retire/reaper path still inspects the actual resource descriptor.
    #[inline]
    pub(super) fn width(self, read: impl FnOnce() -> usize) -> usize {
        if self.omit {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::UH_QUERIES.add(1);
            0
        } else {
            read()
        }
    }
}

#[derive(Default)]
struct Keys {
    first: [usize; 4],
    used: usize,
    more: Option<FastSet<usize>>,
}

impl Keys {
    fn admit(&mut self, key: usize, inline: bool) -> bool {
        if let Some(seen) = &mut self.more { return seen.insert(key); }
        if inline {
            if self.first[..self.used].contains(&key) { return false; }
            if self.used < self.first.len() {
                self.first[self.used] = key;
                self.used += 1;
                return true;
            }
        }
        // The first spill includes the whole prefix so a later reference
        // to any of those keys can never become a new first occurrence.
        let mut seen = FastSet::default();
        seen.reserve(self.used + 1);
        seen.extend(self.first[..self.used].iter().copied());
        let new = seen.insert(key);
        self.more = Some(seen);
        new
    }
}

pub(super) struct Batch<T> {
    mode: Mode,
    values: Vec<T>,
    keys: Keys,
    #[cfg(feature = "diagnostics")]
    scratch: bool,
    #[cfg(feature = "diagnostics")]
    control: FastSet<usize>,
}

impl<T> Batch<T> {
    pub(super) fn new(mode: Mode, _scratch: bool) -> Self {
        Self {
            mode, values: Vec::new(), keys: Keys::default(),
            #[cfg(feature = "diagnostics")]
            scratch: _scratch,
            #[cfg(feature = "diagnostics")]
            control: FastSet::default(),
        }
    }

    // The original operations still own every resource. Only clone on the
    // first occurrence, including a scratch hold paired with its output.
    #[inline]
    pub(super) fn push_with(&mut self, key: usize, make: impl FnOnce() -> T) {
        if self.mode.early {
            let first = self.keys.admit(key, self.mode.inline);
            #[cfg(feature = "diagnostics")]
            let first = {
                use crate::trial_counts as c;
                let expected = self.control.insert(key);
                if first != expected { c::UH_MISMATCH.add(1); }
                if self.mode.inline && self.keys.more.is_none() { c::UH_INLINE.add(1); }
                if expected {
                    c::UH_FIRST.add(1);
                } else if self.scratch {
                    c::UH_SCRATCH.add(1);
                } else {
                    c::UH_SOURCE.add(1);
                }
                expected
            };
            if !first { return; }
        }
        self.values.push(make());
    }

    pub(super) fn finish(
        self,
        key: impl Fn(&T) -> usize,
        mut read_width: impl FnMut(&T) -> usize,
    ) -> Vec<T> {
        let mode = self.mode;
        if !mode.early {
            return super::dedup_buffers_by_key(self.values, key, |b| mode.width(|| read_width(b))).0;
        }
        #[cfg(feature = "diagnostics")]
        {
            let mut remaining = self.control;
            for v in &self.values {
                if !remaining.remove(&key(v)) { crate::trial_counts::UH_MISMATCH.add(1); }
            }
            if !remaining.is_empty() { crate::trial_counts::UH_MISMATCH.add(1); }
        }
        if !mode.omit {
            for b in &self.values { let _ = read_width(b); }
        } else {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::UH_QUERIES.add(self.values.len() as u64);
        }
        self.values
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::Arc;

    fn modes() -> [Mode; 8] {
        [None, Some("refs"), Some("small"), Some("move"), Some("widths"), Some("combined"), Some("staged"), Some("busy")]
            .map(|v| select(v, || true))
    }

    #[test]
    fn each_switch_has_a_matched_control() {
        for name in [None, Some("1"), Some("Refs"), Some("small "), Some("on")] {
            assert_eq!(select(name, || panic!("unrelated")), Mode::default());
        }
        for (name, expected) in [
            ("refs", [true, false, false, false]),
            ("small", [true, true, false, false]),
            ("move", [false, false, true, false]),
            ("widths", [false, false, false, true]),
            ("combined", [true; 4]),
            ("staged", [true; 4]),
            ("busy", [true; 4]),
        ] {
            let m = select(Some(name), || true);
            assert_eq!([m.early, m.inline, m.transfer, m.omit], expected);
            use super::super::release_steps::Mode as Release;
            assert_eq!(m.release, match name {
                "staged" => Release::Staged,
                "busy" => Release::Busy,
                _ => Release::Off,
            });
            assert_eq!(select(Some(name), || false), Mode::default());
        }
    }

    #[test]
    fn the_first_spill_preserves_zero_all_bits_and_old_duplicates() {
        for inline in [false, true] {
            let mut keys = Keys::default();
            let prefix = [0usize, usize::MAX, 1, 1 << (usize::BITS - 1)];
            for &key in &prefix {
                assert!(keys.admit(key, inline));
                assert!(!keys.admit(key, inline));
                assert_eq!(keys.more.is_none(), inline);
            }
            assert!(keys.admit(16, inline));
            assert!(keys.more.is_some());
            for &key in prefix.iter().rev() { assert!(!keys.admit(key, inline)); }
            assert!(!keys.admit(16, inline));
        }
    }

    #[test]
    fn a_later_submission_can_reuse_the_same_address() {
        for mode in modes() {
            for generation in 0..3 {
                let mut batch = Batch::new(mode, false);
                batch.push_with(7, || (7usize, generation));
                batch.push_with(7, || (7, 1000));
                assert_eq!(batch.finish(|x| x.0, |_| 512), [(7, generation)]);
            }
        }
    }

    #[test]
    fn source_and_output_owners_are_independent_until_their_last_drop() {
        for mode in modes() {
            let mut source = Batch::new(mode, false);
            let mut output = Batch::new(mode, true);
            let raw = Arc::new(31usize);
            let first = Arc::new(77u32);
            let other = Arc::new(66u32);
            let watch = Arc::downgrade(&raw);
            let hold = Arc::downgrade(&first);
            let release = Arc::downgrade(&other);
            for extra in [&first, &other, &other] {
                source.push_with(31, || Arc::clone(&raw));
                output.push_with(31, || (Arc::clone(&raw), Arc::clone(extra)));
            }
            assert_eq!(Arc::strong_count(&raw), if mode.early { 3 } else { 7 });
            drop(raw);
            drop(first);
            drop(other);
            let kept = source.finish(|b| **b, |_| usize::MAX);
            let paired = output.finish(|(b, _)| **b, |_| usize::MAX);
            assert_eq!((kept.len(), paired.len()), (1, 1));
            assert!(release.upgrade().is_none());
            assert!(hold.upgrade().is_some());
            drop(kept);
            assert_eq!(watch.strong_count(), 1);
            assert!(hold.upgrade().is_some());
            drop(paired);
            assert!(hold.upgrade().is_none() && watch.upgrade().is_none());
        }
    }

    #[test]
    fn no_reference_or_width_is_requested_for_an_empty_bank() {
        for mode in modes() {
            let batch = Batch::<usize>::new(mode, false);
            assert!(batch.finish(|_| panic!("no key"), |_| panic!("no width")).is_empty());
        }
    }

    #[test]
    fn grouping_preserves_first_order_and_limits_clone_and_width_calls() {
        for mode in modes() {
            for size in [1usize, 2, 4, 5, 8, 23, 99] {
                for repeats in [1usize, 2, 9] {
                    let data = (0..size * repeats).map(|i| ((i % size) * 4096, i)).collect::<Vec<_>>();
                    let (expected, _) = super::super::dedup_buffers_by_key(
                        data.iter().copied(), |x| x.0, |_| usize::MAX,
                    );
                    let mut batch = Batch::new(mode, false);
                    let mut clones = 0;
                    for &item in &data {
                        batch.push_with(item.0, || {
                            clones += 1;
                            item
                        });
                    }
                    let mut reads = Vec::new();
                    let chosen = batch.finish(|v| v.0, |v| { reads.push(v.1); usize::MAX });
                    assert_eq!(chosen, expected);
                    assert_eq!(clones, if mode.early { size } else { data.len() });
                    if mode.omit { assert!(reads.is_empty()); }
                    else { assert_eq!(reads, (0..size).collect::<Vec<_>>()); }
                }
            }
        }
    }

    #[test]
    fn ordinary_drain_omits_only_the_unused_width_read() {
        for mode in modes() {
            let calls = Cell::new(0);
            let value = mode.width(|| { calls.set(calls.get() + 1); 1234 });
            assert_eq!((calls.get(), value), if mode.omit { (0, 0) } else { (1, 1234) });
        }
    }

    #[test]
    fn mixed_sources_match_original_order_for_every_table_size() {
        let mut seed = 0xb98a_44d1u32;
        for groups in 1..=96 {
            let mut data = Vec::new();
            for i in 0..256 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                data.push((((seed >> 9) as usize % groups) * 256, i));
            }
            let mut expected = Vec::new();
            for &(id, i) in &data {
                if !expected.iter().any(|&(key, _)| key == id) { expected.push((id, i)); }
            }
            for mode in modes() {
                let mut batch = Batch::new(mode, true);
                for &v in &data { batch.push_with(v.0, || v); }
                assert_eq!(batch.finish(|v| v.0, |_| 1024), expected);
            }
        }
    }

    #[test]
    #[ignore = "requires an isolated D3D12 WARP device"]
    fn warp_owns_first_upload_and_scratch_references_after_sources_drop() {
        use crate::device_test::{warp, warp_heap_buffer};
        use crate::texevents::Upload;
        use windows::Win32::Graphics::Direct3D12::{D3D12_HEAP_TYPE_UPLOAD, ID3D12Resource};
        use windows::core::Interface;
        let device = warp().expect("WARP device");
        let width = |b: &ID3D12Resource| super::super::retired_desc(b).Width as usize;
        let key = |b: &ID3D12Resource| b.as_raw() as usize;
        let empty = Upload::for_retirement_test(None);
        assert!(empty.buffer().is_none() && empty.into_buffer().is_none());
        let mut checked = 0;
        for mode in modes() {
            for count in [1usize, 4, 5, 19] {
                let mut sources = Batch::new(mode, false);
                let mut outputs = Batch::new(mode, true);
                let mut expected = Vec::new();
                let mut original = Vec::new();
                for i in 0..count {
                    let bytes = 65536 * (i + 1);
                    let b = warp_heap_buffer(&device, bytes as u64, D3D12_HEAP_TYPE_UPLOAD).unwrap();
                    let id = key(&b);
                    let upload = Upload::for_retirement_test(Some(b));
                    // These uploads intentionally have no copy footprints.
                    assert!(upload.copies().is_none());
                    let kept = (if mode.transfer { upload.into_buffer() } else { upload.buffer() }).unwrap();
                    assert_eq!((key(&kept), width(&kept)), (id, bytes));
                    expected.push((id, bytes));
                    original.push(kept);
                }
                for i in 0..(count * 3) {
                    let r = &original[i % count];
                    sources.push_with(key(r), || r.clone());
                    outputs.push_with(key(r), || (r.clone(), i));
                }
                drop(original);
                let src = sources.finish(key, width);
                let dst = outputs.finish(|(b, _)| key(b), |(b, _)| width(b));
                assert_eq!(src.len(), count);
                assert_eq!(dst.len(), count);
                for (i, b) in src.iter().enumerate() { assert_eq!((key(b), width(b)), expected[i]); }
                drop(src);
                for (i, (b, first)) in dst.iter().enumerate() {
                    assert_eq!(*first, i);
                    assert_eq!((key(b), width(b)), expected[i]);
                }
                checked += count;
            }
        }
        assert_eq!(checked, 232);
        eprintln!("WARP verified 232 upload and output reference pairs");
    }
}
