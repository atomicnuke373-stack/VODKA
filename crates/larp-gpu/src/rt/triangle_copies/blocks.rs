//! Repack four raw float3 vertices as three aligned uint4 writes. A
//! separate variant transposes one group through local memory. Neither
//! path reorders the output vertices or changes any floating point bits.

use super::{MOST_GROUPS, Mode};

pub(super) fn launch(groups: u32, mut words: [u32; 16]) -> (u32, [u32; 16]) {
    let [count, first, geometry, geometries, format, stride, vertices, vbias,
        width, ibias, transform, _, threads, spare, _, _] = words;
    let total = 3 * u64::from(count);
    let origin = 4 * (u64::from(geometries) + 2) + 36 * u64::from(first);
    if count < 128 || geometry >= geometries || format != 6 || transform != 0
        || spare != 0 || vertices == 0 || vbias >= 16 || vbias % 4 != 0
        || !(12..=0x7fff).contains(&stride) || stride % 4 != 0
        || !matches!(width, 0 | 2 | 4) || ibias >= 16
        || (width != 0 && ibias % width != 0)
        || (width == 0 && total > u64::from(vertices))
        || groups != count.div_ceil(64).min(MOST_GROUPS) || threads != groups * 64
        || origin + 12 * total > u64::from(u32::MAX)
    {
        return (groups, words);
    }
    let last = match width {
        0 => total - 1,
        2 => u64::from((vertices - 1).min(u32::from(u16::MAX))),
        _ => u64::from(vertices - 1),
    };
    if u64::from(vbias) + u64::from(stride) * last + 12 > (1u64 << 32) {
        return (groups, words);
    }
    // Each 12-byte vertex shifts the output back by four bytes modulo
    // 16. Peel at most three. A tightly packed nonindexed stream can
    // instead copy four original words at a time starting at the origin.
    let linear = width == 0 && stride == 12;
    let lead = if linear { 0 } else { (origin >> 2) & 3 };
    let rows = if linear { (total as u32).div_ceil(4) } else { (total - lead) as u32 / 4 };
    let groups = rows.div_ceil(64).min(MOST_GROUPS);
    words[12] = groups * 64;
    words[13] = if linear { 3 } else { 2 };
    (groups, words)
}

const HELPERS: &str = r"uint4 copyIndices(uint atVertex) {
    [branch]
    if (index_size == 2u) {
        uint addr = ibias + 2u * atVertex;
        [branch]
        if ((addr & 2u) != 0u) {
            uint3 w = ib.Load3(addr & ~3u);
            return uint4(w.x >> 16u, w.y & 65535u, w.y >> 16u, w.z & 65535u);
        }
        uint2 p = ib.Load2(addr);
        return uint4(p.x & 65535u, p.x >> 16u, p.y & 65535u, p.y >> 16u);
    }
    [branch]
    if (index_size == 4u) return ib.Load4(ibias + 4u * atVertex);
    return atVertex + uint4(0u, 1u, 2u, 3u);
}
uint edgeIndex(uint atVertex) {
    if (index_size == 2u) {
        uint addr = ibias + 2u * atVertex;
        return (ib.Load(addr & ~3u) >> ((addr & 2u) * 8u)) & 65535u;
    }
    if (index_size == 4u) return ib.Load(ibias + 4u * atVertex);
    return atVertex;
}
void copyWords(uint atVertex, out uint4 x, out uint4 y, out uint4 z) {
    uint4 ids = min(copyIndices(atVertex), vertices - 1u);
    uint3 a = pointBits(ids.x);
    uint3 b = pointBits(ids.y);
    uint3 c = pointBits(ids.z);
    uint3 d = pointBits(ids.w);
    x = uint4(a, b.x);
    y = uint4(b.yz, c.xy);
    z = uint4(c.z, d);
}
";

