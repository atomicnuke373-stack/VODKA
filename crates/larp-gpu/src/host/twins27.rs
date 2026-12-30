//! Observation only. One fully copied single-plane pair per recording, and no
//! references, barrier decisions or GPU commands returned to the renderer.
//! A hit is two disjoint recording events with an intervening graphics
//! command, never proof of execution, savings or simultaneous removability.
use super::{HostList, TwinSync};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
    D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
};

// Include only the separate, approved GPU timestamp replay with its
// native plan actually running. A CPU-only approval is insufficient.
#[inline]
fn profiling() -> bool {
    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    {
        !cfg!(feature = "diagnostics")
            && crate::local_performance::combined::profiling()
            && crate::joint::rendering()
            && !crate::joint::auditing()
    }
    #[cfg(not(all(feature = "local-performance", not(feature = "continuation"))))]
    { false }
}

#[inline]
pub(crate) fn observing() -> bool {
    !cfg!(feature = "diagnostics") && (crate::joint::auditing() || profiling())
}

/// Zero disables the proof. Only a committed depth resource without RTV or
/// UAV capability can use the graphics rule. Its colour twin is separately
/// committed UAV-only (resource::twin_texture). No GetDesc on a bind.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Payload {
    bytes: u64,
    native: bool,
}

impl Payload {
    pub(crate) fn new(d: &D3D12_RESOURCE_DESC, private: bool) -> Self {
        if !private
            || d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
            || d.Flags != D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL
            || d.Width == 0
            || d.Height == 0
            || d.DepthOrArraySize != 1
            || d.MipLevels != 1
            || d.SampleDesc.Count != 1
            || d.SampleDesc.Quality != 0
        {
            return Self::default();
        }
        let bpp = match d.Format.0 {
            39 | 40 => 4, // R32_TYPELESS or D32_FLOAT
            53 | 55 => 2, // R16_TYPELESS or D16_UNORM
            _ => return Self::default(),
        };
        let bytes = d
            .Width
            .checked_mul(u64::from(d.Height))
            .and_then(|n| n.checked_mul(bpp));
        match bytes {
            Some(bytes) => Self {
                bytes,
                native: (d.Width, d.Height) == (3440, 1440),
            },
            None => Self::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum ResultKind {
    Unsupported,
    Stock,
    Failed,
    NotPrivate,
    NotWhole,
    Seed,
    Match,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum End {
    Close,
    Reset,
    Discard,
    Write,
    Other,
    ComputeRead,
    ComputeRisk,
    DepthWrite,
    Variant,
    Stores,
    DifferentPair,
    NoDraw,
    NotEligible,
    Stock,
    Matched,
    Stale,
    BadTicket,
    Overflow,
    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    RawExcluded,
}

const AUDIT_STOPS: usize = End::Overflow as usize + 1;
#[cfg(all(feature = "local-performance", not(feature = "continuation")))]
const STOPS: usize = End::RawExcluded as usize + 1;
#[cfg(not(all(feature = "local-performance", not(feature = "continuation"))))]
const STOPS: usize = AUDIT_STOPS;

#[cfg(all(feature = "local-performance", not(feature = "continuation")))]
fn profile_draw_stop(raw: bool, mesh_exports: bool, indirect_pixel: bool) -> Option<End> {
    if raw {
        Some(End::RawExcluded)
    } else if mesh_exports || indirect_pixel {
        // These tickets can switch pipelines after the stock bind.
        Some(End::Variant)
    } else {
        None
    }
}

// Reached only with a live observation, after the ordinary variant checks.
#[inline]
pub(crate) fn draw_stop(_p: &crate::pipeline::host::HostPipeline) -> Option<End> {
    let raw = crate::rrraw::configured() || crate::rrraw::armed();
    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    if profiling() {
        return profile_draw_stop(
            raw || crate::rrraw::state::watching(),
            _p.mesh_exports.is_some(),
            _p.indirect_pixel.is_some(),
        );
    }
    raw.then_some(End::Variant)
}

#[derive(Clone, Copy)]
struct Row {
    request: [u64; 2],
    result: [u64; 7],
    stop: [u64; STOPS],
    pair: [u64; 4],
    bytes: [u64; 4],
    native: [u64; 4],
    draws: [u64; 2],
    bad: u64,
}

const EMPTY: Row = Row {
    request: [0; 2],
    result: [0; 7],
    stop: [0; STOPS],
    pair: [0; 4],
    bytes: [0; 4],
    native: [0; 4],
    draws: [0; 2],
    bad: 0,
};
static TOTAL: Mutex<Row> = Mutex::new(EMPTY);

fn count(n: &mut u64, by: u64) {
    *n = n.saturating_add(by);
}

fn update(f: impl FnOnce(&mut Row)) {
    let mut row = TOTAL.lock().unwrap_or_else(|poison| poison.into_inner());
    if TOTAL.is_poisoned() {
        row.bad = 1;
    }
    f(&mut row);
}

pub(crate) fn report(frame: u64) {
    if !crate::joint::auditing() || cfg!(feature = "diagnostics") {
        return;
    }
    let t = *TOTAL.lock().unwrap_or_else(|poison| poison.into_inner());
    let bad = t.bad | u64::from(TOTAL.is_poisoned());
    tracing::info!(
        "joint depth window v1 frame={frame} request={:?} result={:?} stop={:?} pair={:?} bytes={:?} native={:?} draws={:?} bad={bad}",
        t.request,
        t.result,
        &t.stop[..AUDIT_STOPS],
        t.pair,
        t.bytes,
        t.native,
        t.draws
    );
}

// One cumulative snapshot, never drained. Direction names give the first
// then the second destination. Bytes describe one second endpoint per pair,
// not measured traffic. Lists can still be discarded after recording.
#[cfg(all(feature = "local-performance", not(feature = "continuation")))]
pub(crate) fn report_profile(frame: u64) {
    if !profiling() {
        return;
    }
    let t = *TOTAL.lock().unwrap_or_else(|p| p.into_inner());
    let bad = t.bad | u64::from(TOTAL.is_poisoned());
    let [to_depth, to_colour] = t.request;
    let [unsupported, stock, failed, not_private, not_whole, seeds, pairs] = t.result;
    let [depth_depth, depth_colour, colour_depth, colour_colour] = t.pair;
    let [bytes_depth_depth, bytes_depth_colour, bytes_colour_depth, bytes_colour_colour] = t.bytes;
    let [native_depth_depth, native_depth_colour, native_colour_depth, native_colour_colour] = t.native;
    let [direct_draws, indirect_draws] = t.draws;
    tracing::info!(
        frame, to_depth, to_colour, unsupported, stock, failed, not_private, not_whole, seeds, pairs,
        depth_depth, depth_colour, colour_depth, colour_colour,
        bytes_depth_depth, bytes_depth_colour, bytes_colour_depth, bytes_colour_colour,
        native_depth_depth, native_depth_colour, native_colour_depth, native_colour_colour,
        direct_draws, indirect_draws, bad, "local depth twin coverage v1"
    );
    let [close, reset, discard, write, other, compute_read, compute_risk, depth_write, variant,
        stores, different_pair, no_draw, ineligible, covered, matched, stale, bad_ticket,
        overflow, raw_excluded] = t.stop;
    tracing::info!(
        frame, close, reset, discard, write, other, compute_read, compute_risk, depth_write, variant,
        stores, different_pair, no_draw, ineligible, covered, matched, stale, bad_ticket,
        overflow, raw_excluded, "local depth twin stops v1"
    );
}

/// The two identifiers below never leave the recorder. A successful
/// prepare must match the same command's real stock PSO and root.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Binding(usize, usize);

#[derive(Clone, Copy, Debug)]
struct Proof {
    list: u64,
    sync: TwinSync,
    payload: Payload,
    into_colour: bool,
    armed: Option<Binding>,
    draws: [u64; 2],
}

impl Proof {
    fn event(&mut self, list: u64, event: Event) -> Option<End> {
        if list != self.list {
            return Some(End::Stale);
        }
        match event {
            Event::Stop(reason) => Some(reason),
            Event::Write(key) => {
                (key == self.sync.depth || key == self.sync.colour).then_some(End::Write)
            }
            Event::Arm(binding) => {
                if self.armed.is_some() || binding.0 == 0 || binding.1 == 0 {
                    return Some(End::BadTicket);
                }
                self.armed = Some(binding);
                None
            }
            Event::Issue(binding, indirect) => {
                if self.armed.take() != Some(binding) {
                    return Some(End::BadTicket);
                }
                let n = &mut self.draws[usize::from(indirect)];
                let Some(next) = n.checked_add(1) else {
                    return Some(End::Overflow);
                };
                *n = next;
                None
            }
        }
    }

    fn closes(&self, next: &Proof) -> End {
        if self.list != next.list {
            End::Stale
        } else if self.armed.is_some() {
            End::BadTicket
        } else if self.sync != next.sync || self.payload != next.payload {
            End::DifferentPair
        } else if self.draws == [0, 0] {
            End::NoDraw
        } else {
            End::Matched
        }
    }
}

enum Event {
    Write(usize),
    Arm(Binding),
    Issue(Binding, bool),
    Stop(End),
}

/// A HostList has one recorder. The flag avoids the mutex until a real
/// eligible transfer. It is not the synchronization of the native tracker.
/// A monitor lock never encloses a renderer call or the totals lock.
#[derive(Default)]
pub(crate) struct Watch {
    pending: AtomicBool,
    proof: Mutex<Option<Proof>>,
}

impl Watch {
    #[inline(always)]
    pub(crate) fn watching(&self) -> bool {
        self.pending.load(Ordering::Relaxed)
    }

    #[cold]
    fn take(&self) -> Option<Proof> {
        let mut proof = self.proof.lock().unwrap_or_else(|p| p.into_inner());
        self.pending.store(false, Ordering::Relaxed);
        proof.take()
    }

    #[cold]
    fn remember(&self, next: Proof) {
        let old = self
            .proof
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .replace(next);
        if old.is_some() || self.proof.is_poisoned() {
            update(|r| r.bad = 1);
        }
        self.pending.store(true, Ordering::Relaxed);
    }

    #[cold]
    fn event(&self, id: u64, event: Event) {
        let end = {
            let mut proof = self.proof.lock().unwrap_or_else(|p| p.into_inner());
            let reason = proof
                .as_mut()
                .map_or(Some(End::Stale), |p| p.event(id, event));
            if reason.is_some() {
                *proof = None;
                self.pending.store(false, Ordering::Relaxed);
            }
            reason
        };
        if let Some(reason) = end {
            update(|r| count(&mut r.stop[reason as usize], 1));
        }
    }

    #[inline(always)]
    pub(crate) fn stop(&self, list: &HostList, reason: End) {
        if self.watching() {
            self.event(list.id(), Event::Stop(reason));
        }
    }

    #[inline(always)]
    pub(crate) fn write(&self, list: &HostList, raw: usize) {
        if self.watching() {
            self.event(list.id(), Event::Write(raw));
        }
    }

    #[cold]
    pub(crate) fn arm(&self, list: &HostList, pso: usize, root: usize) {
        self.event(list.id(), Event::Arm(Binding(pso, root)));
    }

    #[inline(always)]
    pub(crate) fn issue(&self, list: &HostList, pso: usize, root: usize, indirect: bool) {
        if self.watching() {
            self.event(list.id(), Event::Issue(Binding(pso, root), indirect));
        }
    }
}

struct Attempt {
    list: u64,
    into_colour: bool,
    before: Option<Proof>,
    result: ResultKind,
    end: End,
}

impl Attempt {
    fn finish(&mut self, sync: TwinSync, payload: Payload) -> Option<Proof> {
        let next = Proof {
            list: self.list,
            sync,
            payload,
            into_colour: self.into_colour,
            armed: None,
            draws: [0; 2],
        };
        if let Some(before) = self.before {
            self.end = before.closes(&next);
            if self.end == End::Matched {
                self.result = ResultKind::Match;
                // Do not use a prospective removed endpoint as another seed.
                return None;
            }
        }
        self.result = ResultKind::Seed;
        Some(next)
    }

    fn commit(&self, r: &mut Row) {
        count(&mut r.request[usize::from(self.into_colour)], 1);
        count(&mut r.result[self.result as usize], 1);
        if let Some(before) = self.before {
            let reason = if before.list != self.list {
                End::Stale
            } else if before.armed.is_some() {
                End::BadTicket
            } else {
                self.end
            };
            count(&mut r.stop[reason as usize], 1);
            if self.result == ResultKind::Match {
                let i = 2 * usize::from(before.into_colour) + usize::from(self.into_colour);
                count(&mut r.pair[i], 1);
                count(&mut r.bytes[i], before.payload.bytes);
                count(&mut r.native[i], u64::from(before.payload.native));
                for (n, by) in r.draws.iter_mut().zip(before.draws) {
                    count(n, by);
                }
            }
        }
    }
}

/// Outstanding attempts consume their previous proof before a native write.
/// An early return counts as unsupported, never an extra match.
pub(super) struct Observation(Attempt);

impl Observation {
    #[inline]
    pub(super) fn begin(list: &HostList, colour: bool) -> Option<Self> {
        if !observing() {
            return None;
        }
        Some(Self(Attempt {
            list: list.id(),
            into_colour: colour,
            before: list.twin_watch.take(),
            result: ResultKind::Unsupported,
            end: End::NotEligible,
        }))
    }

    pub(super) fn stock(&mut self) {
        self.0.result = ResultKind::Stock;
        self.0.end = End::Stock;
    }

    pub(super) fn copied(
        &mut self,
        list: &HostList,
        depth: &crate::resource::HostTexture,
        twin: &crate::resource::Twin,
        sync: Option<TwinSync>,
        copied: bool,
        full_request: bool,
    ) {
        if !copied {
            self.0.result = ResultKind::Failed;
            return;
        }
        let payload = depth.twin_payload();
        if list.compute
            || !list.tracks_twins()
            || !super::twin_versioning()
            || twin.has_plane()
            || twin.through.is_some()
            || payload.bytes == 0
        {
            self.0.result = ResultKind::NotPrivate;
            return;
        }
        let Some(sync) = sync.filter(|s| {
            full_request
                && depth.shape() == [1, 1, 1]
                && s.is_whole(depth.shape())
                && s.depth != 0
                && s.colour != 0
                && s.depth != s.colour
        }) else {
            self.0.result = ResultKind::NotWhole;
            return;
        };
        if self.0.list != list.id() || list.twin_watch.proof.is_poisoned() {
            update(|r| r.bad = 1);
            return;
        }
        if let Some(next) = self.0.finish(sync, payload) {
            list.twin_watch.remember(next);
        }
    }
}

impl Drop for Observation {
    fn drop(&mut self) {
        update(|r| self.0.commit(r));
    }
}

#[cfg(test)]
mod tests;
