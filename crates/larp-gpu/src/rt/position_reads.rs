//! Decode two quantised vertices per lane while keeping the same 64
//! vertices per dispatch group. Both the dispatcher and the reuse cache
//! use the original constants, output span and exact input identity.

use super::{ID3D12Device, POSITIONS, POSITIONS_ROOT, Pass, pass};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Adjacent,
    Striped,
}

fn select(value: Option<&str>) -> Option<Mode> {
    match value? {
        "adjacent" => Some(Mode::Adjacent),
        "striped" => Some(Mode::Striped),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Route {
    Original,
    Refused,
    Adjacent,
    Striped,
}

pub(super) fn make(device: &ID3D12Device) -> Option<(Pass, Route)> {
    let value = super::instance_search::trial_value("LARP_RT_POSITION_READS");
    install(select(value.as_deref()), |src| pass(device, "quantised positions", src, &POSITIONS_ROOT))
}

#[cfg(all(test, feature = "local-performance"))]
pub(super) fn combined_fixture(device: &ID3D12Device) -> Pass {
    let (program, route) = install(select(Some("adjacent")), |src| {
        pass(device, "test quantised positions", src, &POSITIONS_ROOT)
    }).expect("selected decoder");
    assert_eq!(route, Route::Adjacent);
    program
}

fn install<T>(mode: Option<Mode>, mut compile: impl FnMut(&str) -> Option<T>) -> Option<(T, Route)> {
    if let Some(mode) = mode {
        if let Some(src) = source(POSITIONS, mode)
            && let Some(program) = compile(&src)
        {
            tracing::info!(?mode, "host ray tracing: position read trial enabled");
            let route = match mode {
                Mode::Adjacent => Route::Adjacent,
                Mode::Striped => Route::Striped,
            };
            return Some((program, route));
        }
        tracing::warn!(?mode, "host ray tracing: using original position decoder");
    }
    let route = if mode.is_some() { Route::Refused } else { Route::Original };
    compile(POSITIONS).map(|p| (p, route))
}

// Reuse the real decoder's declarations, transform, swizzles and NaN
// policy. A changed entry or store layout leaves the original in place.
const ENTRY: &str = r"[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint v = id.x;
    if (v >= vertices) return;
";
const LOAD: &str = "    uint2 d = vb.Load2(bias + 32u + stride * v);\n";
const STORE: &str = "    outb.Store3(12u * v, u);\n}\n";
const HELPER: &str = "uint3 decoded(uint2 d, uint4 head, float3 offset, float3 scale) {\n";
const KERNEL: &str = r"    return u;
}
[numthreads(32, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
";
const ADJACENT: &str = r"    uint v = id.x * 2u;
    [branch] if (v >= vertices) return;
    uint other = v + 1u;
";
const STRIPED: &str = r"    uint v = (id.x / 32u) * 64u + (id.x % 32u);
    [branch] if (v >= vertices) return;
    uint other = v + 32u;
";
// An aligned pair in an eight-byte stream occupies exactly four words.
// Load4 requires four-byte alignment. Never read padding or the tail
// as a complete pair. Keep aliased or nonconsecutive records separate.
const WIDE: &str = r"    uint at = bias + 32u + stride * v;
    uint2 d, next = uint2(0u, 0u);
    [branch] if (stride == 8u && other < vertices && at <= 0xFFFFFFF0u) {
        uint4 both = vb.Load4(at);
        d = both.xy;
        next = both.zw;
    } else {
        d = vb.Load2(at);
        [branch] if (other < vertices) next = vb.Load2(bias + 32u + stride * other);
    }
";
const STRIPES: &str = r"    uint2 d = vb.Load2(bias + 32u + stride * v);
    uint2 next = uint2(0u, 0u);
    [branch] if (other < vertices) next = vb.Load2(bias + 32u + stride * other);
";
const WRITE: &str = r"    outb.Store3(12u * v, decoded(d, head, offset, scale));
    [branch] if (other < vertices) {
        outb.Store3(12u * other, decoded(next, head, offset, scale));
    }
}
";

fn source(original: &str, mode: Mode) -> Option<String> {
    let (declarations, body) = original.split_once(ENTRY)?;
    let (header, math) = body.strip_suffix(STORE)?.split_once(LOAD)?;
    let (pair, reads) = match mode {
        Mode::Adjacent => (ADJACENT, WIDE),
        Mode::Striped => (STRIPED, STRIPES),
    };
    Some([declarations, HELPER, math, KERNEL, pair, header, reads, WRITE].concat())
}

// The cursor calls add only on a real miss, before either route for
// command recording. Counts do not imply the command executed on the GPU.
#[cfg(any(test, feature = "diagnostics"))]
#[derive(Default)]
pub(super) struct Recording {
    calls: u64,
    vertices: u64,
    reused: u64,
    adjacent: u64,
    striped: u64,
    dense: u64,
}

#[cfg(any(test, feature = "diagnostics"))]
impl Recording {
    pub(super) fn add(&mut self, vertices: u32, stride: u32) {
        if vertices == 0 {
            return;
        }
        let n = u64::from(vertices);
        self.calls += 1;
        self.vertices += n;
        self.adjacent += n / 2;
        self.striped += (n / 64) * 32 + (n % 64).saturating_sub(32);
        if stride == 8 {
            self.dense += n / 2;
        }
    }

    pub(super) fn reused(&mut self, hits: u64) {
        self.reused += hits;
    }

    #[cfg(feature = "diagnostics")]
    pub(super) fn finish(self, route: Route) {
        use crate::trial_counts as c;
        let slot = match route {
            Route::Original => &c::POS_ORIGINAL,
            Route::Refused => &c::POS_REFUSED,
            Route::Adjacent => {
                c::POS_PAIRS.add(self.adjacent);
                c::POS_WIDE.add(self.dense);
                &c::POS_ADJACENT
            }
            Route::Striped => {
                c::POS_PAIRS.add(self.striped);
                &c::POS_STRIPED
            }
        };
        slot.add(self.calls);
        c::POS_INPUTS.add(self.vertices);
        c::POS_REUSED.add(self.reused);
    }
}

#[cfg(test)]
const LENGTHS: [u32; 20] = [
    0, 1, 2, 3, 30, 31, 32, 33, 34, 62, 63, 64, 65, 95, 96, 97, 127, 128, 129, 257,
];

#[cfg(test)]
const CASES: usize = 4 * LENGTHS.len();

// Exact power-of-two cases have a separate scalar oracle. For scales
// susceptible to contraction or involving signed zero, compare to the device's original program.
#[cfg(test)]
fn fixture(k: usize) -> (Vec<u8>, [u32; 4], Option<Vec<u8>>) {
    let family = k / LENGTHS.len();
    let n = LENGTHS[k % LENGTHS.len()];
    let bias = 4 * ((k + family) % 4);
    let stride = [8, 12, 8, 20, 36][(k + family) % 5];
    let order = [0u32, 1, 2, u32::MAX][(k + 3 * family) % 4];
    let (mut offset, mut scale) = ([1.0f32, -16.0, 8.0], [0.5f32, -0.25, 2.0]);
    match family {
        0 => {}
        1 => match k % 5 {
            0 => offset[0] = f32::NAN,
            1 => scale[1] = f32::INFINITY,
            2 => offset[2] = -2.0e10,
            3 => scale[2] = 262144.0,
            _ => offset[0] = f32::from_bits(0x5015_02f9),
        },
        2 => {
            offset = [-0.0, 0.0, -0.0];
            scale = [-1.0, 0.5, -2.0];
        }
        _ => {
            offset = [0.125, -19.72, 1.01];
            scale = [0.03451, -0.354, 1.23];
        }
    }
    let start = bias + 32;
    let span = if n == 0 { 0 } else { (n as usize - 1) * stride + 8 };
    let mut bytes = vec![0xa5u8; start + span];
    let mut put = |i: usize, word: u32| bytes[i..i + 4].copy_from_slice(&word.to_le_bytes());
    for axis in 0..3 {
        put(bias + 4 * axis, offset[axis].to_bits());
        put(bias + 16 + 4 * axis, scale[axis].to_bits());
    }
    put(bias + 12, order);
    let mut expected = Vec::new();
    for i in 0..n {
        let [x, y, z] = match i {
            0 => [0, 0, 0],
            1 => [0xffffff, 0xffffff, 0xffff],
            _ => [(i * 51043) & 0xffffff, (i * 319451) & 0xffffff, (i * 35037) & 0xffff],
        };
        let at = start + i as usize * stride;
        put(at, (x << 8) | (y & 0xff));
        put(at + 4, (z << 16) | (y >> 8));
        let p = [x, y, z];
        let [a, b, c] = [0usize, 1, 2].map(|j| (p[j] as f32 * scale[j] + offset[j]).to_bits());
        let words = if [a, b, c].iter().any(|&w| w & 0x7fff_ffff > 0x5015_02f9) {
            [0x7fc0_0000u32; 3]
        } else {
            match order { 0 => [c, b, a], 1 => [b, c, a], _ => [a, b, c] }
        };
        for w in words {
            expected.extend_from_slice(&w.to_le_bytes());
        }
    }
    (bytes, [n, stride as u32, bias as u32, 0], (family < 2).then_some(expected))
}

#[cfg(test)]
pub(super) fn readback(
    device: &ID3D12Device, original: &Pass,
    mut dispatch: impl FnMut(&Pass, u32, u32, &[u8], &[u32], usize) -> Vec<u8>,
) {
    let [adjacent, striped] = [Mode::Adjacent, Mode::Striped].map(|mode| {
        let src = source(POSITIONS, mode).unwrap();
        pass(device, "test quantised positions", &src, &POSITIONS_ROOT).expect("position PSO")
    });
    for k in 0..CASES {
        let (input, args, expected) = fixture(k);
        let groups = args[0].div_ceil(64).max(1);
        let len = args[0] as usize * 12;
        let reference = dispatch(original, 1, groups, &input, &args, len);
        if let Some(expected) = expected {
            assert_eq!(reference, expected, "scalar case {k} {args:?}");
        }
        for (name, program) in [("adjacent", &adjacent), ("striped", &striped)] {
            let actual = dispatch(program, 1, groups, &input, &args, len);
            assert_eq!(actual, reference, "{name} case {k} {args:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_source_keeps_the_guard_and_original_math() {
        let (bindings, body) = POSITIONS.split_once(ENTRY).unwrap();
        let (header, math) = body.strip_suffix(STORE).unwrap().split_once(LOAD).unwrap();
        for mode in [Mode::Adjacent, Mode::Striped] {
            let program = source(POSITIONS, mode).unwrap();
            assert!(program.starts_with(bindings));
            assert_eq!(program.matches(header).count(), 1);
            assert_eq!(program.matches(math).count(), 1);
            assert_eq!(program.matches("outb.Store3").count(), 2);
            assert!(program.contains("[numthreads(32, 1, 1)]"));
            assert!(program.find("if (v >= vertices) return").unwrap() < program.find("vb.Load4").unwrap());
            assert!(program.ends_with(WRITE));
            assert_eq!(program.contains("vb.Load4(at)"), mode == Mode::Adjacent);
            for missing in [ENTRY, LOAD, STORE] {
                assert!(source(&POSITIONS.replace(missing, ""), mode).is_none());
            }
        }
    }

    #[test]
    fn only_explicit_position_modes_build_one_optional_program_with_fallback() {
        for bad in [None, Some(""), Some("1"), Some("Striped"), Some("adjacent ")] {
            assert_eq!(select(bad), None);
            let mut calls = 0;
            let result = install(select(bad), |src| { calls += 1; Some(src == POSITIONS) });
            assert_eq!(result, Some((true, Route::Original)));
            assert_eq!(calls, 1);
        }
        for (key, route) in [("adjacent", Route::Adjacent), ("striped", Route::Striped)] {
            let mode = select(Some(key));
            assert_eq!(install(mode, |src| Some(src != POSITIONS)), Some((true, route)));
            let mut calls = Vec::new();
            let fallback = install(mode, |src| {
                calls.push(src == POSITIONS);
                (src == POSITIONS).then_some(())
            });
            assert_eq!(calls, [false, true]);
            assert_eq!(fallback, Some(((), Route::Refused)));
            assert!(install::<()>(mode, |_| None).is_none());
        }
    }

    #[test]
    fn position_accounting_follows_live_pairs_across_each_tail() {
        for n in 0u32..=513 {
            let mut rec = Recording::default();
            rec.reused(7);
            rec.add(n, 8);
            rec.add(n, 12);
            assert_eq!(rec.calls, if n == 0 { 0 } else { 2 });
            assert_eq!(rec.vertices, u64::from(n) * 2);
            assert_eq!(rec.reused, 7);
            for mode in [Mode::Adjacent, Mode::Striped] {
                let mut visits = vec![0u8; n as usize];
                let mut pairs = 0;
                for lane in 0..n.div_ceil(64).max(1) * 32 {
                    let (v, step) = match mode {
                        Mode::Adjacent => (lane * 2, 1),
                        Mode::Striped => ((lane / 32) * 64 + lane % 32, 32),
                    };
                    if v < n {
                        visits[v as usize] += 1;
                        if v + step < n {
                            visits[(v + step) as usize] += 1;
                            pairs += 1;
                        }
                    }
                }
                assert!(visits.iter().all(|&x| x == 1));
                if mode == Mode::Adjacent {
                    assert_eq!(rec.adjacent, 2 * pairs);
                    assert_eq!(rec.dense, pairs);
                } else {
                    assert_eq!(rec.striped, 2 * pairs);
                }
            }
        }
    }

    #[test]
    fn position_fixtures_end_at_the_last_real_record() {
        let mut seen = [false; 4];
        for k in 0..CASES {
            let (bytes, [n, stride, bias, unused], expected) = fixture(k);
            let span = if n == 0 { 0 } else { (n - 1) * stride + 8 };
            assert_eq!(bytes.len(), (bias + 32 + span) as usize);
            seen[bias as usize / 4] = true;
            assert_eq!(unused, 0);
            if let Some(data) = expected {
                assert_eq!(data.len(), 12 * n as usize);
            }
        }
        assert!(seen.into_iter().all(|x| x));
        let (_, _, one) = fixture(1);
        let first = one.unwrap();
        assert_eq!(first, [-16.0f32, 8.0, 1.0].into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>());
        let (_, _, invalid) = fixture(22);
        assert_eq!(invalid.unwrap(), 0x7fc0_0000u32.to_le_bytes().repeat(6));
    }

    #[test]
    fn position_programs_compile_for_the_live_decoder_profile() {
        use super::super::{D3DCompile, ID3DBlob, PCSTR, s};
        for mode in [Mode::Adjacent, Mode::Striped] {
            let src = source(POSITIONS, mode).unwrap();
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
