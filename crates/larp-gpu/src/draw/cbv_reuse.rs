//! Independent measurements of promoted constant-buffer admission.
//! A point lookup and a whole-range exclusion answer different questions.
//! Retain the first matching block even if a previous block overlaps only
//! the tail. Never use a previous classification to prove current safety.

use super::{CachedCbv, CbvFill, PromotedSource, UploadBlock};
use crate::host::{FastMap, FillDisposition};
use std::sync::OnceLock;

mod blocks;
pub(super) use blocks::Window;
#[cfg(feature = "local-performance")]
pub(super) mod coverage;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Mode {
    Original,
    Local,
    Checked,
    Repeat,
    Window,
    WindowLocal,
    WindowRepeat,
    Index,
    IndexLocal,
    IndexRepeat,
    // A recording choice in the existing per-state mode byte. Only the
    // confirmed, unscored profile can request instrumentation.
    #[cfg(feature = "local-performance")]
    ProfiledIndex,
}

impl Mode {
    pub(super) fn policy(self) -> Self {
        match self {
            Self::Window | Self::Index => Self::Checked,
            #[cfg(feature = "local-performance")]
            Self::ProfiledIndex => Self::Checked,
            Self::WindowLocal | Self::IndexLocal => Self::Local,
            Self::WindowRepeat | Self::IndexRepeat => Self::Repeat,
            mode => mode,
        }
    }

    pub(super) fn has_window(self) -> bool {
        self != self.policy()
    }

    fn indexed(self) -> bool {
        #[cfg(feature = "local-performance")]
        if self == Self::ProfiledIndex {
            return true;
        }
        matches!(self, Self::Index | Self::IndexLocal | Self::IndexRepeat)
    }

    #[cfg(feature = "local-performance")]
    fn for_recording(self, profiling: bool) -> Self {
        if profiling && self == Self::Index { Self::ProfiledIndex } else { self }
    }

    #[cfg(feature = "local-performance")]
    fn revalidates(self, legacy: bool) -> bool {
        match self.policy() {
            Self::Original => legacy,
            Self::Checked | Self::Repeat => true,
            _ => false,
        }
    }
}

fn select(value: &str, native: bool, unmodified: bool, mixed: bool) -> Mode {
    match (value, native, unmodified, mixed) {
        ("local", true, true, false) => Mode::Local,
        ("checked", true, true, false) => Mode::Checked,
        ("repeat", true, true, false) => Mode::Repeat,
        ("window", true, true, false) => Mode::Window,
        ("window_local", true, true, false) => Mode::WindowLocal,
        ("window_repeat", true, true, false) => Mode::WindowRepeat,
        ("index", true, true, false) => Mode::Index,
        ("index_local", true, true, false) => Mode::IndexLocal,
        ("index_repeat", true, true, false) => Mode::IndexRepeat,
        _ => Mode::Original,
    }
}

static MODE: OnceLock<Mode> = OnceLock::new();

fn mode() -> Mode {
    *MODE.get_or_init(|| {
        let Ok(value) = crate::trial_env::var("LARP_CBV_SCRATCH_REUSE") else { return Mode::Original };
        if select(&value, true, true, false) == Mode::Original {
            return Mode::Original;
        }
        let mixed = crate::joint::active()
            || std::env::var_os("VODKA_TEST_JOINT").is_some()
            || std::env::var_os("VODKA_TEST_UPLOAD_SEARCH").is_some();
        select(
            &value,
            cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
            std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
            mixed,
        )
    })
}

pub(super) fn draw_mode() -> Mode {
    let selected = mode();
    // Only at State creation. Do not cache an early pre-publication
    // profiling decision globally or read a global flag at every lookup.
    #[cfg(feature = "local-performance")]
    let selected = selected.for_recording(crate::local_performance::combined::profiling());
    selected
}

