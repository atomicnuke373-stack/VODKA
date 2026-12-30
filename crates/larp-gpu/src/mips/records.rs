//! CPU-only records for texture uploads. The queue keeps its complete
//! footprints. The readback path owns its own offsets, pitches and depths.

use std::sync::OnceLock;
use windows::Win32::Graphics::Direct3D12::D3D12_PLACED_SUBRESOURCE_FOOTPRINT as Layout;

type Part = (u32, Layout);

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Mode {
    compact: bool,
    reuse: bool,
    scan: bool,
    bands: bool,
}

pub(super) const COMBINED: Mode = Mode { compact: true, reuse: true, scan: true, bands: true };
static MODE: OnceLock<Mode> = OnceLock::new();

fn select(value: Option<&str>, allowed: impl FnOnce() -> bool) -> Mode {
    let mut m = Mode::default();
    match value {
        Some("compact") => m.compact = true,
        Some("reuse") => m.reuse = true,
        Some("scan") => m.scan = true,
        Some("bands") => m.bands = true,
        Some("combined") => m = COMBINED,
        _ => return Mode::default(),
    }
    if allowed() { m } else { Mode::default() }
}

pub(super) fn mode() -> Mode {
    *MODE.get_or_init(|| select(crate::trial_env::var("LARP_MIP_RECORDS").ok().as_deref(), || {
        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine()
            && std::env::var("LARP_NO_MODS").as_deref() == Ok("1")
            && std::env::var("LARP_RT").as_deref() == Ok("hardware")
            && std::env::var_os("VODKA_TEST_JOINT").is_none()
            && !crate::joint::active()
    }))
}

#[cfg(feature = "diagnostics")]
fn mismatch() { crate::trial_counts::MR_MISMATCH.add(1); }

// The fields used by tight(). The CPU plan already contains the texture
// dimensions and format. Never recompute the upload address or its stride.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Row {
    offset: u64,
    pitch: u32,
    depth: u32,
}

impl Row {
    fn new(f: &Layout) -> Self {
        Self { offset: f.Offset, pitch: f.Footprint.RowPitch, depth: f.Footprint.Depth }
    }

    fn apply(self, mut f: Layout) -> Layout {
        f.Offset = self.offset;
        f.Footprint.RowPitch = self.pitch;
        f.Footprint.Depth = self.depth;
        f
    }
}

pub(super) enum Rows {
    Full(Vec<Part>),
    Dense(Box<[Row]>),
    Listed(Box<[(u32, Row)]>),
}

#[cfg(test)]
impl Default for Rows {
    fn default() -> Self { Self::Full(Vec::new()) }
}

impl Rows {
    pub(super) fn capture(copies: &[Part], mode: Mode) -> Self {
        if !mode.compact || copies.is_empty() {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::MR_FULL.add(copies.len() as u64);
            return Self::Full(copies.to_vec());
        }
        let dense = copies.iter().enumerate().all(|(i, &(id, _))| i == id as usize);
        let captured = if dense {
            Self::Dense(copies.iter().map(|(_, f)| Row::new(f)).collect())
        } else {
            Self::Listed(copies.iter().map(|&(id, f)| (id, Row::new(&f))).collect())
        };
        #[cfg(feature = "diagnostics")]
        {
            use crate::trial_counts as c;
            if !captured.matches(copies) {
                mismatch();
                return Self::Full(copies.to_vec());
            }
            let width = if dense {
                c::MR_DENSE.add(copies.len() as u64);
                std::mem::size_of::<Row>()
            } else {
                c::MR_LISTED.add(copies.len() as u64);
                std::mem::size_of::<(u32, Row)>()
            };
            let saved = std::mem::size_of::<Part>().saturating_sub(width);
            c::MR_BYTES.add(saved as u64 * copies.len() as u64);
        }
        captured
    }

    #[cfg(any(test, feature = "diagnostics"))]
    fn matches(&self, source: &[Part]) -> bool {
        match self {
            Self::Full(v) => v.len() == source.len() && v.iter().zip(source)
                .all(|((id, a), (other, b))| id == other && Row::new(a) == Row::new(b)),
            Self::Dense(v) => v.len() == source.len() && v.iter().zip(source).enumerate()
                .all(|(i, (row, (id, f)))| i == *id as usize && *row == Row::new(f)),
            Self::Listed(v) => v.len() == source.len() && v.iter().zip(source)
                .all(|((id, row), (other, f))| id == other && *row == Row::new(f)),
        }
    }

