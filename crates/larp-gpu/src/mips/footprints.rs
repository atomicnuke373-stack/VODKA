//! A single upload or readback sees one immutable resource description.
//! Keep only value layouts. No descriptors, textures or COM references
//! survive a call. Check full keys after indexing, including the device.

use super::{Footprint, PLACEMENT};
use std::cell::Cell;
use std::sync::OnceLock;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Mode {
    exact: bool,
    layers: bool,
}

fn select(value: Option<&str>, allowed: impl FnOnce() -> bool) -> Mode {
    let (exact, layers) = match value {
        Some("exact") => (true, false),
        Some("layers") => (false, true),
        Some("combined") => (true, true),
        _ => return Mode::default(),
    };
    if allowed() { Mode { exact, layers } } else { Mode::default() }
}

pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| select(crate::trial_env::var("LARP_MIP_FOOTPRINTS").ok().as_deref(), || {
        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine()
            && std::env::var("LARP_NO_MODS").as_deref() == Ok("1")
            && std::env::var("LARP_RT").as_deref() == Ok("hardware")
            && std::env::var_os("VODKA_TEST_JOINT").is_none()
            && !crate::joint::active()
    }))
}

const SLOTS: usize = 16;
const WIDTH: u32 = 3;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Key([u64; 7]);

impl Key {
    fn new(device: usize, d: &D3D12_RESOURCE_DESC) -> Self {
        let pair = |lo: u32, hi: u32| u64::from(lo) | (u64::from(hi) << 32);
        Self([
            device as u64, d.Alignment, d.Width,
            pair(d.Height, u32::from(d.DepthOrArraySize) | (u32::from(d.MipLevels) << 16)),
            pair(d.Dimension.0 as u32, d.Format.0 as u32),
            pair(d.SampleDesc.Count, d.SampleDesc.Quality),
            pair(d.Layout.0 as u32, d.Flags.0 as u32),
        ])
    }

    fn seed(self) -> usize {
        let [device, _, width, shape, format, _, flags] = self.0;
        let word = device ^ width.rotate_left(11) ^ shape.rotate_left(27) ^ format ^ flags.rotate_right(19);
        ((word ^ (word >> 29)).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58) as usize
    }
}

fn eligible(d: &D3D12_RESOURCE_DESC) -> bool {
    d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && d.Width != 0 && d.Height != 0 && d.DepthOrArraySize != 0
        && d.MipLevels != 0 && d.MipLevels <= 15
        && d.Layout == D3D12_TEXTURE_LAYOUT_UNKNOWN
        && d.SampleDesc.Count == 1 && d.SampleDesc.Quality == 0
        && matches!(d.Format,
            DXGI_FORMAT_R8_UNORM | DXGI_FORMAT_R8G8_UNORM | DXGI_FORMAT_R16G16_FLOAT |
            DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R32_FLOAT |
            DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_R8G8B8A8_TYPELESS |
            DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB |
            DXGI_FORMAT_BC1_TYPELESS | DXGI_FORMAT_BC1_UNORM | DXGI_FORMAT_BC1_UNORM_SRGB |
            DXGI_FORMAT_BC2_TYPELESS | DXGI_FORMAT_BC2_UNORM | DXGI_FORMAT_BC2_UNORM_SRGB |
            DXGI_FORMAT_BC3_TYPELESS | DXGI_FORMAT_BC3_UNORM | DXGI_FORMAT_BC3_UNORM_SRGB |
            DXGI_FORMAT_BC4_TYPELESS | DXGI_FORMAT_BC4_UNORM | DXGI_FORMAT_BC4_SNORM |
            DXGI_FORMAT_BC5_TYPELESS | DXGI_FORMAT_BC5_UNORM | DXGI_FORMAT_BC5_SNORM |
            DXGI_FORMAT_BC6H_TYPELESS | DXGI_FORMAT_BC6H_UF16 | DXGI_FORMAT_BC6H_SF16 |
            DXGI_FORMAT_BC7_TYPELESS | DXGI_FORMAT_BC7_UNORM | DXGI_FORMAT_BC7_UNORM_SRGB)
}

// Store only driver results for a single subresource. BaseOffset is added
// to the placement, not the returned byte count. Never synthesize a pitch
// or size from format, texel dimensions or presumed block geometry.
fn useful((f, rows, row, bytes): Footprint, base: u64) -> bool {
    let p = f.Footprint;
    f.Offset == base && p.Depth == 1 && p.Width > 0 && p.Height > 0
        && rows > 0 && row > 0 && row <= u64::from(p.RowPitch)
        && bytes != u64::MAX && base.checked_add(bytes).is_some()
        && u64::from(rows - 1) * u64::from(p.RowPitch) + row == bytes
}