#[cfg(feature = "local-performance")]
pub(super) fn log_policy(legacy_on: bool) {
    let selected = mode();
    tracing::info!(
        on = selected.revalidates(legacy_on), legacy_on, mode = ?selected,
        policy = ?selected.policy(), indexed = selected.indexed(),
        "perf: revalidate deferred CBV scratch across indirect epochs (LARP_CBV_SCRATCH_REUSE)"
    );
}

// The second result excludes an upload block anywhere in this range.
// A wrapping end can never establish eligibility. Point membership uses
// subtraction to preserve the ordinary answer at the last address.
fn inspect(blocks: &[UploadBlock], (address, size): (u64, u32), track: bool) -> (Option<usize>, bool) {
    let mut end = if track && size != 0 { address.checked_add(u64::from(size)) } else { None };
    for (i, b) in blocks.iter().enumerate() {
        if b.start <= address {
            if address - b.start < b.len {
                return (Some(i), false);
            }
        } else if end.is_some_and(|at| b.start < at) {
            end = None;
        }
    }
    (None, end.is_some())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Decision {
    Hit(u64),
    Miss(Option<usize>, bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    SameEpoch,
    Revalidated,
    Cold,
    RangeBlocked,
    NotDeferred,
    SourceDenied,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Probe {
    #[cfg(feature = "local-performance")]
    Other,
    TailOnly,
    Recent,
    Sorted,
}

#[inline]
pub(super) fn lookup(
    mode: Mode, cache: &mut FastMap<(u64, u32), CachedCbv>, epoch: u64, blocks: &[UploadBlock],
    window: &mut Window, range: (u64, u32), current_cpu: impl FnOnce() -> bool,
) -> Decision {
    #[cfg(feature = "local-performance")]
    if mode == Mode::ProfiledIndex {
        let mut probe = Probe::Other;
        let (decision, outcome) = lookup_with(Mode::Index, cache, epoch, blocks, window, range,
            current_cpu, |route| probe = route);
        coverage::record(probe, outcome);
        return decision;
    }
    lookup_with(mode, cache, epoch, blocks, window, range, current_cpu, |_| {}).0
}

// One lookup and one safety decision for both builds. The no-op observer
// specializes away in ordinary work, including the optional index search.
#[inline]
#[allow(clippy::too_many_arguments)]
fn lookup_with(
    mode: Mode, cache: &mut FastMap<(u64, u32), CachedCbv>, epoch: u64, blocks: &[UploadBlock],
    window: &mut Window, range: (u64, u32), current_cpu: impl FnOnce() -> bool,
    observe: impl FnOnce(Probe),
) -> (Decision, Outcome) {
    debug_assert_ne!(mode, Mode::Original);
    let old = cache.get_mut(&range);
    if let Some(cached) = old.as_ref()
        && cached.epoch == epoch
    {
        return (Decision::Hit(cached.gpu), Outcome::SameEpoch);
    }
    // Repeat needs a first stale miss before a fresh fill can qualify.
    // Never retroactively promote the first unclassified allocation.
    let policy = mode.policy();
    let track = policy == Mode::Checked || (policy == Mode::Repeat && old.is_some());
    let (block, clear) = if mode.has_window() {
        window.find_with(blocks, range, track, mode.indexed(), observe)
    } else {
        inspect(blocks, range, track)
    };
    #[cfg(feature = "diagnostics")]
    {
        static FIRST: std::sync::Once = std::sync::Once::new();
        use crate::trial_counts as counts;
        match policy {
            Mode::Local => counts::CBV_LOCAL.add(1),
            Mode::Checked => counts::CBV_CHECKED.add(1),
            Mode::Repeat => counts::CBV_REPEAT.add(1),
            _ => {}
        }
        FIRST.call_once(|| tracing::info!(?mode, "promoted constant upload search used"));
    }
    let outcome = if let Some(cached) = old {
        let rejected = if !clear {
            Outcome::RangeBlocked
        } else if cached.fill != Some(CbvFill::Title) {
            Outcome::NotDeferred
        } else if !current_cpu() {
            Outcome::SourceDenied
        } else {
            cached.epoch = epoch;
            #[cfg(feature = "diagnostics")]
            {
                static FIRST: std::sync::Once = std::sync::Once::new();
                crate::trial_counts::CBV_REUSED.add(1);
                FIRST.call_once(|| tracing::info!(?mode, "promoted constant fill revalidated"));
            }
            return (Decision::Hit(cached.gpu), Outcome::Revalidated);
        };
        cache.remove(&range);
        rejected
    } else {
        Outcome::Cold
    };
    (Decision::Miss(block, clear), outcome)
}

#[inline]
pub(super) fn admit(
    clear: bool, source: PromotedSource, disposition: FillDisposition, available: impl FnOnce() -> bool,
) -> Option<CbvFill> {
    if clear && source == PromotedSource::Cpu && disposition == FillDisposition::DeferredOriginal && available() {
        Some(CbvFill::Title)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(start: u64, len: u64) -> UploadBlock {
        UploadBlock { start, len, copy: None }
    }

    #[test]
    fn keep_original_switches_and_independent_guards() {
        for (value, mode) in [
            ("local", Mode::Local), ("checked", Mode::Checked), ("repeat", Mode::Repeat),
            ("window", Mode::Window), ("window_local", Mode::WindowLocal), ("window_repeat", Mode::WindowRepeat),
            ("index", Mode::Index), ("index_local", Mode::IndexLocal), ("index_repeat", Mode::IndexRepeat),
        ] {
            assert_eq!(select(value, true, true, false), mode);
            assert_eq!(mode.indexed(), value.starts_with("index"));
            assert_eq!(mode.has_window(), value.starts_with("index") || value.starts_with("window"));
            assert_eq!(select(value, false, true, false), Mode::Original);
            assert_eq!(select(value, true, false, false), Mode::Original);
            assert_eq!(select(value, true, true, true), Mode::Original);
        }
        for value in ["", "1", "0", " 1", "1 ", "Checked", "repeat ", "auto", "window ", "WINDOW", "window_checked"] {
            assert_eq!(select(value, true, true, false), Mode::Original);
        }
    }

    #[test]
    fn one_search_matches_point_and_whole_range_references() {
        let max = u64::MAX;
        let starts = [0, 1, 2, 4, 6, 8, 12, max - 7, max - 1, max];
        for address in [0, 1, 3, 4, 7, 8, 11, max - 8, max - 4, max - 1, max] {
            for size in [1, 2, 4, 9, u32::MAX] {
                for i in 0usize..40 {
                    for j in 0usize..40 {
                        let blocks = [i, j].map(|k| block(starts[k / 4], [1, 2, 6, max][k % 4]));
                        let point = blocks.iter().position(|b| b.start <= address && address - b.start < b.len);
                        let clear = address.checked_add(u64::from(size)).is_some_and(|end| {
                            !blocks.iter().any(|b| b.start < end && address < b.start.saturating_add(b.len))
                        });
                        assert_eq!(inspect(&blocks, (address, size), true), (point, clear));
                        assert_eq!(inspect(&blocks, (address, size), false), (point, false));
                    }
                }
            }
        }
    }

    #[test]
    fn a_partial_overlap_must_not_hide_a_later_point_hit() {
        let blocks = [block(0x100f, 2), block(0x0ff8, 16), block(0x1000, 256)];
        let range = (0x1000, 16);
        assert_eq!(inspect(&blocks[..1], range, true), (None, false));
        assert_eq!(inspect(&blocks, range, true), (Some(1), false));
        assert_eq!(inspect(&blocks[..1], (range.0, 15), true), (None, true));
        assert_eq!(inspect(&[], (u64::MAX, 1), true), (None, false));
        assert_eq!(inspect(&[], (0x1000, 0), true), (None, false));
    }

    #[test]
    fn first_repeat_requires_a_fresh_original_deferred_fill() {
        use Decision::*;
        let key = (0x1004, 64);
        let mut cache = FastMap::default();
        for mode in [
            Mode::Local, Mode::Checked, Mode::Repeat, Mode::WindowLocal, Mode::Window, Mode::WindowRepeat,
            Mode::Index, Mode::IndexLocal, Mode::IndexRepeat,
        ] {
            let mut window = Window::default();
            cache.clear();
            let initial = lookup(mode, &mut cache, 0, &[], &mut window, key, || panic!());
            assert_eq!(initial, Miss(None, mode.policy() == Mode::Checked));
            cache.insert(key, CachedCbv { gpu: 256, epoch: 0, fill: None });
            assert_eq!(lookup(mode, &mut cache, 0, &[], &mut window, key, || panic!()), Hit(256));
            let first = lookup(mode, &mut cache, 1, &[], &mut window, key, || panic!());
            assert_eq!(first, Miss(None, mode.policy() != Mode::Local));
            assert!(cache.is_empty());
            let fill = admit(first == Miss(None, true), PromotedSource::Cpu, FillDisposition::DeferredOriginal, || true);
            cache.insert(key, CachedCbv { gpu: 512, epoch: 1, fill });
            let next = lookup(mode, &mut cache, 2, &[], &mut window, key, || true);
            if mode.policy() == Mode::Local {
                assert_eq!(next, Miss(None, false));
            } else {
                assert_eq!(next, Hit(512));
                assert_eq!(lookup(mode, &mut cache, 2, &[], &mut window, key, || panic!()), Hit(512));
            }
        }
    }

    #[test]
    fn every_stale_entry_rechecks_cpu_ownership_and_uploads() {
        let key = (0x1000, 16);
        for mode in [Mode::Repeat, Mode::Checked, Mode::Window, Mode::WindowRepeat, Mode::Index, Mode::IndexRepeat] {
            for fill in [None, Some(CbvFill::Fed), Some(CbvFill::Title)] {
                let mut cache = FastMap::default();
                let prior = CachedCbv { gpu: 256, epoch: 0, fill };
                cache.insert(key, prior);
                let mut checked = false;
                let mut window = Window::default();
                assert_eq!(lookup(mode, &mut cache, 1, &[], &mut window, key, || { checked = true; false }), Decision::Miss(None, true));
                assert_eq!(checked, fill == Some(CbvFill::Title));
                assert!(cache.is_empty());
                cache.insert(key, prior);
                window.append(1, 0x100f, 2);
                let decision = lookup(mode, &mut cache, 1, &[block(0x100f, 2)], &mut window, key, || panic!());
                assert_eq!(decision, Decision::Miss(None, false));
                assert!(cache.is_empty());
            }
        }
    }

    #[test]
    fn rejected_cbv_skipped_refill_is_cold_until_a_fresh_upload() {
        use super::super::State;
        let key = (0x1000, 64);
        let other = (0x1000, 32);
        for mode in [Mode::Index, Mode::IndexRepeat] {
            let mut state = State::default();
            let check = |s: &mut State| lookup_with(mode, &mut s.cbv_gpu_cache, s.cbv_epoch,
                &s.upload_blocks, &mut s.cbv_window, key, || panic!("no CPU revalidation"), |_| {});
            state.prepare_cbv_cache((1, 0), 1, 1);
            state.cache_cbv(key, 256, None);
            state.cache_cbv(other, 512, None);
            state.prepare_cbv_cache((1, 0), 2, 1);
            assert_eq!(check(&mut state), (Decision::Miss(None, true), Outcome::NotDeferred));
            assert!(!state.cbv_gpu_cache.contains_key(&key));
            assert_eq!(state.cbv_gpu_cache[&other].gpu, 512);
            // A failed upload skips cache_cbv. An explicit zero is also not a refill.
            let cold = (Decision::Miss(None, mode == Mode::Index), Outcome::Cold);
            assert_eq!(check(&mut state), cold);
            state.cache_cbv(key, 0, None);
            assert_eq!(check(&mut state), cold);
            state.cache_cbv(key, 768, None);
            assert_eq!(check(&mut state), (Decision::Hit(768), Outcome::SameEpoch));
            state.prepare_cbv_cache((1, 0), 1, 1);
            assert_eq!(check(&mut state), cold);
        }
    }

    #[test]
    fn redirected_transient_or_card_data_is_never_admitted() {
        for source in [PromotedSource::Cpu, PromotedSource::Flight, PromotedSource::Card] {
            for disposition in [FillDisposition::AtClose, FillDisposition::Redirected, FillDisposition::DeferredOriginal] {
                for clear in [false, true] {
                    let valid = clear && source == PromotedSource::Cpu && disposition == FillDisposition::DeferredOriginal;
                    let mut ran = false;
                    assert_eq!(admit(clear, source, disposition, || { ran = true; true }), valid.then_some(CbvFill::Title));
                    assert_eq!(ran, valid);
                    assert!(admit(clear, source, disposition, || false).is_none());
                }
            }
        }
    }

    #[test]
    fn single_scan_and_legacy_cache_agree_across_epochs_and_appends() {
        use super::super::State;
        for mode in [Mode::Local, Mode::Checked, Mode::WindowLocal, Mode::Window, Mode::IndexLocal, Mode::Index] {
            let mut control = State::default();
            let mut trial = FastMap::default();
            control.flags.cbv_policy = mode;
            let mut reused = 0;
            let mut original = 0;
            let mut uploads = 0;
            for n in 0..4096u64 {
                if n % 128 == 0 {
                    trial.clear();
                    control.clear();
                    control.flags.cbv_policy = mode;
                }
                let address = 0x80000 + (n * 7 % 31) * 256;
                let range = (address, 32);
                let epoch = n / 7;
                control.prepare_cbv_cache((1, n / 128), epoch, 1);
                if n % 11 == 2 {
                    control.upload_block(address + 31, 2);
                }
                if n % 13 == 5 {
                    control.upload_block(address - 4, 64);
                }
                let valid = n % 17 != 0;
                let answer = control.cached_cbv_with(range, CbvFill::Title, mode.policy() == Mode::Checked, || valid);
                let result = lookup(mode, &mut trial, epoch,
                    &control.upload_blocks, &mut control.cbv_window, range, || {
                        State::cbv_region_clear(range) && valid
                    });
                if let Some(gpu) = answer {
                    assert_eq!(result, Decision::Hit(gpu));
                    reused += 1;
                    continue;
                }
                let Decision::Miss(index, clear) = result else { panic!("extra hit") };
                let point = control.upload_blocks.iter().position(|b| b.start <= address && address - b.start < b.len);
                assert_eq!(index, point);
                let disposition = if n % 19 == 0 { FillDisposition::Redirected } else { FillDisposition::DeferredOriginal };
                let source = if n % 23 == 0 { PromotedSource::Flight } else { PromotedSource::Cpu };
                let fill = if point.is_none() {
                    original += 1;
                    CbvFill::Title.deferred(disposition, source == PromotedSource::Cpu && control.cbv_fill_range(range))
                } else {
                    uploads += 1;
                    None
                };
                let candidate = admit(clear, source, disposition, || State::cbv_region_clear(range));
                assert_eq!(candidate, if mode.policy() == Mode::Checked { fill } else { None });
                let gpu = 256 * (1 + n);
                control.cache_cbv(range, gpu, fill);
                trial.insert(range, CachedCbv { gpu, epoch, fill: candidate });
            }
            assert_eq!(reused != 0, mode.policy() == Mode::Checked);
            assert!(original > 0 && uploads > 0);
        }
    }
}