const START: &str = r"    [branch]
    if (unused0 == 3u) {
        uint origin = 4u * (geometries + 2u) + 36u * first;
        uint wordCount = 9u * triangles;
        uint full = wordCount >> 2u;
        [loop]
        for (uint k = id.x; k < full; k += threads) {
            outb.Store4(origin + 16u * k, vb.Load4(vbias + 16u * k));
        }
        uint tail = 4u * full + id.x;
        if (tail < wordCount) outb.Store(origin + 4u * tail, vb.Load(vbias + 4u * tail));
        return;
    }
    [branch]
    if (unused0 == 2u) {
        uint origin = 4u * (geometries + 2u) + 36u * first;
        uint n = 3u * triangles;
        uint lead = (origin >> 2u) & 3u;
        uint blocks = (n - lead) >> 2u;
        uint alignedDest = origin + 12u * lead;
";

const DIRECT: &str = r"        [loop]
        for (uint k = id.x; k < blocks; k += threads) {
            uint4 x, y, z;
            copyWords(lead + 4u * k, x, y, z);
            uint dst = alignedDest + 48u * k;
            outb.Store4(dst, x);
            outb.Store4(dst + 16u, y);
            outb.Store4(dst + 32u, z);
        }
";

const TILED: &str = r"        [loop]
        for (uint baseRow = groupId.x * 64u; baseRow < blocks; baseRow += threads) {
            uint activeRows = min(blocks - baseRow, 64u);
            if (lane < activeRows) {
                uint4 x, y, z;
                copyWords(lead + 4u * (baseRow + lane), x, y, z);
                copyTile[3u * lane] = x;
                copyTile[3u * lane + 1u] = y;
                copyTile[3u * lane + 2u] = z;
            }
            GroupMemoryBarrierWithGroupSync();
            [loop]
            for (uint i = lane; i < 3u * activeRows; i += 64u) {
                outb.Store4(alignedDest + 48u * baseRow + 16u * i, copyTile[i]);
            }
            if (blocks - baseRow > threads) {
                GroupMemoryBarrierWithGroupSync();
            }
        }
";

const END: &str = r"        uint edge = id.x < lead ? id.x : 4u * blocks + id.x;
        [branch]
        if (edge < n) {
            uint v = min(edgeIndex(edge), vertices - 1u);
            outb.Store3(origin + 12u * edge, pointBits(v));
        }
        return;
    }
";

