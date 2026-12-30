//! Correlate slow SetPipelineState calls with private PresentMon QPC captures.
//! Only in independent, explicitly traced diagnostic builds. Never used
//! to drive scheduling, choose a pipeline or score a run.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

static CLOCK: OnceLock<Clock> = OnceLock::new();
static SERIAL: AtomicU64 = AtomicU64::new(0);

struct Clock {
    origin: i64,
    threshold: u64,
}

fn selected(raw: Option<&str>, clean: Option<&str>, joint: bool) -> Option<u64> {
    if joint || clean != Some("1") {
        return None;
    }
    raw?.trim().parse::<u64>().ok().filter(|v| *v > 0)
}

#[inline]
fn tick() -> i64 {
    let mut value = 0i64;
    // SAFETY: one live, aligned i64 output slot. Zero is a rejected
    // observation, including any failed call.
    if unsafe { QueryPerformanceCounter(&mut value) } != 0 { value } else { 0 }
}

pub(super) fn configure() {
    let Some(threshold) = selected(
        std::env::var("LARP_PSO_BIND_TRACE_US").ok().as_deref(),
        std::env::var("LARP_NO_MODS").ok().as_deref(),
        std::env::var_os("VODKA_TEST_JOINT").is_some() || crate::joint::active(),
    ) else { return };
    let mut hz = 0i64;
    // SAFETY: the pointer refers to one writable i64. The clock frequency
    // is fixed across processors for this boot.
    if unsafe { QueryPerformanceFrequency(&mut hz) } == 0 || hz <= 0 { return; }
    let origin = tick();
    if origin > 0 && CLOCK.set(Clock { origin, threshold }).is_ok() {
        let pid = std::process::id();
        tracing::info!("VODKA bind window v1 open origin={origin} pid={pid} hz={hz} limit={threshold}");
    }
}

pub(super) fn checkpoint() {
    if let Some(clock) = CLOCK.get() && !crate::joint::active() {
        let origin = clock.origin;
        let end = tick();
        let events = SERIAL.load(Relaxed);
        tracing::info!("VODKA bind window v1 play origin={origin} end={end} events={events}");
    }
}

#[derive(Default)]
pub(crate) struct Window {
    ticks: [i64; 4],
}

impl Window {
    #[inline]
    pub(crate) fn begin(&mut self) {
        if CLOCK.get().is_some() && !crate::joint::active() {
            self.ticks[0] = tick();
        }
    }

    // The two inner readings bracket the existing API timer. Neither
    // logging nor counter publication occurs inside the first-bind lock.
    #[inline]
    pub(crate) fn enter(&mut self) {
        if self.ticks[0] > 0 { self.ticks[1] = tick(); }
    }

    #[inline]
    pub(crate) fn leave(&mut self) {
        if self.ticks[0] > 0 { self.ticks[2] = tick(); }
    }

    #[inline]
    pub(crate) fn end(&mut self) {
        if self.ticks[0] > 0 { self.ticks[3] = tick(); }
    }

    pub(crate) fn publish(
        self, elapsed: u64, compute: bool, class: &str, variant: bool, primed: bool, guard: &str,
    ) {
        let Some(clock) = CLOCK.get() else { return };
        if crate::joint::active() || elapsed < clock.threshold { return; }
        let [start, enter, leave, stop] = self.ticks;
        let origin = clock.origin;
        let n = SERIAL.fetch_add(1, Relaxed) + 1;
        let kind = if compute { "compute" } else { "graphics" };
        // A failed clock read stays visible and invalidates this diagnostic.
        tracing::info!(
            "VODKA bind window v1 event origin={origin} n={n} start={start} enter={enter} leave={leave} \
             stop={stop} kind={kind} class={class} variant={variant} primed={primed} guard={guard} us={elapsed}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_independent_unmodified_explicit_traces_have_a_clock() {
        assert_eq!(selected(Some(" 500 "), Some("1"), false), Some(500));
        assert_eq!(selected(Some("1"), Some("1"), false), Some(1));
        for raw in [None, Some(""), Some("0"), Some("-7"), Some("5.0"), Some("18446744073709551616")] {
            assert_eq!(selected(raw, Some("1"), false), None);
        }
        assert_eq!(selected(Some("500"), Some("1"), true), None);
        for clean in [None, Some("0"), Some(" 1"), Some("on")] {
            assert_eq!(selected(Some("500"), clean, false), None);
        }
    }

    #[test]
    fn native_ticks_are_nondecreasing_and_stamps_are_inactive_without_a_start() {
        let one = tick();
        let two = tick();
        assert!(one > 0 && two >= one);
        let mut w = Window::default();
        w.enter();
        w.leave();
        w.end();
        assert_eq!(w.ticks, [0; 4]);
        w.ticks[0] = two;
        w.enter();
        w.leave();
        w.end();
        assert!(w.ticks.windows(2).all(|p| p[0] <= p[1]));
    }
}
