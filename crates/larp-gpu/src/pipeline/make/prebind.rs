//! Optional CPU-side startup experiment. Record just SetPipelineState on a
//! private command list. Nothing here is submitted or shared with gameplay.

use std::sync::atomic::Ordering;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_COMPUTE, D3D12_COMMAND_LIST_TYPE_DIRECT, ID3D12CommandAllocator,
    ID3D12Device, ID3D12GraphicsCommandList,
};
use windows::core::Interface;

use super::{HostPipeline, Pending, startup_active};

const SLOW: Duration = Duration::from_millis(1);

// Only an explicit full warm-up or a caller-supplied list of exact
// blob names can select work. Never widen a malformed selection.
const MAX_TARGETS: usize = 512;

enum Selection {
    Off,
    All,
    Graphics(Vec<String>),
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    // Compute PSO, exact blob key, compute command list.
    First(Vec<(bool, String, bool)>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Target {
    All,
    Key(usize),
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    First(u16),
}

impl Selection {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "" | "0" => return Some(Self::Off),
            "1" => return Some(Self::All),
            _ => {}
        }
        #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
        if let Some(raw) = value.strip_prefix("first:").or_else(|| value.strip_prefix("lists:")) {
            let routed = value.starts_with("lists:");
            if raw.len() > MAX_TARGETS * 34 - 1 {
                return None;
            }
            let mut items = Vec::new();
            for entry in raw.split(',') {
                let (compute, name, on_compute) = if let Some(name) = entry.strip_prefix('c') {
                    (true, name, false)
                } else if routed && let Some(name) = entry.strip_prefix('a') {
                    (true, name, true)
                } else {
                    (false, entry.strip_prefix('g')?, false)
                };
                if name.len() != 32 || !name.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) {
                    return None;
                }
                items.push((compute, name.to_owned(), on_compute));
            }
            if routed && !items.iter().any(|item| item.2) {
                return None;
            }
            items.sort_unstable();
            // A single PSO cannot train two list types, even if the names
            // were supplied by hand instead of the offline selector.
            if items.windows(2).any(|w| w[0].0 == w[1].0 && w[0].1 == w[1].1) {
                return None;
            }
            return Some(Self::First(items));
        }
        let raw = value.strip_prefix("keys:")?;
        if raw.len() > MAX_TARGETS * 33 - 1 {
            return None;
        }
        let mut keys = Vec::new();
        for name in raw.split(',') {
            if name.len() != 32 || !name.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) {
                return None;
            }
            keys.push(name.to_owned());
        }
        keys.sort_unstable();
        if keys.windows(2).any(|w| w[0] == w[1]) {
            return None;
        }
        Some(Self::Graphics(keys))
    }

    fn target(&self, name: Option<&str>) -> Option<Target> {
        match self {
            Self::Off => None,
            Self::All => Some(Target::All),
            #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
            Self::First(_) => None,
            Self::Graphics(keys) => {
                let name = name?;
                keys.binary_search_by(|key| key.as_str().cmp(name)).ok().map(Target::Key)
            }
        }
    }
}

#[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
fn permitted(native: bool, clean: bool, hardware: bool, isolated: bool, locked: bool) -> bool {
    native && clean && hardware && isolated && locked
}

#[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
impl Selection {
    fn slot(&self, compute: bool, name: &str) -> Option<u16> {
        let Self::First(keys) = self else { return None };
        let i = keys.binary_search_by(|(kind, key, _)| {
            kind.cmp(&compute).then_with(|| key.as_str().cmp(name))
        }).ok()?;
        u16::try_from(i).ok()
    }

    fn compute_list(&self, target: Target, compute: bool) -> bool {
        let (Self::First(items), Target::First(i)) = (self, target) else { return false };
        compute && items.get(usize::from(i)).is_some_and(|entry| entry.0 && entry.2)
    }

    fn lists_available(&self, enabled: impl FnOnce() -> bool) -> bool {
        !matches!(self, Self::First(items) if items.iter().any(|entry| entry.2)) || enabled()
    }

    fn slots(&self, name: &str) -> [Option<u16>; 2] {
        if !matches!(self, Self::First(_)) {
            return [None; 2];
        }
        [self.slot(false, name), self.slot(true, name)]
    }
}

