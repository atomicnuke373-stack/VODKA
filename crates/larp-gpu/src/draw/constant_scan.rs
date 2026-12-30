//! Developer comparison of root constant lookup and exact changed ranges.
//! Neither hint validity nor word equality establishes root state validity.

use super::{ConstWords, scalar_span};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Mode {
    Off,
    Index,
    Groups,
    Both,
}

fn select(request: Option<&str>, no_mods: Option<&str>, joint: bool) -> Mode {
    match (request, no_mods, joint) {
        (Some("index"), Some("1"), false) => Mode::Index,
        (Some("groups"), Some("1"), false) => Mode::Groups,
        (Some("both"), Some("1"), false) => Mode::Both,
        _ => Mode::Off,
    }
}

impl Mode {
    pub(super) fn configured() -> Self {
        static MODE: OnceLock<Mode> = OnceLock::new();
        *MODE.get_or_init(|| {
            let Ok(request) = crate::trial_env::var("LARP_ROOT_CONSTANT_SCAN") else { return Self::Off };
            select(
                Some(&request),
                std::env::var("LARP_NO_MODS").ok().as_deref(),
                std::env::var_os("VODKA_TEST_JOINT").is_some(),
            )
        })
    }

    #[inline]
    pub(super) fn indexed(self) -> bool {
        matches!(self, Self::Index | Self::Both)
    }

    #[inline]
    pub(super) fn span(self, prev: &[u32], values: &[u32]) -> Option<(usize, usize)> {
        debug_assert_eq!(prev.len(), values.len());
        if !matches!(self, Self::Groups | Self::Both) || values.len() < 8 {
            return scalar_span(prev, values);
        }
        // Dense replacements can finish after just two scalar comparisons.
        let last = values.len() - 1;
        if prev[0] != values[0] && prev[last] != values[last] {
            return Some((0, last));
        }
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::ROOT_GROUP_SCAN.add(1);
        grouped_span(prev, values)
    }
}

// Entries are append-only and move on Vec growth. A checked position survives
// those moves. Never hold a pointer, use the index as a validity bit or mutate
// the descriptor value stored by a different kind of root argument.
#[inline]
pub(super) fn words_at<'a>(
    list: &'a mut Vec<(u32, ConstWords)>, param: u32, hint: &mut u8,
) -> &'a mut ConstWords {
    let pos = usize::from(*hint);
    if list.get(pos).is_some_and(|item| item.0 == param) {
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::ROOT_INDEX_HIT.add(1);
        return &mut list[pos].1;
    }
    let pos = match list.iter().position(|(key, _)| *key == param) {
        Some(i) => i,
        None => {
            list.push((param, ConstWords::default()));
            list.len() - 1
        }
    };
    if let Ok(pos) = u8::try_from(pos) {
        *hint = pos;
    }
    &mut list[pos].1
}

// One bit per changed u32, least significant bit first. Use integer
// comparison throughout, including NaN payloads and the sign of zero.
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[inline]
fn different(a: &[u32; 4], b: &[u32; 4]) -> u32 {
    use std::arch::x86_64::{_mm_castsi128_ps, _mm_cmpeq_epi32, _mm_loadu_si128, _mm_movemask_ps};
    // SAFETY: compile-time SSE2, two complete 16-byte arrays, unaligned
    // loads, no overread into the tail. The cast only reinterprets mask bits.
    unsafe {
        let x = _mm_loadu_si128(a.as_ptr().cast());
        let y = _mm_loadu_si128(b.as_ptr().cast());
        let equal = _mm_cmpeq_epi32(x, y);
        (_mm_movemask_ps(_mm_castsi128_ps(equal)) as u32) ^ 15
    }
}

#[cfg(not(all(target_arch = "x86_64", target_feature = "sse2")))]
#[inline]
fn different(a: &[u32; 4], b: &[u32; 4]) -> u32 {
    let mut mask = 0;
    for i in 0..4 {
        mask |= u32::from(a[i] != b[i]) << i;
    }
    mask
}

