//! Optional CPU-side startup experiment. Record just SetPipelineState on a
//! private direct list. Nothing here is submitted or shared with gameplay.

use std::sync::atomic::Ordering;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_DIRECT, ID3D12CommandAllocator, ID3D12Device, ID3D12GraphicsCommandList,
};
use windows::core::Interface;

use super::{HostPipeline, Pending, startup_active};

const SLOW: Duration = Duration::from_millis(1);

// Optional graphics warm-up. Only a caller-supplied list of existing disk
// names can select work. Never turn a malformed list into a full warm-up.
const MAX_TARGETS: usize = 512;

enum Selection {
    Off,
    All,
    Graphics(Vec<String>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Target {
    All,
    Key(usize),
}

impl Selection {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "" | "0" => return Some(Self::Off),
            "1" => return Some(Self::All),
            _ => {}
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
            Self::Graphics(keys) => {
                let name = name?;
                keys.binary_search_by(|key| key.as_str().cmp(name)).ok().map(Target::Key)
            }
        }
    }
}

fn selection() -> &'static Selection {
    static CHOICE: OnceLock<Selection> = OnceLock::new();
    CHOICE.get_or_init(|| {
        let Some(raw) = std::env::var_os("LARP_PSO_PREBIND") else { return Selection::Off };
        match raw.to_str().and_then(Selection::parse) {
            Some(mode) => {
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
// For the opt-in list, spend at most one startup attempt per description.
#[derive(Default)]
struct Claims([u64; MAX_TARGETS / 64]);

impl Claims {
    fn take(&mut self, target: Target) -> bool {
        let Target::Key(i) = target else { return true };
        let Some(word) = self.0.get_mut(i / 64) else { return false };
        let bit = 1_u64 << (i % 64);
        let fresh = *word & bit == 0;
        *word |= bit;
        fresh
    }
}

fn eligible(pending: &Pending) -> bool {
    startup_active() && pending.asked.load(Ordering::Relaxed) == u64::MAX
}

// Drop the list before its allocator. Only successfully closed lists go
// back into the pool, at most one pair per concurrently recording worker.
struct Scratch {
    list: ID3D12GraphicsCommandList,
    allocator: ID3D12CommandAllocator,
    device: ID3D12Device,
}

fn exercise(
    idle: Option<Scratch>,
    pending: &Pending,
    p: &HostPipeline,
    elapsed: &mut Option<Duration>,
) -> Result<Scratch> {
    let mut owner: Option<ID3D12Device> = None;
    // SAFETY: the still-private PSO is alive throughout recording. Query its
    // actual device, including when the host is using a device interposer.
    unsafe { p.pso.GetDevice(&mut owner) }.context("PSO GetDevice")?;
    let device = owner.context("PSO GetDevice returned no device")?;
    let scratch = if let Some(scratch) = idle {
        ensure!(device == scratch.device, "PSO and prebind list have different devices");
        // SAFETY: exclusive ownership, last recording closed and never
        // submitted. Reclaim the allocator before reopening its only list.
        unsafe {
            scratch.allocator.Reset().context("allocator Reset")?;
            scratch.list.Reset(&scratch.allocator, None).context("list Reset")?;
        }
        scratch
    } else {
        // SAFETY: CreateCommandList returns an already open list.
        unsafe {
            let direct = D3D12_COMMAND_LIST_TYPE_DIRECT;
            let allocator: ID3D12CommandAllocator =
                device.CreateCommandAllocator(direct).context("CreateCommandAllocator")?;
            let list = device.CreateCommandList(0, direct, &allocator, None).context("CreateCommandList")?;
            Scratch { list, allocator, device }
        }
    };
    // A request may have arrived during setup. Close even an empty list.
    if eligible(pending) {
        // This is the PSO's first bind, so it takes the same turn as a title
        // list's (`FirstBind`). The time is the call's own, without the wait.
        *elapsed = Some(p.first_bind.run(p.pso.as_raw() as usize, || {
            let start = Instant::now();
            // SAFETY: an open direct list and a live PSO of its device.
            unsafe { scratch.list.SetPipelineState(&p.pso) };
            start.elapsed()
        }));
    }
    // SAFETY: exactly one close per open. SetPipelineState returns void,
    // so count a successful warm only if Close also succeeded.
    unsafe { scratch.list.Close() }.context("list Close")?;
    Ok(scratch)
}

#[derive(Default, Clone, Copy)]
struct Totals {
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
    idle: Vec<Scratch>,
    active: usize,
    ended: bool,
    totals: Totals,
}

static POOL: LazyLock<Mutex<Pool>> = LazyLock::new(Mutex::default);

pub(super) fn record(pending: &Pending, p: &mut HostPipeline, target: Target) {
    if !eligible(pending) {
        return;
    }
    let idle = {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        if pool.ended || pool.totals.failed != 0 || !pool.claims.take(target) {
            return;
        }
        pool.active += 1;
        pool.idle.pop()
    };
    // A failed experiment must not turn a valid PSO into a failed make.
    let start = Instant::now();
    let mut elapsed = None;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        exercise(idle, pending, p, &mut elapsed)
    }))
    .unwrap_or_else(|_| Err(anyhow::anyhow!("prebind panicked")));
    let worker_time = start.elapsed();
    let (scratch, error) = match result {
        Ok(scratch) => (Some(scratch), None),
        Err(error) => (None, Some(error)),
    };
    let success = error.is_none();
    if !success {
        // Close can fail after SetPipelineState returned. The worker still
        // owns the unpublished PSO. Restore the first-use guard before a draw.
        p.first_bind = Default::default();
    }
    let summary = {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        pool.totals.add(elapsed, success, worker_time);
        pool.active -= 1;
        if !pool.ended && let Some(scratch) = scratch {
            pool.idle.push(scratch);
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
