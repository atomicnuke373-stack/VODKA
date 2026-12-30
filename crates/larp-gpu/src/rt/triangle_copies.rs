//! Optional private position copies. Preserve the pool format, dispatch
//! order and header writer. The translated programs still see 36 bytes
//! per triangle. The original shader is a complete fallback.

mod blocks;

use super::{ID3D12Device, MOST_GROUPS, Pass, TRIANGLES, TRIANGLES_ROOT, pass};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Pairs,
    Shared,
    Quads,
    Tiles,
}

fn choose(value: Option<&str>) -> Option<Mode> {
    match value? {
        "pairs" => Some(Mode::Pairs),
        "shared" => Some(Mode::Shared),
        "quads" => Some(Mode::Quads),
        "tiles" => Some(Mode::Tiles),
        _ => None,
    }
}

fn requested() -> Option<Mode> {
    static MODE: std::sync::OnceLock<Option<Mode>> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| choose(super::instance_search::trial_value("LARP_RT_TRIANGLE_COPIES").as_deref()))
}

pub(super) fn make(device: &ID3D12Device) -> Option<(Pass, Option<Mode>)> {
    let mode = requested();
    install(mode, |shader| pass(device, "triangle positions", shader, &TRIANGLES_ROOT))
}

fn install<T>(mode: Option<Mode>, mut compile: impl FnMut(&str) -> Option<T>) -> Option<(T, Option<Mode>)> {
    if let Some(mode) = mode {
        if let Some(p) = source(TRIANGLES, mode).and_then(|s| compile(&s)) {
            tracing::info!(?mode, "host ray tracing: triangle copy trial enabled");
            return Some((p, Some(mode)));
        }
        tracing::warn!(?mode, "host ray tracing: using original triangle copies");
    }
    compile(TRIANGLES).map(|p| (p, None))
}

// The call site builds a new array before each dispatch. Only the shader
// successfully installed during preparation understands word 13. Keep the
// previous root image in sync even when large and small jobs alternate.
#[inline]
pub(super) fn launch(installed: Option<Mode>, groups: u32, mut words: [u32; 16]) -> (u32, [u32; 16]) {
    if matches!(installed, Some(Mode::Quads | Mode::Tiles)) {
        return blocks::launch(groups, words);
    }
    let [count, first, geometry, geometries, format, stride, vertices, vbias,
        width, ibias, transform, _, threads, spare, _, _] = words;
    if installed.is_none() || format != 6 || width != 2 || transform != 0 || vertices == 0
        || vbias >= 16 || vbias % 4 != 0 || stride % 4 != 0 || stride > 0x7fff
        || ibias >= 16 || ibias % 2 != 0 || geometry >= geometries || spare != 0
        || !(1..=MOST_GROUPS).contains(&groups) || groups * 64 != threads
        || 4 * (u64::from(geometries) + 2) + 36 * (u64::from(first) + u64::from(count)) > u64::from(u32::MAX)
    {
        return (groups, words);
    }
    // A two-byte bias uses the old load on the first triangle. That puts
    // the rest on dword boundaries. Leave any final singleton unpaired.
    let pairs = count.saturating_sub((ibias >> 1) & 1) / 2;
    if pairs < 64 {
        return (groups, words);
    }
    let launch = pairs.div_ceil(64).min(MOST_GROUPS);
    words[12] = launch * 64;
    words[13] = 1;
    (launch, words)
}

const RAW: &str = r"
uint3 pointBits(uint v) {
    return vb.Load3(vbias + stride * v);
}
";

const REUSE: &str = r"
uint3 reuseBits(uint v, uint3 ids, uint3 a, uint3 b, uint3 c) {
    [branch]
    if (any(ids == v)) return v == ids.x ? a : (v == ids.y ? b : c);
    return pointBits(v);
}
";