// Substitution points are checked in the parent. Both modes keep the
// original header code, the generic path and the full root signature.
pub(super) fn source(functions: &str, header: &str, fallback: &str, mode: Mode) -> String {
    let (storage, body) = if mode == Mode::Tiles {
        ("groupshared uint4 copyTile[192];\n", TILED)
    } else {
        ("", DIRECT)
    };
    let entry = "[numthreads(64, 1, 1)]\nvoid main(uint3 id : SV_DispatchThreadID, uint3 groupId : SV_GroupID, uint lane : SV_GroupIndex) {";
    [functions, super::RAW, HELPERS, storage, entry, header, START, body, END, fallback].concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Path, TRIANGLES, classify};

    fn packet(count: u32, first: u32, width: u32, stride: u32) -> (u32, [u32; 16]) {
        let groups = count.div_ceil(64).clamp(1, MOST_GROUPS);
        let vertices = if width == 0 { count.saturating_mul(3) } else { 65537 };
        (groups, [count, first, 0, 1, 6, stride, vertices, 4, width, 0, 0, 0, groups * 64, 0, 0, 0])
    }

    #[test]
    fn guards_leave_unsupported_constants_and_failed_installations_untouched() {
        let (g, base) = packet(300, 0, 4, 12);
        assert_eq!(super::super::launch(None, g, base), (g, base));
        for (i, value) in [
            (0, 127), (0, u32::MAX), (1, u32::MAX), (2, 1), (3, u32::MAX),
            (4, 10), (5, 8), (5, 14), (5, 32768), (6, 0), (6, u32::MAX), (7, 2),
            (7, 16), (8, 1), (8, 8), (9, 2), (9, 16), (10, 1), (12, 1), (13, 1),
        ] {
            let mut w = base;
            w[i] = value;
            assert_eq!(launch(g, w), (g, w), "field {i} value {value}");
        }
        let mut short = base;
        short[8] = 0;
        short[6] = 899;
        assert_eq!(launch(g, short), (g, short));
        let (g, wide) = packet(200000, 0, 0, 32764);
        assert_eq!(launch(g, wide), (g, wide));
    }

    #[test]
    fn every_vertex_belongs_to_exactly_one_block_or_edge() {
        for count in 128..=520 {
            for first in 0..4 {
                let (old, w) = packet(count, first, 2, 28);
                let (g, w) = launch(old, w);
                assert_eq!(w[13], 2);
                let n = count * 3;
                let base = 12 + first * 36;
                let lead = (base >> 2) & 3;
                let rows = (n - lead) / 4;
                assert_eq!((base + 12 * lead) % 16, 0);
                assert_eq!(g, rows.div_ceil(64));
                assert!(g <= old);
                let mut touched = vec![0u8; n as usize];
                for id in 0..w[12] {
                    if id < rows {
                        let start = (lead + 4 * id) as usize;
                        for value in &mut touched[start..start + 4] {
                            *value += 1;
                        }
                    }
                    let edge = if id < lead { id } else { 4 * rows + id };
                    if edge < n {
                        touched[edge as usize] += 1;
                    }
                }
                assert!(touched.iter().all(|&x| x == 1));
                for mode in [Mode::Quads, Mode::Tiles] {
                    assert_eq!(classify(true, Some(mode), &w, g), Path::Blocks {
                        tiled: mode == Mode::Tiles, blocks: rows, edges: n - 4 * rows, saved: old - g,
                    });
                }
            }
        }
    }

    #[test]
    fn linear_words_and_limited_dispatches_cover_the_end_without_wrapping() {
        for count in [128, 129, 130, 131, 257, 10_000_001, 100_000_000] {
            for (width, stride) in [(0, 12), (0, 12 + u32::from(count < 10_000_000) * 4), (2, 16), (4, 32)] {
                let (old, words) = packet(count, 0, width, stride);
                let (g, w) = launch(old, words);
                assert!((1..=MOST_GROUPS).contains(&g) && g <= old);
                assert_eq!(w[12], g * 64);
                if width == 0 && stride == 12 {
                    let full = 9 * count / 4;
                    assert_eq!(w[13], 3);
                    assert_eq!(classify(true, Some(Mode::Tiles), &w, g), Path::Linear(old - g));
                    assert_eq!(4 * full + (count % 4), 9 * count);
                } else {
                    assert_eq!(w[13], 2);
                    let rows = (3 * count - 3) / 4;
                    assert!((rows.div_ceil(64) == g || g == MOST_GROUPS) && rows + w[12] > rows);
                }
            }
        }
    }

    #[test]
    fn block_programs_keep_the_generic_tail_and_synchronize_complete_groups() {
        for mode in [Mode::Quads, Mode::Tiles] {
            let body = super::super::source(TRIANGLES, mode).unwrap();
            let split = "    float4 r0 = ";
            assert_eq!(body.split_once(split).unwrap().1, TRIANGLES.split_once(split).unwrap().1);
            assert_eq!(body.matches("outb.Store(0u, geometries)").count(), 1);
            assert_eq!(body.matches("GroupMemoryBarrierWithGroupSync();").count(),
                if mode == Mode::Tiles { 2 } else { 0 });
            assert!(body.contains("uint lane : SV_GroupIndex"));
            assert!(body.contains("words") || body.contains("wordCount"));
            assert!(super::super::source(&TRIANGLES.repeat(2), mode).is_none());
        }
    }

    #[test]
    fn alternation_restores_every_root_word_after_linear_and_tiled_work() {
        for mode in [Mode::Quads, Mode::Tiles] {
            let mut old = None;
            let mut active = [u32::MAX; 16];
            for (count, width, stride, tag) in [
                (127, 2, 12, 0), (128, 2, 12, 2), (129, 0, 12, 3), (129, 0, 12, 3),
                (130, 4, 16, 2), (130, 0, 16, 2), (130, 0, 12, 3), (0, 0, 12, 0),
            ] {
                let (g, w) = packet(count, 0, width, stride);
                let (_, next) = super::super::launch(Some(mode), g, w);
                let changed = crate::rt::position_constants(&mut old, &next);
                active[changed.clone()].copy_from_slice(&next[changed]);
                assert_eq!(active, next);
                assert_eq!(next[13], tag);
            }
        }
    }
}

