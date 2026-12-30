//! Optional CPU merge work for protected comparison runs. Budgets
//! count whole runs, never bytes. Publish only a complete accepted page.

use super::{CopyRuns, PAGE, changed_runs, visit_changes, visit_scalar};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Original,
    Lazy,
    Bounded,
    Stream,
    Combined,
    Check,
}

fn select(value: &str, protected: bool) -> Mode {
    if !protected {
        return Mode::Original;
    }
    match value {
        "lazy" => Mode::Lazy,
        "bounded" => Mode::Bounded,
        "stream" => Mode::Stream,
        "combined" => Mode::Combined,
        "check" => Mode::Check,
        _ => Mode::Original,
    }
}

pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let Ok(value) = crate::trial_env::var("LARP_SNAPSHOT_MERGE") else {
            return Mode::Original;
        };
        // The scan selector already excludes mods and joint runs.
        select(&value, super::protect_scans())
    })
}

impl Mode {
    pub(super) fn streams(self) -> bool {
        matches!(self, Mode::Stream | Mode::Combined | Mode::Check)
    }

    pub(super) fn page(self) -> Vec<u8> {
        if matches!(self, Mode::Lazy | Mode::Combined | Mode::Check) {
            #[cfg(feature = "diagnostics")]
            if self != Mode::Check {
                crate::trial_counts::MERGE_LAZY.add(1);
            }
            Vec::new()
        } else {
            vec![0; PAGE]
        }
    }
}

pub(super) fn slice(buffer: &mut Vec<u8>, n: usize) -> &mut [u8] {
    debug_assert!(n <= PAGE);
    if buffer.is_empty() {
        buffer.resize(PAGE, 0);
        #[cfg(feature = "diagnostics")]
        if mode() != Mode::Check {
            crate::trial_counts::MERGE_ALLOC.add(1);
        }
    }
    &mut buffer[..n]
}

fn reference(now: &[u8], was: &[u8]) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    visit_scalar(now, was, |a, n| {
        runs.push((a, n));
        true
    });
    runs
}

// Reuse one buffer across pages of this merge. Only a complete page can
// lend its runs to the caller, and no partial result survives refusal.
pub(super) fn within<'a>(
    mode: Mode,
    now: &[u8],
    was: &[u8],
    limit: usize,
    runs: &'a mut CopyRuns,
) -> Option<&'a [(usize, usize)]> {
    runs.clear();
    if !matches!(mode, Mode::Bounded | Mode::Combined | Mode::Check) {
        let original = changed_runs(now, was);
        if original.len() > limit {
            return None;
        }
        *runs = CopyRuns::from_vec(original);
        return Some(runs.as_slice());
    }
    let accepted = visit_changes(now, was, |a, n| {
        if runs.len() >= limit {
            return false;
        }
        runs.push((a, n));
        true
    });
    if mode == Mode::Check {
        let expected = reference(now, was);
        assert_eq!(accepted, expected.len() <= limit, "snapshot merge budget mismatch");
        assert_eq!(runs.as_slice(), &expected[..expected.len().min(limit)], "snapshot merge prefix mismatch");
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::MERGE_CHECK.add(1);
    } else {
        #[cfg(feature = "diagnostics")]
        if accepted {
            crate::trial_counts::MERGE_ACCEPT.add(1);
        } else {
            crate::trial_counts::MERGE_DECLINE.add(1);
        }
    }
    if !accepted {
        runs.clear();
        return None;
    }
    Some(runs.as_slice())
}

