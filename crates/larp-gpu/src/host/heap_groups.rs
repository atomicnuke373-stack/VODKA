//! Schedule disjoint, already resolved fed heap uploads. The original
//! entry table has a spare fourth word. Mixed pages use it for a compact
//! group-to-entry index. Split pages instead carry two widths and the
//! length of the first run in the two existing root constants. Bands
//! encodes the ends of five runs with two extra constants.

use super::{HEAP_SCATTER_HLSL, ScatterEntry};
use std::sync::OnceLock;
use windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList;

mod fill;
#[cfg(test)]
mod readback;

const SOURCE: &str = r#"
cbuffer Params : register(b0) {
    uint base_entry;
    uint layout_info;
#ifdef FIVE_WIDTHS
    uint limits_lo;
    uint limits_hi;
#endif
};
ByteAddressBuffer entries : register(t0);
ByteAddressBuffer src : register(t1);
RWByteAddressBuffer dst : register(u0);

[numthreads(64, 1, 1)]
void main(uint3 group : SV_GroupID, uint thread : SV_GroupIndex) {
    uint count = layout_info & 65535u;
#ifdef FIVE_WIDTHS
    uint first_entry = base_entry;
    uint shift = layout_info >> 16u;
    uint first = group.x << shift;
    [branch] if (shift == 7u) {
        // Each boundary doubles the number of entries in later groups.
        // Count the extra entries contributed by groups before this one.
        uint g = group.x;
        uint a = limits_lo & 65535u;
        uint b = limits_lo >> 16u;
        uint c = limits_hi & 65535u;
        uint d = limits_hi >> 16u;
        first = g + (g - min(g, a)) + ((g - min(g, b)) << 1u)
                + ((g - min(g, c)) << 2u) + ((g - min(g, d)) << 3u);
        shift = (g >= a ? 1u : 0u) + (g >= b ? 1u : 0u)
                + (g >= c ? 1u : 0u) + (g >= d ? 1u : 0u);
    }
    uint local = first + (thread >> (6u - shift));
    if (local >= count) return;
#elif defined(TWO_WIDTHS)
    uint first_entry = base_entry & 268435455u;
    uint tag = base_entry >> 28u;
    uint prefix_len = layout_info >> 16u;
    uint shift = (tag >> 2u) + 1u;
    uint front_groups = (prefix_len + (1u << shift) - 1u) >> shift;
    uint local = 0u;
    [branch] if (group.x < front_groups) {
        local = (group.x << shift) + (thread >> (6u - shift));
        if (local >= prefix_len) return;
    } else {
        shift = tag & 3u;
        local = prefix_len + ((group.x - front_groups) << shift) + (thread >> (6u - shift));
        if (local >= count) return;
    }
#else
    uint first_entry = base_entry;
    uint shift = layout_info >> 16u;
    uint first = group.x << shift;
    [branch] if (shift == 7u) {
        uint code = entries.Load((base_entry + group.x) * 16u + 12u);
        first = code >> 3u;
        shift = code & 7u;
    }
    uint local = first + (thread >> (6u - shift));
    if (local >= count) return;
#endif
    uint3 e = entries.Load3((first_entry + local) * 16u);
    uint lanes = 64u >> shift;
    uint lane = thread & (lanes - 1u);
#ifdef TEST_GROUP_MAP
    // Only the two readback probes reserve a word after each entry.
    if (lane == 0u) dst.Store(e.y + e.z * 4u, (group.x << 3u) | shift);
#endif
    // For a short copy, use one word per active lane.
    [branch] if (e.z <= lanes) {
        [branch] if (lane < e.z) {
            dst.Store(e.y + lane * 4u, src.Load(e.x + lane * 4u));
        }
        return;
    }
    // Large entries stay with one group. No loads past the chosen span.
    for (uint word = lane * 4u; word < e.z; word += lanes * 4u) {
        uint at = e.x + word * 4u;
        uint to = e.y + word * 4u;
        uint left = e.z - word;
        [branch] if (left >= 4u) {
            dst.Store4(to, src.Load4(at));
        } else {
            dst.Store(to, src.Load(at));
            [branch] if (left >= 2u) dst.Store(to + 4u, src.Load(at + 4u));
            [branch] if (left >= 3u) dst.Store(to + 8u, src.Load(at + 8u));
        }
    }
}
"#;

