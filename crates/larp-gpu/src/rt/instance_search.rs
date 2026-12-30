//! An alternate lower bound for the private instance conversion shader.
//! No table layout, work order, root signature or cached program changes.
//! The CPU producer may replace an unbuilt name with its predecessor.
//! On equality we must keep the first copy, never the hidden duplicate.

use super::{ID3D12Device, INSTANCES, INSTANCES_ROOT, Pass, pass};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Two,
    Three,
    Wide,
    Pivot,
    PivotPair,
}

mod pivots;

fn allowed(rt: Option<&str>, no_mods: Option<&str>, mixed: bool, native: bool) -> bool {
    !mixed && native && rt == Some("hardware") && no_mods == Some("1")
}

fn choose(value: Option<&str>) -> Option<Mode> {
    match value? {
        "two" => Some(Mode::Two),
        "three" => Some(Mode::Three),
        "wide" => Some(Mode::Wide),
        "pivot" => Some(Mode::Pivot),
        "pivot_pair" => Some(Mode::PivotPair),
        _ => None,
    }
}

fn requested() -> Option<Mode> {
    static MODE: std::sync::OnceLock<Option<Mode>> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| choose(trial_value("LARP_RT_INSTANCE_SEARCH").as_deref()))
}

pub(super) fn for_snapshot(table: &[u64], awaited: &[super::Awaited]) -> u64 {
    if matches!(requested(), Some(Mode::Pivot | Mode::PivotPair)) {
        pivots::stable(table, awaited)
    } else {
        0
    }
}

#[inline]
pub(super) fn constants(installed: Option<Mode>, words: [u32; 4], key: u64) -> [u32; 4] {
    if matches!(installed, Some(Mode::Pivot | Mode::PivotPair)) {
        pivots::pack(words, key)
    } else {
        words
    }
}

pub(super) fn trial_value(key: &str) -> Option<String> {
    let value = crate::trial_env::var(key).ok()?;
    let mixed = ["VODKA_TEST_JOINT", "VODKA_TEST_RT_DECODE_PACK", "VODKA_TEST_RT_DECODE_COUNTS"]
        .iter()
        .any(|key| std::env::var_os(key).is_some());
    allowed(
        std::env::var("LARP_RT").ok().as_deref(),
        std::env::var("LARP_NO_MODS").ok().as_deref(),
        mixed || crate::joint::active(),
        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
    ).then_some(value)
}

// One round fetches the midpoint and both possible next probes without
// depending on any of their results. For hi - lo >= 3 both subranges are
// nonempty. The three comparisons choose precisely the interval that two
// ordinary binary iterations would leave. Finish with the original loop.
const PROBES: &str = r"        uint rounds = 0u;
        [loop]
        while (hi - lo >= 3u && rounds < LIMIT) {
            uint span = hi - lo;
            uint a = lo + (span >> 2u);
            uint b = lo + (span >> 1u);
            uint c = b + 1u + ((hi - b - 1u) >> 1u);
            uint2 ka = table.Load2(16u * a);
            uint2 kb = table.Load2(16u * b);
            uint2 kc = table.Load2(16u * c);
            bool belowA = before(ka, blas);
            bool belowB = before(kb, blas);
            bool belowC = before(kc, blas);
            lo = belowC ? c + 1u : (belowB ? b + 1u : (belowA ? a + 1u : lo));
            hi = belowC ? hi : (belowB ? c : (belowA ? b : a));
            ++rounds;
        }
";

const LOOP: &str = "        while (lo < hi) {";

fn source(base: &str, mode: Mode) -> Option<String> {
    let (head, tail) = base.split_once(LOOP)?;
    if !head.ends_with("        uint hi = entries;\n") || tail.contains(LOOP) {
        return None;
    }
    let (head, limit) = match mode {
        Mode::Pivot => (pivots::prologue(head)?, None),
        Mode::PivotPair => (pivots::prologue(head)?, Some("2u")),
        Mode::Two => (head.to_owned(), Some("2u")),
        Mode::Three => (head.to_owned(), Some("3u")),
        Mode::Wide => (head.to_owned(), Some("16u")),
    };
    let mut probes = limit.map(|n| PROBES.replace("LIMIT", n)).unwrap_or_default();
    if mode == Mode::PivotPair {
        probes = format!("        if (useKey) {{\n{probes}        }}\n");
    }
    Some([head.as_str(), &probes, LOOP, tail].concat())
}