#[inline]
fn grouped_span(prev: &[u32], values: &[u32]) -> Option<(usize, usize)> {
    let (a, a_tail) = prev.as_chunks::<4>();
    let (b, b_tail) = values.as_chunks::<4>();
    let end = a.len() * 4;
    for (i, (old, new)) in a.iter().zip(b).enumerate() {
        let mask = different(old, new);
        if mask == 0 {
            continue;
        }
        let first = 4 * i + mask.trailing_zeros() as usize;
        for j in (0..a_tail.len()).rev() {
            if a_tail[j] != b_tail[j] {
                return Some((first, end + j));
            }
        }
        for j in (i + 1..a.len()).rev() {
            let right = different(&a[j], &b[j]);
            if right != 0 {
                return Some((first, 4 * j + (31 - right.leading_zeros()) as usize));
            }
        }
        return Some((first, 4 * i + (31 - mask.leading_zeros()) as usize));
    }
    scalar_span(a_tail, b_tail).map(|(lo, hi)| (end + lo, end + hi))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::{Arg, Sent, SentSlot};

    #[test]
    fn keep_dense_slots_and_require_an_explicit_unmodified_run() {
        assert_eq!(size_of::<SentSlot>(), 16);
        for (name, mode) in [("index", Mode::Index), ("groups", Mode::Groups), ("both", Mode::Both)] {
            assert_eq!(select(Some(name), Some("1"), false), mode);
            assert_eq!(select(Some(name), Some("1"), true), Mode::Off);
            assert_eq!(select(Some(name), Some("0"), false), Mode::Off);
            assert_eq!(select(Some(name), None, false), Mode::Off);
        }
        for request in [None, Some("1"), Some("on"), Some("both ")] {
            assert_eq!(select(request, Some("1"), false), Mode::Off);
        }
    }

    #[test]
    fn indexed_lookup_rechecks_hints_and_never_confers_root_validity() {
        let mut sent = Sent { constant_scan: Mode::Both, ..Sent::default() };
        for bp in 0..2 {
            for i in 0..64 {
                let param = (7 + 19 * i) % 64;
                let data = [param, bp as u32, 0, 8];
                sent.const_words_mut(bp, param).set_words(&data);
                sent.slots[bp][param as usize].value = 0x1234;
            }
        }
        for bp in 0..2 {
            for hint in [0, 31, 63, 255] {
                for p in 0..64 {
                    sent.slots[bp][p].constant_index = hint;
                    let expected = [p as u32, bp as u32, 0, 8];
                    assert_eq!(sent.const_words_mut(bp, p as u32).words(), &expected);
                    let slot = sent.slots[bp][p];
                    assert_eq!(slot.value, 0x1234);
                    assert_eq!(sent.const_params[bp][usize::from(slot.constant_index)].0, p as u32);
                }
            }
            assert_eq!(sent.const_params[bp].len(), 64);
        }
        sent.begin(true, (5, 6, 7, 8));
        assert!(!sent.known_zero(4, 2));
        sent.valid[1] = 1 << 4;
        sent.slots[1][4].kind = Some(Arg::Constants);
        assert!(sent.known_zero(4, 2));
        sent.forget(true, 4);
        assert!(!sent.known_zero(4, 2));
        sent.const_words_mut(0, 64).set_words(&[7, 8]);
        assert_eq!(sent.const_words_mut(0, 64).words(), &[7, 8]);
    }

    fn check(a: &[u32], b: &[u32]) {
        let first = a.iter().zip(b).position(|(x, y)| x != y);
        let last = a.iter().zip(b).rposition(|(x, y)| x != y);
        let expected = first.zip(last);
        assert_eq!(grouped_span(a, b), expected);
        for mode in [Mode::Off, Mode::Index, Mode::Groups, Mode::Both] {
            assert_eq!(mode.span(a, b), expected);
        }
        let mut words = ConstWords::default();
        words.set_words(a);
        if let Some((lo, hi)) = Mode::Both.span(words.words(), b) {
            words.words_mut()[lo..=hi].copy_from_slice(&b[lo..=hi]);
        }
        assert_eq!(words.words(), b);
    }

    #[test]
    fn bitwise_comparison_preserves_integer_payloads_unaligned_views_and_scalar_tails() {
        for bits in 0u32..16 {
            let a = [0, 0x8000_0000, 0xffc0_1000, u32::MAX];
            let b = std::array::from_fn(|i| a[i] ^ ((bits >> i) & 1));
            assert_eq!(different(&a, &b), bits);
        }
        for n in 0..=13 {
            let a = vec![0u32; n + 1];
            for bits in 0..(1u32 << n) {
                let b: Vec<_> = (0..n).map(|i| (bits >> i) & 1).collect();
                check(&a[1..], &b);
            }
        }
        for n in 0..=81 {
            let a: Vec<_> = (0..=n).map(|i| (i as u32).wrapping_mul(0x9e37_79b9)).collect();
            let a = &a[1..];
            let mut b = a.to_vec();
            check(a, &b);
            for i in 0..n {
                b[i] ^= 0x8000_0000;
                check(a, &b);
                for j in i + 1..n {
                    b[j] ^= 1;
                    check(a, &b);
                    b[j] ^= 1;
                }
                b[i] ^= 0x8000_0000;
            }
        }
    }
}
