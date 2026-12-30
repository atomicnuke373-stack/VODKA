//! Where the card's time goes: as zones in the profiler (builds that are
//! its client, `larp_tracy::ON`), and in any build with
//! `LARP_CARD_TIMES` set as sums by what ran, printed with the frame
//! line ([`report`]). Nothing otherwise.
//!
//! A host list recorded while a profiler is connected, or with the sums
//! on, takes a timestamp
//! of the card's clock at its start ([`START`]) and wherever the work
//! recorded into it becomes another kind ([`mark`]): draws into another set of targets, dispatches of
//! another program, work of the layer's own, the title's next render
//! phase ([`title_records`]). Each of these places ends the host's render
//! pass anyway, or follows a call that did. The list's close takes the last
//! one and copies them all into a buffer of the list's that stays mapped.
//!
//! Nothing waits for them. When the list's flight lands
//! ([`landed`], the thread that lands flights) the values are there, and
//! each stretch between two of them goes to the profiler as a zone on the
//! row of the host queue that ran the list, inside a zone for the title's
//! phase where one was named.
//!
//! What a zone's length is: the time between two timestamps on one queue.
//! The card runs both queues at once, so a zone holds whatever the other
//! queue's work took from it.
//! A list holds at most [`limit`] marks; what it records past them is in
//! the last zone.
//!
//! The layer's own lists, those no title list is recorded into, take
//! timestamps the same way ([`layer`]): each is one kind of work under a
//! name of its own, its first timestamp at its start, the last at its
//! close ([`layer_close`]). They are the sends ahead of a submission's
//! lists on the graphics queue (uploads into texture objects, the texture
//! events' uploads, readback objects' bytes,
//! card copies brought up to date, copies between card copies), and among
//! its lists on its queue the title's waits recorded again, the state
//! preludes, the copies back behind the lists, the compare of card copies,
//! and the present's copy. Their marks are kept on the thread that
//! prepares the submission ([`LAYERS`]) and go with its flight
//! ([`layers_sent`]), whose landing lands them in the order the queues ran
//! them ([`layers_landed`]). The time between two lists' zones on a queue
//! is the card idle, or lists that take no timestamps: the copy queue's
//! (below), those of the layer's that are no flight's (the relay's fetch of card
//! copies' pieces, frame generation's), and every list of a submission
//! that was waited for at once, which lands nothing.
//!
//! The copy queue's lists take none. Its timestamps are a query heap of
//! their own kind, and under vkd3d-proton the copy queue is the card's
//! transfer-only queue family where it has one (`device.c`,
//! `VKD3D_QUEUE_FAMILY_TRANSFER`), while the runtime resets and reads a
//! timestamp heap with `vkCmdResetQueryPool` and
//! `vkCmdCopyQueryPoolResults` in the list's own command buffer
//! (`command.c`, `d3d12_command_list_EndQuery`, `_ResolveQueryData`),
//! commands Vulkan allows on graphics and compute queues only. With them
//! on the copy queue's lists the card stopped at the third frame on the
//! NVIDIA driver. What the copy queue costs the host queues is in the time
//! their submissions stand behind a wait for it ([`behind`]).
//!
//! The sums (`LARP_CARD_TIMES`, [`times`]): each stretch between two
//! timestamps is added to its mark's name when the list lands, by queue, and
//! the frame line is followed by the heaviest forty. Dispatches go under
//! their program, and with the sums on so do draws, under their pipeline's
//! programs (not their set of targets, the profiler's coarser zones): a
//! timestamp wherever the draws change pipeline. Under vkd3d-proton that
//! does not end its render pass: a timestamp whose index the list has not
//! used yet is written inside the open pass, its reset moved to the list's
//! start (`d3d12_command_list_EndQuery`). A stretch runs to the
//! next mark, so it holds what the title recorded after the work it is
//! named for (clears, copies, barriers) and the layer's own work there.
//! Marks a full list could not take are counted ([`FULL`]): their work is
//! in the stretch of the list's last mark. With the sums on, the time
//! between the end of one list and the start of the next on a queue goes
//! there too ([`BETWEEN`], [`between`]): what no timestamp accounts for.
//! It is told apart by how the next list came to the queue ([`sending`]):
//! between two lists of one submission, which the queue had together;
//! before a submission's first list, the part before the submission was
//! sent, where the queue had nothing to run, and the part after, where it
//! had the list and did not begin it, by the waits the queue was told to
//! make ahead of the submission ([`behind`]: for the copy queue's fence,
//! the other queue's, the relay's fetch), with how long the submission
//! had been sent when the list ahead of it ended: one sent long before
//! did not stand for work that was sent just ahead of it. What else stands where the queue
//! had the list: lists that take no timestamps, the host's own step from
//! one list to the next, and the read-back of the list before, which is
//! behind its last timestamp. That last is measured: one
//! close in [`PROBE_EVERY`] reads its timestamps back twice with a
//! timestamp between, and the report scales what the first took.

use crate::host::HostList;
#[cfg(feature = "compiler-trials")]
use crate::pipeline::host::variant_replay::plan as trial_plan;
#[cfg(feature = "compiler-trials")]
mod dispatchroll;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_READBACK, D3D12_QUERY_HEAP_DESC,
    D3D12_QUERY_HEAP_TYPE_TIMESTAMP, D3D12_QUERY_TYPE_TIMESTAMP, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ID3D12GraphicsCommandList, ID3D12QueryHeap,
    ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

/// The mark at the start of a list ([`own`]): what the title records before
/// its first draw or dispatch there (clears, copies, barriers).
pub(crate) const START: &str = "list start, before a draw or dispatch";

/// Whether the card's time is summed by what ran (`LARP_CARD_TIMES`
/// set and not 0).
#[inline(always)]
pub(crate) fn times() -> bool {
    static CARDZONES_STATE: AtomicU8 = AtomicU8::new(0);
    static ON: OnceLock<bool> = OnceLock::new();
    match CARDZONES_STATE.load(Ordering::Relaxed) {
        0 => times_init(&CARDZONES_STATE, &ON),
        state => state == 2,
    }
}

#[cold]
#[inline(never)]
fn times_init(state: &AtomicU8, on: &OnceLock<bool>) -> bool {
    *on.get_or_init(|| {
        let enabled = std::env::var("LARP_CARD_TIMES").is_ok_and(|value| !value.is_empty() && value != "0");
        // No dependent data: this byte is the entire answer.
        if crate::pipeline::hot_flags_cache() {
            state.store(1 + u8::from(enabled), Ordering::Relaxed);
        }
        enabled
    })
}

/// Whether lists take timestamps at all in this run.
#[inline(always)]
fn on() -> bool {
    larp_tracy::ON || times()
}

/// Whether a draw is marked by its pipeline and not by its targets.
#[inline(always)]
pub(crate) fn draws_by_pipeline() -> bool {
    times()
}

/// Marks a list keeps: one timestamp each and one at the close. By
/// pipeline a list marks far more often than for the profiler's zones.
fn limit(timed: bool) -> usize {
    if timed { 4095 } else { 255 }
}

/// Marks not taken since the last report because their list was full.
static FULL: AtomicU64 = AtomicU64::new(0);

/// Frames presented since the last report: what the sums are divided by.
/// (The frame line's own count is of its last second only, and the line
/// and the report come every five.)
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// At each frame presented.
#[inline(always)]
pub(crate) fn frame() {
    if times() {
        FRAMES.fetch_add(1, Ordering::Relaxed);
    }
}

thread_local! {
    /// What the title is recording on this thread ([`title_records`]).
    static SCOPE: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// Says what the title records on this thread from here on (`None`:
/// nothing named), and what was said before: the name of a zone around
/// the work recorded meanwhile. For a hook around a stretch of the
/// title's recording, which puts back what it got.
pub fn title_records(what: Option<&'static str>) -> Option<&'static str> {
    SCOPE.replace(what)
}

/// The timestamps of a list and where they are read.
struct Stamps {
    heap: ID3D12QueryHeap,
    /// Room for the heap's timestamps twice: a close reads them back into
    /// the first half, and a close that measures the read-back
    /// ([`PROBE_EVERY`]) into the second half first.
    back: ID3D12Resource,
    /// `back`, mapped for as long as it lives.
    at: *const u64,
    /// The heap's timestamps: the bytes of half of `back`, over 8.
    count: u32,
}

/// A place in a list where its work became another kind.
struct Mark {
    scope: Option<&'static str>,
    name: Cow<'static, str>,
}

#[derive(Default)]
struct Marks {
    stamps: Option<Stamps>,
    /// Mark `i` is at timestamp `i`.
    marks: Vec<Mark>,
    /// Only selected mesh or direct compute commands. Replay counts their work each time
    /// a list lands, not when it was first recorded.
    #[cfg(feature = "compiler-trials")]
    draws: Option<Box<DrawRecords>>,
    /// Whether this recording takes timestamps: a profiler was connected
    /// at its first mark.
    on: bool,
    /// Timestamps the close copied out (0: none): one for each mark and
    /// the close's.
    closed: usize,
    /// The close measured its read-back ([`PROBE_EVERY`]): one more
    /// timestamp is behind those, taken after a read-back.
    probed: bool,
}

// SAFETY: the pointer is into a mapped buffer the struct owns.
unsafe impl Send for Marks {}

/// A host list's marks.
#[derive(Default)]
pub(crate) struct OnList {
    /// What the last mark was for (0: none since the reset).
    key: AtomicU64,
    marks: Mutex<Marks>,
}

impl OnList {
    fn marks(&self) -> std::sync::MutexGuard<'_, Marks> {
        self.marks.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// For a list taken into use again.
    pub(crate) fn reset(&self) {
        if !on() {
            return;
        }
        self.key.store(0, Ordering::Relaxed);
        let mut m = self.marks();
        m.marks.clear();
        #[cfg(feature = "compiler-trials")]
        if let Some(records) = &mut m.draws {
            records.entries.clear();
        }
        (m.on, m.closed, m.probed) = (false, 0, false);
    }
}

/// A heap of `count` timestamps for a list and its read-back buffer: one
/// for each mark the list may take, the close's, and the one a close that
/// measures its read-back takes.
fn stamps(count: u32) -> Option<Stamps> {
    let device = &crate::host::host()?.device;
    let mut heap: Option<ID3D12QueryHeap> = None;
    let mut back: Option<ID3D12Resource> = None;
    let readback = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: u64::from(count) * 8 * 2,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut at = std::ptr::null_mut();
    // SAFETY: plain object creation; a read-back buffer may stay mapped.
    unsafe {
        device
            .CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: count, NodeMask: 0 },
                &mut heap,
            )
            .ok()?;
        device
            .CreateCommittedResource(&readback, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back)
            .ok()?;
        back.as_ref()?.Map(0, None, Some(&mut at)).ok()?;
    }
    crate::hostmem::committed(crate::hostmem::Pool::Diagnostics, &readback, back.as_ref()?);
    Some(Stamps { heap: heap?, back: back?, at: at.cast(), count })
}

/// Before work of kind `what` (not 0) is recorded into `list`: a mark
/// named by `name` if the last one was for another kind or under another
/// phase of the title's.
#[inline(always)]
pub(crate) fn mark(list: &HostList, what: u64, name: impl FnOnce() -> Cow<'static, str>) {
    let timed = times();
    if !larp_tracy::ON && !timed {
        return;
    }
    let scope = SCOPE.get();
    let key = (what ^ scope.map_or(0, |s| (s.as_ptr() as u64).rotate_left(32))) | 1;
    if list.zones.key.load(Ordering::Relaxed) != key {
        list.flush_pending_barriers();
        marked(&list.list, &list.zones, key, scope, name(), timed);
    }
}

/// [`mark`] for work of the layer's own, by its name.
#[inline(always)]
pub(crate) fn own(list: &HostList, name: &'static str) {
    mark(list, name.as_ptr() as u64, || Cow::Borrowed(name));
}

/// A mark of `zones`, the marks of `list`, open.
fn marked(
    list: &ID3D12GraphicsCommandList,
    zones: &OnList,
    key: u64,
    scope: Option<&'static str>,
    name: Cow<'static, str>,
    timed: bool,
) {
    let limit = limit(timed);
    zones.key.store(key, Ordering::Relaxed);
    let mut m = zones.marks();
    if m.marks.is_empty() {
        m.on = timed || larp_tracy::connected();
        if m.on && m.stamps.is_none() {
            m.stamps = stamps(limit as u32 + 2);
            m.on = m.stamps.is_some();
        }
    }
    if !m.on {
        return;
    }
    if m.marks.len() == limit {
        FULL.fetch_add(1, Ordering::Relaxed);
        #[cfg(feature = "compiler-trials")]
        if crate::draw::padding::enabled() {
            miss_draws(1, "padding watch list full");
        }
        #[cfg(feature = "compiler-trials")]
        if crate::pipeline::host::variant_replay::sampling_draws()
            || crate::draw::bias::timing()
            || trial_plan::recording_commands()
        {
            // The ordinary per-frame overflow count is rounded to one decimal.
            miss_draws(1, "list full");
        }
        return;
    }
    let at = m.marks.len() as u32;
    if let Some(stamps) = &m.stamps {
        // SAFETY: an open list and its own heap.
        unsafe { list.EndQuery(&stamps.heap, D3D12_QUERY_TYPE_TIMESTAMP, at) };
    }
    m.marks.push(Mark { scope, name });
}

#[cfg(feature = "compiler-trials")]
static DRAW_MISSES: AtomicU64 = AtomicU64::new(0);

#[cfg(feature = "compiler-trials")]
pub(crate) fn miss_draws(missed: u64, reason: &'static str) {
    // Surface the first failure immediately, even if the diagnostic ends
    // before the next periodic summary. The summary carries the exact total.
    if missed != 0 && DRAW_MISSES.fetch_add(missed, Ordering::Relaxed) == 0 {
        if crate::draw::bias::timing() {
            tracing::warn!(missed, reason, "compiler trial missed commands: first failure");
        } else {
            tracing::warn!(missed, reason, "draw trial missed commands: first failure");
        }
    }
}