const PAIRS: &str = r"    [branch]
    if (unused0 == 1u) {
        uint beginPair = (ibias >> 1u) & 1u;
        uint pairCount = (triangles - beginPair) >> 1u;
        uint endPair = beginPair + 2u * pairCount;
        uint origin = 4u * (geometries + 2u) + 36u * first;
        [loop]
        for (uint k = id.x; k < pairCount; k += threads) {
            uint tri = beginPair + 2u * k;
            uint3 packedIds = ib.Load3(ibias + 6u * tri);
            uint3 lowIds = min(uint3(packedIds.x & 65535u, packedIds.x >> 16u, packedIds.y & 65535u), vertices - 1u);
            uint3 highIds = min(uint3(packedIds.y >> 16u, packedIds.z & 65535u, packedIds.z >> 16u), vertices - 1u);
            uint3 a = pointBits(lowIds.x);
            uint3 b = pointBits(lowIds.y);
            uint3 c = pointBits(lowIds.z);
            uint baseAt = origin + 36u * tri;
            outb.Store3(baseAt, a);
            outb.Store3(baseAt + 12u, b);
            outb.Store3(baseAt + 24u, c);
            outb.Store3(baseAt + 36u, pointBits(highIds.x));
            outb.Store3(baseAt + 48u, pointBits(highIds.y));
            outb.Store3(baseAt + 60u, pointBits(highIds.z));
        }
        [branch]
        if ((id.x == 0u && beginPair != 0u) || (id.x == 1u && endPair != triangles)) {
            uint tri = id.x == 0u ? 0u : endPair;
            uint3 ids = min(indices_of(3u * tri), vertices - 1u);
            uint baseAt = origin + 36u * tri;
            outb.Store3(baseAt, pointBits(ids.x));
            outb.Store3(baseAt + 12u, pointBits(ids.y));
            outb.Store3(baseAt + 24u, pointBits(ids.z));
        }
        return;
    }
";

fn source(base: &str, mode: Mode) -> Option<String> {
    const ENTRY: &str = "[numthreads(64, 1, 1)]\nvoid main(uint3 id : SV_DispatchThreadID) {";
    const BODY: &str = "    float4 r0 = float4(0.0, 0.0, 0.0, 0.0);";
    let (functions, main) = base.split_once(ENTRY)?;
    let (header, rest) = main.split_once(BODY)?;
    if main.contains(ENTRY) || rest.contains(BODY) || !functions.contains("uint threads; uint unused0;")
        || !header.ends_with("first + triangles);\n    }\n")
    {
        return None;
    }
    if matches!(mode, Mode::Quads | Mode::Tiles) {
        let fallback = &main[header.len()..];
        return Some(blocks::source(functions, header, fallback, mode));
    }
    let mut pairs = PAIRS.to_owned();
    let reuse = if mode == Mode::Shared {
        for axis in ["x", "y", "z"] {
            let needle = format!("pointBits(highIds.{axis})");
            if pairs.matches(needle.as_str()).count() != 1 {
                return None;
            }
            pairs = pairs.replace(needle.as_str(), &format!("reuseBits(highIds.{axis}, lowIds, a, b, c)"));
        }
        REUSE
    } else {
        ""
    };
    Some([functions, RAW, reuse, ENTRY, header, &pairs, BODY, rest].concat())
}

#[cfg(any(test, feature = "diagnostics"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Path {
    Original,
    Refused,
    Generic,
    Paired(Mode, u32, u32),
    Blocks { tiled: bool, blocks: u32, edges: u32, saved: u32 },
    Linear(u32),
}

#[cfg(any(test, feature = "diagnostics"))]
fn classify(selected: bool, installed: Option<Mode>, words: &[u32; 16], groups: u32) -> Path {
    let Some(mode) = installed else {
        return if selected { Path::Refused } else { Path::Original };
    };
    if matches!(mode, Mode::Quads | Mode::Tiles) {
        let saved = words[0].div_ceil(64).clamp(1, MOST_GROUPS).saturating_sub(groups);
        if words[13] == 3 {
            return Path::Linear(saved);
        }
        if words[13] == 2 {
            // The copy starts at word geometries + 2 + 9 * first.
            let lead = (words[3] + 2 + 9 * words[1]) & 3;
            let vertices = 3 * words[0];
            let blocks = (vertices - lead) / 4;
            return Path::Blocks { tiled: mode == Mode::Tiles, blocks, edges: vertices - 4 * blocks, saved };
        }
        return Path::Generic;
    }
    if words[13] != 1 {
        return Path::Generic;
    }
    let pairs = words[0].saturating_sub((words[9] >> 1) & 1) / 2;
    let reference = words[0].div_ceil(64).clamp(1, MOST_GROUPS);
    Path::Paired(mode, pairs, reference.saturating_sub(groups))
}

