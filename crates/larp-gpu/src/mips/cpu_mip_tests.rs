use super::*;
use larp_formats::texture::{Desc, Dimension, Layout, Swizzle};
use std::mem::MaybeUninit;

fn layout(block: u32, element_bytes: u32, dimension: Dimension) -> Layout {
    Layout::new(&Desc {
        dimension,
        width: 67,
        height: 19,
        depth: 3,
        mips: 2,
        element_bytes,
        block,
        samples: 1,
        swizzle: Swizzle::SW_64KB_S,
    })
    .unwrap()
}

fn part(slice: u32, rows: u32, pitch: u32) -> crate::texture::Part {
    let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    footprint.Footprint.RowPitch = pitch;
    footprint.Footprint.Depth = 1;
    crate::texture::Part { mip: 0, slice, footprint, rows }
}

#[test]
fn cpu_upload_groups_keep_alignment_and_subresources_after_gpu_declines() {
    // Level-major title order with gaps (e.g. GPU detiled portions).
    let order = [(0, 0, 257), (0, 2, 769), (1, 1, 512), (1, 2, 127), (4, 0, 33), (4, 1, 1)];
    let mut parts: Vec<_> = order.into_iter().map(|(level, slice, size)| {
        let mut f = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        f.Offset = u64::MAX;
        (level, slice, slice * 5 + level, f, 1, size, size)
    }).collect();
    let base = parts.as_ptr();
    let total = group_cpu_parts(&mut parts);
    assert_eq!(base, parts.as_ptr());
    assert_eq!(total, 3073);
    let grouped: Vec<_> = parts.chunk_by(|a, b| a.1 == b.1)
        .map(|s| s.iter().map(|p| (p.2, p.3.Offset)).collect::<Vec<_>>()).collect();
    assert_eq!(grouped, [vec![(0, 0), (4, 2560)], vec![(6, 1536), (9, 3072)], vec![(10, 512), (11, 2048)]]);
    parts.retain(|p| p.1 == 2);
    assert_eq!(group_cpu_parts(&mut parts), 1151);
    assert_eq!((parts[0].3.Offset, parts[1].3.Offset), (0, 1024));
    assert_eq!(group_cpu_parts(&mut []), 0);
}

#[test]
fn tight_and_padded_uploads_match_array_and_relocated_block_rows() {
    for (block, element_bytes) in [(1, 4), (4, 8), (4, 16)] {
        let layout = layout(block, element_bytes, Dimension::Tex2d);
        let m = layout.mips[0];
        let row = (m.width * element_bytes) as usize;
        let len = row * m.height as usize;
        let image: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        let mut tiled = vec![0; layout.size as usize];
        layout.tile(&mut tiled, 0, 2, &image, row, len).unwrap();
        let (start, end) = place(&layout, 0, 2);
        let moved = relocated(&layout, 2, start, end - start, &[(0, 2)], 0);
        let bytes = &tiled[start as usize..end as usize];
        for (r, src, slice) in [(&layout, tiled.as_slice(), 2), (&moved, bytes, 0)] {
            for pitch in [row, row.next_multiple_of(256)] {
                let span = pitch * (m.height as usize - 1) + row;
                let mut upload = vec![MaybeUninit::new(0xcd); span + 1];
                let p = part(slice, m.height, pitch as u32);
                let cpu = cpu_mip0(r, src, &p, row as u64, &mut upload[..span]).unwrap();
                assert_eq!(cpu, image);
                for (i, byte) in upload.into_iter().enumerate() {
                    let expected = if i < span && i % pitch < row {
                        image[i / pitch * row + i % pitch]
                    } else {
                        0xcd
                    };
                    // SAFETY: every byte started initialized, including padding.
                    assert_eq!(unsafe { byte.assume_init() }, expected);
                }
            }
        }
    }
}

#[test]
fn incompatible_or_incomplete_mip_zero_leaves_upload_for_fallback() {
    let r = layout(1, 4, Dimension::Tex2d);
    let volume = layout(1, 4, Dimension::Tex3d);
    let tiled = vec![0; r.size.max(volume.size) as usize];
    let mut upload = vec![MaybeUninit::new(0xcd); 512 * 19];
    let mut p = part(0, 19, 512);
    assert!(cpu_mip0(&r, &[], &p, 268, &mut upload).is_none());
    assert!(cpu_mip0(&r, &tiled, &p, 267, &mut upload).is_none());
    assert!(cpu_mip0(&r, &tiled, &p, 268, &mut upload[..512 * 18 + 267]).is_none());
    assert!(cpu_mip0(&volume, &tiled, &p, 268, &mut upload).is_none());
    assert!(cpu_mip0(&r, &tiled, &part(0, 19, 267), 268, &mut upload).is_none());
    assert!(cpu_mip0(&r, &tiled, &part(0, 18, 512), 268, &mut upload).is_none());
    p.footprint.Footprint.Depth = 2;
    assert!(cpu_mip0(&r, &tiled, &p, 268, &mut upload).is_none());
    // SAFETY: the entire upload was initialized above.
    assert!(upload.iter().all(|b| unsafe { b.assume_init() } == 0xcd));
}