// Retain both possible type matches for this name until the finished
// object's actual pipeline type is known. No thread-local handoff or
// change to the graphics-only disk manifest.
#[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
pub(in crate::pipeline) fn first_slots(name: &str) -> [Option<u16>; 2] {
    selection().slots(name)
}

fn selection() -> &'static Selection {
    static CHOICE: OnceLock<Selection> = OnceLock::new();
    CHOICE.get_or_init(|| {
        let Some(raw) = crate::trial_env::var_os("LARP_PSO_PREBIND") else { return Selection::Off };
        match raw.to_str().and_then(Selection::parse) {
            Some(mode) => {
                #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
                if let Selection::First(items) = &mode {
                    if !permitted(
                        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
                        std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
                        std::env::var("LARP_RT").as_deref() == Ok("hardware"),
                        std::env::var_os("VODKA_TEST_JOINT").is_none() && !crate::joint::active(),
                        crate::pipeline::host::first_bind_lock_enabled(),
                    ) {
                        tracing::warn!("PSO prebind: first-use selection unavailable");
                        return Selection::Off;
                    }
                    if !mode.lists_available(crate::queues::async_compute) {
                        tracing::warn!("PSO prebind: compute list selection unavailable");
                        return Selection::Off;
                    }
                    let compute = items.iter().filter(|entry| entry.0).count();
                    tracing::info!(compute, graphics = items.len() - compute, "PSO prebind: first-use selection");
                }
                if let Selection::Graphics(keys) = &mode {
                    tracing::info!(keys = keys.len(), limit = MAX_TARGETS, "PSO prebind: selected graphics pipelines");
                }
                mode
            }
            None => {
                tracing::warn!("PSO prebind: invalid selection, disabled");
                Selection::Off
            }
        }
    })
}

pub(super) fn enabled() -> bool {
    !matches!(selection(), Selection::Off)
}

pub(super) fn target(name: Option<&str>) -> Option<Target> {
    selection().target(name)
}

// Two workers can make separate host objects for the same description.
// Each selected key allows at most one call to the driver.
#[derive(Default)]
struct Claims([u64; MAX_TARGETS / 64]);

impl Claims {
    fn take(&mut self, target: Target) -> bool {
        let i = match target {
            Target::All => return true,
            Target::Key(i) => i,
            #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
            Target::First(slot) => usize::from(slot),
        };
        let Some(word) = self.0.get_mut(i / 64) else { return false };
        let bit = 1_u64 << (i % 64);
        let fresh = *word & bit == 0;
        *word |= bit;
        fresh
    }

    // Only a cancellation before SetPipelineState may return a typed
    // claim. Setup or close failure retains the existing pool stop.
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    fn cancelled(&mut self, target: Target, success: bool, called: bool) {
        if !success || called {
            return;
        }
        if let Target::First(slot) = target {
            let i = usize::from(slot);
            if let Some(word) = self.0.get_mut(i / 64) {
                *word &= !(1_u64 << (i % 64));
            }
        }
    }
}

fn eligible(pending: &Pending) -> bool {
    startup_active() && pending.asked.load(Ordering::Relaxed) == u64::MAX
}

// Drop the list before its allocator. Only successfully closed lists go
// back into the pool, at most one pair per concurrently recording worker
// of each type. Both idle pools are released when startup ends.
struct Scratch {
    list: ID3D12GraphicsCommandList,
    allocator: ID3D12CommandAllocator,
    device: ID3D12Device,
    compute_list: bool,
}

// A stripe can belong to a different worker for the duration of a slow
// driver call. Recheck the request and startup phase after acquiring it.
fn bind_if(
    first: &crate::pipeline::host::FirstBind,
    key: usize,
    eligible: impl FnOnce() -> bool,
    bind: impl FnOnce(),
) -> Option<Duration> {
    first.run(key, || {
        eligible().then(|| {
            let start = Instant::now();
            bind();
            start.elapsed()
        })
    })
}

// FirstBind regards every normally returned closure as complete, even
// one that declined the call. Only this worker can see the object until
// it publishes it. A cancellation or a failed Close must leave it cold.
fn restore_guard(first: &mut crate::pipeline::host::FirstBind, success: bool, called: bool) {
    if !success || !called {
        *first = Default::default();
    }
}