    fn lookup(&self, cursor: &mut Cursor, sub: u32, planned: Layout) -> Option<Layout> {
        match self {
            Self::Full(v) => cursor.find(v, sub, |x| x.0).map(|i| v[i].1),
            Self::Dense(v) => v.get(sub as usize).map(|r| r.apply(planned)),
            Self::Listed(v) => cursor.find(v, sub, |x| x.0).map(|i| v[i].1.apply(planned)),
        }
    }

    // This request owns the plan. Its image constructor uses the dimensions
    // and byte counts only. Leave the plan intact on every card readback.
    pub(super) fn offsets(&self, parts: &mut Vec<Part>, mode: Mode) -> Result<Vec<Part>, u32> {
        let mut cursor = Cursor::new(mode, parts.len());
        if mode.reuse {
            for (sub, layout) in parts.iter_mut() {
                *layout = self.lookup(&mut cursor, *sub, *layout).ok_or(*sub)?;
            }
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::MR_REUSE.add(u64::from(!parts.is_empty()));
            return Ok(std::mem::take(parts));
        }
        let mut result = Vec::with_capacity(parts.len());
        for &(sub, layout) in parts.iter() {
            result.push((sub, self.lookup(&mut cursor, sub, layout).ok_or(sub)?));
        }
        Ok(result)
    }
}

// The previous scan saw every item before next. Skip that prefix only for a
// request strictly above its maximum, so earlier duplicates always win.
struct Cursor {
    active: bool,
    next: usize,
    high: u32,
    #[cfg(any(test, feature = "diagnostics"))]
    skipped: u64,
    #[cfg(any(test, feature = "diagnostics"))]
    advanced: u64,
}

impl Cursor {
    fn new(mode: Mode, requests: usize) -> Self {
        Self {
            active: mode.scan && requests >= 2,
            next: 0, high: 0,
            #[cfg(any(test, feature = "diagnostics"))]
            skipped: 0,
            #[cfg(any(test, feature = "diagnostics"))]
            advanced: 0,
        }
    }

    fn find<T>(&mut self, source: &[T], sub: u32, id: impl Fn(&T) -> u32) -> Option<usize> {
        let linear = || source.iter().position(|x| id(x) == sub);
        if !self.active || source.len() < 8 || (self.next != 0 && sub <= self.high) {
            return linear();
        }
        let begin = self.next;
        let mut found = None;
        for (i, e) in source.iter().enumerate().skip(begin) {
            let key = id(e);
            self.high = self.high.max(key);
            self.next = i + 1;
            if key == sub {
                found = Some(i);
                break;
            }
        }
        #[cfg(any(test, feature = "diagnostics"))]
        if begin != 0 {
            self.skipped += begin as u64;
            self.advanced += 1;
        }
        #[cfg(feature = "diagnostics")]
        if begin != 0 {
            let expected = linear();
            if expected != found {
                mismatch();
                self.active = false;
            }
            return expected;
        }
        found
    }
}

#[cfg(feature = "diagnostics")]
impl Drop for Cursor {
    fn drop(&mut self) {
        crate::trial_counts::MR_ADVANCE.add(self.advanced);
        crate::trial_counts::MR_SKIPPED.add(self.skipped);
    }
}

pub(super) fn missing(ids: &[u32], parts: &[Part]) -> Option<u32> {
    // read_level resolves the environment before acquiring the handles lock.
    let mode = MODE.get().copied().unwrap_or_default();
    if !mode.scan || parts.len() < 2 || ids.len() < 8 {
        return parts.iter().find(|p| !ids.contains(&p.0)).map(|p| p.0);
    }
    let mut cursor = Cursor::new(mode, parts.len());
    parts.iter().find(|p| cursor.find(ids, p.0, |x| *x).is_none()).map(|p| p.0)
}