#[cfg(feature = "compiler-trials")]
mod indirect_samples;
#[cfg(feature = "compiler-trials")]
pub(crate) use indirect_samples::invalidate_trial_list;

#[cfg(feature = "compiler-trials")]
#[derive(Default)]
struct DrawRecords {
    entries: Vec<RecordedDraw>,
}

#[cfg(feature = "compiler-trials")]
struct RecordedDraw {
    // Padding observations use MaxCommandCount. A witness instead reads the
    // actual mesh or compute arguments on landing and requires groups == 0.
    witness: Option<crate::dispatch_witness::Witness>,
    // Logical X may exceed u16 on the three exact direct-split trials.
    grid: Option<[u32;3]>,
    padding: Option<crate::draw::padding::Case>,
    at: usize,
    name: &'static str,
    groups: u32,
}

#[cfg(feature = "compiler-trials")]
impl RecordedDraw {
    fn valid(&self, marks: &[Mark], t: &[u64]) -> bool {
        let i = self.at;
        i > 0 && i + 1 < marks.len() && i + 1 < t.len()
            && marks[i].name.as_ref() == self.name
            && marks[i - 1].name == marks[i + 1].name
            && marks[i - 1].scope == marks[i + 1].scope
            && t[i + 1] >= t[i]
    }
}

#[cfg(feature = "compiler-trials")]
#[derive(Default)]
struct DrawObservations {
    // Command count and submitted groups for each arm and command path.
    indirect: indirect_samples::Shapes,
    direct: indirect_samples::Shapes,
    exports: Option<Box<mesh_exports::Window>>,
    indirect_exports: Option<Box<mesh_exports::Window>>,
    by_name: std::collections::HashMap<&'static str, (u64, u64)>,
}

#[cfg(feature = "compiler-trials")]
impl DrawObservations {
    fn add(&mut self, draw: &RecordedDraw) {
        let (commands, groups) = self.by_name.entry(draw.name).or_default();
        *commands += 1;
        *groups += u64::from(draw.groups);
    }

    fn commands(&self) -> u64 {
        self.by_name.values().map(|v| v.0).sum()
    }
}

#[cfg(feature = "compiler-trials")]
fn draw_room(n: usize, on: bool, closed: usize) -> bool {
    on && closed == 0 && (1..=limit(true) - 2).contains(&n)
}

/// The two timestamps bracket one logical command, including every part
/// and the root restore for a split dispatch. Restore the preceding zone.
#[cfg(feature = "compiler-trials")]
pub(crate) struct DrawSpan<'a> {
    list: &'a HostList,
    key: u64,
    scope: Option<&'static str>,
    name: Cow<'static, str>,
}

#[cfg(feature = "compiler-trials")]
impl Drop for DrawSpan<'_> {
    fn drop(&mut self) {
        marked(&self.list.list, &self.list.zones, self.key, self.scope, self.name.clone(), true);
    }
}

#[cfg(feature = "compiler-trials")]
pub(crate) fn begin_draw_sample<'a>(
    list: &'a HostList, name: &'static str, groups: u32,
) -> Option<DrawSpan<'a>> {
    begin_observation(list, name, groups, None)
}

#[cfg(feature = "compiler-trials")]
pub(crate) fn begin_observation<'a>(
    list: &'a HostList, name: &'static str, groups: u32, padding: Option<crate::draw::padding::Case>,
) -> Option<DrawSpan<'a>> {
    begin_tag(list,name,groups,padding,None,None)
}

#[cfg(feature = "compiler-trials")]
pub(crate) fn begin_indirect_dispatch<'a>(
    list:&'a HostList, name:&'static str, witness:crate::dispatch_witness::Witness,
) -> Option<DrawSpan<'a>> {
    begin_tag(list,name,0,None,Some(witness),None)
}

#[cfg(feature = "compiler-trials")]
pub(crate) fn begin_dispatch_sample<'a>(
    list: &'a HostList, name: &'static str, groups: u32, grid: [u32;3],
) -> Option<DrawSpan<'a>> {
    if !trial_plan::recording_commands() {
        return begin_draw_sample(list,name,groups);
    }
    if !indirect_samples::direct_recordable(name,grid,groups) {
        miss_draws(1, "direct dispatch dimensions differ from recorded work");
        return None;
    }
    begin_tag(list,name,groups,None,None,Some(grid))
}

#[cfg(feature = "compiler-trials")]
fn paired_compute(name:&str,groups:u32,witness:bool) -> bool {
    if witness {
        groups==0 && indirect_samples::indirect_label(name) && trial_plan::recording_commands()
    } else {
        valid_compute_sample(name,groups)
    }
}

#[cfg(feature = "compiler-trials")]
fn begin_tag<'a>(
    list:&'a HostList, name:&'static str, groups:u32, padding:Option<crate::draw::padding::Case>,
    witness:Option<crate::dispatch_witness::Witness>, grid:Option<[u32;3]>,
) -> Option<DrawSpan<'a>> {
    let mesh = name.starts_with("draws: mesh ") && trial_plan::exports()
        .is_some_and(|plan| plan.indirect_arm(name).is_some());
    if (mesh && (!trial_plan::recording_commands() || witness.is_none() || groups != 0))
        || (grid.is_some() && (witness.is_some() || padding.is_some() || !valid_compute_sample(name,groups)))
        || (witness.is_some() && padding.is_some())
        || (!mesh && (witness.is_some() || crate::draw::bias::timing() || name.starts_with("compute "))
            && !paired_compute(name, groups, witness.is_some()))
    {
        miss_draws(1, "invalid compute arm or group count");
        return None;
    }
    list.flush_pending_barriers();
    let zones = &list.zones;
    let restore = {
        let mut m = zones.marks();
        // A list has one writer. No other layer code runs between this
        // mark and its restore, so both slots are available or neither is.
        if !draw_room(m.marks.len(), m.on && m.stamps.is_some(), m.closed) {
            miss_draws(1, "timestamp pair unavailable");
            return None;
        }
        let at = m.marks.len();
        let previous = &m.marks[at - 1];
        let restore = DrawSpan {
            list, key: zones.key.load(Ordering::Relaxed),
            scope: previous.scope, name: previous.name.clone(),
        };
        m.draws.get_or_insert_with(Default::default).entries.push(RecordedDraw { at, name, groups, padding, witness, grid });
        restore
    };
    // Do not coalesce with a previous mark, even if a pipeline has been
    // destroyed and a different one was allocated at the same address.
    marked(&list.list, zones, 0, SCOPE.get(), Cow::Borrowed(name), true);
    Some(restore)
}

/// At the close of `list`, behind everything recorded into it: the last
/// timestamp, and all of them into the list's buffer.
pub(crate) fn close(list: &HostList) {
    if !on() {
        return;
    }
    close_on(&list.list, &list.zones);
}

/// [`close`] of `list`, whose marks are `zones`.
fn close_on(list: &ID3D12GraphicsCommandList, zones: &OnList) {
    let mut m = zones.marks();
    let count = m.marks.len() as u32;
    if !m.on || count == 0 {
        return;
    }
    let Some(stamps) = &m.stamps else {
        return;
    };
    // One close in so many measures what the read-back takes: the same
    // read-back first, into the buffer's second half, and a timestamp
    // behind it. The read-back that counts then takes that timestamp too.
    let probed = times() && PROBES.fetch_add(1, Ordering::Relaxed) % PROBE_EVERY == 0;
    // SAFETY: an open list, its own heap and read-back buffer.
    unsafe {
        list.EndQuery(&stamps.heap, D3D12_QUERY_TYPE_TIMESTAMP, count);
        if probed {
            let half = u64::from(stamps.count) * 8;
            list.ResolveQueryData(&stamps.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, count + 1, &stamps.back, half);
            list.EndQuery(&stamps.heap, D3D12_QUERY_TYPE_TIMESTAMP, count + 1);
        }
        list.ResolveQueryData(&stamps.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, count + 1 + u32::from(probed), &stamps.back, 0);
    }
    (m.closed, m.probed) = (count as usize + 1, probed);
}

/// A list's read-back of its timestamps is on the card behind its last
/// timestamp, in the time before the next list ([`between`]). One close in
/// this many measures it, on lists as they come.
const PROBE_EVERY: u64 = 8;

/// The closes since the start, for [`PROBE_EVERY`].
static PROBES: AtomicU64 = AtomicU64::new(0);

/// What the measured read-backs took since the last report, per host queue.
static READ_BACKS: [Mutex<Sum>; 2] = [const { Mutex::new(Sum { stretches: 0, ticks: 0, longest: 0 }) }; 2];

/// A list of the layer's own ([`layer`]), one recording of it: its one
/// mark, the host queue that runs it, and where among its submission's
/// lists it runs.
pub(crate) struct Layer {
    /// The list, for [`layer_close`] to find it by.
    list: usize,
    zones: OnList,
    queue: usize,
    /// Sent to the graphics queue at once, ahead of its submission's
    /// lists; else among them, on the submission's queue.
    ahead: bool,
    /// Coalesced onto the front of the submission's `ExecuteCommandLists`
    /// batch (before title list 0's own sync/prelude lists).
    prepended: bool,
    /// Among them: before the submission's title list of this place in
    /// the order they run (their number: behind all of them). Set by
    /// [`layers_before`].
    at: Option<usize>,
    /// Sent ahead: how it was sent, a submission of its own. Among the
    /// submission's lists, it is sent as they are.
    sent: Sending,
}

thread_local! {
    /// The layer's own lists recorded on this thread for the submission
    /// it prepares, in the order they were closed ([`layers_sent`] takes
    /// them).
    static LAYERS: RefCell<Vec<Layer>> = const { RefCell::new(Vec::new()) };
}

/// Layers whose runs were read, or will not be: their timestamps are
/// used again by the next [`layer`].
static SPARE: Mutex<Vec<Layer>> = Mutex::new(Vec::new());

/// At the start of `list`, a list of the layer's own, open and recorded
/// while a submission is prepared on this thread (or, the present's copy,
/// right before it): its first timestamp, under `name`. `ahead`: the list
/// goes to the graphics queue at once, ahead of the submission's lists;
/// else it runs among them. [`layer_close`] takes its last.
pub(crate) fn layer(list: &ID3D12GraphicsCommandList, ahead: bool, name: &'static str) {
    let timed = times();
    if !timed && !(larp_tracy::ON && larp_tracy::connected()) {
        return;
    }
    let spare = SPARE.lock().unwrap_or_else(|e| e.into_inner()).pop();
    let mut layer = match spare {
        Some(layer) => layer,
        None => {
            // One mark, the close's, and a measured read-back's.
            let Some(stamps) = stamps(3) else {
                return;
            };
            let zones = OnList::default();
            zones.marks().stamps = Some(stamps);
            Layer { list: 0, zones, queue: 0, ahead: false, prepended: false, at: None, sent: Sending::default() }
        }
    };
    layer.zones.reset();
    (layer.list, layer.queue, layer.ahead, layer.prepended, layer.at) =
        (list.as_raw() as usize, crate::queues::GRAPHICS, ahead, false, None);
    layer.sent = Sending::default();
    marked(list, &layer.zones, name.as_ptr() as u64 | 1, None, Cow::Borrowed(name), timed);
    LAYERS.with(|l| l.borrow_mut().push(layer));
}

/// Before `list`, a list of the layer's own that [`layer`] began, is
/// closed: [`close`] for it.
pub(crate) fn layer_close(list: &ID3D12GraphicsCommandList) {
    if !on() {
        return;
    }
    let at = list.as_raw() as usize;
    LAYERS.with(|layers| {
        if let Some(layer) = layers.borrow_mut().iter_mut().rev().find(|x| x.list == at && x.zones.marks().closed == 0) {
            close_on(list, &layer.zones);
            // (A send ahead goes to its queue right after its close.)
            if layer.ahead
                && times()
                && let Some(host) = crate::host::host()
            {
                layer.sent = Sending::now(host, crate::queues::GRAPHICS);
            }
        }
    });
}

/// A wait a host queue was told to make before it runs what is sent to it
/// from then on ([`behind`]): for the copy queue's fence.
pub(crate) const WAIT_COPY: u8 = 1;
/// For the other host queue's fence.
pub(crate) const WAIT_OTHER: u8 = 2;
/// The compute queue's, for the relay's fetch of card copies.
pub(crate) const WAIT_FETCH: u8 = 4;

/// The waits (`WAIT_`) put on each host queue since a submission's first
/// lists were last sent to it.
static WAITS: [AtomicU8; 2] = [const { AtomicU8::new(0) }; 2];

/// Host queue `queue` was told to make the wait `what` (a `WAIT_`): the
/// next submission sent to it stands behind it. With the sums on only.
pub(crate) fn behind(queue: usize, what: u8) {
    if times() {
        WAITS[queue].fetch_or(what, Ordering::Relaxed);
    }
}

/// Sample without consuming the tags used by the next sending report.
#[cfg(feature = "local-performance")]
pub(crate) fn only_other_pending(queue: usize) -> bool {
    WAITS[queue].load(Ordering::Relaxed) == WAIT_OTHER
}

/// What a submission stood behind, for the report: the waits `behind`
/// (`WAIT_` bits) put on its queue ahead of it.
fn behind_name(behind: u8) -> &'static str {
    match behind {
        0 => "no wait put on the queue",
        WAIT_COPY => "behind a wait for the copy queue",
        WAIT_OTHER => "behind a wait for the other queue",
        WAIT_FETCH => "behind a wait for the relay's fetch",
        _ => "behind waits of several kinds",
    }
}

/// How lists came to their queue: the submission they were sent as, by a
/// number of its own (0: none taken); what the queue's clock read before
/// the call that sent its first lists (0: not read); and the waits put on
/// the queue ahead of them (`WAIT_` bits).
#[derive(Clone, Copy, Default)]
pub(crate) struct Sending {
    submission: u64,
    clock: u64,
    behind: u8,
}