fn install<T>(mode: Option<Mode>, mut compile: impl FnMut(&str) -> Option<T>) -> Option<(T, Option<Mode>)> {
    if let Some(mode) = mode {
        if let Some(shader) = source(INSTANCES, mode).and_then(|s| compile(&s)) {
            tracing::info!(?mode, "host ray tracing: instance lookup trial enabled");
            return Some((shader, Some(mode)));
        }
        tracing::warn!(?mode, "host ray tracing: using original instance lookup");
    }
    compile(INSTANCES).map(|shader| (shader, None))
}

pub(super) fn make(device: &ID3D12Device) -> Option<(Pass, Option<Mode>)> {
    install(requested(), |text| pass(device, "instances with their copies", text, &INSTANCES_ROOT))
}

#[cfg(any(test, feature = "diagnostics"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Empty, Original, Refused, Short, Two, Three, Wide, NoKey, Pivot, PivotPair,
}

#[cfg(any(test, feature = "diagnostics"))]
fn route(requested: bool, installed: Option<Mode>, count: u32, words: [u32; 4]) -> Route {
    if count == 0 || words[1] == 0 {
        return Route::Empty;
    }
    match installed {
        None if requested => Route::Refused,
        None => Route::Original,
        Some(Mode::Pivot | Mode::PivotPair) if words[3] == 0 => Route::NoKey,
        Some(Mode::Pivot) => Route::Pivot,
        Some(Mode::PivotPair) => Route::PivotPair,
        Some(_) if words[1] < 3 => Route::Short,
        Some(Mode::Two) => Route::Two,
        Some(Mode::Three) => Route::Three,
        Some(Mode::Wide) => Route::Wide,
    }
}