#[derive(Clone, Copy)]
struct Entry {
    sub: u32,
    value: Footprint,
}

#[derive(Clone, Copy, Default)]
struct Tag {
    key: Key,
    group: u32,
    valid: u8,
}

// Adjacent mips share a description but keep separate presence bits.
// Pick the colder of the two ways only after a successful driver call.
#[derive(Default)]
struct Set {
    hot: Cell<usize>,
    tags: [Cell<Tag>; 2],
    layouts: [[Cell<Footprint>; WIDTH as usize]; 2],
}

impl Set {
    fn way(&self, key: Key, sub: u32) -> Option<usize> {
        let hot = self.hot.get();
        [hot, hot ^ 1].into_iter().find(|&i| {
            let tag = self.tags[i].get();
            tag.valid != 0 && tag.group == sub / WIDTH && tag.key == key
        })
    }

    fn get(&self, key: Key, sub: u32) -> Option<Footprint> {
        let i = self.way(key, sub)?;
        let at = sub % WIDTH;
        if self.tags[i].get().valid & (1 << at) == 0 { return None; }
        self.hot.set(i);
        Some(self.layouts[i][at as usize].get())
    }

    fn put(&self, key: Key, sub: u32, value: Footprint) {
        let (i, mut tag) = if let Some(i) = self.way(key, sub) {
            (i, self.tags[i].get())
        } else {
            let h = self.hot.get();
            let i = if self.tags[h].get().valid == 0 { h } else { h ^ 1 };
            (i, Tag { key, group: sub / WIDTH, valid: 0 })
        };
        let at = sub % WIDTH;
        self.layouts[i][at as usize].set(value);
        tag.valid |= 1 << at;
        self.tags[i].set(tag);
        self.hot.set(i);
    }

    #[cfg(feature = "diagnostics")]
    fn remove(&self, key: Key, sub: u32) {
        if let Some(i) = self.way(key, sub) {
            self.tags[i].set(Tag::default());
        }
    }
}

thread_local! {
    static LOCAL: [Set; SLOTS] = Default::default();
}

#[cfg(any(test, feature = "diagnostics"))]
#[derive(Default)]
struct Work {
    exact: u64,
    layer: u64,
    driver: u64,
    bypass: u64,
    checked: u64,
    mismatch: u64,
}

pub(super) struct Batch {
    key: Key,
    mode: Mode,
    seed: usize,
    mips: u32,
    limit: u32,
    last: Option<Entry>,
    #[cfg(any(test, feature = "diagnostics"))]
    work: Work,
    #[cfg(feature = "diagnostics")]
    readback: bool,
}

impl Batch {
    pub(super) fn new(mode: Mode, device: &ID3D12Device, d: &D3D12_RESOURCE_DESC, readback: bool) -> Self {
        Self::begin(mode, device.as_raw() as usize, d, readback)
    }

    fn begin(mode: Mode, device: usize, d: &D3D12_RESOURCE_DESC, _readback: bool) -> Self {
        let active = mode != Mode::default() && device != 0 && eligible(d);
        let key = if active { Key::new(device, d) } else { Key([0; 7]) };
        let mips = u32::from(d.MipLevels);
        Self {
            key, mode, seed: key.seed(), mips, last: None,
            limit: if active { mips * u32::from(d.DepthOrArraySize) } else { 0 },
            #[cfg(any(test, feature = "diagnostics"))]
            work: Work::default(),
            #[cfg(feature = "diagnostics")]
            readback: _readback,
        }
    }

    fn slot(&self, sub: u32) -> usize {
        self.seed.wrapping_add((sub / WIDTH) as usize) & (SLOTS - 1)
    }

    fn find(&self, sub: u32) -> Option<(Entry, bool)> {
        // In one single-plane 2D array, the slice changes the subresource
        // number but not this level's dimensions, format or copy layout.
        if self.mode.layers && let Some(last) = self.last
            && last.sub != sub && last.sub % self.mips == sub % self.mips
        {
            return Some((last, true));
        }
        if self.mode.exact
            && let Ok(Some(value)) = LOCAL.try_with(|slots| slots[self.slot(sub)].get(self.key, sub))
        {
            return Some((Entry { sub, value }, false));
        }
        None
    }

