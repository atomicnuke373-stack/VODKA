//! Keep the copy footprints returned by the original buffer-size query.
//! Each layout belongs to one split depth/stencil twin. It contains no
//! resource, descriptor handle, GPU address or mutable texture contents.
use windows::Win32::Graphics::Direct3D12::{
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT as Row, D3D12_RESOURCE_DESC as Desc,
    D3D12_RESOURCE_DIMENSION_TEXTURE2D,
};

const MAX_ROWS: usize = 128;

pub(crate) struct Layout {
    desc: Desc,
    rows: Vec<Row>,
}

/// Size and rows come from one driver query. If the experiment is off or
/// a layout cannot be retained the original size-only query remains in
/// use. Never allocate from a size inconsistent with the returned rows.
pub(super) fn query(
    desc: &Desc,
    active: bool,
    mut ask: impl FnMut(Option<&mut [Row]>) -> u64,
) -> Option<(u64, Option<Layout>)> {
    let n = usize::from(desc.MipLevels) * usize::from(desc.DepthOrArraySize);
    let mut rows = Vec::new();
    if !active
        || desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || desc.SampleDesc.Count != 1
        || !(1..=MAX_ROWS).contains(&n)
        || rows.try_reserve_exact(n).is_err()
    {
        return Some((ask(None), None));
    }
    for _ in 0..2 {
        rows.clear();
        rows.resize(n, Row::default());
        let bytes = ask(Some(&mut rows));
        if fits(&rows, bytes) {
            return Some((bytes, Some(Layout { desc: *desc, rows })));
        }
    }
    None
}

fn fits(rows: &[Row], bytes: u64) -> bool {
    // A stencil row needs at least one byte per texel. Check a lower
    // bound on its extent, keeping the driver's actual pitch and layout.
    bytes != 0 && bytes.checked_next_multiple_of(65536).is_some() && rows.iter().all(|r| {
        let f = r.Footprint;
        f.Depth == 1 && f.Height != 0 && f.Width != 0 && f.RowPitch >= f.Width
            && r.Offset.checked_add(u64::from(f.Height - 1) * u64::from(f.RowPitch))
                .and_then(|p| p.checked_add(u64::from(f.Width)))
                .is_some_and(|end| end <= bytes)
    })
}

impl Layout {
    // The device, first subresource (the full second plane), count and
    // base offset are the same on both paths. Check the complete native
    // description, even if two different shapes have the same row count.
    pub(crate) fn for_copy(&self, desc: &Desc) -> Option<&[Row]> {
        (self.desc == *desc).then_some(self.rows.as_slice())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn shape(mips: u16, slices: u16) -> Desc {
        let mut desc = Desc {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            MipLevels: mips,
            DepthOrArraySize: slices,
            Width: 96,
            Height: 8,
            ..Desc::default()
        };
        desc.SampleDesc.Count = 1;
        desc.Format.0 = 44;
        desc
    }

    fn fill(rows: &mut [Row]) -> u64 {
        for (i, row) in rows.iter_mut().enumerate() {
            row.Offset = 2048 * i as u64;
            row.Footprint.Width = 96 >> (i % 3);
            row.Footprint.Height = 8 >> (i % 3);
            row.Footprint.Depth = 1;
            row.Footprint.RowPitch = 256;
            row.Footprint.Format.0 = 62;
        }
        rows.len() as u64 * 2048
    }

    #[test]
    fn stencil_rows_one_query_preserves_every_returned_field_on_reuse() {
        for (m, s) in [(1, 1), (3, 5), (3, 6), (8, 16)] {
            let d = shape(m, s);
            let mut control = vec![Row::default(); usize::from(m * s)];
            let expected = fill(&mut control);
            let calls = Cell::new(0);
            let (bytes, saved) = query(&d, true, |rows| {
                calls.set(calls.get() + 1);
                fill(rows.unwrap())
            }).unwrap();
            assert_eq!(bytes, expected);
            let saved = saved.unwrap();
            for _ in 0..128 {
                assert_eq!(saved.for_copy(&d), Some(control.as_slice()));
            }
            assert_eq!(calls.get(), 1);
            for changed in [
                shape(2, 1),
                Desc { Width: d.Width + 1, ..d },
                Desc { Height: d.Height + 1, ..d },
                Desc { Alignment: 65536, ..d },
            ] {
                assert!(saved.for_copy(&changed).is_none());
            }
            let mut other = d;
            other.Format.0 = 19;
            assert!(saved.for_copy(&other).is_none());
            if m != s {
                assert!(saved.for_copy(&shape(s, m)).is_none());
            }
        }
    }

    #[test]
    fn stencil_rows_unsupported_keeps_original_query_and_persistent_errors_refuse() {
        let mut ms = shape(1, 1);
        ms.SampleDesc.Count = 2;
        for (d, enabled) in [(ms, true), (shape(1, 1), false), (shape(0, 1), true),
                             (shape(1, 129), true), (shape(u16::MAX, u16::MAX), true)] {
            let (size, cached) = query(&d, enabled, |rows| {
                assert!(rows.is_none());
                37
            }).unwrap();
            assert_eq!(size, 37);
            assert!(cached.is_none());
        }
        for defect in 0..8 {
            let mut count = 0;
            let result = query(&shape(1, 2), true, |rows| {
                count += 1;
                let rows = rows.unwrap();
                let size = fill(rows);
                match defect {
                    0 => rows[1].Offset = u64::MAX,
                    1 => rows[0].Footprint.Depth = 2,
                    2 => rows[0].Footprint.Width = 0,
                    3 => rows[0].Footprint.Height = 0,
                    4 => rows[1].Footprint.RowPitch = 1,
                    5 => return 0,
                    6 => return u64::MAX,
                    _ => return size / 2,
                }
                size
            });
            assert!(result.is_none());
            assert_eq!(count, 2);
        }
    }

    #[test]
    fn stencil_rows_must_retry_instead_of_allocating_a_short_through_buffer() {
        let calls = Cell::new(0);
        let result = query(&shape(1, 2), true, |rows| {
            let next = calls.get() + 1;
            calls.set(next);
            let size = fill(rows.unwrap());
            // The second output starts at byte 2048. The first answer
            // cannot even hold the first byte of that output.
            if next == 1 { 2048 } else { size }
        });
        assert_eq!(calls.get(), 2);
        let (n, rows) = result.unwrap();
        assert_eq!(n, 4096);
        assert_eq!(rows.unwrap().rows.len(), 2);
    }
}