impl Sending {
    /// A submission about to go to host queue `queue`.
    fn now(host: &crate::host::Host, queue: usize) -> Self {
        static SUBMISSIONS: AtomicU64 = AtomicU64::new(0);
        Sending {
            submission: SUBMISSIONS.fetch_add(1, Ordering::Relaxed) + 1,
            clock: host.queue_clock(queue).map_or(0, |(now, _)| now),
            behind: WAITS[queue].swap(0, Ordering::Relaxed),
        }
    }
}

thread_local! {
    /// How the submission this thread prepares was sent, from its first
    /// lists' send on.
    static SENT: Cell<Sending> = const { Cell::new(Sending { submission: 0, clock: 0, behind: 0 }) };
}

/// Before lists of the submission this thread prepares go to host queue
/// `queue`: noted at the first of them, for the time between lists
/// ([`between`]). With the sums on only.
pub(crate) fn sending(host: &crate::host::Host, queue: usize) {
    if !times() {
        return;
    }
    if SENT.get().submission == 0 {
        SENT.set(Sending::now(host, queue));
    } else {
        // A wait put between a submission's sends holds lists inside it,
        // not the next submission.
        WAITS[queue].store(0, Ordering::Relaxed);
    }
}

/// What [`sending`] noted for the submission this thread prepared, for its
/// flight, which lands its lists with it ([`landed`]).
pub(crate) fn sent_at() -> Sending {
    SENT.take()
}

/// In a submission's preparing on host queue `queue`, once the lists of
/// the layer's own that run before its title list of place `run` (in the
/// order they run) are recorded: those not placed yet are placed there.
pub(crate) fn layers_before(run: usize, queue: usize) {
    if !on() {
        return;
    }
    LAYERS.with(|layers| {
        for layer in layers.borrow_mut().iter_mut().filter(|x| !x.ahead && x.at.is_none()) {
            (layer.at, layer.queue) = (Some(run), queue);
        }
    });
}

/// Places `list` (recorded with `ahead = false`) onto the front of the
/// submission's batch, ahead of title list 0 and its sync/prelude lists.
pub(crate) fn layer_prepend(list: &ID3D12GraphicsCommandList, queue: usize) {
    if !on() {
        return;
    }
    let at = list.as_raw() as usize;
    LAYERS.with(|layers| {
        if let Some(layer) = layers.borrow_mut().iter_mut().rev().find(|x| x.list == at && !x.ahead) {
            (layer.at, layer.queue, layer.prepended) = (Some(0), queue, true);
        }
    });
}

/// Upgrades any currently prepended layers to an immediate ahead-of-submission
/// batch (used when coalesced sends must flush ahead of `card_before`).
pub(crate) fn layers_flush_prepended(host: &crate::host::Host, queue: usize) {
    if !on() {
        return;
    }
    let sent = if times() { Sending::now(host, queue) } else { Sending::default() };
    LAYERS.with(|layers| {
        for layer in layers.borrow_mut().iter_mut().filter(|x| x.prepended) {
            (layer.ahead, layer.prepended, layer.at, layer.queue, layer.sent) = (true, false, None, queue, sent);
        }
    });
}

/// At the end of a submission's preparing on host queue `queue`, with
/// `runs` title lists: the lists of the layer's own it recorded, those not
/// placed yet behind every title list, in the order the queues run them
/// (the sends ahead first). For its flight, which lands them
/// ([`layers_landed`]).
pub(crate) fn layers_sent(runs: usize, queue: usize) -> Vec<Layer> {
    if !on() {
        return Vec::new();
    }
    layers_before(runs, queue);
    let mut layers = LAYERS.with(|l| std::mem::take(&mut *l.borrow_mut()));
    layers.sort_by_key(|l| (l.at.unwrap_or(0), if l.ahead { 0u8 } else if l.prepended { 1 } else { 2 }));
    layers
}

/// At the end of a submission waited for at once, once it has run: the
/// lists of the layer's own it recorded are not read, as its title lists
/// are not.
pub(crate) fn layers_unread() {
    if !on() {
        return;
    }
    SENT.take();
    let layers = LAYERS.with(|l| std::mem::take(&mut *l.borrow_mut()));
    SPARE.lock().unwrap_or_else(|e| e.into_inner()).extend(layers);
}

/// As a flight lands, before its title list of place `run` in the order
/// they ran (`usize::MAX`: behind the last): its lists of the layer's own
/// that ran before it ([`layers_sent`]), each as [`landed`] lands a list.
/// `sent`: the flight's [`sent_at`].
pub(crate) fn layers_landed(layers: &mut Vec<Layer>, run: usize, sent: Sending) {
    if layers.is_empty() {
        return;
    }
    let n = layers.iter().take_while(|l| l.at.unwrap_or(0) <= run).count();
    let done: Vec<Layer> = layers.drain(..n).collect();
    for layer in &done {
        landed_on(layer.queue, &layer.zones, if layer.ahead { layer.sent } else { sent });
    }
    SPARE.lock().unwrap_or_else(|e| e.into_inner()).extend(done);
}

/// A host queue's row in the profiler, and when the profiler was last told
/// what the queue's clock reads.
struct Row {
    row: larp_tracy::CardRow,
    synced: Mutex<std::time::Instant>,
}

/// Host queue `queue`'s row, made at its first use; the profiler is told
/// the clock's reading again every second.
fn row(queue: usize) -> Option<&'static larp_tracy::CardRow> {
    static ROWS: [OnceLock<Option<Row>>; 2] = [const { OnceLock::new() }; 2];
    let host = crate::host::host()?;
    let row = ROWS[queue]
        .get_or_init(|| {
            let made = host.queue_clock(queue).and_then(|(now, hz)| {
                let name = ["card: graphics queue", "card: compute queue"][queue];
                larp_tracy::CardRow::new(name, now as i64, (1e9 / hz.max(1) as f64) as f32)
            });
            if made.is_none() {
                tracing::warn!(queue, "card time zones: none for this queue; its clock could not be read against ours");
            }
            made.map(|row| Row { row, synced: Mutex::new(std::time::Instant::now()) })
        })
        .as_ref()?;
    let mut synced = row.synced.lock().unwrap_or_else(|e| e.into_inner());
    if synced.elapsed().as_secs() >= 1
        && let Some((now, _)) = host.queue_clock(queue)
    {
        row.row.sync(now as i64);
        *synced = std::time::Instant::now();
    }
    Some(&row.row)
}

/// After the card ran `list` on host queue `queue`, lists in the order it
/// ran them: the list's zones, to the profiler. `sent`: how the list's
/// submission was sent ([`sent_at`]).
pub(crate) fn landed(queue: usize, list: &HostList, sent: Sending) {
    if !on() {
        return;
    }
    landed_on(queue, &list.zones, sent);
}

/// [`landed`] for a list whose marks are `zones`.
fn landed_on(queue: usize, zones: &OnList, sent: Sending) {
    let m = zones.marks();
    let Some(stamps) = m.stamps.as_ref().filter(|_| m.closed == m.marks.len() + 1) else {
        #[cfg(feature = "compiler-trials")]
        {
            let recorded = m.draws.as_ref().map_or(0, |r| r.entries.len() as u64);
            let tags = m.marks.iter().map(|mark| (mark.name.as_ref(), 1));
            miss_draws(unread_trial(recorded, tags), "invalid list read-back");
        }
        return;
    };
    // SAFETY: the mapped buffer the list's run copied `closed` timestamps
    // into; the run is over.
    let t = unsafe { std::slice::from_raw_parts(stamps.at, m.closed + usize::from(m.probed)) };
    if times() {
        sum(queue, &m, t);
        // The list's end: its close, or behind the read-back a close that
        // measured it took first, so that the time to the next list holds
        // one read-back as any list's does.
        let mut end = t[m.closed - 1];
        if m.probed {
            READ_BACKS[queue].lock().unwrap_or_else(|e| e.into_inner()).add(t[m.closed].saturating_sub(end));
            end = end.max(t[m.closed]);
        }
        SPANS[queue].lock().unwrap_or_else(|e| e.into_inner()).spans.push(Span {
            start: t[0],
            end,
            sent,
            last: m.marks[m.marks.len() - 1].name.clone(),
        });
    }
    if !larp_tracy::ON || !larp_tracy::connected() {
        return;
    }
    let Some(row) = row(queue) else {
        return;
    };
    let same = |a: Option<&str>, b: Option<&str>| a.map(str::as_ptr) == b.map(str::as_ptr);
    let mut i = 0;
    while i < m.marks.len() {
        let scope = m.marks[i].scope;
        let end = (i + 1..m.marks.len()).find(|&j| !same(m.marks[j].scope, scope)).unwrap_or(m.marks.len());
        if let Some(scope) = scope {
            row.begin(scope, t[i] as i64);
        }
        for k in i..end {
            row.begin(&m.marks[k].name, t[k] as i64);
            row.end(t[k + 1] as i64);
        }
        if scope.is_some() {
            row.end(t[end] as i64);
        }
        i = end;
    }
}

/// What the card's time by what ran holds of one kind of work on one queue
/// since the last report: its stretches, their ticks, the longest one's.
#[derive(Default, Clone, Copy)]
struct Sum {
    stretches: u64,
    ticks: u64,
    longest: u64,
}

/// Keep landed command metadata and the timestamp sums under the same
/// queue lock so a report cannot split one list between two windows.
#[derive(Default)]
struct QueueWindow {
    sums: std::collections::HashMap<String, Sum>,
    #[cfg(feature = "compiler-trials")]
    padding: Option<Box<crate::draw::padding::Window>>,
    #[cfg(feature = "compiler-trials")]
    draws: Option<Box<DrawObservations>>,
}

static SUMS: [Mutex<Option<QueueWindow>>; 2] = [const { Mutex::new(None) }; 2];

// Reconcile each compute mark on this exact list, before grouping by name.
// Two equal totals can hide a lost record plus a duplicate at another index.
#[cfg(feature = "compiler-trials")]
fn exact_compute_marks(marks: &[Mark], records: &[RecordedDraw], t: &[u64]) -> bool {
    let mut events = records.iter().filter(|r| r.name.starts_with("compute "));
    for (i, m) in marks.iter().enumerate() {
        if !m.name.starts_with("compute ") || !m.name.contains(" trial ") {
            continue;
        }
        let Some(r) = events.next() else { return false };
        if r.at != i
            || r.padding.is_some()
            || !paired_compute(r.name, r.groups, r.witness.is_some())
            || !r.valid(marks, t)
        {
            return false;
        }
    }
    events.next().is_none()
}

#[cfg(feature = "compiler-trials")]
mod mesh_exports;

/// Adds a landed list's stretches to the sums of `queue`.
fn sum(queue: usize, m: &Marks, t: &[u64]) {
    #[cfg(feature = "compiler-trials")]
    if trial_plan::recording_commands()
        && !exact_compute_marks(
            &m.marks,
            m.draws.as_ref().map_or(&[], |r| r.entries.as_slice()),
            t,
        )
    {
        miss_draws(1, "unpaired compute timestamp on this list");
    }
    let mut window = SUMS[queue].lock().unwrap_or_else(|e| e.into_inner());
    let window = window.get_or_insert_with(Default::default);
    #[cfg(feature = "compiler-trials")]
    if let Some(plan) = trial_plan::exports()
        && !mesh_exports::land(
            window, &m.marks, m.draws.as_ref().map_or(&[], |r| r.entries.as_slice()), t,
            |name| plan.arm(name).map(|i| (i, false))
                .or_else(|| plan.indirect_arm(name).map(|i| (i, true))),
        )
    {
        miss_draws(1, "mesh exports unmatched command, work or timestamps");
    }
    #[cfg(feature = "compiler-trials")]
    if let Some(records) = &m.draws && !records.entries.is_empty() {
        let observed = window.draws.get_or_insert_with(Default::default);
        for draw in &records.entries {
            if let Some(case) = draw.padding {
                if !draw.valid(&m.marks, t) || !case.valid(draw.name, draw.groups) {
                    miss_draws(1, "invalid padding watch timestamps or metadata");
                } else {
                    window.padding.get_or_insert_with(Default::default)
                        .add(case, draw.groups, t[draw.at + 1] - t[draw.at]);
                }
                continue;
            }
            if let Some(ticket) = &draw.witness {
                // mesh_exports::land has already consumed this exact lease and
                // accounted for the draw. Never reinterpret it as compute.
                if draw.name.starts_with("draws: mesh ") && trial_plan::exports()
                    .is_some_and(|plan| plan.indirect_arm(draw.name).is_some())
                {
                    continue;
                }
                if !draw.valid(&m.marks,t) || draw.groups!=0 || !indirect_samples::indirect_label(draw.name) {
                    miss_draws(1, "indirect argument and marks mismatch");
                    continue;
                }
                // SAFETY: landed_on and relay_land operate after this exact
                // flight's successful fence with its lists still retained.
                // Duplicate slots are invalidated before the first landing.
                let Some((groups,parts,count))=(unsafe {ticket.groups()}) else {
                    miss_draws(1, "indirect argument dimensions missing or replayed");
                    continue;
                };
                let ticks=t[draw.at+1]-t[draw.at];
                observed.indirect.add(draw.name,(groups,parts,count),ticks);
                let item=observed.by_name.entry(draw.name).or_default();
                item.0+=1;
                item.1+=u64::from(groups);
                continue;
            }
            observed.add(draw);
            if !draw.valid(&m.marks, t) {
                miss_draws(1, "invalid draw timestamps or label");
            } else if let Some(grid) = draw.grid {
                if !observed.direct.add_recorded(draw.name, grid, draw.groups, t[draw.at+1]-t[draw.at]) {
                    miss_draws(1, "direct dispatch grid no longer matches its plan");
                }
            }
        }
    }
    let sums = &mut window.sums;
    for (k, mark) in m.marks.iter().enumerate() {
        let ticks = t[k + 1].saturating_sub(t[k]);
        let s = match sums.get_mut(mark.name.as_ref()) {
            Some(s) => s,
            None => sums.entry(mark.name.as_ref().to_owned()).or_default(),
        };
        s.stretches += 1;
        s.ticks += ticks;
        s.longest = s.longest.max(ticks);
    }
}

