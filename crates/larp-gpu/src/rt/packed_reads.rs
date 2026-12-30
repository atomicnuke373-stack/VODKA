//! Alternative reads for the private packed index pass. Keep both
//! triangle checks independent, including the odd final pair. No path
//! changes the root arguments, output length or dispatch shape.

use super::{DECODE, DECODE_ROOT, ID3D12Device, Pass, pass};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Blocks,
    Words,
}

fn choose(value: Option<&str>) -> Option<Mode> {
    match value? {
        "blocks" => Some(Mode::Blocks),
        "words" => Some(Mode::Words),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Route {
    Original,
    Refused,
    Blocks,
    Words,
}

// Accumulate only real calls to the cursor's dispatch callback, never
// its forecast. Publish after any indirect batch has recorded or replayed.
#[cfg(any(test, feature = "diagnostics"))]
#[derive(Default)]
pub(super) struct Recording {
    nonempty: u64,
    empty: u64,
    inputs: u64,
    reused: u64,
}

#[cfg(any(test, feature = "diagnostics"))]
impl Recording {
    pub(super) fn add(&mut self, triangles: u32) {
        if triangles == 0 {
            self.empty += 1;
        } else {
            self.nonempty += 1;
            self.inputs += u64::from(triangles);
        }
    }

    pub(super) fn reused(&mut self, hits: u64) {
        self.reused += hits;
    }

    #[cfg(feature = "diagnostics")]
    pub(super) fn finish(self, route: Route) {
        use crate::trial_counts as c;
        let slot = match route {
            Route::Original => &c::PACK_ORIGINAL,
            Route::Refused => &c::PACK_REFUSED,
            Route::Blocks => &c::PACK_BLOCKS,
            Route::Words => &c::PACK_WORDS,
        };
        slot.add(self.nonempty);
        c::PACK_INPUTS.add(self.inputs);
        c::PACK_EMPTY.add(self.empty);
        c::PACK_REUSED.add(self.reused);
    }
}

pub(super) fn make(device: &ID3D12Device) -> Option<(Pass, Route)> {
    let request = super::instance_search::trial_value("LARP_RT_PACKED_READS");
    install(choose(request.as_deref()), |src| pass(device, "packed indices", src, &DECODE_ROOT))
}

#[cfg(all(test, feature = "local-performance"))]
pub(super) fn combined_fixture(device: &ID3D12Device) -> Pass {
    let (program, route) = install(choose(Some("blocks")), |src| {
        pass(device, "test packed indices", src, &DECODE_ROOT)
    }).expect("selected decoder");
    assert_eq!(route, Route::Blocks);
    program
}

fn install<T>(mode: Option<Mode>, mut compile: impl FnMut(&str) -> Option<T>) -> Option<(T, Route)> {
    if let Some(mode) = mode {
        if let Some(program) = compile(&source(mode)) {
            tracing::info!(?mode, "host ray tracing: packed index read trial enabled");
            let route = match mode { Mode::Blocks => Route::Blocks, Mode::Words => Route::Words };
            return Some((program, route));
        }
        tracing::warn!(?mode, "host ray tracing: using original packed index decoder");
    }
    let route = if mode.is_some() { Route::Refused } else { Route::Original };
    compile(DECODE).map(|program| (program, route))
}

fn source(mode: Mode) -> String {
    let flag = match mode {
        Mode::Blocks => "#define REUSE_WORDS 0\n",
        Mode::Words => "#define REUSE_WORDS 1\n",
    };
    [flag, PAIRED].concat()
}

// A block contains 128 possible local indices. Their largest absolute
// index is (2^17 - 1) + 127. Test the last aligned dword before computing
// a byte address. The producer checks the bias and room for the offset.
const PAIRED: &str = r"
cbuffer C : register(b0) { uint triangles; uint swap; uint bias; uint vertex_count; uint ib_bytes; };
ByteAddressBuffer ib : register(t0);
RWByteAddressBuffer outb : register(u0);

uint readBase(uint blockId) {
    uint2 rec = ib.Load2(bias + 12u + 16u * blockId);
    return (((rec.x >> 14u) & 1u) << 16u) | (rec.y & 65535u);
}
uint3 locations(uint tri, uint base) {
    uint x = base + (tri & 127u);
    uint y = base + ((tri >> 7u) & 127u);
    uint z = base + ((tri >> 14u) & 127u);
    return swap == 0u ? uint3(x, y, z) : uint3(z, y, x);
}
bool fits(uint3 loc, uint available) {
    uint last = max(loc.x, max(loc.y, loc.z));
    return (last >> 1u) < available;
}
uint value16(uint indexAt, uint bits) {
    return (bits >> ((indexAt & 1u) * 16u)) & 65535u;
}
uint3 checkedValues(uint3 loc, uint3 bits) {
    uint3 v = uint3(value16(loc.x, bits.x), value16(loc.y, bits.y), value16(loc.z, bits.z));
    if (max(v.x, max(v.y, v.z)) >= vertex_count) return uint3(0u, 0u, 0u);
    return v;
}
uint readWord(uint streamAt, uint key) {
    return ib.Load(streamAt + 4u * key);
}
#if REUSE_WORDS
uint another(uint streamAt, uint key, uint3 prior, uint3 raw) {
    [branch]
    if (key == prior.x || key == prior.y || key == prior.z) {
        return key == prior.x ? raw.x : (key == prior.y ? raw.y : raw.z);
    }
    return readWord(streamAt, key);
}
#endif
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint p = id.x;
    uint t = 2u * p;
    if (t >= triangles) return;
    [branch]
    if (ib_bytes < 12u || vertex_count == 0u) {
        outb.Store3(12u * p, uint3(0u, 0u, 0u));
        return;
    }
    uint2 header = ib.Load2(bias);
    uint blocks = header.x & 131071u;
    uint words = header.y;
    uint first = 12u + 16u * blocks;
    [branch]
    if (first > ib_bytes || words > ((ib_bytes - first) >> 2u) || t >= words) {
        outb.Store3(12u * p, uint3(0u, 0u, 0u));
        return;
    }
    uint at = first + 4u * words;
    uint available = (ib_bytes - at) >> 2u;
    uint streamAt = bias + at;
    uint triAt = bias + first + 4u * t;
    bool paired = t + 1u < min(words, triangles);
    uint2 packedIds;
    [branch]
    if (paired) packedIds = ib.Load2(triAt);
    else packedIds = uint2(ib.Load(triAt), 0u);
    uint idA = packedIds.x >> 21u;
    uint idB = packedIds.y >> 21u;
    uint baseA = 0u;
    [branch]
    if (idA < blocks) baseA = readBase(idA);
    uint baseB = baseA;
    [branch]
    if (paired && idB < blocks && idB != idA) baseB = readBase(idB);
    uint3 locA = locations(packedIds.x, baseA);
    uint3 locB = locations(packedIds.y, baseB);
    uint3 a = uint3(0u, 0u, 0u);
    uint3 b = uint3(0u, 0u, 0u);
    uint3 prior = uint3(0xffffffffu, 0xffffffffu, 0xffffffffu);
    uint3 raw = uint3(0u, 0u, 0u);
    [branch]
    if (idA < blocks && fits(locA, available)) {
        prior = uint3(locA.x >> 1u, locA.y >> 1u, locA.z >> 1u);
        raw.x = readWord(streamAt, prior.x);
#if REUSE_WORDS
        raw.y = raw.x;
        [branch]
        if (prior.y != prior.x) raw.y = readWord(streamAt, prior.y);
        raw.z = prior.z == prior.x ? raw.x : raw.y;
        [branch]
        if (prior.z != prior.x && prior.z != prior.y) raw.z = readWord(streamAt, prior.z);
#else
        raw.y = readWord(streamAt, prior.y);
        raw.z = readWord(streamAt, prior.z);
#endif
        a = checkedValues(locA, raw);
    }
    [branch]
    if (paired && idB < blocks && fits(locB, available)) {
        uint3 nextKeys = uint3(locB.x >> 1u, locB.y >> 1u, locB.z >> 1u);
        uint3 more;
#if REUSE_WORDS
        more.x = another(streamAt, nextKeys.x, prior, raw);
        more.y = more.x;
        [branch]
        if (nextKeys.y != nextKeys.x) more.y = another(streamAt, nextKeys.y, prior, raw);
        more.z = nextKeys.z == nextKeys.x ? more.x : more.y;
        [branch]
        if (nextKeys.z != nextKeys.x && nextKeys.z != nextKeys.y) more.z = another(streamAt, nextKeys.z, prior, raw);
#else
        more.x = readWord(streamAt, nextKeys.x);
        more.y = readWord(streamAt, nextKeys.y);
        more.z = readWord(streamAt, nextKeys.z);
#endif
        b = checkedValues(locB, more);
    }
    outb.Store3(12u * p, uint3(a.x | (a.y << 16u), a.z | (b.x << 16u), b.y | (b.z << 16u)));
}
";

#[cfg(test)]
const CASES: usize = 34;

#[cfg(test)]
fn reference(data: &[u8], args: [u32; 5]) -> Vec<u8> {
    let [triangles, swap, bias, vertices, bytes] = args;
    let source = &data[bias as usize..][..bytes as usize];
    let word = |at: usize| u32::from_le_bytes(source[at..at + 4].try_into().unwrap());
    let mut result = vec![0; triangles.div_ceil(2) as usize * 12];
    if source.len() < 12 {
        return result;
    }
    let blocks = (word(0) & 0x1ffff) as usize;
    let words = word(4) as usize;
    let first = 12 + 16 * blocks;
    if first > source.len() || words > (source.len() - first) / 4 {
        return result;
    }
    let at = first + 4 * words;
    for t in 0..words.min(triangles as usize) {
        let tri = word(first + 4 * t);
        let block = (tri >> 21) as usize;
        if block >= blocks {
            continue;
        }
        let rec = 12 + block * 16;
        let high = if word(rec) & 0x4000 != 0 { 65536 } else { 0 };
        let start = high + (word(rec + 4) & 65535) as usize;
        let offsets = [0, 7, 14].map(|shift| at + 2 * (start + ((tri >> shift) & 127) as usize));
        if offsets.iter().any(|a| (*a & !3) + 4 > source.len()) {
            continue;
        }
        let mut values = offsets.map(|a| u16::from_le_bytes([source[a], source[a + 1]]));
        if values.iter().any(|&v| u32::from(v) >= vertices) {
            continue;
        }
        if swap != 0 {
            values.reverse();
        }
        for (dst, v) in result[6 * t..6 * t + 6].chunks_exact_mut(2).zip(values) {
            dst.copy_from_slice(&v.to_le_bytes());
        }
    }
    result
}

#[cfg(test)]
fn input(k: usize) -> (Vec<u8>, [u32; 5]) {
    let n = if k == 21 { 2 } else { [2u32, 2, 2, 2, 1, 0, 127, 128, 129, 255, 256, 257, 383, 384, 385, 513][k % 16] };
    let bias = k % 4 * 4;
    let count = match k {
        4 | 7 => n + 1,
        6 | 9 => n - 1,
        23 => 0,
        _ => n,
    };
    let vertices = match k {
        2 => 513,
        3 => 0,
        28 => 65535,
        32 | 33 => 764,
        _ => 65536,
    };
    let blocks = if k == 24 { 0 } else { 3 };
    let mut bytes = vec![0xb5; bias];
    let mut put = |x: u32| bytes.extend(x.to_le_bytes());
    put(if k == 20 { u32::MAX } else { 0xfffe_0000 | blocks });
    put(if k == 21 { u32::MAX } else { count });
    put(0xb6b6_b6b6);
    for &base in [0u32, 3, 131071].iter().take(blocks as usize) {
        put(0xffff_bfff | ((base >> 16) << 14));
        put(0xcaca_0000 | (base & 65535));
        put(0);
        put(0);
    }
    for t in 0..count {
        let first = (t / 2 * 4 + t % 2) % 124;
        let (block, a, b, c) = match k {
            8 => (t % 2, first, 0, 127),
            10 => (t % 3, 127, first, 124),
            11 => (2, 125, 126, 127),
            12 => (if t % 2 == 0 { 2047 } else { 0 }, 1, 0, 1),
            13 => (if t % 2 == 1 { 2047 } else { 0 }, 1, 0, 1),
            14 => (0, 2, 2, 2),
            15 => (0, 2, 1, 2),
            16 => (0, 0, 0, 1),
            17 => (0, 1, 2, 2),
            18 => (1, 3, 4, 3),
            28 => (0, first, 8, first + 1),
            29 => (if t % 2 == 0 { 2 } else { 0 }, 0, 1, 2),
            30 => (if t % 2 == 1 { 2 } else { 0 }, 0, 1, 2),
            33 => (0, 1 - t, 2 - t, 3 - t),
            31 => ((t / 13) % 3, t % 128, (t * 7 + 19) % 128, (t * 31 + 7) % 128),
            _ => (0, first, first + 1, first + 2),
        };
        put((block << 21) | (c << 14) | (b << 7) | a);
    }
    let body = bytes.len() - bias;
    let size = if matches!(k, 10 | 11 | 31) { 131200 } else { 132 };
    for i in 0..size {
        let v = if i == 8 { u16::MAX } else { (i as u16).wrapping_mul(251).wrapping_add(11) };
        bytes.extend(v.to_le_bytes());
    }
    let end = bytes.len() - bias;
    let len = match k {
        19 => 8,
        22 => body - 1,
        25 => body + 3,
        26 => body + 6,
        27 => body + 7,
        _ => end,
    };
    // Keep complete storage and nonzero sentinels beyond the logical
    // stream, even for a short record. Both root descriptors are raw.
    bytes.resize(bytes.len() + 512, 0xba);
    (bytes, [n, (k & 1) as u32, bias as u32, vertices, len as u32])
}

#[cfg(test)]
pub(super) fn readback(
    device: &ID3D12Device, original: &Pass,
    mut dispatch: impl FnMut(&Pass, u32, u32, &[u8], &[u32], usize) -> Vec<u8>,
) {
    let [blocks, words] = [Mode::Blocks, Mode::Words].map(|mode| {
        pass(device, "test packed reads", &source(mode), &DECODE_ROOT).expect("packed index PSO")
    });
    for k in 0..CASES {
        let (bytes, args) = input(k);
        let expected = reference(&bytes, args);
        let groups = args[0].div_ceil(128).max(1);
        for (name, p) in [("original", original), ("blocks", &blocks), ("words", &words)] {
            let result = dispatch(p, 1, groups, &bytes, &args, expected.len());
            assert_eq!(result, expected, "{name} case {k} {args:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_packed_read_modes_try_a_second_program() {
        for value in [None, Some(""), Some("1"), Some("Blocks"), Some("words ")] {
            assert_eq!(choose(value), None);
            let mut calls = 0;
            assert_eq!(install(choose(value), |s| { calls += 1; Some(s == DECODE) }), Some((true, Route::Original)));
            assert_eq!(calls, 1);
        }
        for (key, mode) in [("blocks", Mode::Blocks), ("words", Mode::Words)] {
            assert_eq!(choose(Some(key)), Some(mode));
            let mut calls = Vec::new();
            let answer = install(Some(mode), |text| {
                calls.push(text == DECODE);
                (text == DECODE).then_some(5)
            });
            assert_eq!(calls, [false, true]);
            assert_eq!(answer, Some((5, Route::Refused)));
            let installed = if key == "blocks" { Route::Blocks } else { Route::Words };
            assert_eq!(install(Some(mode), |s| Some(s == source(mode))), Some((true, installed)));
            assert_eq!(install(Some(mode), |_| None::<u8>), None);
        }
    }

    #[test]
    fn packed_work_excludes_empty_calls_and_hits() {
        let mut work = Recording::default();
        work.reused(33);
        for n in [0, 0, 1, 129, u32::MAX, 0] {
            work.add(n);
        }
        work.reused(7);
        assert_eq!((work.nonempty, work.empty, work.reused), (3, 3, 40));
        assert_eq!(work.inputs, u64::from(u32::MAX) + 130);
    }

    #[test]
    fn packed_decoder_uses_the_original_bindings_and_group_width() {
        assert_eq!((DECODE_ROOT.constants, DECODE_ROOT.srvs, DECODE_ROOT.uavs), (5, 1, 1));
        for mode in [Mode::Blocks, Mode::Words] {
            let shader = source(mode);
            assert!(shader.starts_with(if mode == Mode::Blocks { "#define REUSE_WORDS 0\n" } else { "#define REUSE_WORDS 1\n" }));
            for line in DECODE.lines().filter(|l| l.contains("register(") || l.contains("numthreads(")) {
                assert_eq!(shader.matches(line).count(), 1);
            }
        }
    }

    #[test]
    fn reference_distinguishes_word_halves_and_invalid_neighbours() {
        let read = |k| {
            let (data, args) = input(k);
            reference(&data, args).chunks_exact(2).map(|x| u16::from_le_bytes([x[0], x[1]])).collect::<Vec<_>>()
        };
        assert_eq!(read(0), [11, 262, 513, 262, 513, 764]);
        assert_eq!(read(1), [513, 262, 11, 764, 513, 262]);
        assert_eq!(read(2), [0; 6]);
        assert_eq!(read(4), [11, 262, 513, 0, 0, 0]);
        assert!(read(5).is_empty());
        for k in [3, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28] {
            assert!(read(k).iter().all(|&i| i == 0), "unexpected active triangle {k}");
        }
        assert_eq!(&read(12)[..6], &[0, 0, 0, 262, 11, 262]);
        assert_eq!(&read(13)[..6], &[262, 11, 262, 0, 0, 0]);
        assert_eq!(&read(29)[..6], &[0, 0, 0, 513, 262, 11]);
        assert_eq!(&read(30)[..6], &[11, 262, 513, 0, 0, 0]);
        assert_eq!(&read(11)[..3], &[31637, 31386, 31135]);
        assert_eq!(read(32), [11, 262, 513, 0, 0, 0]);
        assert_eq!(read(33), [0, 0, 0, 513, 262, 11]);
    }

    #[test]
    fn both_packed_programs_compile_for_the_live_decoder_profile() {
        use super::super::{D3DCompile, ID3DBlob, PCSTR, s};
        for mode in [Mode::Blocks, Mode::Words] {
            let src = source(mode);
            let mut code: Option<ID3DBlob> = None;
            let mut errors: Option<ID3DBlob> = None;
            // SAFETY: the source and string literals live through the compile.
            let result = unsafe {
                D3DCompile(
                    src.as_ptr().cast(), src.len(), PCSTR::null(), None, None,
                    s!("main"), s!("cs_5_1"), 0, 0, &mut code, Some(&mut errors),
                )
            };
            assert!(result.is_ok(), "{mode:?} {result:?}");
            assert!(code.is_some());
        }
    }
}