// Count only commands that reached the actual recording. A recorded
// dispatch may never execute. No estimate of memory traffic or hits.
#[cfg(feature = "diagnostics")]
pub(super) fn issued(installed: Option<Mode>, words: &[u32; 16], groups: u32) {
    use crate::trial_counts as c;
    c::TRI_INPUTS.add(u64::from(words[0]));
    match classify(requested().is_some(), installed, words, groups) {
        Path::Original => c::TRI_ORIGINAL.add(1),
        Path::Refused => c::TRI_REFUSED.add(1),
        Path::Generic => c::TRI_GENERIC.add(1),
        Path::Paired(mode, pairs, avoided) => {
            match mode {
                Mode::Pairs => c::TRI_PAIR.add(1),
                Mode::Shared => c::TRI_SHARED.add(1),
                Mode::Quads | Mode::Tiles => unreachable!("only paired modes issue a paired call"),
            }
            c::TRI_PAIRS.add(u64::from(pairs));
            c::TRI_GROUPS_AVOIDED.add(u64::from(avoided));
        }
        Path::Blocks { tiled, blocks, edges, saved } => {
            if tiled { c::TRI_TILES.add(1) } else { c::TRI_QUADS.add(1) }
            c::TRI_BLOCKS.add(u64::from(blocks));
            c::TRI_EDGES.add(u64::from(edges));
            c::TRI_GROUPS_AVOIDED.add(u64::from(saved));
        }
        Path::Linear(saved) => {
            c::TRI_LINEAR.add(1);
            c::TRI_GROUPS_AVOIDED.add(u64::from(saved));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observed_counts_use_the_installed_pass_and_recorded_groups() {
        for (count, bias, paired) in [
            (0, 2, None), (128, 2, None), (128, 0, Some((64, 1))), (130, 2, Some((64, 2))),
            (258, 0, Some((129, 2))), (MOST_GROUPS * 128 + 2, 0, Some((MOST_GROUPS * 64 + 1, 0))),
        ] {
            let (groups, base) = packet(count, bias);
            assert_eq!(classify(false, None, &base, groups), Path::Original);
            assert_eq!(classify(true, None, &base, groups), Path::Refused);
            for mode in [Mode::Pairs, Mode::Shared] {
                let (g, words) = launch(Some(mode), groups, base);
                let expected = paired.map_or(Path::Generic, |(pairs, saved)| Path::Paired(mode, pairs, saved));
                assert_eq!(classify(true, Some(mode), &words, g), expected);
            }
        }
    }

    fn packet(count: u32, bias: u32) -> (u32, [u32; 16]) {
        let groups = count.div_ceil(64).clamp(1, MOST_GROUPS);
        (groups, [count, 0, 0, 1, 6, 12, 256, 0, 2, bias, 0, 0, groups * 64, 0, 0, 0])
    }

    #[test]
    fn only_explicit_triangle_modes_with_a_working_program_can_pair() {
        for v in [None, Some(""), Some("1"), Some("0"), Some("Pairs"), Some("shared ")] {
            assert_eq!(choose(v), None);
        }
        for (name, mode) in [("pairs", Mode::Pairs), ("shared", Mode::Shared),
            ("quads", Mode::Quads), ("tiles", Mode::Tiles)] {
            assert_eq!(choose(Some(name)), Some(mode));
            let mut calls = Vec::new();
            let installed = install(Some(mode), |s| {
                calls.push(s == TRIANGLES);
                (s == TRIANGLES).then_some(17)
            });
            assert_eq!(calls, [false, true]);
            assert_eq!(installed, Some((17, None)));
            assert_eq!(install(Some(mode), |_| None::<u32>), None);
            assert_eq!(install(Some(mode), |s| (s != TRIANGLES).then_some(12)), Some((12, Some(mode))));
        }
        assert_eq!(install(None, |s| Some(s == TRIANGLES)), Some((true, None)));
    }

    #[test]
    fn paired_source_keeps_one_header_and_the_original_fallback() {
        for mode in [Mode::Pairs, Mode::Shared] {
            let s = source(TRIANGLES, mode).unwrap();
            assert_eq!(s.matches("outb.Store(0u, geometries)").count(), 1);
            assert_eq!(s.matches("ib.Load3(").count(), 1);
            assert_eq!(s.matches("reuseBits(highIds.").count(), if mode == Mode::Shared { 3 } else { 0 });
            let body = "    float4 r0 = ";
            assert_eq!(s.split_once(body).unwrap().1, TRIANGLES.split_once(body).unwrap().1);
            for invalid in [
                TRIANGLES.replace("uint unused0;", "uint used;"),
                TRIANGLES.replace("first + triangles", "newLimit"),
                TRIANGLES.repeat(2),
            ] {
                assert!(source(&invalid, mode).is_none());
            }
        }
    }

    #[test]
    fn unsupported_layouts_and_zero_sized_inputs_keep_every_original_word() {
        let (groups, base) = packet(512, 0);
        assert_eq!(launch(None, groups, base), (groups, base));
        for (field, value) in [
            (0, 0), (1, u32::MAX), (2, 1), (3, 0), (3, u32::MAX), (4, 10),
            (5, 14), (5, 1 << 20), (6, 0), (7, 2), (7, 16), (8, 0), (8, 4),
            (9, 1), (9, 16), (10, 1), (12, 0), (13, 1),
        ] {
            let mut w = base;
            w[field] = value;
            assert_eq!(launch(Some(Mode::Shared), groups, w), (groups, w), "field {field}");
        }
        for count in [0, 1, 2, 3, 63, 64, 127, u32::MAX] {
            let (g, w) = packet(count, 2);
            assert_eq!(launch(Some(Mode::Pairs), g, w), (g, w));
        }
    }

    #[test]
    fn each_lane_reads_aligned_pairs_and_leaves_at_most_two_singletons() {
        for bias in (0..16).step_by(2) {
            for count in 0..=521 {
                let (groups, base) = packet(count, bias);
                let (g, w) = launch(Some(Mode::Pairs), groups, base);
                let head = (bias / 2) % 2;
                if count < 128 + head {
                    assert_eq!((g, w), (groups, base));
                    continue;
                }
                let mut seen = vec![0; count as usize];
                let pairs = (count - head) / 2;
                assert_eq!(g, pairs.div_ceil(64));
                assert_eq!((w[12], w[13]), (g * 64, 1));
                for i in 0..w[12] {
                    let mut k = i;
                    while k < pairs {
                        let tri = head + 2 * k;
                        let at = bias + 6 * tri;
                        assert_eq!(at % 4, 0);
                        assert!(at + 12 <= bias + 6 * count);
                        seen[tri as usize] += 1;
                        seen[tri as usize + 1] += 1;
                        k += w[12];
                    }
                    let end = head + 2 * pairs;
                    if (i == 0 && head != 0) || (i == 1 && end != count) {
                        seen[if i == 0 { 0 } else { end as usize }] += 1;
                    }
                }
                assert!(seen.iter().all(|v| *v == 1));
            }
        }
    }

    #[test]
    fn launches_step_after_the_group_limit_and_fit_the_pool() {
        let span = MOST_GROUPS * 64;
        for count in [span * 2, span * 2 + 2, span * 5 + 1, (u32::MAX - 12) / 36] {
            let (groups, base) = packet(count, 0);
            let (g, w) = launch(Some(Mode::Shared), groups, base);
            assert_eq!((g, w[12], w[13]), (MOST_GROUPS, span, 1));
            let pairs = count / 2;
            let visited: u32 = (0..span).map(|i| (pairs - i).div_ceil(w[12])).sum();
            assert_eq!(visited, pairs);
        }
        let (g, w) = packet((u32::MAX - 12) / 36 + 1, 0);
        assert_eq!(launch(Some(Mode::Pairs), g, w), (g, w));
    }

    #[test]
    fn partial_position_updates_clear_both_dispatch_words() {
        for mode in [Mode::Pairs, Mode::Shared] {
            let mut history = None;
            let mut image = [u32::MAX; 16];
            for (count, bias) in [(128, 0), (128, 2), (129, 2), (129, 2), (0, 2), (513, 14)] {
                let (g, base) = packet(count, bias);
                let (_, w) = launch(Some(mode), g, base);
                let span = super::super::position_constants(&mut history, &w);
                image[span.clone()].copy_from_slice(&w[span]);
                assert_eq!(image, w);
            }
        }
    }
}

#[cfg(test)]
pub(super) fn readback(
    device: &ID3D12Device, original: &Pass,
    mut dispatch: impl FnMut(&Pass, u32, u32, &[u8], &[u32], usize) -> Vec<u8>,
) {
    let programs = [Mode::Pairs, Mode::Shared].map(|mode| {
        let shader = source(TRIANGLES, mode).expect("paired triangle source");
        (mode, pass(device, "test paired triangle copies", &shader, &TRIANGLES_ROOT).expect("triangle PSO"))
    });
    let mut eligible = 0;
    for (k, count) in [
        0u32, 1, 127, 128, 128, 129, 130, 131, 255, 256, 257, 258, 259, 511, 512, 513, 514, 515, 1024, 1025,
    ].into_iter().enumerate() {
        let ibias = (k % 8) * 2;
        let vbias = (k % 4) * 4;
        let stride = [12usize, 16, 28][k % 3];
        // All three root SRVs alias one upload in this harness. Put the
        // referenced vertices after the index bytes, with a poisoned gap.
        let origin = (ibias + count as usize * 6).div_ceil(stride) + 4;
        let vertices = origin + 9;
        let mut input = vec![0xa5; vbias + vertices * stride];
        let patterns = [
            [0x8000_0000u32, 0, 1], [0x7fc1_2345, 0x7f80_0000, 0xff80_0000],
            [0x3f80_0000, 0x4000_0000, 0x4040_0000],
        ];
        for v in 0..9 {
            let start = vbias + (origin + v) * stride;
            for (axis, bits) in patterns[v % 3].into_iter().enumerate() {
                let at = start + 4 * axis;
                input[at..at + 4].copy_from_slice(&(bits ^ ((v / 3) as u32)).to_le_bytes());
            }
        }
        let geometry = k % 3;
        let first = geometry * 5;
        let header = 4 * (3 + 2);
        let mut expected = vec![0xee; header + 36 * (first + count as usize)];
        if geometry == 0 {
            expected[..4].copy_from_slice(&3u32.to_le_bytes());
        }
        let word = 4 + 4 * geometry;
        expected[word..word + 4].copy_from_slice(&(first as u32).to_le_bytes());
        if geometry == 2 {
            expected[word + 4..word + 8].copy_from_slice(&(first as u32 + count).to_le_bytes());
        }
        for i in 0..count as usize * 3 {
            let relative = [0, 1, 2, 2, 1, 3, 4, 5, 6, 7, 8, 9, 0, 1, 2, 0, 0, 0][i % 18];
            let index = if relative == 9 { u16::MAX } else { (origin + relative) as u16 };
            let dst = ibias + i * 2;
            input[dst..dst + 2].copy_from_slice(&index.to_le_bytes());
            let src = vbias + usize::from(index).min(vertices - 1) * stride;
            let out = header + 36 * first + 12 * i;
            expected[out..out + 12].copy_from_slice(&input[src..src + 12]);
        }
        let groups = count.div_ceil(64).max(1);
        let words = [
            count, first as u32, geometry as u32, 3, 6, stride as u32, vertices as u32, vbias as u32,
            2, ibias as u32, 0, 0, groups * 64, 0, 0, 0,
        ];
        let run = dispatch(original, TRIANGLES_ROOT.srvs, groups, &input, &words, expected.len());
        assert_eq!(run, expected, "original triangle bytes, case {k}");
        let pair = count >= 128 + (ibias as u32 / 2) % 2;
        eligible += usize::from(pair);
        for (mode, shader) in &programs {
            let (g, w) = launch(Some(*mode), groups, words);
            assert_eq!(w[13], u32::from(pair));
            let run = dispatch(shader, TRIANGLES_ROOT.srvs, g, &input, &w, expected.len());
            assert_eq!(run, expected, "triangle {mode:?}, case {k}");
        }
    }
    assert_eq!(eligible, 16);
    blocks::readback(device, original, dispatch);
}