/// The name of the time on a queue between its lists ([`between`]).
const BETWEEN: &str = "between lists";

/// A list landed on a host queue: its first and last timestamp, how it was
/// sent, and the name of its last mark.
struct Span {
    start: u64,
    end: u64,
    sent: Sending,
    last: Cow<'static, str>,
}

/// A host queue's lists landed since the last report, and of those before
/// the one that reached furthest: its last timestamp, its last mark and
/// its submission.
struct Spans {
    spans: Vec<Span>,
    reach: u64,
    last: Cow<'static, str>,
    submission: u64,
}

/// [`Spans`] per host queue.
static SPANS: [Mutex<Spans>; 2] =
    [const { Mutex::new(Spans { spans: Vec::new(), reach: 0, last: Cow::Borrowed(""), submission: 0 }) }; 2];

/// The time on a host queue that no landed list's timestamps cover
/// ([`between`]).
#[derive(Default)]
struct Gaps {
    #[cfg(feature = "compiler-trials")]
    preflip: Option<Box<preflip::Window>>,
    all: Sum,
    /// Between two lists of one submission.
    inside: Sum,
    /// Before a submission's first list, until the submission was sent:
    /// the queue had nothing to run.
    unsent: Sum,
    /// Before a submission's first list, from when it was sent; and by the
    /// waits put on the queue ahead of the submission (`WAIT_` bits).
    sent: Sum,
    sent_behind: [Sum; 8],
    /// Of `sent_behind`, the stretches before a submission sent less than
    /// [`SENT_LATE_MS`] before the list ahead of it ended, or after: what
    /// the queue was told to wait for may still have been running.
    sent_late: [Sum; 8],
    /// By the same waits: how long a submission had been sent when the
    /// list ahead of it ended, of those sent before that.
    sent_lead: [Sum; 8],
    /// Before a submission's first list, when it was sent not read.
    unknown: Sum,
    /// `inside` and `sent`, by the last kind of work before the stretch.
    after: std::collections::HashMap<String, Sum>,
}

impl Sum {
    fn add(&mut self, ticks: u64) {
        if ticks > 0 {
            self.stretches += 1;
            self.ticks += ticks;
            self.longest = self.longest.max(ticks);
        }
    }
}

/// A submission sent less than this before the list ahead of it ended is
/// counted apart ([`Gaps`]): the copies and the other queue's work it was
/// put behind are sent just ahead of it, and take about this long or less.
const SENT_LATE_MS: u64 = 1;

/// The time on host queue `queue` since the last report that no landed
/// list's timestamps cover: each stretch from the end of one list to the
/// start of the next, in the order of their timestamps, by how the next
/// came to the queue ([`Gaps`]). The clock at a send is read on the
/// sending thread before the call that sends, so what the host's own
/// queueing of the call takes counts as time the queue had the list.
/// `late`: [`SENT_LATE_MS`] in the queue's ticks.
fn between(queue: usize, late: u64) -> Gaps {
    let mut spans = SPANS[queue].lock().unwrap_or_else(|e| e.into_inner());
    let gaps = Gaps {
        #[cfg(feature = "compiler-trials")]
        preflip: preflip::watching(queue)
            .then(|| Box::new(preflip::Window::begin(&spans))),
        ..Gaps::default()
    };
    between_locked(&mut spans, late, gaps)
}

fn between_locked(spans: &mut Spans, late: u64, mut gaps: Gaps) -> Gaps {
    let mut landed = std::mem::take(&mut spans.spans);
    landed.sort_unstable_by_key(|s| s.start);
    for s in landed {
        #[cfg(feature = "compiler-trials")]
        if let Some(window) = gaps.preflip.as_deref_mut() {
            window.observe(spans, &s, late);
        }
        if spans.reach != 0 && s.start > spans.reach {
            let gap = s.start - spans.reach;
            gaps.all.add(gap);
            let had = if s.sent.submission != 0 && s.sent.submission == spans.submission {
                gaps.inside.add(gap);
                gap
            } else if s.sent.clock == 0 {
                gaps.unknown.add(gap);
                0
            } else {
                let cut = s.sent.clock.clamp(spans.reach, s.start);
                gaps.unsent.add(cut - spans.reach);
                gaps.sent.add(s.start - cut);
                let behind = usize::from(s.sent.behind & 7);
                gaps.sent_behind[behind].add(s.start - cut);
                let lead = spans.reach.saturating_sub(s.sent.clock);
                gaps.sent_lead[behind].add(lead);
                if lead < late {
                    gaps.sent_late[behind].add(s.start - cut);
                }
                s.start - cut
            };
            if had > 0 {
                match gaps.after.get_mut(spans.last.as_ref()) {
                    Some(sum) => sum.add(had),
                    None => gaps.after.entry(spans.last.as_ref().to_owned()).or_default().add(had),
                }
            }
        }
        if s.end >= spans.reach {
            (spans.reach, spans.last, spans.submission) = (s.end, s.last, s.sent.submission);
        }
    }
    gaps
}

fn dispatch_detail(setting: Option<&str>) -> bool {
    setting == Some("dispatches")
}

/// Retain the timing of smaller compute programs without adding timestamps.
/// The optional program label is user text. Only report the trailing shader
/// hash or the single bucket for dispatches without an identifiable program.
#[derive(Default)]
struct DispatchPrograms<'a>(std::collections::BTreeMap<&'a str, Sum>);

impl<'a> DispatchPrograms<'a> {
    fn add(&mut self, name: &'a str, sample: Sum) {
        let named = name
            .strip_suffix(']')
            .and_then(|s| s.rsplit_once("[compute "));
        let hash = named
            .map(|(_, id)| id)
            .or_else(|| name.strip_prefix("compute "))
            .filter(|id| id.len() == 16 && id.bytes().all(|v| v.is_ascii_hexdigit()))
            .unwrap_or("-");
        let total = self.0.entry(hash).or_default();
        total.ticks += sample.ticks;
        total.stretches += sample.stretches;
        total.longest = total.longest.max(sample.longest);
    }

    fn rows(&self, mut send: impl FnMut(usize, usize, &str)) {
        use std::fmt::Write;
        const PER_ROW: usize = 32;
        let len = self.0.len();
        let count = len.div_ceil(PER_ROW);
        let mut data = String::new();
        for (i, (hash, s)) in self.0.iter().enumerate() {
            if !data.is_empty() {
                data.push(' ');
            }
            write!(data, "{hash}:{}:{}:{}", s.ticks, s.stretches, s.longest).unwrap();
            if (i + 1) % PER_ROW == 0 || i + 1 == len {
                send(i / PER_ROW + 1, count, &data);
                data.clear();
            }
        }
    }
}

/// One bucket per timed stretch, including pipelines outside the top
/// forty. A draw includes all its stages. Times between lists are separate.
#[derive(Default)]
struct QueueWork {
    mesh: u64,
    draw: u64,
    compute: u64,
    layer: u64,
    start: u64,
    other: u64,
}

impl QueueWork {
    // Report whether this stretch belongs to the dispatch bucket.
    fn add(&mut self, name: &str, ticks: u64) -> bool {
        let bucket = if name == START {
            &mut self.start
        } else if name.starts_with("layer: ") {
            &mut self.layer
        } else if let Some(stages) = name.strip_prefix(DRAWS) {
            if stages.split(" + ").any(|s| s.starts_with("mesh ") || s.contains("[mesh ")) {
                &mut self.mesh
            } else {
                &mut self.draw
            }
        } else if name == "draws" {
            &mut self.draw
        } else if name == "dispatches" || name.starts_with("compute ") || name.contains("[compute ") {
            self.compute += ticks;
            return true;
        } else {
            &mut self.other
        };
        *bucket += ticks;
        false
    }

    fn total(&self) -> u64 {
        self.mesh + self.draw + self.compute + self.layer + self.start + self.other
    }
}

#[cfg(feature = "compiler-trials")]
type DrawTrials<'a> = std::collections::BTreeMap<
    crate::pipeline::host::variant_replay::selection::DrawKey<'a>,
    [Sum; crate::pipeline::host::variant_replay::selection::ARMS],
>;

#[cfg(feature = "compiler-trials")]
fn collect_draw_arm<'a>(trials: &mut DrawTrials<'a>, name: &'a str, sample: Sum) -> Option<&'a str> {
    use crate::pipeline::host::variant_replay::selection::{ARMS, parse_draw_arm};
    let (key, arm) = parse_draw_arm(name)?;
    let samples = trials.entry(key).or_insert([Sum::default(); ARMS]);
    samples[arm] = sample;
    // Keep the ordinary last-stage aggregation independent of PSO and arm.
    Some(name.split_once(" + ")?.1.split_once(" pso ")?.0)
}

#[cfg(feature = "compiler-trials")]
type DrawGroups<'a> = std::collections::BTreeMap<
    crate::pipeline::host::variant_replay::selection::DrawKey<'a>,
    [u64; crate::pipeline::host::variant_replay::selection::ARMS],
>;

#[cfg(feature = "compiler-trials")]
fn draw_groups(
    sums: &std::collections::HashMap<String, Sum>,
    mut observed: Option<Box<DrawObservations>>,
) -> (u64, DrawGroups<'_>) {
    use crate::pipeline::host::variant_replay::selection::{ARMS, parse_draw_arm};
    let mut groups = DrawGroups::new();
    let mut residual = 0;
    for (name, ticks) in sums {
        let Some((key, arm)) = parse_draw_arm(name) else { continue };
        let (count, work) = observed.as_mut()
            .and_then(|o| o.by_name.remove(name.as_str())).unwrap_or_default();
        // Absolute per-arm error. Extra and missing commands never cancel.
        residual += count.abs_diff(ticks.stretches);
        groups.entry(key).or_insert([0; ARMS])[arm] = work;
    }
    // Recorded but missing even a single matching timing row.
    residual += observed.map_or(0, |o| o.commands());
    (residual, groups)
}

#[cfg(feature = "compiler-trials")]
type ComputeGroups<'a> = std::collections::BTreeMap<
    &'a str, [u64; crate::pipeline::host::variant_replay::selection::ARMS],
>;

#[cfg(feature = "compiler-trials")]
fn valid_compute_sample(name: &str, groups: u32) -> bool {
    groups != 0 && crate::pipeline::host::variant_replay::selection::parse_arm(name).is_some()
}

/// Read-back and clock failures bypass reconciliation. An arm without
/// metadata still invalidates the run. Count paired commands just once.
#[cfg(feature = "compiler-trials")]
fn unread_commands<'a>(recorded: u64, late: bool, tags: impl Iterator<Item = (&'a str, u64)>) -> u64 {
    if !late {
        return recorded;
    }
    recorded.max(tags.filter(|(name, _)| name.starts_with("compute ") && name.contains(" trial "))
        .map(|(_, n)| n).sum())
}

#[cfg(feature = "compiler-trials")]
fn unread_trial<'a>(recorded: u64, tags: impl Iterator<Item = (&'a str, u64)>) -> u64 {
    unread_commands(
        recorded,
        crate::draw::bias::timing() || trial_plan::recording_commands(),
        tags,
    )
}

/// Legacy late-only runs require command records on every compute trial.
#[cfg(feature = "compiler-trials")]
fn take_compute_groups<'a>(
    sums: &'a std::collections::HashMap<String, Sum>,
    observed: &mut Option<Box<DrawObservations>>,
) -> (u64, ComputeGroups<'a>) {
    take_compute_groups_for(sums, observed, |_| true)
}

/// Every joint compute arm is a single logical direct or witnessed indirect dispatch.
/// Leave mesh records for independent reconciliation and reject orphan tags.
#[cfg(feature = "compiler-trials")]
fn take_compute_groups_for<'a>(
    sums: &'a std::collections::HashMap<String, Sum>,
    observed: &mut Option<Box<DrawObservations>>,
    guarded: impl Fn(&str) -> bool,
) -> (u64, ComputeGroups<'a>) {
    use crate::pipeline::host::variant_replay::selection::{ARMS, parse_arm, parse_draw_arm};
    let mut rows = ComputeGroups::new();
    let mut residual = 0;
    for (name, s) in sums {
        let Some((hash, arm)) = parse_arm(name) else {
            if name.starts_with("compute ") && name.contains(" trial ") {
                let count = observed.as_mut().and_then(|o| o.by_name.remove(name.as_str())).map_or(0, |v| v.0);
                residual += count.max(s.stretches);
            }
            continue;
        };
        if !guarded(hash) {
            let count = observed
                .as_mut()
                .and_then(|o| o.by_name.remove(name.as_str()))
                .map_or(0, |v| v.0);
            residual += count.max(s.stretches).max(1);
            continue;
        }
        let (commands, groups) = observed.as_mut()
            .and_then(|o| o.by_name.remove(name.as_str())).unwrap_or_default();
        residual += commands.abs_diff(s.stretches);
        rows.entry(hash).or_insert([0; ARMS])[arm] = groups;
    }
    if let Some(remaining) = observed {
        remaining.by_name.retain(|name, (commands, _)| {
            if parse_draw_arm(name).is_some() {
                return true;
            }
            // No matching timestamp label, including malformed tags.
            residual += *commands;
            false
        });
        if remaining.by_name.is_empty() {
            *observed = None;
        }
    }
    (residual, rows)
}

#[cfg(feature = "compiler-trials")]
fn draw_group_row(groups: &[u64]) -> String {
    use std::fmt::Write;
    let mut row = String::new();
    for count in groups {
        let _ = write!(row, " {count}");
    }
    row
}

#[cfg(feature = "compiler-trials")]
fn draw_row(samples: &[Sum]) -> String {
    use std::fmt::Write;
    let mut row = String::new();
    for s in samples {
        let _ = write!(row, " {}:{}:{}", s.ticks, s.stretches, s.longest);
    }
    row
}

