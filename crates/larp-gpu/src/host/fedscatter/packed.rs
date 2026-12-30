//! Multiple independent fed snapshots per group, with long runs tiled
//! across dispatch Y. The existing entry table, payloads, barriers, root
//! descriptor addresses and destination lifetimes are unchanged.

use super::{Run, Shader};
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12GraphicsCommandList};

#[cfg(test)]
mod readback;

const SOURCE: &str = r#"
cbuffer Params : register(b0) {
    uint first;
    uint count;
    uint log_slots;
    uint stripes;
};
ByteAddressBuffer entries : register(t0);
ByteAddressBuffer src : register(t1);
RWByteAddressBuffer dst : register(u0);

[numthreads(64, 1, 1)]
void main(uint3 group : SV_GroupID, uint thread : SV_GroupIndex) {
    uint lanes = 64u >> log_slots;
    uint local = (group.x << log_slots) + (thread >> (6u - log_slots));
    if (local >= count) return;
    uint4 e = entries.Load4((first + local) * 16u);
    uint step_dw = lanes * 4u;
    uint lane = thread & (lanes - 1u);
    for (uint i = group.y * step_dw + lane * 4u; i < e.w; i += stripes * step_dw) {
        uint4 value = uint4(0, 0, 0, 0);
        // Load the exact payload. Even a discarded fourth word might
        // belong to a different source or lie beyond the buffer.
        [branch] if (i < e.z) {
            uint at = e.x + i * 4u;
            uint available = e.z - i;
            [branch] if (available >= 4u) {
                value = src.Load4(at);
            } else {
                value.x = src.Load(at);
                [branch] if (available >= 2u) value.y = src.Load(at + 4u);
                [branch] if (available >= 3u) value.z = src.Load(at + 8u);
            }
        }
        uint out_at = e.y + i * 4u;
        uint left = e.w - i;
        [branch] if (left >= 4u) {
            dst.Store4(out_at, value);
        } else {
            dst.Store(out_at, value.x);
            [branch] if (left >= 2u) dst.Store(out_at + 4u, value.y);
            [branch] if (left >= 3u) dst.Store(out_at + 8u, value.z);
        }
    }
}
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode { Original, Vector, Pair, Quad, Balanced, Trimmed, Mixed, Chunks }

fn select(value: &str, native: bool, unmodified: bool, joint: bool) -> Mode {
    if !native || !unmodified || joint {
        return Mode::Original;
    }
    match value {
        "vector" => Mode::Vector,
        "pair" => Mode::Pair,
        "quad" => Mode::Quad,
        "balanced" => Mode::Balanced,
        "trimmed" => Mode::Trimmed,
        "mixed" => Mode::Mixed,
        "chunks" => Mode::Chunks,
        _ => Mode::Original,
    }
}

pub(super) fn requested() -> Mode {
    static MODE: std::sync::OnceLock<Mode> = std::sync::OnceLock::new();
    *MODE.get_or_init(read_request)
}

fn read_request() -> Mode {
    let Ok(value) = crate::trial_env::var("LARP_SNAPSHOT_SCATTER") else { return Mode::Original };
    if matches!(value.as_str(), "mixed" | "chunks") && std::env::var("LARP_RT").as_deref() != Ok("hardware") {
        return Mode::Original;
    }
    if !matches!(value.as_str(), "vector" | "pair" | "quad" | "balanced" | "trimmed" | "mixed" | "chunks") {
        return Mode::Original;
    }
    select(
        &value,
        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
        std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
        crate::joint::active() || std::env::var_os("VODKA_TEST_JOINT").is_some(),
    )
}