#[cfg(test)]
pub(super) fn readback(
    device: &super::ID3D12Device, original: &super::Pass,
    mut dispatch: impl FnMut(&super::Pass, u32, u32, &[u8], &[u32], usize) -> Vec<u8>,
) {
    use super::{TRIANGLES, TRIANGLES_ROOT, pass};

    let programs = [Mode::Quads, Mode::Tiles].map(|mode| {
        let shader = super::source(TRIANGLES, mode).expect("vertex block source");
        (mode, pass(device, "test triangle blocks", &shader, &TRIANGLES_ROOT).expect("block PSO"))
    });
    let mut checked = 0;
    for k in 0..40usize {
        let width = [0, 0, 2, 2, 2, 2, 4, 4][k % 8];
        let stride = [12, 20, 12, 16, 28, 32, 12, 24][k % 8];
        let vbias = (k + k / 8) % 4 * 4;
        let ibias = ((k / 8 + k) * width) % 16;
        let count = match k {
            0 => 0,
            1 => 1,
            2 => 127,
            3 => 128,
            36.. => 1025 + k,
            _ => [128, 169, 170, 171, 172, 255, 256, 257, 258, 259, 340, 341, 342][k % 13],
        };
        let geometry = k % 3;
        let first = geometry * (k % 4 + 1);
        // One aliased upload with nonoverlapping vertex and index bytes.
        let skip = if width == 0 { 0 } else { (ibias + count * 3 * width).div_ceil(stride) + 4 };
        let vertices = if width == 0 { count * 3 } else { skip + 17 };
        let mut input = vec![0xa5; (vbias + vertices * stride).max(64)];
        for v in skip..vertices {
            let bits = [0x8000_0000u32, 1, 0x7fc1_1234, 0x7f80_0000, 0xff80_0000, 0x3f80_0000];
            for axis in 0..3 {
                let at = vbias + stride * v + 4 * axis;
                let word = if v % 7 == 6 { bits[(v + axis) % bits.len()] } else { (3 * v + axis) as u32 };
                input[at..at + 4].copy_from_slice(&word.to_le_bytes());
            }
        }
        let header = 20;
        let mut expected = vec![0xee; header + 36 * (first + count)];
        if geometry == 0 {
            expected[..4].copy_from_slice(&3u32.to_le_bytes());
        }
        let at = 4 + 4 * geometry;
        expected[at..at + 4].copy_from_slice(&(first as u32).to_le_bytes());
        if geometry == 2 {
            expected[at + 4..at + 8].copy_from_slice(&((first + count) as u32).to_le_bytes());
        }
        for i in 0..3 * count {
            let v = if width == 0 {
                i
            } else {
                let raw = if i % 13 == 12 { u32::MAX } else { (skip + (i * 7) % 17) as u32 };
                let pos = ibias + i * width;
                input[pos..pos + width].copy_from_slice(&raw.to_le_bytes()[..width]);
                (raw as usize).min(vertices - 1)
            };
            let src = vbias + stride * v;
            let dst = header + 36 * first + 12 * i;
            expected[dst..dst + 12].copy_from_slice(&input[src..src + 12]);
        }
        let groups = (count as u32).div_ceil(64).max(1);
        let constants = [
            count as u32, first as u32, geometry as u32, 3, 6, stride as u32, vertices as u32, vbias as u32,
            width as u32, ibias as u32, 0, 0, groups * 64, 0, 0, 0,
        ];
        let run = dispatch(original, TRIANGLES_ROOT.srvs, groups, &input, &constants, expected.len());
        assert_eq!(run, expected, "original position bytes {k}");
        checked += 1;
        for (mode, shader) in &programs {
            let (g, mut words) = super::launch(Some(*mode), groups, constants);
            let flag = if count < 128 { 0 } else if width == 0 && stride == 12 { 3 } else { 2 };
            assert_eq!(words[13], flag);
            let run = dispatch(shader, TRIANGLES_ROOT.srvs, g, &input, &words, expected.len());
            assert_eq!(run, expected, "{mode:?} bytes {k}");
            checked += 1;
            if k >= 36 {
                // Exercise reuse of the same shared storage without a huge
                // dispatch. Only the test uses this smaller group cap.
                assert!(g > 1);
                words[12] = 64;
                let run = dispatch(shader, TRIANGLES_ROOT.srvs, 1, &input, &words, expected.len());
                assert_eq!(run, expected, "{mode:?} strided bytes {k}");
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 128);
}