/// With `LARP_CARD_TIMES`, behind the frame line: the card's time since
/// the last report by what ran, over the frames presented since. Per queue the sum of all
/// stretches a frame and the marks full lists did not take; then the
/// heaviest forty kinds of both queues with their milliseconds a frame,
/// stretches a frame and longest stretch, the time between lists
/// ([`between`]) among them but not in the queue's sum (all of it, its
/// parts, what the lists' read-backs took by those measured, and on the
/// graphics queue the three heaviest kinds of work that the time a list
/// was the queue's and not begun followed); then the draws
/// summed over all pipelines by the program of their last stage, the
/// heaviest thirty.
pub(crate) fn report() {
    #[cfg(feature = "compiler-trials")]
    crate::draw::bias::report();
    #[cfg(feature = "compiler-trials")]
    crate::draw::tile_shapes::report();
    if !times() {
        return;
    }
    #[cfg(feature = "compiler-trials")]
    trial_plan::report_issued();
    crate::draw::report_scene_viewport();
    let presented = FRAMES.swap(0, Ordering::Relaxed);
    let frames = presented.max(1) as f64;
    let mut all: Vec<(f64, f64, f64, String)> = Vec::new();
    let mut queues = [(0.0, 0); 2];
    #[cfg(feature = "compiler-trials")]
    let mut roll = trial_plan::recording_commands().then(dispatchroll::Window::default);
    #[cfg(feature = "compiler-trials")]
    let mut queue_evidence =
        crate::joint::queue_work().then_some(([(0u64, 0u64, 0u64); 2], None::<u64>));
    // The draws again by the program of their last stage: one pixel
    // program is in many pipelines, each too light for the forty.
    let mut last_stage: std::collections::HashMap<String, f64> = Default::default();
    // Per queue, by the waits put on it: how its submissions stood.
    let mut stood: Vec<String> = Vec::new();
    for queue in 0..2 {
        let hz = crate::host::host().and_then(|h| h.queue_clock(queue)).map(|(_, hz)| hz).filter(|&hz| hz != 0);
        #[cfg(feature = "compiler-trials")]
        if let Some((rows, _)) = &mut queue_evidence {
            rows[queue].0 = hz.unwrap_or(0);
        }
        let gaps = between(queue, hz.map_or(0, |hz| hz * SENT_LATE_MS / 1000));
        #[cfg(feature = "compiler-trials")]
        if let Some(w) = &gaps.preflip {
            w.publish(&gaps, hz, presented, queue);
        }
        let Some(window) = SUMS[queue].lock().unwrap_or_else(|e| e.into_inner()).take() else {
            continue;
        };
        #[cfg(feature = "compiler-trials")]
        let mut dispatch = roll.as_mut().map(|r| r.queue(queue, hz));
        let Some(hz) = hz else {
            #[cfg(feature = "compiler-trials")]
            if let Some(padding) = &window.padding {
                miss_draws(padding.commands(), "padding watch queue clock unavailable");
            }
            #[cfg(feature = "compiler-trials")]
            {
                let recorded = window.draws.as_ref().map_or(0, |d| d.commands());
                let tags = window.sums.iter().map(|(name, s)| (name.as_str(), s.stretches));
                miss_draws(unread_trial(recorded, tags), "queue clock unavailable");
            }
            continue;
        };
        let sums = window.sums;
        #[cfg(feature = "compiler-trials")]
        if crate::draw::padding::enabled() {
            // The normal per-queue map independently accounts for every
            // marker, including any orphan for which metadata was lost.
            let empty = crate::draw::padding::Window::default();
            let watch = window.padding.as_deref().unwrap_or(&empty);
            if presented == 0 && watch.commands() != 0 {
                miss_draws(watch.commands(), "padding watch no presented frames");
            } else {
                watch.publish(queue, hz, frames, |label| sums.get(label)
                    .map_or((0, 0, 0), |s| (s.stretches, s.ticks, s.longest)));
            }
        }
        #[cfg(feature = "compiler-trials")]
        crate::rt::instance_times::report(
            queue, hz, frames,
            sums.get(crate::rt::instance_times::ZONE).map(|s| (s.ticks, s.stretches, s.longest)),
            sums.get(crate::rt::instance_times::AFTER).map_or(0, |s| s.stretches),
        );
        let ms = |ticks: u64| ticks as f64 * 1e3 / hz as f64;
        let mut work = QueueWork::default();
        let mut detail = dispatch_detail(std::env::var("LARP_CARD_TIMES").ok().as_deref())
            .then(DispatchPrograms::default);
        let tag = ["", " (compute queue)"][queue];
        #[cfg(feature = "compiler-trials")]
        let mut trials = std::collections::BTreeMap::new();
        #[cfg(feature = "compiler-trials")]
        let mut draw_trials = DrawTrials::new();
        for (name, s) in &sums {
            #[cfg(feature = "compiler-trials")]
            if let Some((hash, arm)) = crate::pipeline::host::variant_replay::selection::parse_arm(name) {
                let sample = trials.entry(hash).or_insert([Sum::default(); crate::pipeline::host::variant_replay::selection::ARMS]);
                sample[arm] = *s;
            }
            if work.add(name, s.ticks) {
                if let Some(programs) = &mut detail {
                    programs.add(name, *s);
                }
                #[cfg(feature = "compiler-trials")]
                if let Some(q) = dispatch.as_deref_mut() {
                    q.add(name, *s);
                }
            }
            #[cfg(feature = "replay")]
            if matches!(name.as_str(), "aa-A" | "aa-B" | "ab-A" | "ab-B") {
                tracing::info!(arm = name.as_str(), queue, hz, ticks = s.ticks, samples = s.stretches, "live RCAS dispatch timing");
            }
            if let Some(programs) = name.strip_prefix(DRAWS) {
                let last = programs.rsplit(" + ").next().unwrap_or(programs);
                #[cfg(feature = "compiler-trials")]
                let last = collect_draw_arm(&mut draw_trials, name, *s).unwrap_or(last);
                *last_stage.entry(last.to_owned()).or_default() += ms(s.ticks) / frames;
            }
        }
        #[cfg(feature = "compiler-trials")]
        if let Some(observed) = window.draws.as_ref() {
            observed.indirect.report(queue,hz,frames,false);
            observed.direct.report(queue,hz,frames,true);
            if let Some(exports) = observed.exports.as_deref() {
                exports.report(queue, hz, presented, false);
            }
            if let Some(exports) = observed.indirect_exports.as_deref() {
                exports.report(queue, hz, presented, true);
            }
        }
        #[cfg(feature = "compiler-trials")]
        let mut observed = window.draws;
        #[cfg(feature = "compiler-trials")]
        let legacy_late = crate::draw::bias::timing();
        #[cfg(feature = "compiler-trials")]
        let compute_groups = if legacy_late || trial_plan::recording_commands() {
            let (residual, groups) = if legacy_late {
                take_compute_groups(&sums, &mut observed)
            } else {
                take_compute_groups_for(&sums, &mut observed, trial_plan::tracked_program)
            };
            if residual != 0 {
                tracing::warn!(queue, residual, "compiler trial missed commands: per-arm count mismatch");
                miss_draws(residual, "per-arm count mismatch");
            }
            Some(groups)
        } else {
            None
        };
        #[cfg(feature = "compiler-trials")]
        if !draw_trials.is_empty() || observed.is_some() {
            let (residual, groups) = draw_groups(&sums, observed);
            if residual != 0 {
                tracing::warn!(queue, residual, "draw trial missed commands: per-arm count mismatch");
                miss_draws(residual, "per-arm count mismatch");
            }
            for ((mesh, pixel, pso, path), arms) in draw_trials {
                let row = draw_row(&arms);
                tracing::info!("draw trial cost queue {queue} hz {hz} frames {frames:.0} mesh {mesh} pixel {pixel} pso {pso} path {path}{row}");
                if path == "direct" || trial_plan::exports()
                    .is_some_and(|request| request.witnessed((mesh, pixel, pso, path)))
                {
                    if let Some(counts) = groups.get(&(mesh, pixel, pso, path)) {
                        let row = draw_group_row(counts);
                        tracing::info!("draw trial groups queue {queue} hz {hz} frames {frames:.0} mesh {mesh} pixel {pixel} pso {pso} path {path}{row}");
                    } else {
                        miss_draws(arms.iter().map(|s| s.stretches).sum(), "missing group row");
                    }
                }
            }
        }

        #[cfg(feature = "compiler-trials")]
        for (hash, arms) in trials {
            let mut row = String::new();
            for s in arms {
                use std::fmt::Write;
                let _ = write!(row, " {}:{}:{}", s.ticks, s.stretches, s.longest);
            }
            tracing::info!("compiler trial cost queue {queue} hz {hz} frames {frames:.0} program {hash}{row}");
            if let Some(groups) = &compute_groups && (legacy_late || trial_plan::tracked_program(hash)) {
                if let Some(counts) = groups.get(hash) {
                    let row = draw_group_row(counts);
                    tracing::info!("compiler trial groups queue {queue} hz {hz} frames {frames:.0} program {hash}{row}");
                } else {
                    miss_draws(arms.iter().map(|s| s.stretches).sum(), "missing compute group row");
                }
            }
        }
        #[cfg(feature = "compiler-trials")]
        if let Some(q) = dispatch {
            q.check(work.compute);
        }
        if let Some(programs) = detail {
            programs.rows(|part, parts, data| {
                tracing::info!(
                    "card dispatch ticks queue {queue} frequency {hz} frames {frames:.0} total {} part {part}/{parts} {data}",
                    work.compute
                );
            });
        }
        let per_frame = |ticks| ms(ticks) / frames;
        queues[queue] = (per_frame(work.total()), sums.len());
        #[cfg(feature = "compiler-trials")]
        if let Some((rows, _)) = &mut queue_evidence {
            rows[queue].1 = work.total();
            rows[queue].2 = work.compute;
        }
        tracing::info!(
            "card work (LARP_CARD_TIMES) queue {queue} over {frames:.0} frames, ms/frame excluding gaps: \
             mesh draws {:.4}, other draws {:.4}, dispatches {:.4}, layer {:.4}, list starts {:.4}, other {:.4}",
            per_frame(work.mesh), per_frame(work.draw), per_frame(work.compute),
            per_frame(work.layer), per_frame(work.start), per_frame(work.other)
        );
        all.extend(
            sums.into_iter()
                .map(|(name, s)| (ms(s.ticks) / frames, s.stretches as f64 / frames, ms(s.longest), format!("{name}{tag}"))),
        );
        let mut gap = |s: Sum, name: String| {
            if s.stretches > 0 {
                all.push((ms(s.ticks) / frames, s.stretches as f64 / frames, ms(s.longest), name));
            }
        };
        gap(gaps.all, format!("{BETWEEN}{tag}"));
        gap(gaps.inside, format!("{BETWEEN}: lists of one submission{tag}"));
        gap(gaps.unsent, format!("{BETWEEN}: a submission not yet sent{tag}"));
        gap(gaps.sent, format!("{BETWEEN}: a submission sent and not begun{tag}"));
        for (behind, s) in gaps.sent_behind.into_iter().enumerate() {
            if s.stretches > 0 {
                let (late, lead) = (gaps.sent_late[behind], gaps.sent_lead[behind]);
                stood.push(format!(
                    "{}{tag} {:.3} ms in {:.1} stretches, of them {:.3} ms in {:.1} before a submission sent under \
                     {SENT_LATE_MS} ms before the list ahead of it ended or after; {:.1} were sent before that, by {:.2} \
                     ms on average and {:.2} at most",
                    behind_name(behind as u8),
                    ms(s.ticks) / frames,
                    s.stretches as f64 / frames,
                    ms(late.ticks) / frames,
                    late.stretches as f64 / frames,
                    lead.stretches as f64 / frames,
                    ms(lead.ticks) / lead.stretches.max(1) as f64,
                    ms(lead.longest),
                ));
            }
            gap(s, format!("{BETWEEN}: a submission sent and not begun, {}{tag}", behind_name(behind as u8)));
        }
        gap(gaps.unknown, format!("{BETWEEN}: when a submission was sent not read{tag}"));
        // What the read-backs of all the lists took, by those measured.
        let mut read = std::mem::take(&mut *READ_BACKS[queue].lock().unwrap_or_else(|e| e.into_inner()));
        (read.ticks, read.stretches) = (read.ticks * PROBE_EVERY, read.stretches * PROBE_EVERY);
        gap(read, format!("{BETWEEN}: the lists' read-backs of their timestamps, by one in {PROBE_EVERY} measured{tag}"));
        if queue == crate::queues::GRAPHICS {
            let mut after: Vec<(String, Sum)> = gaps.after.into_iter().collect();
            after.sort_by_key(|(_, s)| std::cmp::Reverse(s.ticks));
            for (name, s) in after.into_iter().take(3) {
                gap(s, format!("{BETWEEN}: a list the queue had and not begun, after {name}"));
            }
        }
    }
    #[cfg(feature = "compiler-trials")]
    crate::draw::padding::coverage();
    all.sort_by(|a, b| b.0.total_cmp(&a.0));
    #[cfg(feature = "compiler-trials")]
    {
        let missed = DRAW_MISSES.swap(0, Ordering::Relaxed);
        if let Some(r) = &mut roll {
            r.missed = missed;
        }
        if missed != 0 {
            if crate::draw::bias::timing() {
                tracing::warn!(missed, "compiler trial missed commands: exact interval total");
            } else {
                tracing::warn!(missed, "draw trial missed commands: exact interval total");
            }
        }
    }

    let heaviest: Vec<String> =
        all.iter().take(40).map(|(ms, n, longest, name)| format!("{name} {ms:.3} ({n:.1}, {longest:.3})")).collect();
    let mut last_stage: Vec<(String, f64)> = last_stage.into_iter().collect();
    last_stage.sort_by(|a, b| b.1.total_cmp(&a.1));
    let draws: Vec<String> = last_stage.iter().take(30).map(|(name, ms)| format!("{name} {ms:.3}")).collect();
    tracing::info!(
        "the card's time by what ran (LARP_CARD_TIMES), per frame over {frames:.0} frames: graphics queue {:.2} ms in {} kinds, compute \
         queue {:.2} ms in {} kinds, {:.1} marks not taken (list full); the heaviest as ms a frame (stretches a \
         frame, the longest stretch in ms): {}; the draws of all pipelines by their last stage's program (the pixel \
         program where there is one), the heaviest thirty of {} as ms a frame: {}",
        queues[0].0,
        queues[0].1,
        queues[1].0,
        queues[1].1,
        {
            let missed = FULL.swap(0, Ordering::Relaxed);
            #[cfg(feature = "compiler-trials")]
            if let Some(r) = &mut roll {
                r.dropped = Some(missed);
            }
            // A rounded per-frame rate of 0.0 may hide a nonzero loss.
            #[cfg(feature = "compiler-trials")]
            if missed != 0 && crate::joint::rendering() {
                tracing::warn!(missed, "joint trial missed commands");
            }
            #[cfg(feature = "compiler-trials")]
            if let Some((_, count)) = &mut queue_evidence {
                *count = Some(missed);
            }
            #[cfg(feature = "compiler-trials")]
            if missed != 0 && preflip::watching(crate::queues::GRAPHICS) {
                tracing::warn!(missed, "preflip gap incomplete markers");
            }
            #[cfg(feature = "compiler-trials")]
            if missed > 0 && crate::rt::instance_times::enabled() {
                tracing::info!(missed, "RT instance timing with incomplete marks");
            }
            missed as f64 / frames
        },
        heaviest.join("; "),
        last_stage.len(),
        draws.join("; ")
    );
    #[cfg(feature = "compiler-trials")]
    if let Some(([(gh, gt, gd), (ch, ct, cd)], Some(dropped))) = queue_evidence {
        // These are queue-local timestamps. They do not measure simultaneous execution.
        tracing::info!(
            "joint queue work v1 frames={presented} g_hz={gh} g_ticks={gt} g_dispatch={gd} \
             c_hz={ch} c_ticks={ct} c_dispatch={cd} dropped={dropped}"
        );
    }
    #[cfg(feature = "compiler-trials")]
    if let Some(roll) = roll {
        roll.publish(presented);
    }
    crate::framewaits::report(frames);
    crate::tablefill::report(frames);
    crate::descriptor::stage::ways::report(frames);
    if !stood.is_empty() {
        tracing::info!(
            "the time submissions stood sent and not begun (LARP_CARD_TIMES), per frame over {frames:.0} frames, by the \
             waits put on their queue ahead of them: {}",
            stood.join("; ")
        );
    }
}