fn open_list(device: ID3D12Device, idle: Option<Scratch>, compute_list: bool) -> Result<Scratch> {
    if let Some(scratch) = idle {
        ensure!(device == scratch.device, "PSO and prebind list have different devices");
        ensure!(compute_list == scratch.compute_list, "prebind list type mismatch");
        // SAFETY: exclusive ownership, last recording closed and never
        // submitted. Reclaim the allocator before reopening its only list.
        unsafe {
            scratch.allocator.Reset().context("allocator Reset")?;
            scratch.list.Reset(&scratch.allocator, None).context("list Reset")?;
        }
        return Ok(scratch);
    }
    let kind = if compute_list { D3D12_COMMAND_LIST_TYPE_COMPUTE } else { D3D12_COMMAND_LIST_TYPE_DIRECT };
    // SAFETY: one matching allocator and one newly opened list on the
    // same device. Neither is ever used to execute work on a queue.
    unsafe {
        let allocator: ID3D12CommandAllocator =
            device.CreateCommandAllocator(kind).context("CreateCommandAllocator")?;
        let list = device.CreateCommandList(0, kind, &allocator, None).context("CreateCommandList")?;
        Ok(Scratch { list, allocator, device, compute_list })
    }
}

fn exercise(
    idle: Option<Scratch>,
    compute_list: bool,
    pending: &Pending,
    p: &HostPipeline,
    elapsed: &mut Option<Duration>,
) -> Result<Scratch> {
    let mut owner: Option<ID3D12Device> = None;
    // SAFETY: the still-private PSO is alive throughout recording. Query its
    // actual device, including when the host is using a device interposer.
    unsafe { p.pso.GetDevice(&mut owner) }.context("PSO GetDevice")?;
    let device = owner.context("PSO GetDevice returned no device")?;
    ensure!(!compute_list || p.compute, "graphics pipeline cannot use a compute list");
    let scratch = open_list(device, idle, compute_list)?;
    // A request may have arrived during setup. Close even an empty list.
    if eligible(pending) {
        // This is the PSO's first bind, so it takes the same turn as a title
        // list's (`FirstBind`). The time is the call's own, without the wait.
        *elapsed = bind_if(&p.first_bind, p.pso.as_raw() as usize, || eligible(pending), || {
            // SAFETY: an open, compatible list and a live PSO of its device.
            unsafe { scratch.list.SetPipelineState(&p.pso) };
        });
    }
    // SAFETY: exactly one close per open. SetPipelineState returns void,
    // so count a successful warm only if Close also succeeded.
    unsafe { scratch.list.Close() }.context("list Close")?;
    Ok(scratch)
}

#[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
#[derive(Default, Clone, Copy)]
struct FirstCounts {
    compute_lists: u64,
    compute: u64,
    graphics: u64,
    cancelled: u64,
}