    #[inline]
    pub(super) fn get(
        &mut self, sub: u32, base: u64, driver: impl FnOnce() -> Option<Footprint>,
    ) -> Option<Footprint> {
        if sub >= self.limit || !base.is_multiple_of(PLACEMENT) {
            #[cfg(any(test, feature = "diagnostics"))]
            { self.work.bypass += 1; }
            return driver();
        }
        if let Some((entry, _layer)) = self.find(sub)
            && base.checked_add(entry.value.3).is_some()
        {
            let mut answer = entry.value;
            answer.0.Offset = base;
            if self.mode.layers { self.last = Some(entry); }
            #[cfg(any(test, feature = "diagnostics"))]
            {
                if _layer { self.work.layer += 1; } else { self.work.exact += 1; }
            }
            #[cfg(feature = "diagnostics")]
            {
                self.work.checked += 1;
                let expected = driver();
                if !expected.is_some_and(|value| same(answer, value)) {
                    self.work.mismatch += 1;
                    self.last = None;
                    self.limit = 0;
                    let _ = LOCAL.try_with(|slots| slots[self.slot(entry.sub)].remove(self.key, entry.sub));
                }
                return expected;
            }
            #[cfg(not(feature = "diagnostics"))]
            return Some(answer);
        }

        #[cfg(any(test, feature = "diagnostics"))]
        { self.work.driver += 1; }
        let value = driver()?;
        if useful(value, base) {
            let entry = Entry { sub, value };
            if self.mode.layers { self.last = Some(entry); }
            if self.mode.exact {
                let _ = LOCAL.try_with(|slots| slots[self.slot(sub)].put(self.key, sub, value));
            }
        }
        Some(value)
    }
}

#[cfg(any(test, feature = "diagnostics"))]
fn same(a: Footprint, b: Footprint) -> bool {
    let (x, y) = (a.0.Footprint, b.0.Footprint);
    a.0.Offset == b.0.Offset && x.Format == y.Format && x.Width == y.Width && x.Height == y.Height
        && x.Depth == y.Depth && x.RowPitch == y.RowPitch && a.1 == b.1 && a.2 == b.2 && a.3 == b.3
}

#[cfg(feature = "diagnostics")]
impl Drop for Batch {
    fn drop(&mut self) {
        use crate::trial_counts as c;
        let w = &self.work;
        c::FP_MISMATCH.add(w.mismatch);
        c::FP_EXACT.add(w.exact);
        c::FP_LAYER.add(w.layer);
        c::FP_DRIVER.add(w.driver);
        c::FP_BYPASS.add(w.bypass);
        c::FP_CHECKED.add(w.checked);
        if self.readback {
            c::FP_READ.add(w.layer + w.exact);
        } else {
            c::FP_UPLOAD.add(w.layer + w.exact);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clear() {
        LOCAL.with(|slots| {
            for set in slots {
                set.hot.set(0);
                for tag in &set.tags { tag.set(Tag::default()); }
            }
        });
    }

    fn desc() -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 64, Height: 32, DepthOrArraySize: 6, MipLevels: 5,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
            ..Default::default()
        }
    }

    fn trial() -> Mode { Mode { exact: true, layers: true } }

