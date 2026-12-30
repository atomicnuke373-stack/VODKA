//! Development-only texture paging. A writer owns one monotonic fence
//! from before EnqueueMakeResident through publication. A concurrent
//! writer may use another fence or the original independent path.
//! The paging table never waits for a writer.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

const LANES: usize = 2;
const BURST: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Policy {
    lanes: usize,
    drain: bool,
    probe: bool,
}

fn select(value: &str, native: bool, unmodified: bool, joint: bool) -> Option<Policy> {
    if !native || !unmodified || joint {
        return None;
    }
    let (lanes, drain, probe) = match value {
        "probe" => (0, false, true),
        "timeline" => (1, false, false),
        "split" => (2, false, false),
        "drain" => (2, true, false),
        "combined" => (2, true, true),
        _ => return None,
    };
    Some(Policy { lanes, drain, probe })
}

struct Writer {
    fence: ID3D12Fence,
    issued: Mutex<u64>,
    used: Once,
    removed: AtomicBool,
}

pub(super) struct Trial {
    policy: Policy,
    writers: Vec<Writer>,
}

static TRIAL: OnceLock<Option<Trial>> = OnceLock::new();

pub(super) fn prepare(device: &ID3D12Device) {
    TRIAL.get_or_init(|| {
        let value = crate::trial_env::var("LARP_RESIDENCY_TRACKING").ok()?;
        let policy = select(
            &value,
            cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
            std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
            std::env::var_os("VODKA_TEST_JOINT").is_some() || crate::joint::active(),
        )?;
        let mut writers = Vec::new();
        for _ in 0..policy.lanes {
            // SAFETY: plain unsignalled private fences on the paging device.
            let Ok(fence) = (unsafe { device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }) else {
                break;
            };
            writers.push(Writer {
                fence, issued: Mutex::new(0), used: Once::new(), removed: AtomicBool::new(false),
            });
        }
        tracing::info!(?policy, available = writers.len(), "texture paging trial");
        Some(Trial { policy, writers })
    });
}

pub(super) fn active() -> Option<&'static Trial> {
    TRIAL.get()?.as_ref()
}

// Leave gaps on failed submissions. Never wrap or request the reserved
// value returned by GetCompletedValue after removal.
fn issue(issued: &mut u64) -> Option<u64> {
    let value = issued.checked_add(1).filter(|&v| v != u64::MAX)?;
    *issued = value;
    Some(value)
}

struct Journal<T> {
    pending: VecDeque<(T, u64)>,
    // A successful wait on the current tail covers exactly this prefix.
    waited: Vec<usize>,
    since_poll: usize,
}

impl<T> Journal<T> {
    const fn new() -> Self {
        Self { pending: VecDeque::new(), waited: Vec::new(), since_poll: 0 }
    }

    fn publish(&mut self, resource: T, value: u64) {
        debug_assert!(self.pending.back().is_none_or(|e| e.1 < value));
        self.pending.push_back((resource, value));
        self.waited.clear();
        self.since_poll = self.since_poll.saturating_add(1);
    }

    fn retire(&mut self, completed: u64, retired: &mut Vec<T>) {
        self.since_poll = 0;
        while self.pending.front().is_some_and(|e| e.1 <= completed) {
            let (resource, _) = self.pending.pop_front().unwrap();
            retired.push(resource);
        }
    }

    fn target(&self, matches: impl Fn(&T) -> bool) -> Option<u64> {
        self.pending.iter().find(|(resource, _)| matches(resource)).map(|e| e.1)
    }

    fn tail(&mut self) -> Option<(u64, &mut Vec<usize>)> {
        let value = self.pending.back()?.1;
        Some((value, &mut self.waited))
    }
}

#[derive(Default)]
struct Probe {
    cursor: usize,
    misses: u8,
    skip: u8,
}

impl Probe {
    // Only before creating a new independent fence. Rotate through the
    // first half rather than chasing newly appended items. No FIFO
    // assumption about the ordinary path, even after swap_remove.
    fn index(&mut self, len: usize) -> Option<usize> {
        if len == 0 {
            return None;
        }
        if self.skip != 0 {
            self.skip -= 1;
            return None;
        }
        if self.cursor >= len.div_ceil(2) {
            self.cursor = 0;
        }
        self.cursor += 1;
        Some(self.cursor - 1)
    }

