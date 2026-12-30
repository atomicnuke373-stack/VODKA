//! One root constant parameter on one already-bound compute pass.
//! No data crosses a binding, recording call, command list or queue.

use std::ops::Range;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Full,
    Words,
    Combined,
}

fn select(raw: Option<&str>, allowed: impl FnOnce() -> bool) -> Mode {
    let mode = match raw {
        Some("words") => Mode::Words,
        Some("combined") => Mode::Combined,
        _ => return Mode::Full,
    };
    if allowed() { mode } else { Mode::Full }
}

pub(super) fn requested() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| select(crate::trial_env::var("LARP_DETILE_GROUP").ok().as_deref(), || {
        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine()
            && std::env::var("LARP_NO_MODS").as_deref() == Ok("1")
            && std::env::var("LARP_RT").as_deref() == Ok("hardware")
            && std::env::var_os("VODKA_TEST_JOINT").is_none()
            && !crate::joint::active()
    }))
}

pub(super) type Words = [u32; 24];

// Six fixed-size groups. The first eight words are dimensions, pitch and
// format. The remaining sixteen describe the swizzle. All 32 bits count.
#[inline]
fn changed(before: &Words, now: &Words) -> Range<usize> {
    if before[0] != now[0] && before[23] != now[23] { return 0..24; }
    let (a, _) = before.as_chunks::<4>();
    let (b, _) = now.as_chunks::<4>();
    let Some(left) = (0..6).find(|&i| a[i] != b[i]) else { return 0..0 };
    let right = (left + 1..6).rev().find(|&i| a[i] != b[i]).unwrap_or(left);
    let mut start = left * 4;
    while before[start] == now[start] { start += 1; }
    let mut end = (right + 1) * 4;
    while before[end - 1] == now[end - 1] { end -= 1; }
    start..end
}

// Rebuild the device's constant state by applying the proposed update to
// a copy of the old state. Refuse nonempty gaps on the first write too.
#[cfg(any(test, feature = "diagnostics"))]
fn valid(before: Option<&Words>, now: &Words, range: &Range<usize>) -> bool {
    if range.start > range.end || range.end > 24 { return false; }
    let Some(old) = before else { return *range == (0..24) };
    let mut replay = *old;
    replay[range.clone()].copy_from_slice(&now[range.clone()]);
    replay == *now
}

#[inline]
pub(super) fn write<'a>(last: &mut Option<&'a Words>, now: &'a Words) -> Range<usize> {
    let range = last.map_or(0..24, |previous| changed(previous, now));
    #[cfg(feature = "diagnostics")]
    let range = {
        use crate::trial_counts as c;
        if !valid(*last, now, &range) {
            c::DW_MISMATCH.add(1);
            0..24
        } else {
            if range.is_empty() {
                c::DW_SAME.add(1);
            } else if range.len() < 24 {
                c::DW_PARTIAL.add(1);
            } else {
                c::DW_FULL.add(1);
            }
            c::DW_WORDS.add((24 - range.len()) as u64);
            range
        }
    };
    *last = Some(now);
    range
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opt_in_requires_unmodified_native_hardware() {
        for (name, expected) in [("words", Mode::Words), ("combined", Mode::Combined)] {
            assert_eq!(select(Some(name), || true), expected);
            assert_eq!(select(Some(name), || false), Mode::Full);
        }
        for value in [None, Some("1"), Some("format"), Some("tile"), Some("Combined"), Some("words ")] {
            assert_eq!(select(value, || panic!("unexpected check")), Mode::Full);
        }
    }

    #[test]
    fn new_waves_and_rebinds_restore_every_word() {
        let data = [0u32; 24];
        let mut previous = None;
        assert_eq!(write(&mut previous, &data), 0..24);
        assert_eq!(write(&mut previous, &data), 0..0);
        previous = None;
        assert_eq!(write(&mut previous, &data), 0..24);
        let mut next = data;
        next[2] = 256;
        assert_eq!(write(&mut previous, &next), 2..3);
        assert_eq!(write(&mut previous, &next), 0..0);
        assert_eq!(write(&mut previous, &data), 2..3);
    }

    #[test]
    fn integer_ranges_have_exact_inclusive_edges_across_all_groups() {
        let original = [0x7fc0_1001u32; 24];
        for first in 0..24 {
            for last in first..24 {
                for bit in 0..32 {
                    let mut next = original;
                    next[first] ^= 1 << bit;
                    if last != first { next[last] ^= 1 << (31 - bit); }
                    let delta = changed(&original, &next);
                    assert_eq!(delta, first..last + 1);
                    assert!(valid(Some(&original), &next, &delta));
                    assert_eq!(changed(&next, &original), delta);
                }
            }
        }
    }

    #[test]
    fn no_missing_or_out_of_range_update_is_accepted() {
        let a = [0; 24];
        let mut b = a;
        b[0] = 2;
        b[23] = 1;
        assert!(valid(None, &b, &(0..24)));
        assert!(!valid(None, &a, &(0..0)));
        assert!(!valid(None, &b, &(1..24)));
        assert!(!valid(Some(&a), &b, &(0..23)));
        assert!(!valid(Some(&a), &b, &(1..24)));
        assert!(!valid(Some(&b), &b, &(0..25)));
        assert!(!valid(Some(&b), &b, &Range { start: 9, end: 8 }));
        assert!(valid(Some(&b), &b, &(0..0)));
    }

    #[test]
    fn mixed_sequences_replay_bit_for_bit_without_crossing_bindings() {
        let mut frames = Vec::new();
        let mut seed = 0x97ab_b5e1u32;
        let mut next = [0; 24];
        for i in 0..4096 {
            for _ in 0..i % 9 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                next[(seed >> 11) as usize % 24] = seed;
            }
            frames.push(next);
        }
        let mut prior = None;
        let mut replay = [u32::MAX; 24];
        for (i, words) in frames.iter().enumerate() {
            if i % 37 == 0 {
                prior = None;
                replay.fill(0xabad_1dea);
            }
            let range = write(&mut prior, words);
            if i % 37 == 0 { assert_eq!(range, 0..24); }
            replay[range.clone()].copy_from_slice(&words[range]);
            assert_eq!(&replay, words);
        }
    }
}
