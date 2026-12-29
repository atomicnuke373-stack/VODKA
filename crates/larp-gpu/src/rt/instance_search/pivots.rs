//! Supply the first comparison in the existing four root words.
//! Only keys that cannot be patched during submission may be captured.

use super::super::Awaited;

const COUNT_MASK: u32 = 0x0fff_ffff;

/// Table entries are (title address, GPU address). Awaited entries are
/// appended in increasing table order by the very same walk.
pub(super) fn stable(table: &[u64], awaited: &[Awaited]) -> u64 {
    if table.is_empty() || !table.len().is_multiple_of(2) {
        return 0;
    }
    let middle = (table.len() / 2) / 2;
    if awaited.binary_search_by_key(&middle, |a| a.entry).is_ok() {
        return 0;
    }
    // A pending predecessor can change its own name. Only a pending
    // entry can be hidden, so a stable midpoint stays at the same rank.
    table[2 * middle]
}

/// Word 3 is zero in the original form. Leave the entire original form
/// intact if any field cannot be encoded, including an all-ones high half.
#[inline]
pub(super) fn pack(words: [u32; 4], key: u64) -> [u32; 4] {
    let [count, entries, bias, _] = words;
    let high = (key >> 32) as u32;
    if key == 0 || high == u32::MAX || entries == 0 || count > COUNT_MASK || bias > 15 {
        return words;
    }
    [count | (bias << 28), entries, key as u32, high + 1]
}

const HEADER: &str = "cbuffer C : register(b0) { uint count; uint entries; uint bias; uint unused; };";
const PACKED: &str = "cbuffer C : register(b0) { uint items; uint entries; uint keyOrBias; uint highPlusOne; };";
const ENTRY: &str = "    uint i = id.x;\n    if (i >= count) return;";
const UNPACK: &str = r"    uint i = id.x;
    bool useKey = highPlusOne != 0u;
    uint count = useKey ? (items & 0x0fffffffu) : items;
    if (i >= count) return;
    uint bias = useKey ? (items >> 28u) : keyOrBias;";

const COMPARE: &str = r"        if (useKey) {
            uint2 firstKey = uint2(keyOrBias, highPlusOne - 1u);
            uint firstMid = entries >> 1u;
            if (before(firstKey, blas)) lo = firstMid + 1u; else hi = firstMid;
        }
";

pub(super) fn prologue(head: &str) -> Option<String> {
    if head.matches(HEADER).count() != 1 || head.matches(ENTRY).count() != 1 {
        return None;
    }
    let mut text = head.replace(HEADER, PACKED).replace(ENTRY, UNPACK);
    text.push_str(COMPARE);
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{INSTANCES, LOOP, Mode, constants, install, source};
    use super::super::super::hide_unbuilt;

    #[test]
    fn root_words_preserve_count_bias_and_both_address_halves() {
        for count in [0, 1, 64, 65535 * 64, COUNT_MASK, COUNT_MASK + 1, u32::MAX] {
            for bias in [0, 1, 4, 8, 12, 15, 16, u32::MAX] {
                for entries in [0, 1, 65535] {
                    let original = [count, entries, bias, 0];
                    for key in [0, 1, 0xffff_ffff, 1 << 32, 0xffff_fffe_ffff_ffff, u64::MAX] {
                        let packed = pack(original, key);
                        if key == 0 || key >> 32 == u64::from(u32::MAX)
                            || entries == 0 || count > COUNT_MASK || bias > 15
                        {
                            assert_eq!(packed, original);
                            continue;
                        }
                        assert_ne!(packed[3], 0);
                        assert_eq!([packed[0] & COUNT_MASK, packed[1], packed[0] >> 28, 0], original);
                        assert_eq!((u64::from(packed[3] - 1) << 32) | u64::from(packed[2]), key);
                    }
                }
            }
        }
    }

    #[test]
    fn only_unpatchable_midpoints_reach_the_root() {
        assert_eq!(stable(&[], &[]), 0);
        assert_eq!(stable(&[1, 2, 3], &[]), 0);
        for n in 1..=12usize {
            let key = |i: usize| 0x1_0000_0000u64 + (i as u64) * 256;
            let table = (0..n).flat_map(|i| [key(i), 999]).collect::<Vec<_>>();
            for mask in 0..(1usize << n) {
                let pending = (0..n).filter(|&i| mask & (1 << i) != 0).map(|entry| Awaited {
                    entry, title: key(entry), build: 1, previous: if entry == 0 { 0 } else { key(entry - 1) },
                }).collect::<Vec<_>>();
                let pivot = stable(&table, &pending);
                let middle = n / 2;
                assert_eq!(pivot == 0, mask & (1 << middle) != 0);
                for submit in [false, true] {
                    let mut settled = table.clone();
                    hide_unbuilt(&pending, |p| submit && p.entry % 2 == 0, |i, k| settled[2 * i] = k);
                    assert!(pivot == 0 || pivot == settled[2 * middle]);
                }
            }
        }
    }

    #[test]
    fn first_duplicate_and_all_insertion_points_survive_the_cached_step() {
        for n in 1..=257usize {
            for width in [1, 2, 3, 7] {
                let keys = (0..n).map(|i| 1 + (i / width) * 2).collect::<Vec<_>>();
                let middle = n / 2;
                for query in 0..=keys[n - 1] + 1 {
                    let rank = keys.partition_point(|&k| k < query);
                    let (lo, hi) = if keys[middle] < query { (middle + 1, n) } else { (0, middle) };
                    let found = lo + keys[lo..hi].partition_point(|&k| k < query);
                    assert_eq!(rank, found);
                }
            }
        }
    }

    #[test]
    fn a_refused_pivot_shader_cannot_receive_encoded_words() {
        let original = [131, 255, 12, 0];
        let key = 0x1234_5678_9abc_def0;
        for mode in [Mode::Two, Mode::Three, Mode::Wide] {
            assert_eq!(constants(Some(mode), original, key), original);
        }
        for mode in [Mode::Pivot, Mode::PivotPair] {
            let candidate = source(INSTANCES, mode).unwrap();
            assert!(candidate.contains("uint bias = useKey ? (items >> 28u) : keyOrBias;"));
            assert!(candidate.contains("if (before(firstKey, blas))"));
            assert_eq!(candidate.split_once(LOOP).unwrap().1, INSTANCES.split_once(LOOP).unwrap().1);
            assert_eq!(candidate.matches("table.Load2").count(), if mode == Mode::Pivot { 1 } else { 4 });
            assert_eq!(candidate.matches("if (useKey)").count(), if mode == Mode::Pivot { 1 } else { 2 });
            assert!(!candidate.contains("LIMIT"));
            assert!(source(&candidate, mode).is_none());
            for missing in [HEADER, ENTRY, LOOP] {
                assert!(source(&INSTANCES.replace(missing, ""), mode).is_none());
            }
            let mut calls = 0;
            let (value, selected) = install(Some(mode), |text| {
                calls += 1;
                (text == INSTANCES).then_some(81)
            }).unwrap();
            assert_eq!((calls, value, selected), (2, 81, None));
            assert_eq!(constants(selected, original, key), original);
            let (_, active) = install(Some(mode), |text| (text == candidate).then_some(9)).unwrap();
            assert_eq!(active, Some(mode));
            assert_eq!(constants(active, original, key), [0xc000_0083, 255, 0x9abc_def0, 0x1234_5679]);
            assert!(install::<()>(Some(mode), |_| None).is_none());
        }
    }
}