pub(super) fn build(device: &ID3D12Device, mode: Mode) -> windows::core::Result<Shader> {
    debug_assert_ne!(mode, Mode::Original);
    let source = if mode == Mode::Chunks { super::chunks::SOURCE } else { SOURCE };
    let mut shader = Shader::build(device, source, 4)?;
    shader.mode = mode;
    Ok(shader)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Extent {
    min: u32,
    max: u32,
}

impl Extent {
    pub(super) fn new(words: u32) -> Self {
        Self { min: words, max: words }
    }

    pub(super) fn include(&mut self, words: u32) {
        self.min = self.min.min(words);
        self.max = self.max.max(words);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shape {
    log_slots: u32,
    groups: u32,
    stripes: u32,
}

fn shape(mode: Mode, count: u32, extent: Extent) -> Shape {
    debug_assert!((1..=super::MOST_GROUPS).contains(&count));
    let log_slots = match mode {
        Mode::Original => unreachable!("original shader uses one constant"),
        Mode::Vector => 0,
        Mode::Pair => 1,
        Mode::Quad | Mode::Chunks => 2,
        Mode::Balanced | Mode::Trimmed | Mode::Mixed if count >= 4 && extent.max <= 128 => 2,
        Mode::Balanced | Mode::Trimmed | Mode::Mixed if count >= 2 && extent.max <= 256 => 1,
        Mode::Balanced | Mode::Trimmed | Mode::Mixed => 0,
    };
    let groups = count.div_ceil(1 << log_slots);
    // Size the second dimension from the shortest entry. One very large
    // slot should not cause extra stripes across a whole batch of tiny ones.
    let stripes = if matches!(mode, Mode::Balanced | Mode::Trimmed | Mode::Mixed) {
        let rows = extent.min.div_ceil(256 >> log_slots).clamp(1, 16);
        if matches!(mode, Mode::Trimmed | Mode::Mixed) {
            // Limit repeated table loads. Take the cap from the LONGEST
            // slot so a mixed run never grows from two turns to three.
            // An empty slot must still leave a valid dispatch dimension.
            rows.min(extent.max.div_ceil(512 >> log_slots).max(1))
        } else {
            rows
        }
    } else {
        1
    };
    Shape { log_slots, groups, stripes }
}

pub(super) fn mixed_groups(run: &Run) -> u32 {
    let s = shape(Mode::Mixed, run.count, run.extent);
    s.groups * s.stripes
}

/// # Safety
///
/// The caller bound this variant's pipeline and root signature and three
/// live root buffers. The run addresses its validated contiguous entries.
pub(super) unsafe fn dispatch(list: &ID3D12GraphicsCommandList, mode: Mode, run: &Run) {
    let Shape { log_slots, groups, stripes } = shape(mode, run.count, run.extent);
    let constants = [run.first, run.count, log_slots, stripes];
    // SAFETY: the four constants belong to this shader and all axes fit.
    unsafe {
        list.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
        list.Dispatch(groups, stripes, 1);
    }
    #[cfg(feature = "diagnostics")]
    {
        static FIRST: std::sync::Once = std::sync::Once::new();
        FIRST.call_once(|| {
            tracing::info!(?mode, entries = run.count, groups, stripes, "vector fed snapshots recorded");
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{FedSnapshot, MOST_GROUPS, plan};

    #[test]
    fn native_snapshot_trials_exclude_previous_and_mixed_choices() {
        for (name, mode) in [
            ("vector", Mode::Vector), ("pair", Mode::Pair), ("quad", Mode::Quad), ("balanced", Mode::Balanced),
            ("trimmed", Mode::Trimmed), ("mixed", Mode::Mixed), ("chunks", Mode::Chunks),
        ] {
            assert_eq!(select(name, true, true, false), mode);
            assert_eq!(select(name, false, true, false), Mode::Original);
            assert_eq!(select(name, true, false, false), Mode::Original);
            assert_eq!(select(name, true, true, true), Mode::Original);
        }
        for name in ["", "0", "1", " on ", "quad ", "Balanced"] {
            assert_eq!(select(name, true, true, false), Mode::Original);
        }
    }

    #[test]
    fn balance_tracks_both_extremes_in_each_contiguous_run() {
        let slot = |slab_idx, src_idx, size: u32| FedSnapshot {
            slab_idx, src_idx, src_offset: 4, dst_offset: 0, copy_len: 4, pad_len: size - 4,
        };
        let copies = [
            slot(0, 0, 16), slot(0, 0, 512), slot(0, 0, 128), slot(0, 0, 512),
            slot(0, 1, 1024), slot(0, 1, 516), slot(0, 1, 516),
            slot(1, 1, 1 << 20),
        ];
        let runs = plan(&copies).unwrap();
        assert_eq!(runs.len(), 3);
        let actual = runs.iter().map(|r| (r.first, r.extent, shape(Mode::Balanced, r.count, r.extent)))
            .collect::<Vec<_>>();
        assert_eq!(actual, [
            (0, Extent { min: 4, max: 128 }, Shape { log_slots: 2, groups: 1, stripes: 1 }),
            (4, Extent { min: 129, max: 256 }, Shape { log_slots: 1, groups: 2, stripes: 2 }),
            (7, Extent::new(262_144), Shape { log_slots: 0, groups: 1, stripes: 16 }),
        ]);
    }

    #[test]
    fn trim_limits_table_reads_without_a_third_turn() {
        for count in [1, 2, 3, 4, 5, 17, MOST_GROUPS] {
            for min in [0, 1, 64, 65, 128, 129, 256, 257, 512, 513, 4096, 262_144] {
                for max in [min, min + 1, min + 256, min + 512, 262_144] {
                    let e = Extent { min, max };
                    let a = shape(Mode::Balanced, count, e);
                    let b = shape(Mode::Trimmed, count, e);
                    assert_eq!((a.log_slots, a.groups), (b.log_slots, b.groups));
                    let turns = |s: Shape| max.div_ceil((256 >> s.log_slots) * s.stripes);
                    assert!((1..=a.stripes).contains(&b.stripes));
                    assert!(turns(b) <= turns(a).max(2));
                }
            }
        }
        let stripes = |count, min, max| shape(Mode::Trimmed, count, Extent { min, max }).stripes;
        assert_eq!(stripes(4, 65, 128), 1);
        assert_eq!(stripes(3, 129, 256), 1);
        assert_eq!(stripes(3, 257, 513), 2);
        assert_eq!(stripes(1, 262_144, 262_144), 16);
    }

    #[test]
    fn large_outlier_never_multiplies_work_for_short_neighbours() {
        for count in [1, 2, 3, 4, 5, 17, MOST_GROUPS - 1, MOST_GROUPS] {
            let s = shape(Mode::Balanced, count, Extent { min: 1, max: 262_144 });
            assert_eq!(s, Shape { log_slots: 0, groups: count, stripes: 1 });
        }
    }

    #[test]
    fn fixed_schedules_keep_distinct_widths_even_for_large_slots() {
        for (mode, log_slots, groups) in [(Mode::Vector, 0, 19), (Mode::Pair, 1, 10), (Mode::Quad, 2, 5)] {
            for words in [1, 64, 128, 256, 257, 262_144] {
                assert_eq!(shape(mode, 19, Extent::new(words)), Shape { log_slots, groups, stripes: 1 });
            }
        }
    }

    #[test]
    fn shapes_keep_partial_groups_and_the_maximum_table_address() {
        for mode in [Mode::Vector, Mode::Pair, Mode::Quad, Mode::Balanced, Mode::Trimmed, Mode::Mixed, Mode::Chunks] {
            for n in 1..=MOST_GROUPS {
                let s = shape(mode, n, Extent::new(64));
                let slots = 1u32 << s.log_slots;
                assert!((1..=MOST_GROUPS).contains(&s.groups));
                assert!((s.groups - 1) * slots < n && n <= s.groups * slots);
                assert_eq!(s.stripes, 1);
            }
        }
        let entries = MOST_GROUPS * super::super::MOST_RUNS as u32;
        assert!(entries.checked_mul(16).is_some());
    }

    #[test]
    fn every_stripe_and_lane_own_each_word_exactly_once() {
        for mode in [Mode::Vector, Mode::Pair, Mode::Quad, Mode::Balanced, Mode::Trimmed, Mode::Mixed] {
            for size in [1, 2, 3, 4, 5, 31, 64, 65, 127, 128, 129, 255, 256, 257, 1025, 4097, 262_144] {
                let count = if size > 4097 { 1 } else { 5 };
                let s = shape(mode, count, Extent::new(size));
                let lanes = 64u32 >> s.log_slots;
                let mut hits = vec![0u8; (size * count) as usize];
                for x in 0..s.groups {
                    for y in 0..s.stripes {
                        for thread in 0u32..64 {
                            let slot = (x << s.log_slots) + thread / lanes;
                            if slot >= count { continue; }
                            let mut word = 4 * (y * lanes + thread % lanes);
                            while word < size {
                                for j in word..(word + 4).min(size) {
                                    hits[(slot * size + j) as usize] += 1;
                                }
                                word += s.stripes * 4 * lanes;
                            }
                        }
                    }
                }
                assert!(hits.into_iter().all(|v| v == 1));
            }
        }
    }
}