    fn sample(offset: u64) -> Footprint {
        let f = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: offset,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM, Width: 17, Height: 3, Depth: 1, RowPitch: 256,
            },
        };
        (f, 3, 68, 580)
    }

    #[test]
    fn each_option_requires_explicit_native_trials() {
        for value in [None, Some(""), Some("1"), Some("COMBINED"), Some("layers ")] {
            assert_eq!(select(value, || panic!("irrelevant")), Mode::default());
        }
        for (name, exact, layers) in [("exact", true, false), ("layers", false, true), ("combined", true, true)] {
            assert_eq!(select(Some(name), || true), Mode { exact, layers });
            assert_eq!(select(Some(name), || false), Mode::default());
        }
        assert!(std::mem::size_of::<[Set; SLOTS]>() <= 8192);
    }

    #[test]
    fn every_description_field_and_device_are_in_the_full_key() {
        let d = desc();
        let key = Key::new(1, &d);
        let change: [fn(&mut D3D12_RESOURCE_DESC); 11] = [
            |d| d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE3D,
            |d| d.Alignment = 4096,
            |d| d.Width += 1,
            |d| d.Height += 1,
            |d| d.DepthOrArraySize += 1,
            |d| d.MipLevels -= 1,
            |d| d.Format = DXGI_FORMAT_BC7_UNORM,
            |d| d.SampleDesc.Count += 1,
            |d| d.SampleDesc.Quality += 1,
            |d| d.Layout = D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE,
            |d| d.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ];
        assert_ne!(Key::new(2, &d), key);
        for field in change {
            let mut next = d;
            field(&mut next);
            assert_ne!(Key::new(1, &next), key);
        }
    }

    #[test]
    fn new_offsets_preserve_unpadded_row_size_and_never_add_it_twice() {
        clear();
        let mut b = Batch::begin(trial(), 1, &desc(), false);
        for (sub, offset) in [(3, 1024), (3, 0), (8, 4096), (28, 512), (4, 1024)] {
            let expected = sample(offset);
            let got = b.get(sub, offset, || Some(expected)).unwrap();
            assert!(same(got, expected));
            assert_eq!(got.3, 580);
        }
        assert_eq!((b.work.driver, b.work.exact, b.work.layer, b.work.mismatch), (2, 1, 2, 0));
    }

    #[test]
    fn unsupported_descriptions_invalid_indices_and_offset_overflow_reach_driver() {
        let mut bypass = desc();
        let check = |d: &D3D12_RESOURCE_DESC| {
            let mut b = Batch::begin(trial(), 1, d, true);
            assert!(b.get(0, 0, || None).is_none());
            assert_eq!(b.work.bypass, 1);
        };
        bypass.Format = DXGI_FORMAT_NV12;
        check(&bypass);
        bypass = desc();
        bypass.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE3D;
        check(&bypass);
        bypass = desc();
        bypass.SampleDesc.Count = 4;
        check(&bypass);
        bypass = desc();
        bypass.MipLevels = 0;
        check(&bypass);
        clear();
        let mut b = Batch::begin(trial(), 1, &desc(), true);
        assert!(b.get(30, 0, || None).is_none());
        assert!(b.get(0, 1, || None).is_none());
        assert!(b.get(0, 0, || Some(sample(0))).is_some());
        assert!(b.get(0, u64::MAX - 511, || None).is_none());
        assert_eq!((b.work.bypass, b.work.driver, b.work.exact), (2, 2, 0));
    }

    #[test]
    fn empty_and_inconsistent_results_are_never_reused() {
        clear();
        let mut b = Batch::begin(trial(), 1, &desc(), false);
        let bad: [fn(&mut Footprint); 9] = [
            |v| v.0.Offset = 7,
            |v| v.0.Footprint.Width = 0,
            |v| v.0.Footprint.Height = 0,
            |v| v.0.Footprint.Depth = 2,
            |v| v.0.Footprint.RowPitch = 1,
            |v| v.1 = 0,
            |v| v.2 = 0,
            |v| v.3 = u64::MAX,
            |v| v.3 += 256,
        ];
        for change in bad {
            let mut v = sample(0);
            change(&mut v);
            assert!(!same(v, sample(0)));
            assert!(!useful(v, 0));
            assert!(same(b.get(0, 0, || Some(v)).unwrap(), v));
            assert!(b.get(0, 0, || None).is_none());
            assert!(b.get(5, 0, || None).is_none());
        }
        assert_eq!((b.work.driver, b.work.exact, b.work.layer), (27, 0, 0));
    }

    #[test]
    fn collisions_never_alias_a_level_resource_or_device() {
        clear();
        let mut d = desc();
        d.DepthOrArraySize = 32;
        let mut a = Batch::begin(trial(), 1, &d, false);
        assert_eq!(a.slot(0), a.slot(48));
        assert_eq!(a.slot(0), a.slot(96));
        for sub in [0, 48, 96, 0] {
            let mut value = sample(0);
            value.0.Footprint.Width += sub;
            assert!(same(a.get(sub, 0, || Some(value)).unwrap(), value));
        }
        assert_eq!(a.work.driver, 4);
        let mut nested = Batch::begin(trial(), 2, &d, false);
        assert!(nested.get(0, 0, || None).is_none());
        let mut other = d;
        other.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        let mut b = Batch::begin(trial(), 1, &other, true);
        // Even a deliberately identical slot must compare the entire key.
        b.seed = a.seed;
        assert_eq!(b.slot(0), a.slot(0));
        assert!(b.get(0, 0, || None).is_none());
    }

    #[test]
    fn replacement_starts_empty_and_a_hit_keeps_the_hot_group() {
        let set = Set::default();
        let k = Key::new(1, &desc());
        for sub in [0, 1, 2, 48, 49, 50] {
            set.put(k, sub, sample(u64::from(sub) * PLACEMENT));
        }
        assert!(same(set.get(k, 0).unwrap(), sample(0)));
        set.put(k, 97, sample(512));
        for sub in [48, 49, 50, 96, 98] { assert!(set.get(k, sub).is_none()); }
        assert!(same(set.get(k, 97).unwrap(), sample(512)));
        for sub in [0, 1, 2] {
            assert!(same(set.get(k, sub).unwrap(), sample(u64::from(sub) * PLACEMENT)));
        }
        set.put(Key::new(2, &desc()), 97, sample(1024));
        assert!(set.get(k, 97).is_none());
        assert!(same(set.get(Key::new(2, &desc()), 97).unwrap(), sample(1024)));
    }

    #[test]
    fn layers_stay_in_their_batch_and_exact_entries_stay_on_the_worker() {
        clear();
        let mut a = Batch::begin(trial(), 1, &desc(), false);
        assert!(a.get(2, 0, || Some(sample(0))).is_some());
        std::thread::scope(|scope| {
            let other = scope.spawn(|| {
                let mut b = Batch::begin(trial(), 1, &desc(), true);
                assert!(b.get(2, 0, || None).is_none());
                assert_eq!(b.work.driver, 1);
            });
            let mut b = Batch::begin(trial(), 1, &desc(), true);
            assert!(b.get(7, 0, || None).is_none());
            assert!(b.get(2, 0, || Some(sample(0))).is_some());
            assert_eq!((b.work.driver, b.work.exact), (1, 1));
            other.join().unwrap();
        });
    }

    #[test]
    fn nested_queries_release_the_cache_before_calling_the_driver() {
        clear();
        let mut a = Batch::begin(trial(), 1, &desc(), true);
        let mut b = Batch::begin(trial(), 1, &desc(), false);
        let value = a.get(0, 0, || {
            let _ = b.get(1, 0, || Some(sample(0)))?;
            Some(sample(0))
        });
        assert!(value.is_some());
        for sub in [0, 1] {
            assert!(a.get(sub, 0, || Some(sample(0))).is_some());
        }
        assert_eq!((a.work.driver, a.work.exact, b.work.driver), (1, 2, 1));
    }

    #[cfg(feature = "diagnostics")]
    #[test]
    fn mismatches_return_the_real_query_and_disable_the_rest_of_the_batch() {
        clear();
        for sub in [0, 5] {
            let mut b = Batch::begin(trial(), 1, &desc(), false);
            assert!(b.get(0, 0, || Some(sample(0))).is_some());
            let mut changed = sample(512);
            changed.0.Footprint.Format = DXGI_FORMAT_BC7_UNORM;
            assert!(same(b.get(sub, 512, || Some(changed)).unwrap(), changed));
            assert_eq!((b.work.checked, b.work.mismatch), (1, 1));
            assert!(b.get(0, 0, || None).is_none());
            assert_eq!(b.work.bypass, 1);
        }
    }

    #[test]
    #[ignore = "requires the Windows software adapter"]
    fn warp_layouts_preserve_the_driver_answer_for_padded_arrays_and_block_rows() {
        let device = crate::device_test::warp().expect("WARP device required");
        let mut count = 0;
        for (format, width, height) in [
            (DXGI_FORMAT_R8_UNORM, 35, 19),
            (DXGI_FORMAT_R8G8B8A8_UNORM, 63, 37),
            (DXGI_FORMAT_R16G16B16A16_FLOAT, 67, 43),
            (DXGI_FORMAT_BC1_UNORM, 64, 32),
            (DXGI_FORMAT_BC7_UNORM, 128, 64),
        ] {
            let d = D3D12_RESOURCE_DESC { Format: format, Width: width, Height: height, ..desc() };
            for mode in [Mode::default(), Mode { exact: true, layers: false }, Mode { exact: false, layers: true }, trial()] {
                clear();
                for readback in [false, true] {
                    let mut b = Batch::new(mode, &device, &d, readback);
                    let mut at = 0u64;
                    for level in 0..5 {
                        for slice in 0..6 {
                            let sub = level + slice * 5;
                            let base = if readback { at.next_multiple_of(PLACEMENT) } else { 0 };
                            let raw = || super::super::device_footprint(&device, &d, sub, base);
                            let expected = raw().expect("reference footprint");
                            assert!(useful(expected, base));
                            assert!(same(b.get(sub, base, raw).unwrap(), expected));
                            at = base + expected.3;
                            count += 1;
                        }
                    }
                    let exact = if readback && mode.exact { if mode.layers { 5 } else { 30 } } else { 0 };
                    let layer = if mode.layers { 25 } else { 0 };
                    assert_eq!((b.work.exact, b.work.layer, b.work.mismatch), (exact, layer, 0));
                    assert_eq!(b.work.driver + b.work.bypass + exact + layer, 30);
                    let checks = if cfg!(feature = "diagnostics") { exact + layer } else { 0 };
                    assert_eq!(b.work.checked, checks);
                }
            }
        }
        clear();
        assert_eq!(count, 1200);
        eprintln!("WARP verified 1200 mip footprint queries including arrays and compressed rows");
    }
}