// The destination is private scratch. The actual title stores are still
// deferred until the list is complete. Never fill a gap between runs.
pub(super) fn stream(
    mode: Mode,
    now: &[u8],
    was: &[u8],
    title: &mut [u8],
    at: usize,
    runs: &mut Vec<(usize, usize)>,
) {
    let before = runs.len();
    let checked = (mode == Mode::Check).then(|| {
        let mut expected = title.to_vec();
        let mut writes = Vec::new();
        for (a, n) in reference(now, was) {
            if expected[a..a + n] != now[a..a + n] {
                expected[a..a + n].copy_from_slice(&now[a..a + n]);
                writes.push((at + a, n));
            }
        }
        (expected, writes)
    });
    visit_changes(now, was, |a, n| {
        let (output, input) = (&mut title[a..a + n], &now[a..a + n]);
        if output != input {
            output.copy_from_slice(input);
            runs.push((at + a, n));
        }
        true
    });
    if let Some((expected, writes)) = checked {
        assert!(title == expected.as_slice(), "snapshot merge output mismatch");
        assert!(runs[before..] == writes[..], "snapshot merge store mismatch");
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::MERGE_CHECK.add(1);
    } else {
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::MERGE_STREAM_BYTES.add(now.len().min(was.len()) as u64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_requires_a_protected_explicit_trial() {
        for (name, expected) in [
            ("lazy", Mode::Lazy), ("bounded", Mode::Bounded), ("stream", Mode::Stream),
            ("combined", Mode::Combined), ("check", Mode::Check),
        ] {
            assert_eq!(select(name, true), expected);
            assert_eq!(select(name, false), Mode::Original);
            assert_eq!(expected.streams(), matches!(name, "stream" | "combined" | "check"));
        }
        for name in ["", "0", "1", "on", "Check", "stream "] {
            assert_eq!(select(name, true), Mode::Original);
        }
    }

    #[test]
    fn clean_pending_ranges_need_no_page_and_different_slices_share_one_allocation() {
        for policy in [Mode::Lazy, Mode::Combined, Mode::Check] {
            let mut page = policy.page();
            assert_eq!(page.capacity(), 0);
            let first = slice(&mut page, 31);
            assert_eq!(first.len(), 31);
            first[30] = 9;
            let address = first.as_ptr();
            let next = slice(&mut page, PAGE);
            assert_eq!(next.as_ptr(), address);
            assert_eq!(next[30], 9);
            assert_eq!(next[31], 0);
            assert_eq!(slice(&mut page, 1).as_ptr(), address);
        }
        for policy in [Mode::Original, Mode::Stream, Mode::Bounded] {
            assert_eq!(policy.page().len(), PAGE);
        }
    }

    fn control(now: &[u8], was: &[u8]) -> Vec<(usize, usize)> {
        let mut result = Vec::new();
        let mut start = None;
        for (i, (&a, &b)) in now.iter().zip(was).enumerate() {
            if a != b {
                start.get_or_insert(i);
            } else if let Some(first) = start.take() {
                result.push((first, i - first));
            }
        }
        if let Some(first) = start {
            result.push((first, now.len().min(was.len()) - first));
        }
        result
    }

    #[test]
    fn sparse_pages_stay_inline_and_dense_pages_reuse_only_the_storage() {
        let was = [0u8; 64];
        let mut now = was;
        for b in now.iter_mut().step_by(2).take(5) {
            *b = 1;
        }
        for policy in [Mode::Bounded, Mode::Combined, Mode::Check] {
            let mut staged = CopyRuns::new();
            let sparse = within(policy, &now[..8], &was, 4, &mut staged).unwrap();
            assert_eq!(sparse, &[(0, 1), (2, 1), (4, 1), (6, 1)]);
            assert!(!staged.spilled());
            assert!(within(policy, &now, &was, 4, &mut staged).is_none());
            assert!(staged.is_empty() && !staged.spilled());

            let full = within(policy, &now, &was, 5, &mut staged).unwrap();
            assert_eq!(full, control(&now, &was).as_slice());
            let allocation = full.as_ptr();
            assert!(staged.spilled());
            assert!(within(policy, &now, &was, 1, &mut staged).is_none());
            assert!(staged.is_empty());
            assert!(within(policy, &was, &was, 0, &mut staged).unwrap().is_empty());
            let next = within(policy, &now[1..], &was, 4, &mut staged).unwrap();
            assert_eq!(next.as_ptr(), allocation);
            assert_eq!(next, &[(1, 1), (3, 1), (5, 1), (7, 1)]);
        }
    }

    #[test]
    fn card_page_is_all_or_nothing_at_and_beyond_the_remaining_budget() {
        let was = vec![0u8; PAGE];
        let mut staged = CopyRuns::new();
        for count in [0, 1, 2, 511, 512, 513, PAGE / 2] {
            let mut now = was.clone();
            for byte in now.iter_mut().step_by(2).take(count) {
                *byte = 1;
            }
            let expected = control(&now, &was);
            assert_eq!(expected.len(), count);
            for remaining in [0, 1, 511, 512, 513] {
                for policy in [Mode::Original, Mode::Bounded, Mode::Combined, Mode::Check] {
                    let accepted = within(policy, &now, &was, remaining, &mut staged);
                    assert_eq!(accepted, (count <= remaining).then_some(expected.as_slice()));
                    if count > remaining {
                        assert!(staged.is_empty());
                    }
                }
                let mut visited = 0;
                let done = visit_changes(&now, &was, |_, _| {
                    visited += 1;
                    visited <= remaining
                });
                assert_eq!(visited, count.min(remaining + 1));
                assert_eq!(done, count <= remaining);
            }
        }
    }

    #[test]
    fn refusal_stops_on_whole_runs_across_blocks_and_in_the_final_tail() {
        let mut staged = CopyRuns::new();
        for n in [0, 1, 31, 32, 33, 63, 64, 65, 96, 97, 129, 4097] {
            let old = vec![0; n + 5];
            for offset in [0, 1, 27, 30, 31, 32, 60, 63, 64] {
                let now: Vec<_> = (0..n).map(|i| u8::from(i >= offset && (i - offset) % 34 < 33)).collect();
                let expected = control(&now, &old);
                for cap in [0, 1, 2, expected.len().saturating_sub(1), expected.len()] {
                    let want = (expected.len() <= cap).then_some(expected.as_slice());
                    assert_eq!(within(Mode::Check, &now, &old, cap, &mut staged), want);
                    assert_eq!(within(Mode::Bounded, &old, &now, cap, &mut staged), want);
                }
            }
        }
    }

    #[test]
    fn streaming_preserves_existing_writes_title_changes_and_exact_gaps() {
        let mut seed = 0xf9b8_a7d6u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 24) as u8
        };
        for n in (0..=129).chain([511, 4096, 65_535, PAGE]) {
            let was: Vec<_> = (0..n).map(|_| next()).collect();
            let now: Vec<_> = was.iter().map(|&v| if next() < 90 { v } else { v ^ 1 }).collect();
            let initial: Vec<_> = now.iter().map(|&v| if next() < 80 { v } else { next() }).collect();
            let mut want = initial.clone();
            let mut writes = vec![(1, 2)];
            for (a, len) in control(&now, &was) {
                if want[a..a + len] != now[a..a + len] {
                    want[a..a + len].copy_from_slice(&now[a..a + len]);
                    writes.push((9 + a, len));
                }
            }
            for policy in [Mode::Stream, Mode::Combined, Mode::Check] {
                let mut title = initial.clone();
                let mut runs = vec![(1, 2)];
                stream(policy, &now, &was, &mut title, 9, &mut runs);
                assert_eq!(title, want);
                assert_eq!(runs, writes);
            }
        }
    }
}