#[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
impl FirstCounts {
    fn add(&mut self, target: Target, compute: bool, success: bool, called: bool) {
        if matches!(target, Target::First(_)) && success {
            if !called {
                self.cancelled += 1;
            } else if compute {
                self.compute += 1;
            } else {
                self.graphics += 1;
            }
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Totals {
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    first: FirstCounts,
    attempts: u64,
    calls: u64,
    warmed: u64,
    failed: u64,
    slow: u64,
    set_time: Duration,
    max_set: Duration,
    worker_time: Duration,
}

impl Totals {
    fn add(&mut self, elapsed: Option<Duration>, success: bool, worker_time: Duration) {
        self.attempts += 1;
        self.failed += u64::from(!success);
        self.worker_time += worker_time;
        if let Some(time) = elapsed {
            self.calls += 1;
            self.warmed += u64::from(success);
            self.slow += u64::from(time >= SLOW);
            self.set_time += time;
            self.max_set = self.max_set.max(time);
        }
    }

    fn log(self) {
        #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
        if matches!(selection(), Selection::First(_)) {
            tracing::info!(
                compute = self.first.compute,
                compute_lists = self.first.compute_lists,
                graphics = self.first.graphics,
                cancelled = self.first.cancelled,
                failed = self.failed,
                "PSO prebind: first-use totals"
            );
        }
        tracing::info!(
            attempts = self.attempts,
            calls = self.calls,
            warmed = self.warmed,
            failed = self.failed,
            slow = self.slow,
            slow_us = SLOW.as_micros() as u64,
            set_us = self.set_time.as_micros() as u64,
            max_set_us = self.max_set.as_micros() as u64,
            worker_us = self.worker_time.as_micros() as u64,
            "PSO prebind: startup totals"
        );
    }
}

#[derive(Default)]
struct Pool {
    claims: Claims,
    idle: [Vec<Scratch>; 2],
    active: usize,
    ended: bool,
    totals: Totals,
}

static POOL: LazyLock<Mutex<Pool>> = LazyLock::new(Mutex::default);

pub(super) fn record(pending: &Pending, p: &mut HostPipeline, target: Target) {
    if !eligible(pending) {
        return;
    }
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    let compute_list = selection().compute_list(target, p.compute);
    #[cfg(not(all(feature = "compiler-trials", not(feature = "continuation"))))]
    let compute_list = false;
    let lane = usize::from(compute_list);
    let idle = {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        if pool.ended || pool.totals.failed != 0 || !pool.claims.take(target) {
            return;
        }
        pool.active += 1;
        pool.idle[lane].pop()
    };
    // A failed experiment must not turn a valid PSO into a failed make.
    let start = Instant::now();
    let mut elapsed = None;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        exercise(idle, compute_list, pending, p, &mut elapsed)
    }))
    .unwrap_or_else(|_| Err(anyhow::anyhow!("prebind panicked")));
    let worker_time = start.elapsed();
    let (scratch, error) = match result {
        Ok(scratch) => (Some(scratch), None),
        Err(error) => (None, Some(error)),
    };
    let success = error.is_none();
    restore_guard(&mut p.first_bind, success, elapsed.is_some());
    let summary = {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        pool.totals.add(elapsed, success, worker_time);
        #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
        {
            pool.claims.cancelled(target, success, elapsed.is_some());
            pool.totals.first.add(target, p.compute, success, elapsed.is_some());
            if compute_list && success && elapsed.is_some() {
                pool.totals.first.compute_lists += 1;
            }
        }
        pool.active -= 1;
        if !pool.ended && let Some(scratch) = scratch {
            pool.idle[lane].push(scratch);
        }
        (pool.ended && pool.active == 0).then_some(pool.totals)
    };
    if let Some(error) = error {
        tracing::warn!(error = ?error, key = %pending.key(), "PSO prebind: disabling after failure");
    }
    if let Some(time) = elapsed {
        if success && let Some(trace) = p.bind_trace.as_deref_mut() {
            trace.prewarmed = true;
        }
        if time >= SLOW {
            tracing::info!(
                elapsed_us = time.as_micros() as u64,
                success,
                kind = if p.compute { "compute" } else { "graphics" },
                pso = format_args!("{:p}", p.pso.as_raw()),
                key = %pending.key(),
                blob = p.bind_trace.as_deref().map(|trace| trace.blob.as_str()),
                shaders = %p.name,
                "PSO prebind: slow SetPipelineState"
            );
        }
    }
    if let Some(totals) = summary {
        totals.log();
    }
}