    fn reusable(&mut self, expected: u64, observed: u64) -> bool {
        let hit = observed == expected && expected < u64::MAX - 1;
        self.misses = if hit { 0 } else { (2 * self.misses + 1).min(15) };
        self.skip = self.misses / 2;
        hit
    }
}

pub(super) struct State {
    journals: [Journal<ID3D12Resource>; LANES],
    probe: Probe,
}

impl State {
    pub(super) const fn new() -> Self {
        Self {
            journals: [const { Journal::new() }; LANES],
            probe: Probe { cursor: 0, misses: 0, skip: 0 },
        }
    }

    pub(super) fn count(&self) -> usize {
        self.journals.iter().map(|j| j.pending.len()).sum()
    }
}

impl Trial {
    /// No submission means the caller should try the original path.
    /// A driver refusal instead goes straight to resident creation.
    pub(super) fn enqueue(
        &self, device: &ID3D12Device3, pageable: &ID3D12Pageable, resource: &ID3D12Resource,
    ) -> Option<bool> {
        for (slot, writer) in self.writers.iter().enumerate() {
            let Ok(mut issued) = writer.issued.try_lock() else { continue };
            if writer.removed.load(Ordering::Acquire) {
                continue;
            }
            let Some(value) = issue(&mut issued) else { continue };
            // SAFETY: the device owns both objects. Only this writer issues
            // signals on this fence. D3D12 guarantees ordered signals for
            // successive EnqueueMakeResident calls on the same fence.
            let asked = unsafe {
                device.EnqueueMakeResident(
                    D3D12_RESIDENCY_FLAG_NONE, &[Some(pageable.clone())], &writer.fence, value,
                )
            };
            if let Err(error) = asked {
                drop(issued);
                #[cfg(feature = "diagnostics")]
                crate::trial_counts::PAGING_REFUSED.add(1);
                return Some(super::refused(error));
            }

            let mut retired = Vec::new();
            let mut p = super::paging();
            let journal = &mut p.tracking.journals[slot];
            if self.policy.drain && journal.since_poll >= BURST {
                poll(journal, writer, &mut retired);
            }
            journal.publish(resource.clone(), value);
            super::published(&p);
            drop(p);
            drop(issued);
            #[cfg(feature = "diagnostics")]
            {
                crate::trial_counts::PAGING_ISSUED.add(1);
                crate::trial_counts::PAGING_EARLY_RELEASE.add(retired.len() as u64);
            }
            drop(retired);
            writer.used.call_once(|| tracing::info!(slot, "texture paging timeline used"));
            return Some(true);
        }
        #[cfg(feature = "diagnostics")]
        if self.policy.lanes != 0 {
            crate::trial_counts::PAGING_FALLBACK.add(1);
        }
        None
    }

    pub(super) fn probe(&self, p: &mut super::Paging) -> Option<super::Pending> {
        if !self.policy.probe {
            return None;
        }
        let i = p.tracking.probe.index(p.pending.len())?;
        let entry = &p.pending[i];
        // SAFETY: query only, retaining the resource and fence under lock.
        let completed = unsafe { entry.fence.GetCompletedValue() };
        if !p.tracking.probe.reusable(entry.value, completed) {
            return None;
        }
        let done = p.pending.swap_remove(i);
        super::publish_count(p);
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::PAGING_PROBE_HIT.add(1);
        Some(done)
    }

    pub(super) fn prune(&self, state: &mut State, retired: &mut Vec<ID3D12Resource>) {
        for (writer, journal) in self.writers.iter().zip(&mut state.journals) {
            poll(journal, writer, retired);
        }
    }

    pub(super) fn gate(
        &self, state: &mut State, queue: &ID3D12CommandQueue, key: usize,
        fallback: &mut Vec<(ID3D12Fence, u64)>,
    ) {
        for (writer, journal) in self.writers.iter().zip(&mut state.journals) {
            if let Some((value, waited)) = journal.tail() {
                super::queue_wait(queue, key, &writer.fence, value, waited, fallback);
            }
        }
    }

    pub(super) fn target(&self, state: &State, key: usize) -> Option<(ID3D12Fence, u64)> {
        self.writers.iter().zip(&state.journals).find_map(|(writer, journal)| {
            let value = journal.target(|r| r.as_raw() as usize == key)?;
            Some((writer.fence.clone(), value))
        })
    }
}