/// Only count a command once it has been recorded. A descriptor can
/// contain a null address, so counts here do not prove a shader read.
#[cfg(feature = "diagnostics")]
pub(super) fn issued(installed: Option<Mode>, count: u32, words: [u32; 4]) {
    use crate::trial_counts as c;
    let path = route(requested().is_some(), installed, count, words);
    let event = match path {
        Route::Empty => &c::RT_LOOKUP_EMPTY,
        Route::Original => &c::RT_LOOKUP_ORIGINAL,
        Route::Refused => &c::RT_LOOKUP_REFUSED,
        Route::Short => &c::RT_LOOKUP_SHORT,
        Route::Two => &c::RT_LOOKUP_TWO,
        Route::Three => &c::RT_LOOKUP_THREE,
        Route::Wide => &c::RT_LOOKUP_WIDE,
        Route::NoKey => &c::RT_LOOKUP_NO_KEY,
        Route::Pivot => &c::RT_LOOKUP_PIVOT,
        Route::PivotPair => &c::RT_LOOKUP_PIVOT_PAIR,
    };
    event.add(1);
    if matches!(path, Route::Pivot | Route::PivotPair) {
        c::RT_LOOKUP_ENCODED_INPUTS.add(u64::from(count));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODES: [Mode; 3] = [Mode::Two, Mode::Three, Mode::Wide];
    const ALL: [Mode; 5] = [Mode::Two, Mode::Three, Mode::Wide, Mode::Pivot, Mode::PivotPair];

    #[test]
    fn dispatch_records_the_selected_shader_and_actual_root_layout() {
        let plain = [131, 13, 12, 0];
        assert_eq!(route(false, None, 131, plain), Route::Original);
        assert_eq!(route(true, None, 131, plain), Route::Refused);
        for (mode, expected) in ALL.into_iter().zip([
            Route::Two, Route::Three, Route::Wide, Route::Pivot, Route::PivotPair,
        ]) {
            let words = constants(Some(mode), plain, 0x1234_5678_9abc_def0);
            assert_eq!(route(true, Some(mode), 131, words), expected);
            assert_eq!(route(true, Some(mode), 0, [0, 5, 12, 0]), Route::Empty);
            assert_eq!(route(true, Some(mode), 8, [8, 0, 12, 0]), Route::Empty);
            if matches!(mode, Mode::Pivot | Mode::PivotPair) {
                assert_eq!(route(true, Some(mode), 131, plain), Route::NoKey);
                let single = constants(Some(mode), [1, 1, 4, 0], 1);
                assert_eq!(route(true, Some(mode), 1, single), expected);
            } else {
                assert_eq!(route(true, Some(mode), 131, [131, 2, 12, 0]), Route::Short);
            }
        }
    }

    #[test]
    fn only_explicit_native_unmodified_hardware_runs_select_a_variant() {
        for (token, mode) in ["two", "three", "wide", "pivot", "pivot_pair"].into_iter().zip(ALL) {
            for hardware in [false, true] {
                for clean in [false, true] {
                    for mixed in [false, true] {
                        for native in [false, true] {
                            let clean_run = allowed(
                                hardware.then_some("hardware"),
                                clean.then_some("1"),
                                mixed,
                                native,
                            );
                            let trial = choose(clean_run.then_some(token));
                            let allowed = hardware && clean && !mixed && native;
                            assert_eq!(trial, allowed.then_some(mode));
                        }
                    }
                }
            }
        }
        for value in [None, Some("1"), Some("Wide"), Some("wide ")] {
            assert!(choose(value).is_none());
        }
    }

    #[test]
    fn original_shader_is_the_only_fallback_and_keeps_the_tail_and_outputs() {
        let (head, tail) = INSTANCES.split_once(LOOP).unwrap();
        for (mode, limit) in MODES.into_iter().zip(["2u", "3u", "16u"]) {
            let candidate = source(INSTANCES, mode).unwrap();
            assert!(candidate.starts_with(head));
            assert_eq!(candidate.split_once(LOOP).unwrap().1, tail);
            assert!(candidate.contains(&format!("rounds < {limit})")));
            assert!(!candidate.contains("LIMIT"));
            assert_eq!(candidate.matches("table.Load2").count(), 4);
            let mut attempts = Vec::new();
            let result = install(Some(mode), |text| {
                attempts.push(text.to_owned());
                (text == INSTANCES).then_some(9)
            });
            assert_eq!(result, Some((9, None)));
            assert_eq!(attempts, [candidate.clone(), INSTANCES.to_owned()]);
            assert!(source(&candidate, mode).is_none());
            assert!(source(&format!("{INSTANCES}{LOOP}"), mode).is_none());
            let mut calls = 0;
            assert_eq!(install(Some(mode), |text| {
                calls += 1;
                assert_eq!(text, candidate);
                Some(7)
            }), Some((7, Some(mode))));
            assert_eq!(calls, 1);
            assert!(install::<()>(Some(mode), |_| None).is_none());
        }
        assert_eq!(install(None, |s| (s == INSTANCES).then_some(1)), Some((1, None)));
    }

    // For a sorted table every possible query is one of n+1 ranks.
    // One pair must leave precisely the same interval as two binary steps,
    // including equality at each pivot and upper bounds near u32::MAX.
    fn compare(lo: u32, hi: u32, rank: u32) {
        let span = hi - lo;
        let a = lo + (span >> 2);
        let b = lo + (span >> 1);
        let c = b + 1 + ((hi - b - 1) >> 1);
        assert!(lo <= a && a < b && b < c && c < hi);
        let pair = if c < rank {
            (c + 1, hi)
        } else if b < rank {
            (b + 1, c)
        } else if a < rank {
            (a + 1, b)
        } else {
            (lo, a)
        };
        let (mut left, mut right) = (lo, hi);
        for _ in 0..2 {
            let mid = left + (right - left) / 2;
            if mid < rank {
                left = mid + 1;
            } else {
                right = mid;
            }
        }
        assert_eq!(pair, (left, right));
    }

    #[test]
    fn paired_pivots_match_every_rank_and_keep_both_children_in_range() {
        // A duplicate probe may still produce correct output at the cost
        // of another round. Pin the HLSL pivots to the equations in compare.
        assert!(PROBES.contains("uint a = lo + (span >> 2u);"));
        assert!(PROBES.contains("uint b = lo + (span >> 1u);"));
        assert!(PROBES.contains("uint c = b + 1u + ((hi - b - 1u) >> 1u);"));
        for width in 3..=512u32 {
            for rank in 0..=width {
                for base in [0, 41, u32::MAX - width] {
                    compare(base, base + width, base + rank);
                }
            }
        }
        for w in [0x0fff_ffff, 0x1000_0000, u32::MAX] {
            for rank in [0, 1, w / 4, w / 2, w / 2 + 1, w - 1, w] {
                compare(0, w, rank);
            }
        }
    }

    use super::super::{Awaited, NONE, hide_unbuilt};

    const SIZES: [usize; 26] = [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 11, 15, 16, 17, 29, 62, 63, 64, 65, 127, 255, 256,
        257, 4095, 4096, 4097, 65535,
    ];
    const COUNT: usize = 131;
    const THREADS: usize = COUNT.div_ceil(64) * 64;
    const POISON: u32 = 0xa5c3_d97e;

    struct Case {
        pivot: u64,
        constants: [u32; 4],
        inputs: [usize; 3],
        outputs: [usize; 3],
    }

    struct Fixture {
        input: Vec<u32>,
        initial: Vec<u32>,
        expected: Vec<u32>,
        cases: Vec<Case>,
    }

    // 256-byte aligned roots. Include space for the entire last group,
    // untouched padding, a valid buffer for empty tables and a final guard.
    fn carve(words: &mut Vec<u32>, count: usize) -> usize {
        let at = words.len().next_multiple_of(64);
        words.resize(at + count + 64, POISON);
        at
    }

    fn key(i: usize) -> u64 {
        0xffff_f700 + 256 * i as u64 + (((i / 73) as u64) << 32)
    }

    fn pair(x: u64) -> [u32; 2] {
        [x as u32, (x >> 32) as u32]
    }

    fn table(n: usize) -> (Vec<u64>, u64) {
        let mut keys = (0..n).map(key).collect::<Vec<_>>();
        let pending: Vec<_> = (0..n)
            .filter(|&i| i % 11 == 4 || i % 11 == 5 || (n >= 7 && i < 2))
            .map(|entry| Awaited {
                entry,
                title: key(entry),
                build: entry as u64,
                previous: if entry == 0 { 0 } else { key(entry - 1) },
            })
            .collect();
        let raw = keys.iter().flat_map(|&k| [k, 0]).collect::<Vec<_>>();
        let pivot = pivots::stable(&raw, &pending);
        hide_unbuilt(&pending, |_| false, |i, k| keys[i] = k);
        assert!(keys.is_sorted());
        assert!(pivot == 0 || keys[n / 2] == pivot);
        (keys, pivot)
    }

    fn query(t: usize, n: usize) -> u64 {
        match t % 16 {
            0 => 0,
            1 => 1,
            2 => u64::MAX,
            3 => key(n.saturating_sub(1)),
            4 => key(n),
            5 => key(3),
            6 => key(4),
            7 => key(9),
            8 => key(n / 2),
            9 => key(n / 4),
            10 => key(n * 3 / 4),
            11 => key(0),
            12 => key(n / 2) + 1,
            _ => key((t * 673) % n.max(1)),
        }
    }

    fn fixture() -> Fixture {
        let (mut input, mut initial, mut cases) = (Vec::new(), Vec::new(), Vec::new());
        for (id, n) in SIZES.into_iter().enumerate() {
            let bias = id % 4;
            let src = carve(&mut input, THREADS * 16 + bias);
            let names = carve(&mut input, n * 4);
            let copies = carve(&mut input, n);
            let out = carve(&mut initial, THREADS * 16);
            let misses = carve(&mut initial, 1);
            let array = carve(&mut initial, THREADS);
            initial[misses] = 0;
            let (keys, pivot) = table(n);
            for (i, name) in keys.into_iter().enumerate() {
                let at = names + 4 * i;
                let gpu = if name == key(i) { 0x18_0000_0100 + 256 * i as u64 } else { 0 };
                input[at..at + 2].copy_from_slice(&pair(name));
                input[at + 2..at + 4].copy_from_slice(&pair(gpu));
                input[copies + i] = if i % 5 == 1 { NONE } else { i as u32 * 48 };
            }
            for t in 0..COUNT {
                let at = src + bias + t * 16;
                for j in 0..14 {
                    input[at + j] = 0xff00_0000 | ((t * 16 + j) as u32);
                }
                input[at + 14..at + 16].copy_from_slice(&pair(query(t, n)));
            }
            cases.push(Case {
                pivot,
                constants: [COUNT as u32, n as u32, 4 * bias as u32, 0],
                inputs: [src, names, copies],
                outputs: [out, misses, array],
            });
        }

        // Apply the original lower bound to the settled bytes. Distinct
        // offsets and zero GPU addresses expose a match on a hidden copy.
        let mut expected = initial.clone();
        for case in &cases {
            let [src, names, copies] = case.inputs;
            let [out, misses, array] = case.outputs;
            let n = case.constants[1] as usize;
            let keys = input[names..names + n * 4]
                .chunks_exact(4)
                .map(|row| u64::from(row[0]) | (u64::from(row[1]) << 32))
                .collect::<Vec<_>>();
            for t in 0..COUNT {
                let from = src + case.constants[2] as usize / 4 + t * 16;
                let to = out + t * 16;
                expected[to..to + 16].copy_from_slice(&input[from..from + 16]);
                expected[to + 13] &= 0x0fff_ffff;
                expected[array + t] = NONE;
                let k = query(t, n);
                if k == 0 {
                    continue;
                }
                let i = keys.partition_point(|&v| v < k);
                if keys.get(i) == Some(&k) {
                    let gpu = names + 4 * i + 2;
                    assert_eq!(key(i), k);
                    expected[to + 14..to + 16].copy_from_slice(&input[gpu..gpu + 2]);
                    expected[array + t] = input[copies + i];
                } else {
                    expected[to + 12] &= 0x00ff_ffff;
                    expected[to + 14..to + 16].fill(0);
                    expected[misses] += 1;
                }
            }
        }
        Fixture { input, initial, expected, cases }
    }

    #[test]
    fn settled_fixtures_cover_hidden_duplicates_misses_and_all_root_offsets() {
        let f = fixture();
        let mut biases = 0;
        assert_eq!(f.cases.len(), 26);
        assert!(f.cases.iter().any(|c| c.pivot != 0 && c.constants[1] > 4096));
        assert!(f.cases.iter().any(|c| c.pivot == 0 && c.constants[1] >= 7));
        for case in &f.cases {
            let [dst, count, array] = case.outputs;
            let n = case.constants[1] as usize;
            biases |= 1 << (case.constants[2] / 4);
            assert_eq!(f.initial[count], 0);
            assert!(f.expected[count] > 0);
            for at in case.inputs.into_iter().chain(case.outputs) {
                assert_eq!(at % 64, 0);
            }
            assert_eq!(f.expected[dst + COUNT * 16], POISON);
            assert_eq!(f.expected[array + COUNT], POISON);
            assert_eq!(f.expected[count + 1], POISON);
            if n >= 7 {
                // Entry 3 has two hidden successors. Query 6 names the
                // first hidden entry itself and must be masked out.
                assert_eq!(f.expected[array + 5], 3 * 48);
                assert_eq!(f.expected[array + 6], NONE);
                assert_eq!(f.expected[dst + 6 * 16 + 12] >> 24, 0);
                assert_eq!(f.expected[dst + 5 * 16 + 12] >> 24, 0xff);
            }
        }
        assert_eq!(biases, 15);
    }

    #[test]
    #[ignore = "explicit WARP compute readback on Windows"]
    fn warp_verifies_the_instance_lookup_and_every_output_word() {
        use super::super::input_writes;
        use crate::device_test::{submit, warp, warp_heap_buffer};
        use crate::host::transition;
        use windows::Win32::Graphics::Direct3D12::*;

        let f = fixture();
        let device = warp().expect("D3D12 WARP device");
        let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
        let buffer = |bytes, heap| warp_heap_buffer(&device, bytes, heap).expect("test storage");
        let bytes = (f.initial.len() * 4) as u64;
        // SAFETY: private buffers, padded and disjoint subranges, no
        // unbounded index from outside this fixture. Keep all resources
        // until the test's fence completes, including each compiled pass.
        unsafe {
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: kind,
                ..Default::default()
            }).unwrap();
            let upload = |words: &[u32]| {
                let buf = buffer((words.len() * 4) as u64, D3D12_HEAP_TYPE_UPLOAD);
                let mut p = std::ptr::null_mut();
                buf.Map(0, None, Some(&mut p)).unwrap();
                std::ptr::copy_nonoverlapping(words.as_ptr(), p.cast::<u32>(), words.len());
                buf.Unmap(0, None);
                buf
            };
            let initial = upload(&f.initial);
            let input = upload(&f.input);
            let paths = std::iter::once((None, false))
                .chain(ALL.map(|mode| (Some(mode), false)))
                .chain([(Some(Mode::Pivot), true), (Some(Mode::PivotPair), true)]);
            for (mode, partial) in paths {
                let text = match mode {
                    Some(m) => source(INSTANCES, m).unwrap(),
                    None => INSTANCES.to_owned(),
                };
                // Bypass the runtime fallback. A compiler refusal fails this check.
                let shader = pass(&device, "instance lookup test", &text, &INSTANCES_ROOT).unwrap();
                let output = buffer(bytes, D3D12_HEAP_TYPE_DEFAULT);
                let readback = buffer(bytes, D3D12_HEAP_TYPE_READBACK);
                let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).unwrap();
                let list: ID3D12GraphicsCommandList =
                    device.CreateCommandList(0, kind, &alloc, Some(&shader.pso)).unwrap();
                list.ResourceBarrier(&[transition(
                    &output, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST,
                )]);
                list.CopyBufferRegion(&output, 0, &initial, 0, bytes);
                list.ResourceBarrier(&[transition(
                    &output,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                )]);
                list.SetComputeRootSignature(&shader.root);
                let mut patches = partial.then(|| input_writes::test_span::<4>(input_writes::Pass::Instances));
                for case in &f.cases {
                    let words = constants(mode, case.constants, case.pivot);
                    let src = input.GetGPUVirtualAddress() + 4 * case.inputs[0] as u64;
                    if !input_writes::bind(&mut patches, &list, src, words) {
                        list.SetComputeRoot32BitConstants(0, 4, words.as_ptr().cast(), 0);
                        list.SetComputeRootShaderResourceView(1, src);
                    }
                    for (i, at) in case.inputs.into_iter().enumerate().skip(1) {
                        let addr = input.GetGPUVirtualAddress() + 4 * at as u64;
                        list.SetComputeRootShaderResourceView(1 + i as u32, addr);
                    }
                    for (i, at) in case.outputs.into_iter().enumerate() {
                        let addr = output.GetGPUVirtualAddress() + 4 * at as u64;
                        list.SetComputeRootUnorderedAccessView(4 + i as u32, addr);
                    }
                    list.Dispatch(COUNT.div_ceil(64) as u32, 1, 1);
                }
                list.ResourceBarrier(&[transition(
                    &output,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
                list.CopyBufferRegion(&readback, 0, &output, 0, bytes);
                list.Close().unwrap();
                let (readback, ..) = submit(
                    &device, &queue, &alloc, &list,
                    (readback, input.clone(), initial.clone(), output, shader.root, shader.pso),
                );
                let mut ptr = std::ptr::null_mut();
                readback.Map(0, None, Some(&mut ptr)).unwrap();
                let actual = std::slice::from_raw_parts(ptr.cast::<u32>(), f.expected.len());
                let first = actual.iter().zip(&f.expected).position(|(a, b)| a != b);
                readback.Unmap(0, None);
                assert_eq!(first, None, "unexpected instance word in {mode:?} with partial={partial}");
            }
        }
        eprintln!("WARP instance conversion verified for 26 tables, six search paths and two partial root update checks");
    }
}