/// Drop idle objects outside both locks, including those of sleeping steady
/// workers. An overlapping last worker discards its own pair and reports
/// the final totals without holding up the transition out of startup.
pub(super) fn finish() {
    if !enabled() {
        return;
    }
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    pool.ended = true;
    let idle = std::mem::take(&mut pool.idle);
    let summary = (pool.active == 0).then_some(pool.totals);
    drop(pool);
    drop(idle);
    if let Some(totals) = summary {
        totals.log();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_warmup_and_disabled_modes_keep_their_meaning() {
        for value in ["", "0"] {
            assert_eq!(Selection::parse(value).unwrap().target(None), None);
        }
        let all = Selection::parse("1").unwrap();
        let mut claims = Claims::default();
        for name in [None, Some("anything"), None] {
            let target = all.target(name).unwrap();
            assert_eq!(target, Target::All);
            assert!(claims.take(target));
        }
    }

    #[test]
    fn selected_prebind_uses_exact_blob_names_and_rejects_bad_lists() {
        let a = "0000000000000000000000000000000a";
        let b = "0000000000000000000000000000000b";
        let c = "0000000000000000000000000000000c";
        let selected = Selection::parse(&format!("keys:{b},{a}")).unwrap();
        assert_eq!(selected.target(Some(a)), Some(Target::Key(0)));
        assert_eq!(selected.target(Some(b)), Some(Target::Key(1)));
        for name in [None, Some(""), Some(c), Some(&a[..31])] {
            assert_eq!(selected.target(name), None);
        }
        for bad in ["keys:", "keys:0", "1 ", "on", "keys:1,", "keys: bad", "all"] {
            assert!(Selection::parse(bad).is_none());
        }
        for bad in [format!("keys:{a},{a}"), format!("keys:{a},"), format!("keys:{a}0"),
                    format!("keys:{}", a.to_uppercase()), format!("keys:{a},{}z", &b[..31])] {
            assert!(Selection::parse(&bad).is_none());
        }
    }

    #[test]
    fn selected_prebind_is_bounded_even_with_duplicate_host_objects() {
        let names = (0..=MAX_TARGETS).map(|i| format!("{i:032x}")).collect::<Vec<_>>();
        let at_limit = format!("keys:{}", names[..MAX_TARGETS].join(","));
        let filter = Selection::parse(&at_limit).unwrap();
        assert!(Selection::parse(&format!("{at_limit},{}", names[MAX_TARGETS])).is_none());
        let mut claims = Claims::default();
        for (i, name) in names.iter().take(MAX_TARGETS).enumerate().rev() {
            let key = filter.target(Some(name.as_str())).unwrap();
            assert_eq!(key, Target::Key(i));
            assert!(claims.take(key));
            assert!(!claims.take(key));
        }
        assert!(!claims.take(Target::Key(MAX_TARGETS)));
        assert!(!claims.take(Target::Key(usize::MAX)));
    }

    #[test]
    fn setup_failure_cancelled_bind_and_failed_close_have_distinct_counts() {
        let mut totals = Totals::default();
        totals.add(None, false, SLOW);
        totals.add(None, true, SLOW);
        totals.add(Some(SLOW), false, SLOW);
        totals.add(Some(SLOW / 2), true, SLOW);
        assert_eq!((totals.attempts, totals.calls, totals.warmed, totals.failed), (4, 2, 1, 2));
        assert_eq!(totals.slow, 1);
        assert_eq!(totals.max_set, SLOW);
        assert_eq!(totals.set_time, SLOW + SLOW / 2);
        assert_eq!(totals.worker_time, SLOW * 4);
    }
}

#[cfg(all(test, feature = "compiler-trials", not(feature = "continuation")))]
mod first_tests {
    use super::*;

    #[test]
    fn first_use_lists_bind_the_exact_pipeline_type_and_object_name() {
        let a = "0000000000000000000000000000000a";
        let b = "0000000000000000000000000000000b";
        let c = "0000000000000000000000000000000c";
        let list = Selection::parse(&format!("first:c{b},g{a},c{a}")).unwrap();
        assert_eq!(list.slot(false, a), Some(0));
        assert_eq!(list.slot(false, b), None);
        assert_eq!(list.slot(true, a), Some(1));
        assert_eq!(list.slot(true, b), Some(2));
        assert_eq!(list.slot(true, c), None);
        assert_eq!(list.slots(a), [Some(0), Some(1)]);
        assert_eq!(list.slots(b), [None, Some(2)]);
        assert_eq!(list.slots(c), [None, None]);
        assert_eq!(list.target(None), None);
        assert_eq!(list.target(Some(a)), None);
        let old = format!("keys:{a}");
        for v in ["1", "0", "", old.as_str()] {
            assert_eq!(Selection::parse(v).unwrap().slot(true, a), None);
        }
    }

    #[test]
    fn first_use_lists_reject_empty_duplicate_malformed_and_oversized_requests() {
        let a = "123456789abcdef0123456789abcdef0";
        for text in [
            String::new(), "g".to_owned(), format!("g{a},g{a}"), format!("x{a}"), format!("{a}"),
            format!("c{a},"), format!("g{a}, c{a}"), format!("g{a}0"), format!("c{}", a.to_uppercase()),
            format!("g{}", &a[..31]), format!("g{a}\n"), format!("g{a},1"), format!("c{a},é{a}"),
        ] {
            assert!(Selection::parse(&format!("first:{text}")).is_none());
        }
        let entries = (0..MAX_TARGETS).map(|i| format!("c{i:032x}")).collect::<Vec<_>>().join(",");
        let full = Selection::parse(&format!("first:{entries}")).unwrap();
        assert_eq!(full.slot(true, &format!("{:032x}", MAX_TARGETS - 1)), Some(511));
        assert!(Selection::parse(&format!("first:{entries},g{a}")).is_none());
    }

    #[test]
    fn cancellation_before_call_can_retry_without_reopening_a_finished_or_failed_bind() {
        let mut claims = Claims::default();
        for i in 0..MAX_TARGETS {
            let key = Target::First(i as u16);
            assert!(claims.take(key));
            assert!(!claims.take(key));
            claims.cancelled(key, true, false);
            assert!(claims.take(key));
            claims.cancelled(key, true, true);
            claims.cancelled(key, false, false);
            claims.cancelled(key, false, true);
            assert!(!claims.take(key));
        }
        assert!(!claims.take(Target::First(MAX_TARGETS as u16)));
        claims.cancelled(Target::First(u16::MAX), true, false);
        claims.cancelled(Target::Key(0), true, false);
        assert!(!claims.take(Target::First(0)));
    }

    #[test]
    fn first_use_selection_keeps_locking_and_startup_requirements() {
        for mask in 0..32 {
            assert_eq!(
                permitted(mask & 1 != 0, mask & 2 != 0, mask & 4 != 0, mask & 8 != 0, mask & 16 != 0),
                mask == 31,
            );
        }
        let mut totals = FirstCounts::default();
        for target in [Target::All, Target::Key(0), Target::First(0)] {
            for compute in [true, false] {
                for ok in [true, false] {
                    for invoked in [true, false] {
                        totals.add(target, compute, ok, invoked);
                    }
                }
            }
        }
        assert_eq!([totals.compute, totals.graphics, totals.cancelled], [1, 1, 2]);
    }

    #[test]
    fn request_during_a_busy_stripe_skips_the_driver_and_reopens_only_the_cancelled_slot() {
        use crate::pipeline::host::{BindWait, FirstBind, prebind_stripe_for_test};
        use std::sync::mpsc::channel;

        let key = 0x12340;
        let lock = prebind_stripe_for_test(key);
        let pending = Pending::new(Vec::new(), None);
        let target = Target::First(65);
        let mut claims = Claims::default();
        assert!(claims.take(target));
        assert!(claims.take(Target::First(64)));
        let mut first = FirstBind::default();
        let elapsed = std::thread::scope(|scope| {
            let held = lock.lock().unwrap_or_else(|e| e.into_inner());
            let (send, waiting) = channel();
            let pending = &pending;
            let first = &first;
            let worker = scope.spawn(move || {
                assert_eq!(pending.asked.load(Ordering::Relaxed), u64::MAX);
                assert!(lock.try_lock().is_err());
                send.send(()).unwrap();
                bind_if(
                    first,
                    key,
                    || {
                        assert!(lock.try_lock().is_err());
                        pending.asked.load(Ordering::Relaxed) == u64::MAX
                    },
                    || panic!("cancelled call reached the driver"),
                )
            });
            waiting.recv_timeout(Duration::from_secs(15)).unwrap();
            pending.asked.store(7, Ordering::Relaxed);
            drop(held);
            worker.join().unwrap()
        });
        assert!(elapsed.is_none());
        restore_guard(&mut first, true, elapsed.is_some());
        claims.cancelled(target, true, elapsed.is_some());
        assert!(claims.take(target));
        assert!(!claims.take(Target::First(64)));
        let mut wait = BindWait::default();
        first.run_traced(key, &mut wait, || {});
        assert!(matches!(wait.state, "ready" | "busy_first"));
        restore_guard(&mut first, true, true);
        first.run_traced(key, &mut wait, || {});
        assert_eq!(wait.state, "none");
        restore_guard(&mut first, false, true);
        first.run_traced(key, &mut wait, || {});
        assert!(matches!(wait.state, "ready" | "busy_first"));
    }
}

#[cfg(all(test, feature = "compiler-trials", not(feature = "continuation")))]
mod list_tests {
    use super::*;

    #[test]
    fn command_lists_match_both_the_exact_blob_and_the_finished_pipeline_kind() {
        let a = "0000000000000000000000000000000a";
        let b = "0000000000000000000000000000000b";
        let selected = Selection::parse(&format!("lists:c{b},a{a},g{a}")).unwrap();
        let control = Selection::parse(&format!("first:c{b},c{a},g{a}")).unwrap();
        for (name, slots) in [(a, [Some(0), Some(1)]), (b, [None, Some(2)])] {
            assert_eq!(selected.slots(name), slots);
            assert_eq!(control.slots(name), slots);
        }
        for i in 0..3 {
            let target = Target::First(i);
            assert_eq!(selected.compute_list(target, true), i == 1);
            assert!(!selected.compute_list(target, false));
            assert!(!control.compute_list(target, true));
        }
        for other in [Target::All, Target::Key(1), Target::First(u16::MAX)] {
            assert!(!selected.compute_list(other, true));
        }
        assert!(selected.target(Some(a)).is_none());
    }

    #[test]
    fn a_disabled_compute_queue_cannot_silently_change_the_comparison() {
        let a = "0000000000000000000000000000000a";
        for first in [format!("first:c{a}"), format!("keys:{a}"), "1".to_owned(), "0".to_owned()] {
            assert!(Selection::parse(&first).unwrap().lists_available(|| panic!("ordinary")));
        }
        let selected = Selection::parse(&format!("lists:a{a}")).unwrap();
        assert!(!selected.lists_available(|| false));
        assert!(selected.lists_available(|| true));
    }

    #[test]
    fn command_list_selection_rejects_ambiguous_names_and_never_widens_legacy_modes() {
        let a = "0000000000000000000000000000000a";
        for pattern in [
            "lists:", "lists:cX", "lists:gX", "lists:aX,cX", "lists:cX,gX,aX",
            "lists:aX,aX", "first:aX", "keys:aX", "lists:bX", "lists:aX,",
            "lists:aX, gX", "lists:aX0", "lists:aX,g", "lists:aX\n",
        ] {
            assert!(Selection::parse(&pattern.replace('X', a)).is_none());
        }
    }

    #[test]
    fn interleaved_compute_targets_share_the_original_512_claim_limit() {
        let entries = (0..MAX_TARGETS).rev().map(|i| {
            let tag = if i % 2 == 0 { 'a' } else { 'c' };
            format!("{tag}{i:032x}")
        }).collect::<Vec<_>>().join(",");
        let selected = Selection::parse(&format!("lists:{entries}")).unwrap();
        let mut claims = Claims::default();
        for i in 0..MAX_TARGETS {
            let slot = selected.slot(true, &format!("{i:032x}")).unwrap();
            let target = Target::First(slot);
            assert_eq!(usize::from(slot), i);
            assert_eq!(selected.compute_list(target, true), i % 2 == 0);
            assert!(claims.take(target));
            assert!(!claims.take(target));
            claims.cancelled(target, true, false);
            assert!(claims.take(target));
        }
        assert!(Selection::parse(&format!("lists:{entries},a{MAX_TARGETS:032x}")).is_none());
    }

    #[test]
    #[ignore = "isolated WARP command list types"]
    fn warp_prebinds_the_same_compute_pipeline_on_both_list_types() {
        let device = crate::device_test::warp().expect("WARP device");
        let (_root, pipeline) = crate::rt::prebind_test_pair(&device);
        let mut pool = Pool::default();
        for compute in [false, true, true, false, true, false] {
            let lane = usize::from(compute);
            let scratch = open_list(device.clone(), pool.idle[lane].pop(), compute).unwrap();
            let expected = if compute { D3D12_COMMAND_LIST_TYPE_COMPUTE } else { D3D12_COMMAND_LIST_TYPE_DIRECT };
            // SAFETY: matching live objects from this device. Never submitted.
            unsafe {
                assert_eq!(scratch.list.GetType(), expected);
                scratch.list.SetPipelineState(&pipeline);
                scratch.list.Close().unwrap();
            }
            pool.idle[lane].push(scratch);
        }
        assert_eq!([pool.idle[0].len(), pool.idle[1].len()], [1, 1]);
        assert!(open_list(device.clone(), pool.idle[0].pop(), true).is_err());
        assert!(open_list(device, pool.idle[1].pop(), false).is_err());
        eprintln!("WARP verified six private binds across direct and compute lists");
    }
}