fn poll(journal: &mut Journal<ID3D12Resource>, writer: &Writer, retired: &mut Vec<ID3D12Resource>) {
    if !journal.pending.is_empty() {
        // SAFETY: read one live private fence. Device removal releases
        // the holds just like the independent path. Never recycle its value.
        let completed = unsafe { writer.fence.GetCompletedValue() };
        if completed == u64::MAX {
            writer.removed.store(true, Ordering::Release);
        }
        journal.retire(completed, retired);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::residency::wait_once;

    #[test]
    fn explicit_native_unmodified_paging_trials_only() {
        for (name, lanes, drain, probe) in [
            ("probe", 0, false, true), ("timeline", 1, false, false),
            ("split", 2, false, false), ("drain", 2, true, false), ("combined", 2, true, true),
        ] {
            assert_eq!(select(name, true, true, false), Some(Policy { lanes, drain, probe }));
            assert_eq!(select(name, false, true, false), None);
            assert_eq!(select(name, true, false, false), None);
            assert_eq!(select(name, true, true, true), None);
            assert!(lanes <= LANES);
        }
        for name in ["", "1", "off", "combined ", "Split"] {
            assert_eq!(select(name, true, true, false), None);
        }
    }

    #[test]
    fn only_exact_reusable_signals_and_bounded_misses() {
        for (expected, completed) in [(2, 1), (2, 3), (2, u64::MAX), (u64::MAX - 1, u64::MAX - 1)] {
            assert!(!Probe::default().reusable(expected, completed));
        }
        let mut probe = Probe::default();
        assert_eq!(probe.index(0), None);
        let mut attempts = Vec::new();
        for step in 0..40 {
            if let Some(index) = probe.index(6) {
                attempts.push((step, index));
                assert!(!probe.reusable(2, 1));
            }
        }
        assert_eq!(attempts, [(0, 0), (1, 1), (3, 2), (7, 0), (15, 1), (23, 2), (31, 0), (39, 1)]);
        assert!(probe.reusable(2, 2));
        assert_eq!(probe.index(1), Some(0));
        assert_eq!(probe.index(7), Some(1));
        assert_eq!(probe.index(2), Some(0));
    }

    #[test]
    fn burned_values_never_wrap_or_cross_streams() {
        let mut issued = 0;
        let mut a = Journal::new();
        let mut b = Journal::new();
        a.publish(10, issue(&mut issued).unwrap());
        assert_eq!(issue(&mut issued), Some(2)); // refused
        a.publish(30, issue(&mut issued).unwrap());
        b.publish(20, 1);
        let mut retired = Vec::new();
        b.retire(1, &mut retired);
        a.retire(2, &mut retired);
        assert_eq!(retired, [20, 10]);
        assert_eq!(a.target(|&id| id == 30), Some(3));
        assert_eq!(a.target(|&id| id == 10), None);
        assert_eq!(b.target(|&id| id == 30), None);
        issued = u64::MAX - 2;
        assert_eq!(issue(&mut issued), Some(u64::MAX - 1));
        assert_eq!(issue(&mut issued), None);
        assert_eq!(issued, u64::MAX - 1);
        issued = u64::MAX;
        assert_eq!(issue(&mut issued), None);
    }

    #[test]
    fn only_the_latest_successful_queue_wait_covers_a_prefix() {
        let mut journal = Journal::new();
        let mut fallback = Vec::new();
        let mut submit = |j: &mut Journal<u32>, key, result| {
            let (value, waited) = j.tail().unwrap();
            wait_once(waited, key, &55, value, &mut fallback, || result)
        };
        journal.publish(101, 1);
        journal.publish(102, 4);
        assert_eq!(submit(&mut journal, 7, Err(-1)), Err(-1));
        assert_eq!(submit(&mut journal, 7, Ok(())), Ok(true));
        assert_eq!(submit(&mut journal, 7, Err(-2)), Ok(false));
        assert_eq!(submit(&mut journal, 8, Ok(())), Ok(true));
        assert_eq!(journal.target(|&id| id == 101), Some(1));
        journal.retire(1, &mut Vec::new());
        assert_eq!(submit(&mut journal, 7, Err(-3)), Ok(false));
        journal.publish(103, 9);
        assert_eq!(submit(&mut journal, 7, Err(-4)), Err(-4));
        assert_eq!(submit(&mut journal, 8, Ok(())), Ok(true));
        assert_eq!(submit(&mut journal, 7, Ok(())), Ok(true));
        assert_eq!(fallback, [(55, 4), (55, 9)]);
    }

    #[test]
    fn delayed_publication_and_bursts_keep_every_live_hold() {
        use std::sync::Arc;
        let resource = Arc::new(7);
        let mut retired = Vec::new();
        let mut journal = Journal::new();
        for value in 1..=BURST as u64 {
            journal.publish(Arc::clone(&resource), value);
        }
        assert_eq!(journal.since_poll, BURST);
        journal.retire(11, &mut retired);
        assert_eq!(journal.since_poll, 0);
        assert_eq!(journal.pending.len(), BURST - 11);
        assert_eq!(Arc::strong_count(&resource), BURST + 1);
        retired.clear();
        assert_eq!(Arc::strong_count(&resource), BURST - 10);
        // The next signal can arrive while the writer waits for the table.
        journal.retire(BURST as u64 + 1, &mut retired);
        assert!(journal.tail().is_none());
        journal.publish(Arc::clone(&resource), BURST as u64 + 1);
        assert_eq!(journal.tail().unwrap().0, BURST as u64 + 1);
        journal.retire(BURST as u64 + 1, &mut retired);
        assert!(journal.tail().is_none());
        drop(retired);
        assert_eq!(Arc::strong_count(&resource), 1);
    }

    #[test]
    fn independent_completion_orders_match_each_stream_and_each_view() {
        let mut streams: [Journal<usize>; LANES] = [const { Journal::new() }; LANES];
        let mut issued = [0; LANES];
        let mut completed = [0; LANES];
        let mut reference = Vec::new();
        let mut retired = Vec::new();
        for id in 0..2048 {
            let lane = (id ^ (id >> 2)) % LANES;
            let value = issue(&mut issued[lane]).unwrap();
            if id % 7 != 3 {
                streams[lane].publish(id, value);
                reference.push((id, lane, value));
            }
            let selected = (id / 7) % LANES;
            completed[selected] = issued[selected].saturating_sub((id % 5) as u64).max(completed[selected]);
            streams[selected].retire(completed[selected], &mut retired);
            reference.retain(|&(_, s, v)| v > completed[s]);
            for (s, journal) in streams.iter_mut().enumerate() {
                let count = reference.iter().filter(|&&(_, i, _)| i == s).count();
                assert_eq!(journal.pending.len(), count);
                let latest = reference.iter().rev().find(|&&(_, i, _)| i == s).map(|e| e.2);
                assert_eq!(journal.tail().map(|e| e.0), latest);
                for &(key, i, v) in &reference {
                    assert_eq!(journal.target(|&k| k == key), (s == i).then_some(v));
                }
            }
        }
        for (lane, j) in streams.iter_mut().enumerate() {
            j.retire(issued[lane], &mut retired);
        }
        retired.sort_unstable();
        let expected: Vec<_> = (0..2048).filter(|id| id % 7 != 3).collect();
        assert_eq!(retired, expected);
    }

    #[test]
    #[ignore = "isolated WARP paging fence and queue test"]
    fn warp_observes_successive_texture_waits_on_two_queues() {
        use std::mem::ManuallyDrop;
        use std::time::{Duration, Instant};
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};

        // Use private CPU-signalled fences instead of depending on the
        // paging driver's speed. No texture data is read by the device.
        struct Release([ID3D12Fence; 2]);
        impl Drop for Release {
            fn drop(&mut self) {
                for (fence, value) in self.0.iter().zip([7, 5]) {
                    // SAFETY: this test is the only signaller. Let pending
                    // queue operations finish even on an assertion failure.
                    unsafe {
                        if fence.GetCompletedValue() < value {
                            let _ = fence.Signal(value);
                        }
                    }
                }
            }
        }

        fn reached(mark: &ID3D12Fence, value: u64) {
            let start = Instant::now();
            loop {
                // SAFETY: this private fence has a single signalling queue.
                let observed = unsafe { mark.GetCompletedValue() };
                if observed == value {
                    break;
                }
                assert!(observed < value, "premature queue progress or removal");
                assert!(start.elapsed() < Duration::from_secs(30), "queue progress timeout");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        let device = crate::device_test::warp().expect("D3D12 WARP device");
        let fence = || {
            // SAFETY: fresh, unsignalled fence on this device.
            unsafe { device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }.expect("fence")
        };
        let queue = |kind| -> ID3D12CommandQueue {
            // SAFETY: queue and fences use the same device.
            unsafe {
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: kind, ..Default::default()
                })
            }.expect("test queue")
        };
        let texture = || {
            let mut result: Option<ID3D12Resource> = None;
            // SAFETY: ordinary resident texture. Only its live identity is used.
            unsafe {
                device.CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                        Width: 4, Height: 4, DepthOrArraySize: 1, MipLevels: 1,
                        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                        Flags: D3D12_RESOURCE_FLAG_NONE,
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_COMMON, None, &mut result,
                ).expect("texture creation");
            }
            result.expect("private texture")
        };
        let textures = [texture(), texture(), texture(), texture(), texture()];
        let queues = [queue(D3D12_COMMAND_LIST_TYPE_DIRECT), queue(D3D12_COMMAND_LIST_TYPE_COPY)];
        let keys = queues.each_ref().map(|q| q.as_raw() as usize);
        assert_ne!(keys[0], keys[1]);
        let trial = Trial {
            policy: select("split", true, true, false).unwrap(),
            writers: (0..LANES).map(|_| Writer {
                fence: fence(), issued: Mutex::new(0), used: Once::new(), removed: AtomicBool::new(false),
            }).collect(),
        };
        let mut state = State::new();
        let mut retired = Vec::new();
        let mut fallback = Vec::new();
        let target = |state: &State, i: usize| {
            trial.target(state, textures[i].as_raw() as usize)
                .map(|(f, v)| (f.as_raw() as usize, v))
        };
        let a = &trial.writers[0].fence;
        let b = &trial.writers[1].fence;
        let marks = [fence(), fence()];
        // A failed test keeps every outstanding queue reference pinned
        // until this isolated test process exits. Release opens both gates.
        let pins = ManuallyDrop::new((device.clone(), queues.clone(), marks.clone(), a.clone(), b.clone()));
        let release = Release([a.clone(), b.clone()]);
        for (i, lane, value) in [(0, 0, 1), (1, 1, 2), (2, 0, 3), (3, 1, 5)] {
            state.journals[lane].publish(textures[i].clone(), value);
        }
        let waits = || crate::residency::async_counts()[3];
        let initial = waits();
        // SAFETY: only queue waits and signals are submitted. No resource
        // access or command allocator reuse. Each fence has one producer.
        unsafe {
            for (i, q) in queues.iter().enumerate() {
                q.Signal(&marks[i], 1).expect("start marker");
                for _ in 0..2 {
                    trial.gate(&mut state, q, keys[i], &mut fallback);
                }
                q.Signal(&marks[i], 2).expect("first marker");
            }
            assert!(fallback.is_empty());
            assert_eq!(waits() - initial, 4);
            state.journals[0].publish(textures[4].clone(), 7);
            for (i, q) in queues.iter().enumerate() {
                trial.gate(&mut state, q, keys[i], &mut fallback);
                q.Signal(&marks[i], 3).expect("final marker");
            }
            assert!(fallback.is_empty());
            assert_eq!(waits() - initial, 6);
            assert_eq!(target(&state, 0), Some((a.as_raw() as usize, 1)));
            assert_eq!(target(&state, 3), Some((b.as_raw() as usize, 5)));
            a.Signal(1).expect("first texture");
            b.Signal(2).expect("second texture");
            trial.prune(&mut state, &mut retired);
            assert_eq!((state.count(), retired.len()), (3, 2));
            assert!(target(&state, 0).is_none() && target(&state, 1).is_none());
            assert_eq!(target(&state, 2), Some((a.as_raw() as usize, 3)));
            for m in &marks { reached(m, 1) }

            b.Signal(5).expect("second stream complete");
            trial.prune(&mut state, &mut retired);
            assert_eq!((state.count(), retired.len()), (2, 3));
            assert!(target(&state, 3).is_none());
            for m in &marks { assert_eq!(m.GetCompletedValue(), 1) }
            a.Signal(3).expect("original first stream complete");
            for m in &marks { reached(m, 2) }
            trial.prune(&mut state, &mut retired);
            assert_eq!((state.count(), retired.len()), (1, 4));
            assert_eq!(target(&state, 4), Some((a.as_raw() as usize, 7)));
            a.Signal(7).expect("later texture");
            for m in &marks { reached(m, 3) }
            trial.prune(&mut state, &mut retired);
            assert_eq!((state.count(), retired.len()), (0, 5));
            assert!(textures.iter().all(|t| retired.iter().filter(|r| r.as_raw() == t.as_raw()).count() == 1));
            device.GetDeviceRemovedReason().expect("device status after queue waits");
        }
        drop(release);
        drop(ManuallyDrop::into_inner(pins));
        eprintln!("WARP texture paging verified on two queues with six waits");
    }
}