/// What the name of a graphics pipeline's work starts with ([`pipeline`];
/// [`report`] finds the draws by it).
const DRAWS: &str = "draws: ";

/// Build a single permanent label per pipeline. Look up borrowed hashes
/// and append directly, without a temporary vector or per-stage strings.
pub(crate) fn pipeline(p: &crate::pipeline::host::HostPipeline) -> Cow<'static, str> {
    Cow::Borrowed(p.card_name.get_or_init(|| {
        if p.stages.is_empty() {
            return if p.compute { "dispatches" } else { "draws" };
        }
        let names = program_names();
        let timed = times();
        let mut text = String::with_capacity(DRAWS.len() + 32 * p.stages.len());
        if !p.compute {
            text.push_str(DRAWS);
        }
        for (i, s) in p.stages.iter().enumerate() {
            if i != 0 {
                text.push_str(" + ");
            }
            append_program(&mut text, names, s.shader.stage, &s.shader.hash, timed);
        }
        Box::leak(text.into_boxed_str())
    }))
}

type ProgramNames = std::collections::HashMap<String, String>;

/// Read hash<TAB>name pairs once, keeping the last nonempty name for each hash.
fn program_names() -> &'static ProgramNames {
    static NAMES: OnceLock<ProgramNames> = OnceLock::new();
    NAMES.get_or_init(|| {
        let text = std::env::var_os("LARP_SHADER_NAMES").and_then(|path| std::fs::read_to_string(path).ok());
        text.iter()
            .flat_map(|t| t.lines())
            .filter_map(|line| {
                let mut columns = line.split('\t');
                let (hash, name) = (columns.next()?, columns.next()?);
                (!name.is_empty()).then(|| (hash.to_owned(), name.to_owned()))
            })
            .collect()
    })
}

/// With timing enabled the sums need the stage and hash even for a named program.
fn append_program(text: &mut String, names: &ProgramNames, stage: &str, hash: &str, timed: bool) {
    use std::fmt::Write;
    match names.get(hash) {
        Some(name) if timed => write!(text, "{name} [{stage} {hash}]").unwrap(),
        Some(name) => text.push_str(name),
        None => write!(text, "{stage} {hash}").unwrap(),
    }
}

// An observer of the same landed spans as the existing queue gap report.
// Reuse GPU list markers and correlate clocks without changing deadlines or commands.
#[cfg(feature = "compiler-trials")]
pub(crate) mod hold_overlap;

#[cfg(feature = "compiler-trials")]
mod preflip {
    use super::{Gaps, Span, Spans, WAIT_COPY};
    use std::sync::OnceLock;

    const FLAG: &str = "VODKA_TEST_PREFLIP_GAP";
    // Sole label of the layer list enclosing the direct present copy in Host::present.
    const PRESENT: &str = "layer: the present's copy";

    const REQUIRED: [(&str, &str); 8] = [
        (FLAG, "1"),
        ("VODKA_TEST_FOLLOW_PRIMARY", "1"),
        ("LARP_CARD_TIMES", "1"),
        ("LARP_NO_MODS", "1"),
        ("LARP_WINDOW_MEMORY", "0"),
        ("LARP_EVIDENCE_TELEMETRY", "1"),
        ("LARP_RESOLUTION", "3440x1440"),
        ("LARP_RT", "hardware"),
    ];

    const EXCLUDE: &[&str] = &[
        "LARP_LOG_FRAME_INTERVALS",
        "LARP_RECORD",
        "LARP_CAPTURE_FRAMES",
        "LARP_CAPTURE_SCENE",
        "LARP_SHADER_PROFILES",
        "LARP_CARD_CLOCK",
        "LARP_ONE_QUEUE",
        "LARP_ASYNC_COMPUTE",
        "LARP_NATIVE_ASYNC_RECORDING",
        "LARP_SUBRENDER_WORKERS",
        "LARP_REFLEX_OVERLAP",
        "LARP_REFLEX_CPU_SLEEP",
        "LARP_PRESENT_GATE",
        "LARP_FRAME_WAITABLE_TIMER",
        "LARP_FRAME_PACING",
        "LARP_SUBMIT_AHEAD",
        "VODKA_SCOPED_BARRIERS",
    ];

    fn other_trial(name: &str) -> bool {
        let name = name.to_ascii_uppercase();
        name.starts_with("VODKA_TEST_") && name != FLAG && name != "VODKA_TEST_FOLLOW_PRIMARY"
    }

    fn authorized(
        host: bool,
        mixed: bool,
        variable: impl Fn(&str) -> Option<std::ffi::OsString>,
    ) -> bool {
        host && !mixed
            && REQUIRED
                .into_iter()
                .all(|(k, v)| variable(k).is_some_and(|s| s == v))
            && EXCLUDE.iter().all(|k| variable(k).is_none())
    }

    // The local diagnostic is a separate, explicitly requested observation.
    // It cannot arm the renderer or alter the stock preflip trial policy.
    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    fn local_trace(
        profiling: bool, rendering: bool, clean: bool,
        variable: impl Fn(&str) -> Option<std::ffi::OsString>,
    ) -> bool {
        profiling && rendering && clean
            && variable("LARP_LOCAL_QUEUE_TRACE").is_some_and(|s| s == "1")
            && REQUIRED[2..].iter().all(|&(k, v)| variable(k).is_some_and(|s| s == v))
            && EXCLUDE.iter().all(|k| variable(k).is_none())
            && ["LARP_LOG_HITCH_DETAIL", "LARP_HITCH_MS", "LARP_LOG_TRIAL_COUNTS"]
                .iter().all(|k| variable(k).is_none())
    }

    pub(super) fn watching(queue: usize) -> bool {
        #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
        if crate::local_performance::combined::profiling() {
            static LOCAL: OnceLock<bool> = OnceLock::new();
            return *LOCAL.get_or_init(|| {
                let clean = !cfg!(feature = "diagnostics") && !larp_tracy::ON
                    && crate::vendor::selected() && !crate::gamedisplay::memory_enabled()
                    && !crate::rrraw::configured() && !crate::rrraw::armed()
                    && !std::env::vars_os().any(|(key, _)| key.to_string_lossy().to_ascii_uppercase().starts_with("VODKA_TEST_"));
                local_trace(true, crate::joint::rendering(), clean, |k| std::env::var_os(k))
            }) && matches!(queue, crate::queues::GRAPHICS | crate::queues::COMPUTE);
        }
        queue == crate::queues::GRAPHICS && enabled()
    }