// A partial texture image often covers one consecutive run of slices per
// level. Check contiguity first. Never infer a filled gap from the endpoints.
pub(super) struct Bands {
    shift: u32,
    runs: [(u32, u32); 16],
    #[cfg(any(test, feature = "diagnostics"))]
    queries: u64,
}

impl Bands {
    pub(super) fn build(pieces: &[(u32, u32)], shift: u32, levels: usize, mode: Mode) -> Option<Self> {
        if !mode.bands || pieces.len() < 12 || !(2..=16).contains(&levels) {
            return None;
        }
        let mut runs = [(1u32, 0u32); 16];
        for &(level, slice) in pieces {
            let index = level.checked_sub(shift)? as usize;
            if index >= levels { return None; }
            let (first, last) = &mut runs[index];
            if *first > *last {
                *first = slice;
            } else if last.checked_add(1)? != slice {
                return None;
            }
            *last = slice;
        }
        Some(Self {
            shift, runs,
            #[cfg(any(test, feature = "diagnostics"))]
            queries: 0,
        })
    }

    pub(super) fn contains(&mut self, pieces: &[(u32, u32)], level: u32, slice: u32) -> bool {
        let Some(&(first, last)) = level.checked_sub(self.shift).and_then(|n| self.runs.get(n as usize)) else {
            return pieces.contains(&(level, slice));
        };
        let present = first <= slice && slice <= last;
        #[cfg(any(test, feature = "diagnostics"))]
        { self.queries += 1; }
        #[cfg(feature = "diagnostics")]
        {
            let expected = pieces.contains(&(level, slice));
            if expected != present { mismatch(); }
            expected
        }
        #[cfg(not(feature = "diagnostics"))]
        { present }
    }
}