const PAGE: usize = 65_535;
const MIXED: u32 = 7;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Mode {
    Original,
    Vector,
    Uniform,
    Mixed,
    Bucket,
    Split,
    Fill,
    Bands,
}

impl Mode {
    fn root_words(self) -> u32 {
        if self == Self::Bands { 4 } else { 2 }
    }
}

fn select(value: &str, no_mods: bool, joint: bool) -> Mode {
    if !no_mods || joint {
        return Mode::Original;
    }
    match value {
        "vector" => Mode::Vector,
        "uniform" => Mode::Uniform,
        "mixed" => Mode::Mixed,
        "bucket" => Mode::Bucket,
        "split" => Mode::Split,
        "fill" => Mode::Fill,
        "bands" => Mode::Bands,
        _ => Mode::Original,
    }
}

pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let Ok(value) = crate::trial_env::var("LARP_HEAP_SCATTER_GROUP") else {
            return Mode::Original;
        };
        select(
            &value,
            std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
            std::env::var_os("VODKA_TEST_JOINT").is_some() || crate::joint::active(),
        )
    })
}

/// Keep the source and the CPU table format paired on any compile,
/// root signature or pipeline creation failure.
pub(super) fn build<T, E>(
    mode: Mode,
    mut make: impl FnMut(&str, u32) -> Result<T, E>,
) -> Result<(T, Mode), E> {
    if mode != Mode::Original {
        let specialized;
        let source = match mode {
            Mode::Split | Mode::Bands => {
                let flag = if mode == Mode::Split { "TWO_WIDTHS" } else { "FIVE_WIDTHS" };
                specialized = format!("#define {flag} 1\n{SOURCE}");
                specialized.as_str()
            }
            _ => SOURCE,
        };
        if let Ok(shader) = make(source, mode.root_words()) {
            tracing::info!(?mode, "heap scatter group trial ready");
            return Ok((shader, mode));
        }
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::HEAP_DECLINED.add(1);
        tracing::warn!("heap scatter group trial unavailable, using original shader");
    }
    make(HEAP_SCATTER_HLSL, Mode::Original.root_words()).map(|shader| (shader, Mode::Original))
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Dispatch {
    constants: [u32; 4],
    words: u32,
    groups: u32,
}

impl Dispatch {
    // Recording counters never imply GPU completion. The reference
    // schedule launches one group per entry, so compute the difference
    // on the page itself, before independently sampled totals can skew.
    #[cfg(feature = "diagnostics")]
    pub(super) fn counted(&self, mode: Mode) {
        use crate::trial_counts as c;
        let (entries, groups, path) = self.observation(mode);
        c::HEAP_PAGES.add(1);
        c::HEAP_GROUPS.add(groups);
        c::HEAP_SAVED.add(entries - groups);
        if let Some(slot) = path {
            slot.add(1);
        }
    }

    #[cfg(feature = "diagnostics")]
    fn observation(&self, mode: Mode) -> (u64, u64, Option<&'static crate::trial_counts::Counter>) {
        use crate::trial_counts as c;
        let n = self.constants[1] & 65535;
        let code = self.constants[1] >> 16;
        let path = match mode {
            Mode::Split if code > 0 && code < n => Some(&c::HEAP_SPLIT),
            Mode::Bands if code == MIXED => Some(&c::HEAP_BANDS),
            Mode::Mixed | Mode::Bucket | Mode::Fill if code == MIXED => Some(&c::HEAP_INDEXED),
            _ => None,
        };
        (u64::from(n), u64::from(self.groups), path)
    }

    /// # Safety
    /// The matching pipeline, root signature and three buffer views are
    /// bound. The page has been uploaded at this dispatch's table offset.
    pub(super) unsafe fn record(&self, list: &ID3D12GraphicsCommandList) {
        // SAFETY: two or four 32-bit constants as declared at pipeline
        // creation. Both counts on this page are at most 65,535.
        unsafe {
            list.SetComputeRoot32BitConstants(0, self.words, self.constants.as_ptr().cast(), 0);
            list.Dispatch(self.groups, 1, 1);
        }
    }
}

/// log2 of entries per group. Each lane handles up to four words per
/// iteration. Only a whole group can iterate for a long entry.
fn width(words: u32) -> u32 {
    match words {
        0..=16 => 4,
        17..=32 => 3,
        33..=64 => 2,
        65..=128 => 1,
        _ => 0,
    }
}

fn next_width(left: &[ScatterEntry]) -> u32 {
    for shift in (1..=width(left[0].len_dw)).rev() {
        let slots = 1usize << shift;
        let take = slots.min(left.len());
        if take > slots / 2 && left[1..take].iter().all(|e| e.len_dw <= (256 >> shift)) {
            return shift;
        }
    }
    0
}

fn layout(page: &mut [ScatterEntry], mode: Mode) -> (u32, u32) {
    let n = page.len() as u32;
    if mode == Mode::Vector {
        return (0, n);
    }
    let mut shift = 4;
    let mut units = 0u32;
    for entry in page.iter() {
        let entry_shift = width(entry.len_dw);
        shift = shift.min(entry_shift);
        units += 16u32 >> entry_shift;
    }
    let uniform = n.div_ceil(1 << shift);
    // Each entry needs at least this many sixteenths of a group.
    // Even perfect packing cannot clear the extra index load threshold.
    if mode == Mode::Uniform || units.div_ceil(16) * 8 > uniform * 7 {
        return (shift, uniform);
    }
    if mode == Mode::Bucket {
        // Already disjoint. Only this source, destination and dispatch
        // page can be reordered. No new allocation or cross-page run.
        page.sort_unstable_by_key(|e| std::cmp::Reverse(width(e.len_dw)));
    }
    let (mut start, mut groups) = (0usize, 0usize);
    while start < page.len() {
        let log = next_width(&page[start..]);
        page[groups]._pad = ((start as u32) << 3) | log;
        start += 1 << log;
        groups += 1;
    }
    if groups as u32 * 8 <= uniform * 7 {
        (MIXED, groups as u32)
    } else {
        (shift, uniform)
    }
}

// Even the largest table is smaller than 2^28 entries. Use the top
// four bits for two widths. The second constant holds length and split.
const BASE_MASK: u32 = 0x0fff_ffff;
const _: () = assert!(super::MAX_SCATTER_ENTRIES <= BASE_MASK as usize);

fn histogram(page: &[ScatterEntry]) -> ([u32; 5], u32) {
    let mut counts = [0u32; 5];
    for e in page {
        counts[width(e.len_dw) as usize] += 1;
    }
    let low = counts.iter().position(|&count| count != 0).unwrap() as u32;
    (counts, low)
}

fn split_page(page: &mut [ScatterEntry], base: u32) -> ([u32; 2], u32) {
    debug_assert!(!page.is_empty() && page.len() <= PAGE && base <= BASE_MASK);
    let (counts, low) = histogram(page);
    let n = page.len() as u32;
    let uniform = n.div_ceil(1 << low);
    // For a single width, put all entries in the back except at width
    // 16, which is only encodable in the front. Neither side may straddle
    // a partial group, even when the next entry would fit.
    let mut groups = uniform;
    let mut front = low.max(1);
    let back = low.min(3);
    let mut prefix = if low == 4 { n } else { 0 };
    let mut eligible = 0u32;
    for shift in (low + 1..=4).rev() {
        eligible += counts[shift as usize];
        let cost = eligible.div_ceil(1 << shift) + (n - eligible).div_ceil(1 << low);
        if cost < groups && cost * 8 <= uniform * 7 {
            groups = cost;
            front = shift;
            prefix = eligible;
        }
    }
    // Only exchange misplaced entries. The histogram guarantees there
    // is one qualifying entry in the suffix for every hole in the prefix.
    if prefix != 0 && prefix < n {
        let mut end = page.len();
        for i in 0..prefix as usize {
            if width(page[i].len_dw) < front {
                loop {
                    end -= 1;
                    if width(page[end].len_dw) >= front {
                        break;
                    }
                }
                debug_assert!(end >= prefix as usize);
                page.swap(i, end);
            }
        }
    }
    let tag = ((front - 1) << 2) | back;
    ([base | (tag << 28), n | (prefix << 16)], groups)
}

/// Each page covers one slice of a single source group. Emit it exactly
/// once, irrespective of the chosen thread count.
pub(super) fn pages(
    entries: &mut [ScatterEntry],
    base: u32,
    mode: Mode,
    mut emit: impl FnMut(Dispatch, &[ScatterEntry]),
) {
    let end = base + entries.len() as u32;
    let mut first = base;
    for page in entries.chunks_mut(PAGE) {
        let len = page.len() as u32;
        if matches!(mode, Mode::Fill | Mode::Bands) {
            let job = fill::plan(page, first, mode);
            emit(job, page);
            first += len;
            continue;
        }
        let ([offset, layout], groups) = if mode == Mode::Original {
            // The old shader expects the exclusive end, not a length.
            ([first, end], len)
        } else if mode == Mode::Split {
            split_page(page, first)
        } else {
            let (shift, groups) = layout(page, mode);
            ([first, len | (shift << 16)], groups)
        };
        let constants = [offset, layout, 0, 0];
        emit(Dispatch { constants, groups, words: mode.root_words() }, page);
        first += len;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(index: usize, len_dw: u32) -> ScatterEntry {
        let at = index as u32 * 16_400;
        ScatterEntry { src_off: at, dst_off: at + 4, len_dw, _pad: 0 }
    }

    #[test]
    fn only_explicit_unmodified_heap_trials_select_a_new_layout() {
        for (name, mode) in [
            ("vector", Mode::Vector), ("uniform", Mode::Uniform),
            ("mixed", Mode::Mixed), ("bucket", Mode::Bucket), ("split", Mode::Split),
            ("fill", Mode::Fill), ("bands", Mode::Bands),
        ] {
            assert_eq!(select(name, true, false), mode);
            assert_eq!(select(name, true, true), Mode::Original);
            assert_eq!(select(name, false, false), Mode::Original);
        }
        assert_eq!(select("1", true, false), Mode::Original);
    }

    #[test]
    fn failure_keeps_the_original_shader_and_constants_paired() {
        let mut attempts = Vec::new();
        let made = build(Mode::Bucket, |source, words| {
            assert_eq!(words, 2);
            attempts.push(source == SOURCE);
            if source == SOURCE { Err(1) } else { Ok(7) }
        });
        assert_eq!(made, Ok((7, Mode::Original)));
        assert_eq!(attempts, [true, false]);
        assert_eq!(build::<u8, _>(Mode::Mixed, |_, _| Err(2)), Err(2));
        let made = build(Mode::Original, |source, words| Ok::<_, ()>(source == HEAP_SCATTER_HLSL && words == 2));
        assert_eq!(made, Ok((true, Mode::Original)));
        let mut tried_split = false;
        let made = build(Mode::Split, |source, words| {
            assert_eq!(words, 2);
            if source.starts_with("#define TWO_WIDTHS 1\n") {
                tried_split = true;
                Err(())
            } else {
                Ok(source == HEAP_SCATTER_HLSL)
            }
        });
        assert!(tried_split);
        assert_eq!(made, Ok((true, Mode::Original)));
    }

    fn verify(lengths: &[u32], mode: Mode) -> u32 {
        let mut entries: Vec<_> = lengths.iter().enumerate().map(|(i, &n)| entry(i, n)).collect();
        let base = super::super::MAX_SCATTER_ENTRIES as u32 - entries.len() as u32;
        let mut next = 0usize;
        let mut groups = 0;
        let mut seen = vec![false; entries.len()];
        pages(&mut entries, base, mode, |job, page| {
            let [first, layout, lo, hi] = job.constants;
            assert_eq!(job.words, if mode == Mode::Bands { 4 } else { 2 });
            if mode != Mode::Bands {
                assert_eq!((lo, hi), (0, 0));
            }
            let offset = if mode == Mode::Split { first & BASE_MASK } else { first };
            assert_eq!(offset, base + next as u32);
            assert!((1..=PAGE as u32).contains(&job.groups));
            if mode == Mode::Original {
                assert_eq!(layout, base + lengths.len() as u32);
                assert_eq!(job.groups as usize, page.len());
            } else {
                assert_eq!((layout & 65535) as usize, page.len());
            }
            for g in 0..job.groups {
                let len = page.len() as u32;
                let (start, shift, limit) = if mode == Mode::Split {
                    let prefix = layout >> 16;
                    let front = (first >> 30) + 1;
                    let back = (first >> 28) & 3;
                    let front_groups = prefix.div_ceil(1 << front);
                    if g < front_groups {
                        (g << front, front, prefix)
                    } else {
                        (prefix + ((g - front_groups) << back), back, len)
                    }
                } else if mode == Mode::Original {
                    (g, 0, len)
                } else if mode == Mode::Bands && layout >> 16 == MIXED {
                    let limits = [lo & 65535, lo >> 16, hi & 65535, hi >> 16, job.groups];
                    assert!(limits.is_sorted());
                    let mut start = 0;
                    let mut prev = 0;
                    let mut shift = 0;
                    for stop in limits {
                        if g < stop {
                            break;
                        }
                        start += (stop - prev) << shift;
                        prev = stop;
                        shift += 1;
                    }
                    (start + ((g - prev) << shift), shift, len)
                } else if layout >> 16 == MIXED {
                    let code = page[g as usize]._pad;
                    (code >> 3, code & 7, len)
                } else {
                    let shift = layout >> 16;
                    (g << shift, shift, len)
                };
                assert!(shift <= 4);
                assert!(start < limit && limit <= len);
                for e in page[start as usize..limit as usize].iter().take(1 << shift) {
                    let index = (e.src_off / 16_400) as usize;
                    assert!((next..next + page.len()).contains(&index));
                    assert!(!std::mem::replace(&mut seen[index], true));
                    assert_eq!(e.dst_off, e.src_off + 4);
                    assert_eq!(e.len_dw, lengths[index]);
                    if shift != 0 {
                        assert!(e.len_dw <= (256 >> shift));
                    }
                }
            }
            next += page.len();
            groups += job.groups;
        });
        assert_eq!(next, lengths.len());
        assert!(seen.iter().all(|&v| v));
        groups
    }

    #[test]
    fn pages_cover_the_full_table_at_both_dispatch_limits() {
        for n in [0, 1, 16, PAGE - 1, PAGE, PAGE + 1, PAGE * 2 + 1] {
            let lengths: Vec<_> = (0..n).map(|i| if i % 101 == 0 { 6 } else { 1 }).collect();
            for mode in [Mode::Original, Mode::Vector, Mode::Uniform, Mode::Mixed, Mode::Bucket, Mode::Split, Mode::Fill, Mode::Bands] {
                let groups = verify(&lengths, mode);
                assert!(groups <= n as u32);
            }
        }
    }

    #[test]
    fn mixed_lengths_keep_all_entries_and_long_copies_get_their_own_group() {
        let mut seed = 73371u32;
        for size in 1..=384 {
            let lengths: Vec<_> = (0..size).map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                [1, 3, 4, 5, 16, 17, 32, 33, 64, 65, 128, 129, 255, 256, 257, 4096][(seed >> 28) as usize]
            }).collect();
            let uniform = verify(&lengths, Mode::Uniform);
            assert!(verify(&lengths, Mode::Mixed) <= uniform);
            let bucket = verify(&lengths, Mode::Bucket);
            let split = verify(&lengths, Mode::Split);
            assert!(bucket <= uniform && split <= uniform);
            let fill = verify(&lengths, Mode::Fill);
            assert!(fill <= bucket.min(split));
            assert_eq!(verify(&lengths, Mode::Bands), fill);
        }
    }

    #[test]
    fn split_preserves_offsets_and_truncates_partial_groups_at_each_boundary() {
        for low in 0..4 {
            for high in low + 1..=4 {
                for prefix in 112..128 {
                    let mut lengths = vec![256u32 >> low; 37];
                    lengths.extend(std::iter::repeat_n(256u32 >> high, prefix));
                    let mut page: Vec<_> = lengths.iter().enumerate().map(|(i, &n)| entry(i, n)).collect();
                    let base = super::super::MAX_SCATTER_ENTRIES as u32 - page.len() as u32;
                    let ([first, layout], groups) = split_page(&mut page, base);
                    assert_eq!(first & BASE_MASK, base);
                    assert_eq!((first >> 30) + 1, high);
                    assert_eq!((first >> 28) & 3, low);
                    assert_eq!(layout >> 16, prefix as u32);
                    let expected = (prefix as u32).div_ceil(1 << high) + 37u32.div_ceil(1 << low);
                    assert_eq!(groups, expected);
                    assert_eq!(verify(&lengths, Mode::Split), expected);
                }
            }
        }
        let mut page: Vec<_> = (0..PAGE).map(|i| entry(i, 1)).collect();
        let ([_, layout], groups) = split_page(&mut page, 0);
        assert_eq!(layout, u32::MAX);
        assert_eq!(groups, 4096);
        assert_eq!(verify(&[4096, 3], Mode::Split), 2);
    }

    #[test]
    fn filling_small_slots_matches_a_longest_first_reference_in_either_encoding() {
        fn check(lengths: &[u32]) {
            let mut sorted = lengths.to_vec();
            sorted.sort_unstable_by(|a, b| b.cmp(a));
            let mut first = 0usize;
            let mut expected = 0u32;
            while first < sorted.len() {
                first += 1 << width(sorted[first]);
                expected += 1;
            }
            let uniform = verify(lengths, Mode::Uniform);
            if expected * 8 > uniform * 7 {
                expected = uniform;
            }
            for mode in [Mode::Fill, Mode::Bands] {
                assert_eq!(verify(lengths, mode), expected);
            }
        }
        for code in 1..3125usize {
            let mut lengths = Vec::new();
            for (i, size) in [257u32, 128, 64, 32, 16].into_iter().enumerate() {
                let count = [0, 1, 3, 8, 19][code / 5usize.pow(i as u32) % 5];
                lengths.extend(std::iter::repeat_n(size, count));
            }
            check(&lengths);
            lengths.reverse();
            check(&lengths);
        }
        let mut lengths = vec![3; PAGE];
        lengths[..35_001].fill(513);
        check(&lengths);
        lengths.reverse();
        check(&lengths);
    }

    #[test]
    fn bands_fallback_recreates_the_original_two_word_root() {
        let mut roots = Vec::new();
        let made = build(Mode::Bands, |source, words| {
            roots.push(words);
            if words == 4 {
                assert!(source.starts_with("#define FIVE_WIDTHS 1\n"));
                Err(())
            } else {
                Ok(source == HEAP_SCATTER_HLSL)
            }
        });
        assert_eq!(roots, [4, 2]);
        assert_eq!(made, Ok((true, Mode::Original)));
        for mode in [Mode::Fill, Mode::Bands] {
            let made = build(mode, |_, words| Ok::<_, ()>(words));
            assert_eq!(made, Ok((mode.root_words(), mode)));
        }
    }

    #[cfg(feature = "diagnostics")]
    #[test]
    fn counters_distinguish_tables_packed_constants_and_one_width() {
        use crate::trial_counts as c;
        for (mode, slot) in [
            (Mode::Bucket, &c::HEAP_INDEXED), (Mode::Fill, &c::HEAP_INDEXED),
            (Mode::Split, &c::HEAP_SPLIT), (Mode::Bands, &c::HEAP_BANDS),
        ] {
            let mut entries: Vec<_> = (0..128).map(|i| entry(i, if i % 2 == 0 { 4096 } else { 3 })).collect();
            let mut n = 0;
            pages(&mut entries, 97, mode, |job, _| {
                let (count, groups, recorded) = job.observation(mode);
                assert_eq!((count, groups), (128, 68));
                assert!(std::ptr::eq(recorded.unwrap(), slot));
                n += 1;
            });
            // A uniform split with seven entries in the first run shares
            // bits with the mixed sentinel but has no table lookup.
            let mut tiny: Vec<_> = (0..7).map(|i| entry(i, 3)).collect();
            pages(&mut tiny, 1, mode, |job, _| {
                let (count, groups, recorded) = job.observation(mode);
                assert_eq!((count, groups), (7, 1));
                assert!(recorded.is_none());
                n += 1;
            });
            assert_eq!(n, 2);
        }
    }

    #[test]
    fn alternating_large_and_tiny_uploads_benefit_from_buckets() {
        let lengths: Vec<_> = (0..128).map(|i| if i % 2 == 0 { 4096 } else { 3 }).collect();
        assert_eq!(verify(&lengths, Mode::Mixed), 128);
        assert_eq!(verify(&lengths, Mode::Bucket), 68);
        assert_eq!(verify(&lengths, Mode::Split), 68);
        assert_eq!(verify(&[3; 1000], Mode::Bucket), 63);
        assert_eq!(verify(&[4096; 1000], Mode::Bucket), 1000);
    }
}