    pub(super) fn enabled() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| {
            if std::env::var_os(FLAG).is_none() {
                return false;
            }
            let host = !cfg!(feature = "diagnostics")
                && !larp_tracy::ON
                && crate::vendor::selected()
                && !crate::gamedisplay::memory_enabled()
                && !crate::rrraw::configured()
                && !crate::rrraw::armed();
            let mixed = std::env::vars_os().any(|(name, _)| other_trial(&name.to_string_lossy()));
            authorized(host, mixed, |k| std::env::var_os(k))
        })
    }

    // The first number is the number of positive gaps. In ticks, every
    // detail after total belongs to exactly one of the five partitions.
    // Only *pure* WAIT_COPY sends below the stock late threshold are
    // reported separately. It is adjacency to a wait, not DMA duration.
    #[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
    struct Row {
        gaps: u64,
        total: u64,
        unsent: u64,
        late_copy: u64,
        sent_rest: u64,
        inside: u64,
        unknown: u64,
    }

    impl Row {
        fn fields(self) -> [u64; 7] {
            [
                self.gaps,
                self.total,
                self.unsent,
                self.late_copy,
                self.sent_rest,
                self.inside,
                self.unknown,
            ]
        }

        fn valid(self) -> bool {
            self.fields()[2..]
                .iter()
                .map(|&x| u128::from(x))
                .sum::<u128>()
                == u128::from(self.total)
        }
    }

    impl std::fmt::Display for Row {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let [n, all, unsent, late, sent, inside, unknown] = self.fields();
            write!(f, "{n}:{all}:{unsent}:{late}:{sent}:{inside}:{unknown}")
        }
    }

    // A gap belongs to the window in which its *next* span lands. An
    // empty window carries its incoming endpoint. An initial window never
    // fabricates a leading gap. No window charges unobserved time at its end.
    #[derive(Default)]
    pub(super) struct Window {
        begin: u64,
        end: u64,
        incoming: u8,
        outgoing: u8,
        spans: u64,
        presents: u64,
        covered: u64,
        overlaps: u64,
        clock_after: u64,
        faults: u64,
        rows: [Row; 4],
        previous_start: u64,
        previous_copy: bool,
        edges: super::hold_overlap::Edges,
    }

    fn kind(tick: u64, name: &str) -> u8 {
        if tick == 0 {
            0
        } else if name == PRESENT {
            2
        } else {
            1
        }
    }

    impl Window {
        pub(super) fn begin(spans: &Spans) -> Self {
            let incoming = kind(spans.reach, &spans.last);
            Self {
                begin: spans.reach,
                end: spans.reach,
                incoming,
                outgoing: incoming,
                ..Self::default()
            }
        }

        pub(super) fn observe(&mut self, spans: &Spans, s: &Span, late: u64) {
            let at_present = s.last.as_ref() == PRESENT;
            let from_present = spans.last.as_ref() == PRESENT;
            let reach = spans.reach;
            if s.start == 0
                || s.end < s.start
                || reach != self.end
                || kind(reach, &spans.last) != self.outgoing
                || (self.spans == 0 && s.start < reach)
                || (self.spans != 0 && s.start < self.previous_start)
                || (self.spans != 0
                    && s.start == self.previous_start
                    && self.previous_copy != at_present)
                || (s.end == reach && from_present != at_present)
            {
                // Bad, reordered or ambiguous boundary. Do not count an
                // observation as usable just because the durations add up.
                self.faults += 1;
            }
            if self.spans == 0 && reach == 0 {
                self.begin = s.start;
            }
            self.spans += 1;
            self.presents += u64::from(at_present);
            self.previous_start = s.start;
            self.previous_copy = at_present;
            self.overlaps += u64::from(s.start < reach);
            self.covered += s.end.saturating_sub(s.start.max(reach));
            if s.end >= reach {
                self.end = s.end;
                self.outgoing = kind(s.end, &s.last);
            }
            if reach == 0 || s.start <= reach {
                return;
            }
            let gap = s.start - reach;
            let mut edge = reach;
            // Neither, just before, just after, or between two present
            // copies. A pair of consecutive present copies is counted once.
            let row = &mut self.rows[2 * usize::from(from_present) + usize::from(at_present)];
            row.gaps += 1;
            row.total += gap;
            if s.sent.submission != 0 && s.sent.submission == spans.submission {
                row.inside += gap;
            } else if s.sent.clock == 0 {
                row.unknown += gap;
            } else {
                self.clock_after += u64::from(s.sent.clock > s.start);
                let cut = s.sent.clock.clamp(reach, s.start);
                row.unsent += cut - reach;
                edge = cut;
                let sent = s.start - cut;
                if s.sent.behind == WAIT_COPY && reach.saturating_sub(s.sent.clock) < late {
                    row.late_copy += sent;
                } else {
                    row.sent_rest += sent;
                }
            }
            self.edges.gap(reach, edge, s.start);
        }

        fn agrees(&self, g: &Gaps) -> bool {
            let late = g.sent_late[usize::from(WAIT_COPY)].ticks;
            if late > g.sent.ticks || self.faults != 0 || !self.rows.iter().all(|r| r.valid()) {
                return false;
            }
            let expected = [
                g.all.stretches,
                g.all.ticks,
                g.unsent.ticks,
                late,
                g.sent.ticks - late,
                g.inside.ticks,
                g.unknown.ticks,
            ];
            expected.into_iter().enumerate().all(|(i, v)| {
                self.rows
                    .iter()
                    .map(|r| u128::from(r.fields()[i]))
                    .sum::<u128>()
                    == u128::from(v)
            }) && self
                .begin
                .checked_add(self.covered)
                .and_then(|n| n.checked_add(g.all.ticks))
                == Some(self.end)
        }

        pub(super) fn publish(&self, g: &Gaps, hz: Option<u64>, frames: u64, queue: usize) {
            let hz = hz.unwrap_or(0);
            let complete = self.agrees(g)
                && hz > 0
                && frames > 0
                && self.spans != 0
                && self.clock_after == 0
                && g.unknown.ticks == 0;
            if queue != crate::queues::GRAPHICS {
                #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
                if queue == crate::queues::COMPUTE {
                    self.edges.publish_compute(
                        self.begin, self.end, hz, frames, complete && self.presents == 0,
                        (g.all.ticks, g.unsent.ticks), self.covered,
                    );
                }
                return;
            }
            let good = complete && self.presents != 0;
            let [other, before, after, both] = self.rows;
            let late = g.sent_late[usize::from(WAIT_COPY)].ticks;
            let raw = Row {
                gaps: g.all.stretches,
                total: g.all.ticks,
                unsent: g.unsent.ticks,
                late_copy: late,
                sent_rest: g.sent.ticks.saturating_sub(late),
                inside: g.inside.ticks,
                unknown: g.unknown.ticks,
            };
            tracing::info!(
                "preflip gap v1 frames={frames} hz={hz} ok={} begin={} end={} incoming={} outgoing={} \
                 spans={} presents={} covered={} overlaps={} clock_after={} faults={} before={before} after={after} \
                 both={both} other={other} raw={raw}",
                u8::from(good),
                self.begin,
                self.end,
                self.incoming,
                self.outgoing,
                self.spans,
                self.presents,
                self.covered,
                self.overlaps,
                self.clock_after,
                self.faults
            );
            self.edges.publish(
                self.begin, self.end, hz, frames, good,
                (g.all.ticks, g.unsent.ticks),
            );
        }
    }

    #[cfg(test)]
    mod tests {
        use super::super::{Sending, WAIT_OTHER, between_locked};
        use super::*;
        use std::borrow::Cow;

        fn spans() -> Spans {
            Spans {
                spans: Vec::new(),
                reach: 0,
                last: Cow::Borrowed(""),
                submission: 0,
            }
        }

        fn span(
            start: u64,
            end: u64,
            submission: u64,
            clock: u64,
            behind: u8,
            present: bool,
        ) -> Span {
            Span {
                start,
                end,
                sent: Sending {
                    submission,
                    clock,
                    behind,
                },
                last: Cow::Borrowed(if present { PRESENT } else { "ordinary" }),
            }
        }

        fn measured(s: &mut Spans, items: Vec<Span>) -> Gaps {
            assert!(s.spans.is_empty());
            s.spans = items;
            let g = Gaps {
                preflip: Some(Box::new(Window::begin(s))),
                ..Gaps::default()
            };
            between_locked(s, 10, g)
        }

        #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
        #[test]
        fn preflip_local_trace_requires_private_unscored_native_profile() {
            let values = |key: &str| {
                if key == "LARP_LOCAL_QUEUE_TRACE" {
                    return Some("1".into());
                }
                REQUIRED[2..].iter().find(|&&(k, _)| k == key)
                    .map(|&(_, v)| std::ffi::OsString::from(v))
            };
            assert!(local_trace(true, true, true, values));
            for (p, r, c) in [(false, true, true), (true, false, true), (true, true, false)] {
                assert!(!local_trace(p, r, c, values));
            }
            for key in REQUIRED[2..].iter().map(|v| v.0).chain(["LARP_LOCAL_QUEUE_TRACE"]) {
                assert!(!local_trace(true, true, true, |k| if k == key { None } else { values(k) }));
                assert!(!local_trace(true, true, true, |k| if k == key { Some("bad".into()) } else { values(k) }));
            }
            for &key in EXCLUDE.iter().chain(&["LARP_LOG_HITCH_DETAIL", "LARP_HITCH_MS", "LARP_LOG_TRIAL_COUNTS"]) {
                assert!(!local_trace(true, true, true, |k| if k == key { Some("0".into()) } else { values(k) }));
            }
        }

        #[test]
        fn preflip_requires_the_isolated_profile_and_exact_flag() {
            let good = |name: &str| {
                REQUIRED
                    .into_iter()
                    .find(|&(k, _)| k == name)
                    .map(|(_, v)| std::ffi::OsString::from(v))
            };
            assert!(authorized(true, false, good));
            assert!(!authorized(false, false, good));
            assert!(!authorized(true, true, good));
            for (key, _) in REQUIRED {
                assert!(!authorized(true, false, |n| if n == key {
                    None
                } else {
                    good(n)
                }));
                assert!(!authorized(true, false, |n| if n == key {
                    Some("invalid".into())
                } else {
                    good(n)
                }));
            }
            for &key in EXCLUDE {
                assert!(!authorized(true, false, |n| if n == key {
                    Some("0".into())
                } else {
                    good(n)
                }));
            }
            assert!(other_trial("vodka_test_padding_watch"));
            assert!(!other_trial("VODKA_TEST_PREFLIP_GAP"));
            assert!(!other_trial("vodka_test_follow_primary"));
            assert!(!other_trial("LARP_CARD_TIMES"));
        }

        #[test]
        fn preflip_partitions_positive_gaps_in_timestamp_order() {
            let mut s = spans();
            let g = measured(
                &mut s,
                vec![
                    span(220, 240, 4, 185, WAIT_COPY | WAIT_OTHER, false),
                    span(100, 120, 1, 50, 0, false),
                    span(250, 255, 4, 0, WAIT_COPY, false),
                    span(150, 160, 2, 140, WAIT_COPY, true),
                    span(180, 190, 3, 150, WAIT_COPY, true),
                    span(265, 280, 5, 0, 0, false),
                ],
            );
            let w = g.preflip.as_ref().unwrap();
            assert!(w.agrees(&g));
            assert_eq!(
                (w.begin, w.end, w.covered, w.spans, w.presents),
                (100, 280, 80, 6, 2)
            );
            assert_eq!(w.rows[0].fields(), [2, 20, 0, 0, 0, 10, 10]);
            assert_eq!(w.rows[1].fields(), [1, 30, 20, 10, 0, 0, 0]);
            assert_eq!(w.rows[2].fields(), [1, 30, 0, 0, 30, 0, 0]);
            // At the threshold, a copy-labelled wait belongs to sent_rest.
            assert_eq!(w.rows[3].fields(), [1, 20, 0, 0, 20, 0, 0]);
            assert_eq!(format!("{}", w.rows[1]), "1:30:20:10:0:0:0");
            assert_eq!((g.all.ticks, g.sent.ticks, g.unsent.ticks), (100, 60, 20));
        }

        #[test]
        fn preflip_carries_only_the_last_endpoint_and_excludes_both_open_edges() {
            let mut s = spans();
            let g = measured(&mut s, vec![span(500, 540, 1, 440, 0, true)]);
            let a = g.preflip.as_ref().unwrap();
            assert!(a.agrees(&g));
            assert_eq!(
                (a.begin, a.end, a.incoming, a.outgoing, g.all.ticks),
                (500, 540, 0, 2, 0)
            );
            let empty = measured(&mut s, Vec::new());
            let b = empty.preflip.as_ref().unwrap();
            assert!(b.agrees(&empty));
            assert_eq!(
                (b.begin, b.end, b.incoming, b.outgoing, b.spans),
                (540, 540, 2, 2, 0)
            );
            let next = measured(
                &mut s,
                vec![
                    span(580, 600, 2, 550, 0, false),
                    span(610, 630, 3, 620, WAIT_COPY, true),
                ],
            );
            let c = next.preflip.as_ref().unwrap();
            assert!(c.agrees(&next));
            assert_eq!(
                (c.begin, c.end, c.incoming, c.outgoing, c.covered),
                (540, 630, 2, 2, 40)
            );
            assert_eq!(c.rows[2].fields(), [1, 40, 10, 0, 30, 0, 0]);
            assert_eq!(c.rows[1].fields(), [1, 10, 10, 0, 0, 0, 0]);
            assert_eq!(a.covered + c.covered + next.all.ticks, c.end - a.begin);
            assert_eq!(c.clock_after, 1);
        }

        #[test]
        fn preflip_counts_nested_and_overlapping_ranges_once() {
            let mut s = spans();
            let g = measured(
                &mut s,
                vec![
                    span(10, 40, 1, 5, 0, true),
                    span(20, 25, 2, 10, 0, false),
                    span(60, 80, 3, 50, 0, false),
                    span(65, 90, 4, 55, 0, true),
                    span(90, 110, 5, 80, 0, false),
                ],
            );
            let w = g.preflip.as_ref().unwrap();
            assert!(w.agrees(&g));
            assert_eq!((w.covered, w.overlaps, w.presents), (80, 2, 2));
            assert_eq!(w.rows[2].fields(), [1, 20, 10, 0, 10, 0, 0]);
            assert_eq!(g.all.ticks, 20);
        }

        #[test]
        fn preflip_rejects_reversal_ambiguous_copy_and_late_delivery_across_reports() {
            for items in [
                vec![span(10, 9, 1, 1, 0, true)],
                vec![span(0, 10, 1, 1, 0, true)],
                vec![span(11, 20, 1, 1, 0, true), span(12, 20, 2, 1, 0, false)],
                vec![span(11, 20, 1, 1, 0, true), span(11, 21, 2, 1, 0, false)],
            ] {
                let g = measured(&mut spans(), items);
                assert!(!g.preflip.as_ref().unwrap().agrees(&g));
            }
            let mut s = spans();
            measured(&mut s, vec![span(11, 20, 1, 9, 0, true)]);
            let g = measured(&mut s, vec![span(15, 25, 2, 14, 0, false)]);
            assert!(!g.preflip.as_ref().unwrap().agrees(&g));
        }

        #[test]
        fn preflip_reconciles_only_the_exact_stock_partition() {
            let mut s = spans();
            let mut g = measured(
                &mut s,
                vec![
                    span(15, 25, 1, 9, 0, true),
                    span(35, 45, 2, 29, WAIT_COPY, false),
                ],
            );
            let mut w = g.preflip.take().unwrap();
            assert!(w.agrees(&g));
            assert_eq!(w.rows[2].fields(), [1, 10, 4, 6, 0, 0, 0]);
            g.sent_late[WAIT_COPY as usize].ticks -= 1;
            assert!(!w.agrees(&g));
            g.sent_late[WAIT_COPY as usize].ticks += 1;
            w.rows[2].sent_rest += 1;
            assert!(!w.agrees(&g));
            w.rows[2].sent_rest -= 1;
            w.covered += 1;
            assert!(!w.agrees(&g));
            let plain = between_locked(&mut s, 10, Gaps::default());
            assert!(plain.preflip.is_none());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "compiler-trials")]
    #[test]
    fn draw_arms_report_is_mesh_only_and_retains_every_tick_and_path() {
        let mut work = QueueWork::default();
        let mut trials = DrawTrials::new();
        let name = "draws: mesh 0123456789abcdef + pixel fedcba9876543210 pso 00112233445566778899aabbccddeeff direct trial 2";
        let other = name.replace(" direct ", " indirect ");
        for (label, ticks) in [(name, 500), (other.as_str(), 101)] {
            let sample = Sum { ticks, stretches: 3, longest: 90 };
            assert_eq!(collect_draw_arm(&mut trials, label, sample), Some("pixel fedcba9876543210"));
            assert!(!work.add(label, ticks));
        }
        assert_eq!((work.mesh, work.compute, work.total()), (601, 0, 601));
        assert!(collect_draw_arm(&mut trials, "compute 0123456789abcdef trial 2", Sum::default()).is_none());
        assert_eq!(trials.len(), 2);
        for ((_, _, _, path), arms) in trials {
            let ticks = if path == "direct" { 500 } else { 101 };
            assert_eq!(draw_row(&arms),
                format!(" 0:0:0 0:0:0 {ticks}:3:90 0:0:0 0:0:0 0:0:0 0:0:0"));
        }
    }

    #[cfg(feature = "compiler-trials")]
    #[test]
    fn draw_arms_charge_groups_at_landing_and_reject_unpaired_or_reversed_stamps() {
        const T: &str = "draws: mesh 0123456789abcdef + pixel fedcba9876543210 pso 00112233445566778899aabbccddeeff direct trial 2";
        let marker = |name| Mark { scope: None, name: Cow::Borrowed(name) };
        let marks = [marker("setup"), marker(T), marker("setup"), marker(T), marker("setup")];
        let ticks = [10, 12, 14, 24, 55, 56];
        let a = RecordedDraw { at: 1, name: T, groups: 1, witness: None, grid: None, padding: None };
        let b = RecordedDraw { at: 3, name: T, groups: 65_535, witness: None, grid: None, padding: None };
        assert!(a.valid(&marks, &ticks));
        assert!(!a.valid(&marks, &[10, 12, 11, 24, 55, 56]));
        assert!(!b.valid(&marks[..4], &ticks));
        assert!(!b.valid(&marks, &ticks[..4]));
        let mut observed = DrawObservations::default();
        for _ in 0..2 {
            observed.add(&a);
            observed.add(&b);
        }
        let mut sums = std::collections::HashMap::new();
        sums.insert(T.to_string(), Sum { stretches: 4, ticks: 66, longest: 31 });
        let (residual, groups) = draw_groups(&sums, Some(Box::new(observed)));
        assert_eq!(residual, 0);
        assert_eq!(draw_group_row(groups.values().next().unwrap()), " 0 0 131072 0 0 0 0");
        assert_eq!(draw_groups(&sums, None).0, 4);
        let mut duplicate = DrawObservations::default();
        duplicate.add(&a);
        assert_eq!(draw_groups(&sums, Some(Box::new(duplicate))).0, 3);
        let mut orphan = DrawObservations::default();
        orphan.add(&a);
        sums.clear();
        assert_eq!(draw_groups(&sums, Some(Box::new(orphan))).0, 1);
    }

    #[cfg(feature = "compiler-trials")]
    #[test]
    fn joint_compute_records_require_both_measured_families_and_exclude_mesh() {
        const A: &str = "compute 68029c67dca01425 trial 2";
        const B: &str = "compute 87df99711607dd60 trial 2";
        const M: &str = "draws: mesh 0123456789abcdef + pixel fedcba9876543210 pso 00112233445566778899aabbccddeeff direct trial 2";
        let mut sums = std::collections::HashMap::new();
        for (name, stretches) in [(A, 1), (B, 2), (M, 1)] {
            sums.insert(
                name.to_owned(),
                Sum {
                    ticks: 100,
                    stretches,
                    longest: 100,
                },
            );
        }
        let guard = |hash: &str| matches!(hash, "68029c67dca01425" | "87df99711607dd60");
        let collect = |rows: &[(&'static str, u32)]| {
            let mut seen = DrawObservations::default();
            for &(name, groups) in rows {
                seen.add(&RecordedDraw {
                    at: 1,
                    name,
                    groups,
                    witness: None, grid: None, padding: None,
                });
            }
            Some(Box::new(seen))
        };
        let mut obs = collect(&[(A, 9), (B, 3), (M, 5), (B, 7)]);
        let (residual, work) = take_compute_groups_for(&sums, &mut obs, guard);
        assert_eq!(residual, 0);
        assert_eq!(work.len(), 2);
        assert_eq!(work["87df99711607dd60"][2], 10);
        assert_eq!(work["68029c67dca01425"][2], 9);
        let (residual, mesh) = draw_groups(&sums, obs);
        assert_eq!(residual, 0);
        assert_eq!(mesh.values().next().unwrap()[2], 5);
        let mut missing = collect(&[(M, 5)]);
        assert_eq!(take_compute_groups_for(&sums, &mut missing, guard).0, 3);
        let mut unplanned = collect(&[(A, 9), (M, 5)]);
        let only_a = |hash: &str| hash == "68029c67dca01425";
        assert_eq!(take_compute_groups_for(&sums, &mut unplanned, only_a).0, 2);
        let mut stray = collect(&[(A, 9), (B, 3), (M, 5)]);
        assert_eq!(take_compute_groups_for(&sums, &mut stray, guard).0, 1);
    }

    #[cfg(feature = "compiler-trials")]
    #[test]
    fn joint_compute_verifies_each_timestamp_even_for_identical_adjacent_arms() {
        const A: &str = "compute 87df99711607dd60 trial 2";
        const B: &str = "compute 87df99711607dd60 trial 3";
        const SETUP: &str = "compute 87df99711607dd60";
        let mark = |name| Mark {
            scope: None,
            name: Cow::Borrowed(name),
        };
        let marks = [SETUP, A, SETUP, A, SETUP].map(mark);
        let ticks = [1, 2, 5, 6, 11, 18];
        let event = |at, name, groups| RecordedDraw {
            at,
            name,
            groups,
            witness: None, grid: None, padding: None,
        };
        let ok = |events: &[RecordedDraw]| exact_compute_marks(&marks, events, &ticks);
        assert!(ok(&[event(1, A, 3), event(3, A, 4)]));
        assert!(!ok(&[event(1, A, 3), event(1, A, 4)]));
        assert!(!ok(&[event(1, A, 3)]));
        assert!(!ok(&[event(1, A, 3), event(3, B, 4)]));
        assert!(!ok(&[event(1, A, 3), event(3, A, 0)]));
        assert!(!ok(&[]));
        assert!(!exact_compute_marks(
            &marks,
            &[event(1, A, 3), event(3, A, 4)],
            &[1, 2, 5, 6, 4, 18]
        ));
    }

    #[cfg(feature = "compiler-trials")]
    #[test]
    fn late_compute_arms_use_landed_groups_without_consuming_draws() {
        const A: &str = "compute 0123456789abcdef trial 0";
        const B: &str = "compute 0123456789abcdef trial 2";
        const C: &str = "compute fedcba9876543210 trial 2";
        const M: &str = "draws: mesh 0123456789abcdef + pixel fedcba9876543210 pso 00112233445566778899aabbccddeeff direct trial 2";
        let mut seen = DrawObservations::default();
        let mut sums = std::collections::HashMap::new();
        // The same recording lands twice. Group totals can exceed u32.
        for _ in 0..2 {
            for (name, groups) in [(A, 1), (B, u32::MAX), (B, 2), (C, 9), (M, 5)] {
                seen.add(&RecordedDraw { at: 1, name, groups, witness: None, grid: None, padding: None });
                let s = sums.entry(name.to_string()).or_insert_with(Sum::default);
                s.stretches += 1;
                s.ticks += 3;
                s.longest = 3;
            }
        }
        sums.insert("compute 0123456789abcdef".to_owned(), Sum { stretches: 8, ticks: 8, longest: 1 });
        let mut observed = Some(Box::new(seen));
        let (residual, work) = take_compute_groups(&sums, &mut observed);
        assert_eq!(residual, 0);
        assert_eq!(work.len(), 2);
        assert_eq!(draw_group_row(&work["0123456789abcdef"]), " 2 0 8589934594 0 0 0 0");
        assert_eq!(work["fedcba9876543210"], [0, 0, 18, 0, 0, 0, 0]);
        let (residual, mesh) = draw_groups(&sums, observed);
        assert_eq!(residual, 0);
        assert_eq!(mesh.len(), 1);
        assert_eq!(*mesh.values().next().unwrap(), [0, 0, 10, 0, 0, 0, 0]);
    }

    #[cfg(feature = "compiler-trials")]
    #[test]
    fn late_compute_arms_reject_missing_tags_or_mismatches_per_arm() {
        const A: &str = "compute 0123456789abcdef trial 1";
        const B: &str = "compute 0123456789abcdef trial 4";
        const C: &str = "compute fedcba9876543210 trial 1";
        let sums = std::collections::HashMap::from([
            (A.to_owned(), Sum { stretches: 1, ticks: 2, longest: 2 }),
            (B.to_owned(), Sum { stretches: 2, ticks: 4, longest: 2 }),
        ]);
        // An ordinary unbracketed trial must fail even with no observations.
        assert_eq!(take_compute_groups(&sums, &mut None).0, 3);
        let check = |names: &[&'static str]| {
            let mut seen = DrawObservations::default();
            for &name in names {
                seen.add(&RecordedDraw { at: 1, name, groups: 8, witness: None, grid: None, padding: None });
            }
            let mut observations = Some(Box::new(seen));
            let (residual, _) = take_compute_groups(&sums, &mut observations);
            assert!(observations.is_none());
            residual
        };
        assert_eq!(check(&[A, B, B]), 0);
        assert_eq!(check(&[A, A, B]), 2);
        assert_eq!(check(&[C, B, B]), 2);
        assert_eq!(check(&[A, B, B, C]), 1);
        assert_eq!(check(&[A, B, B, "malformed"]), 1);
    }

    #[cfg(feature = "compiler-trials")]
    #[test]
    fn late_compute_arms_still_reject_unpaired_marks_without_a_clock() {
        let tags = [("compute 0123456789abcdef trial 1", 5), ("compute 0123456789abcdef", 7), ("setup", 9)];
        assert_eq!(unread_commands(0, false, tags.into_iter()), 0);
        assert_eq!(unread_commands(0, true, tags.into_iter()), 5);
        assert_eq!(unread_commands(5, true, tags.into_iter()), 5);
        assert_eq!(unread_commands(7, true, tags.into_iter()), 7);
        let bad = std::collections::HashMap::from([
            ("compute 0123456789abcdef trial 7".to_string(), Sum { stretches: 2, ticks: 9, longest: 6 }),
        ]);
        assert_eq!(take_compute_groups(&bad, &mut None).0, 2);
    }

    #[cfg(feature = "compiler-trials")]
    #[test]
    fn late_compute_arms_require_the_exact_label_and_positive_group_count() {
        let valid = "compute 0123456789abcdef trial 6";
        assert!(valid_compute_sample(valid, u32::MAX));
        assert!(!valid_compute_sample(valid, 0));
        for name in ["compute 0123456789abcdef", "compute 0123456789abcdef trial 7",
            "compute 0123456789abcdef trial 0 extra", "compute 0 trial 1", "draws"] {
            assert!(!valid_compute_sample(name, 1));
        }
    }

    #[cfg(feature = "compiler-trials")]
    #[test]
    fn draw_arms_require_a_complete_timestamp_pair_and_a_restorable_mark() {
        let room = |n| draw_room(n, true, 0);
        assert!(!room(0));
        assert!(room(1));
        assert!(room(limit(true) - 2));
        assert!(!room(limit(true) - 1));
        assert!(!room(limit(true)));
        assert!(!draw_room(1, false, 0));
        assert!(!draw_room(1, true, 2));
    }

    #[test]
    fn dispatch_detail_requires_an_explicit_request() {
        for value in [
            None,
            Some(""),
            Some("0"),
            Some("1"),
            Some("all"),
            Some("true"),
        ] {
            assert!(!dispatch_detail(value));
        }
        assert!(dispatch_detail(Some("dispatches")));
    }

    #[test]
    fn dispatch_rows_agree_with_queue_total_and_keep_labels_out() {
        let mut totals = QueueWork::default();
        let mut programs = DispatchPrograms::default();
        for (name, ticks) in [
            ("compute 0011223344556677", 7),
            ("any user label [compute 0011223344556677]", 5),
            ("compute bad tag", 8),
            ("dispatches", 3),
            ("layer: helper [compute 0011223344556677]", 15),
            ("draws: mesh 1 + named [compute 123] [pixel 2]", 2),
            ("compute 0123456789abcdefx", 10),
            ("compute fedcba9876543210", 0),
            ("not classified", 42),
        ] {
            if totals.add(name, ticks) {
                programs.add(
                    name,
                    Sum {
                        ticks,
                        stretches: 2,
                        longest: ticks,
                    },
                );
            }
        }
        assert_eq!(totals.compute, 33);
        assert_eq!(totals.total(), 92);
        let mut rows = Vec::new();
        programs.rows(|n, count, data| rows.push((n, count, data.to_owned())));
        assert_eq!(
            rows,
            [(
                1,
                1,
                "-:21:6:10 0011223344556677:12:4:7 fedcba9876543210:0:2:0".to_string()
            )]
        );
    }

    #[test]
    fn dispatch_rows_include_every_program_once_over_multiple_lines() {
        let mut programs = DispatchPrograms::default();
        programs.rows(|_, _, _| panic!("no empty rows"));
        let labels: Vec<_> = (1..=97)
            .rev()
            .map(|i| format!("compute {i:016x}"))
            .collect();
        for name in &labels {
            programs.add(
                name,
                Sum {
                    stretches: 1,
                    ticks: 43,
                    longest: 43,
                },
            );
        }
        let mut seen = Vec::new();
        programs.rows(|n, count, data| {
            assert_eq!(count, 4);
            assert_eq!(n, 1 + seen.len() / 32);
            assert!(data.split_whitespace().count() <= 32);
            seen.extend(data.split_whitespace().map(str::to_owned));
        });
        let want: Vec<_> = (1..=97).map(|i| format!("{i:016x}:43:1:43")).collect();
        assert_eq!(seen, want);
    }

    #[test]
    fn queue_work_breakdown_counts_every_stretch_once_including_small_programs() {
        let mut totals = QueueWork::default();
        for (label, ticks) in [
            ("draws: mesh 1 + pixel 2", 12),
            ("draws: amplification a + lit [mesh 3] + sky [pixel 4]", 5),
            ("draws: vertex 2 + pixel 4", 10),
            ("draws", 3),
            ("compute 5", 27),
            ("shadow [compute 6]", 8),
            ("dispatches", 1),
            ("layer: texture uploads", 7),
            ("layer: depth textures and their twins", 4),
            (START, 8),
            ("unclassified work", 5),
        ] {
            totals.add(label, ticks);
        }
        for i in 0..300 {
            totals.add(&format!("compute {i:016x}"), 1);
        }
        assert_eq!([totals.mesh, totals.draw, totals.compute, totals.layer, totals.start, totals.other],
            [17, 13, 336, 11, 8, 5]);
        assert_eq!(totals.total(), 390);
    }

    #[test]
    fn times_matches_the_once_lock_with_or_without_the_cache() {
        let expected = std::env::var("LARP_CARD_TIMES").is_ok_and(|s| !s.is_empty() && s != "0");
        let state = AtomicU8::new(0);
        let on = OnceLock::new();
        assert_eq!(times_init(&state, &on), expected);
        let byte = if crate::pipeline::hot_flags_cache() { 1 + u8::from(expected) } else { 0 };
        assert_eq!(state.load(Ordering::Relaxed), byte);
        assert_eq!(times(), expected);
        assert_eq!(draws_by_pipeline(), expected);
    }

    #[test]
    fn program_lookup_preserves_names_and_reuses_the_output_buffer() {
        let names = ProgramNames::from([("abcd".into(), "sky".into())]);
        let mut text = String::with_capacity(64);
        let buffer = text.as_ptr();
        for (hash, timed, expected) in [
            ("abcd", false, "sky"),
            ("abcd", true, "sky [pixel abcd]"),
            ("ef01", false, "pixel ef01"),
            ("ef01", true, "pixel ef01"),
        ] {
            text.clear();
            append_program(&mut text, &names, "pixel", hash, timed);
            assert_eq!(text, expected);
            assert_eq!(text.as_ptr(), buffer);
        }
    }
}