#[cfg(feature = "diagnostics")]
impl Drop for Bands {
    fn drop(&mut self) {
        crate::trial_counts::MR_BANDS.add(self.queries);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Mode { select(Some("combined"), || true) }

    fn piece(id: u32, offset: u64) -> Part {
        let mut f = Layout::default();
        f.Offset = offset;
        f.Footprint.RowPitch = 256;
        f.Footprint.Depth = 1 + (id % 2);
        (id, f)
    }

    #[test]
    fn switches_are_explicit_and_independent() {
        for raw in [None, Some("0"), Some("1"), Some("Combined"), Some("bands ")] {
            assert_eq!(select(raw, || panic!("irrelevant")), Mode::default());
        }
        for (name, expected) in [
            ("compact", [true, false, false, false]),
            ("reuse", [false, true, false, false]),
            ("scan", [false, false, true, false]),
            ("bands", [false, false, false, true]),
            ("combined", [true; 4]),
        ] {
            let m = select(Some(name), || true);
            assert_eq!([m.compact, m.reuse, m.scan, m.bands], expected);
            assert_eq!(select(Some(name), || false), Mode::default());
        }
    }

    #[test]
    fn compact_records_are_smaller_and_preserve_all_address_bits() {
        use std::mem::size_of;
        assert_eq!(size_of::<Row>(), 16);
        assert!(size_of::<(u32, Row)>() < size_of::<Part>());
        let mut data = vec![piece(0, u64::MAX), piece(1, 0), piece(2, 1u64 << 48)];
        data[0].1.Footprint.RowPitch = u32::MAX;
        data[2].1.Footprint.Depth = u32::MAX;
        let rows = Rows::capture(&data, all());
        assert!(matches!(&rows, Rows::Dense(_)));
        assert!(rows.matches(&data));
        data[0].1.Footprint.RowPitch -= 1;
        assert!(!rows.matches(&data));
        data.remove(0);
        let short = Rows::capture(&data, all());
        assert!(matches!(&short, Rows::Listed(_)));
        assert!(short.matches(&data));
        data[0].0 = 7;
        assert!(!short.matches(&data));
        assert!(matches!(Rows::capture(&[], all()), Rows::Full(_)));
    }

    #[test]
    fn tight_bytes_match_for_padding_depth_order_and_repeated_ids() {
        let source: Vec<_> = (0..12u32).map(|i| piece(i, u64::from(i) * 2048)).collect();
        let bytes: Vec<_> = (0..12 * 2048).map(|i| ((i * 17 + i / 53) % 251) as u8).collect();
        for sparse in [false, true] {
            let mut records = source.clone();
            if sparse {
                records.reverse();
                records.insert(3, piece(2, 0));
            }
            let request = [1, 2, 3, 4, 5, 0, 7, 8, 7, 9, 10, 11];
            let mut oracle = Vec::new();
            for id in request {
                let (_, f) = records.iter().find(|x| x.0 == id).unwrap();
                for row in 0..f.Footprint.Depth as usize * 3 {
                    let start = f.Offset as usize + row * f.Footprint.RowPitch as usize;
                    oracle.extend_from_slice(&bytes[start..start + 71]);
                }
            }
            for mask in 0..8 {
                let mode = Mode { compact: mask & 1 != 0, scan: mask & 2 != 0, reuse: mask & 4 != 0, bands: false };
                let held = Rows::capture(&records, mode);
                let mut request_parts: Vec<Part> = request.map(|i| (i, Layout::default())).to_vec();
                let old = request_parts.as_ptr();
                let placed = held.offsets(&mut request_parts, mode).unwrap();
                assert_eq!(placed.as_ptr() == old, mode.reuse);
                assert_eq!(request_parts.is_empty(), mode.reuse);
                for &(id, f) in &placed {
                    let expected = records.iter().find(|x| x.0 == id).unwrap();
                    assert_eq!(Row::new(&f), Row::new(&expected.1));
                    assert!(f.Offset + u64::from(3 * f.Footprint.Depth - 1) * 256 + 71 <= bytes.len() as u64);
                }
                // SAFETY: each checked footprint addresses one complete
                // isolated byte fixture with a 256-byte stride.
                let got = unsafe { super::super::tight(bytes.as_ptr(), &placed, 3, 71) };
                assert_eq!(got, oracle);
            }
        }
    }

    #[test]
    fn combined_upload_checks_rows_once_and_keeps_card_coverage_after_submission() {
        use super::super::Readback;
        use std::sync::Arc;
        use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D};

        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            MipLevels: 2,
            DepthOrArraySize: 6,
            ..Default::default()
        };
        for ids in [[0, 1, 2, 3, 4, 5, 6, 7], [1, 4, 0, 2, 6, 3, 5, 10]] {
            let copies = ids.map(|id| piece(id, u64::from(id) * 512));
            let mut source = Readback::from_upload(Rows::capture(&copies, all()), &copies, &desc);
            let request = [0, 2, 4, 6, 8, 10].map(|id| piece(id, 0));
            assert_eq!(source.for_parts(&request).err(), Some(8));
            for raw in [None, Some("compact"), Some("reuse"), Some("scan"), Some("bands")] {
                assert_eq!(source.before_offsets(&request, select(raw, || true)).err(), Some(8));
            }
            // Combined mode alone defers the check to the same lookup that
            // resolves the real upload offsets, in request order.
            let Readback::Upload(rows, Some(_)) = source.before_offsets(&request, all()).unwrap() else {
                panic!("expected a partial upload");
            };
            assert_eq!(rows.offsets(&mut request.to_vec(), all()).err(), Some(8));
            let present = [6, 0, 2].map(|id| piece(id, 0));
            let mut parts = present.to_vec();
            let allocation = parts.as_ptr();
            let resolved = rows.offsets(&mut parts, all()).unwrap();
            assert_eq!(resolved.as_ptr(), allocation);
            assert_eq!(resolved.iter().map(|p| p.1.Offset).collect::<Vec<_>>(), [3072, 0, 1024]);

            let texture = Arc::new(1);
            source.submitted(&texture);
            assert_eq!(source.before_offsets(&request, all()).err(), Some(8));
            assert!(source.before_offsets(&present, all()).unwrap().on_card(&texture));
        }
    }

    #[test]
    fn a_hole_rejects_the_entire_request_at_the_first_missing_id() {
        for ids in [vec![0, 1, 2, 3, 4], vec![1, 8, 2, 4, 1, 9, 6, 4, 5]] {
            let source: Vec<_> = ids.into_iter().map(|n| piece(n, u64::from(n))).collect();
            for mode in [Mode::default(), all()] {
                let rows = Rows::capture(&source, mode);
                let mut parts = vec![piece(1, 0), piece(2, 0), piece(7, 0), piece(20, 0)];
                assert_eq!(rows.offsets(&mut parts, mode).err(), Some(7));
            }
        }
    }

    #[test]
    fn the_cursor_preserves_the_first_position_in_unordered_and_short_lists() {
        for len in 0..129usize {
            for stride in [1, 3, 7, 11, 53] {
                let source: Vec<_> = (0..len).map(|i| ((i * stride) % 47) as u32).collect();
                let mut scan = Cursor::new(all(), 96);
                for id in (0..48).chain((0..48).rev()).chain([u32::MAX, 1, 7, 7, 10]) {
                    assert_eq!(scan.find(&source, id, |x| *x), source.iter().position(|&x| x == id));
                }
            }
        }
    }

    #[test]
    fn increasing_queries_skip_only_the_checked_prefix() {
        let ids: Vec<u32> = (0..128).collect();
        let mut cursor = Cursor::new(all(), 8);
        for i in 0..8 {
            let id = i * 16 + 15;
            assert_eq!(cursor.find(&ids, id, |x| *x), Some(id as usize));
        }
        assert_eq!((cursor.advanced, cursor.skipped), (7, 448));
        assert_eq!(cursor.find(&ids, 17, |x| *x), Some(17));
        assert_eq!(cursor.find(&ids, 127, |x| *x), Some(127));
    }

    #[test]
    fn contiguous_partial_levels_preserve_shifted_slices_and_empty_levels() {
        let mut ids = Vec::new();
        for slice in 1..=6 {
            ids.push((4, slice));
            ids.push((6, slice + 2));
        }
        let mut bands = Bands::build(&ids, 4, 4, all()).unwrap();
        for level in 0..24 {
            for slice in 0..12 {
                assert_eq!(bands.contains(&ids, level, slice), ids.contains(&(level, slice)));
            }
        }
        assert!(bands.queries > 0);
        assert!(Bands::build(&ids, 4, 4, Mode::default()).is_none());
        assert!(Bands::build(&ids, 5, 4, all()).is_none());
        assert!(Bands::build(&ids, 4, 2, all()).is_none());
        assert!(Bands::build(&ids, 4, 17, all()).is_none());
    }

    #[test]
    fn gaps_duplicates_reordering_and_wrapping_slices_keep_the_linear_path() {
        let ids: Vec<_> = (0..13).map(|s| (2, s)).collect();
        assert!(Bands::build(&ids, 2, 2, all()).is_some());
        for last in [0, 5, 10, 11, 13, u32::MAX] {
            let mut changed = ids.clone();
            changed[12] = (2, last);
            assert!(Bands::build(&changed, 2, 2, all()).is_none());
        }
        let mut wrapped = ids.clone();
        wrapped[0] = (2, u32::MAX);
        assert!(Bands::build(&wrapped, 2, 2, all()).is_none());
        assert!(Bands::build(&ids[..11], 2, 2, all()).is_none());
    }

    #[test]
    fn relocated_offsets_match_for_every_level_of_a_partial_image() {
        use larp_formats::texture::{Desc, Dimension, Layout as Texture, Swizzle};
        let layout = Texture::new(&Desc {
            dimension: Dimension::Tex2d,
            width: 64, height: 64, depth: 8, mips: 4,
            element_bytes: 4, block: 1, samples: 1, swizzle: Swizzle::LINEAR,
        }).unwrap();
        let mut ids = Vec::new();
        for level in 3..7 {
            for slice in 1..=6 { ids.push((level, slice)); }
        }
        let mut bands = Bands::build(&ids, 3, layout.mips.len(), all()).unwrap();
        let offset = layout.slice_size;
        let len = offset * 6;
        for slice in 0..8 {
            let a = super::super::relocated(&layout, slice, offset, len, &ids, 3);
            let b = super::super::relocated_by(&layout, slice, offset, len, 3, |level| bands.contains(&ids, level, slice));
            assert_eq!((b.size, b.slice_size, b.slices), (a.size, a.slice_size, a.slices));
            assert!(a.mips.iter().zip(b.mips.iter()).all(|(x, y)| x.offset == y.offset));
        }
    }
}
