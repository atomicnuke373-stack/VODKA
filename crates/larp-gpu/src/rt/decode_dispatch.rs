//! Batch only actual RT decoder invocations. The hit/miss decision and
//! every geometry address still come from DecodeCursor. Indirect work
//! is always last in a phase. Refusal replays the entire phase directly.

use std::sync::Once;
use windows::Win32::Graphics::Direct3D12::*;

use crate::host::DecoderSpace;
use crate::joint_gpu::retained;
use super::record_storage::{Slot, Storage};
use super::{HostList, Pass, decoded_indices, decoded_positions, input_writes};

const MAX: usize = 1024;
const WORDS: usize = 12;
const STRIDE: u32 = WORDS as u32 * 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Policy {
    indices: bool,
    positions: bool,
    min: usize,
    space: DecoderSpace,
    tail: bool,
}

fn select(value: &str, native: bool, hardware: bool, unmodified: bool, mixed: bool) -> Option<Policy> {
    if !native || !hardware || !unmodified || mixed {
        return None;
    }
    use DecoderSpace::*;
    let (indices, positions, min, space) = match value {
        "indices" => (true, false, 8, Current),
        "positions" => (false, true, 8, Current),
        "both" | "tail" => (true, true, 8, Current),
        "dense" => (true, true, 32, Current),
        "grow" => (true, true, 8, Grow),
        "slack" => (true, true, 8, Slack),
        "reuse" => (true, true, 8, Reuse),
        "guarded" => (true, true, 8, Guarded),
        _ => return None,
    };
    let tail = matches!(value, "tail" | "slack" | "reuse" | "guarded");
    Some(Policy { indices, positions, min, space, tail })
}

fn policy() -> Option<Policy> {
    let request = crate::trial_env::var("LARP_RT_DECODE_DISPATCH").ok()?;
    let mixed = ["VODKA_TEST_JOINT", "VODKA_TEST_RT_DECODE_PACK", "VODKA_TEST_RT_DECODE_COUNTS"]
        .into_iter()
        .any(|k| std::env::var_os(k).is_some());
    select(
        &request,
        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
        std::env::var("LARP_RT").as_deref() == Ok("hardware"),
        std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
        mixed || crate::joint::active(),
    )
}

// D3D12 requires increasing root slots. Pack arguments in signature order
// even when five constants put the source at byte 20. Only pad the tail.
fn arguments<const N: usize>() -> [D3D12_INDIRECT_ARGUMENT_DESC; 4] {
    let arg = |kind| D3D12_INDIRECT_ARGUMENT_DESC { Type: kind, ..Default::default() };
    let mut src = arg(D3D12_INDIRECT_ARGUMENT_TYPE_SHADER_RESOURCE_VIEW);
    let mut dst = arg(D3D12_INDIRECT_ARGUMENT_TYPE_UNORDERED_ACCESS_VIEW);
    let mut words = arg(D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT);
    src.Anonymous.ShaderResourceView = D3D12_INDIRECT_ARGUMENT_DESC_0_3 { RootParameterIndex: 1 };
    dst.Anonymous.UnorderedAccessView = D3D12_INDIRECT_ARGUMENT_DESC_0_4 { RootParameterIndex: 2 };
    words.Anonymous.Constant = D3D12_INDIRECT_ARGUMENT_DESC_0_1 {
        RootParameterIndex: 0, DestOffsetIn32BitValues: 0, Num32BitValuesToSet: N as u32,
    };
    [words, src, dst, arg(D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH)]
}

struct Program<const N: usize> {
    signature: ID3D12CommandSignature,
    policy: Policy,
    used: Once,
}

impl<const N: usize> Program<N> {
    fn make(device: &ID3D12Device, pass: &Pass, policy: Policy) -> Option<Self> {
        if !matches!(N, 4 | 5) {
            return None;
        }
        let args = arguments::<N>();
        let desc = D3D12_COMMAND_SIGNATURE_DESC {
            ByteStride: STRIDE, NumArgumentDescs: args.len() as u32, pArgumentDescs: args.as_ptr(), NodeMask: 0,
        };
        let mut signature: Option<ID3D12CommandSignature> = None;
        // SAFETY: the descriptor array lives through the call. Each program
        // is constructed for the exact decoder root used in its phase.
        if let Err(error) = unsafe { device.CreateCommandSignature(&desc, &pass.root, &mut signature) } {
            tracing::warn!(constants = N, %error, "RT decoder signature rejected, using direct dispatch");
            return None;
        }
        Some(Self { signature: signature?, policy, used: Once::new() })
    }
}

#[derive(Default)]
pub(super) struct Programs {
    pooled: bool,
    indices: Option<Program<5>>,
    positions: Option<Program<4>>,
}

impl Programs {
    pub(super) fn prepare(device: &ID3D12Device, indices: &Pass, positions: &Pass) -> Self {
        let Some(policy) = policy() else { return Self::default() };
        let result = Self {
            pooled: retained::mode(false, false) == retained::Mode::Pooled,
            indices: if policy.indices { Program::make(device, indices, policy) } else { None },
            positions: if policy.positions { Program::make(device, positions, policy) } else { None },
        };
        #[cfg(feature = "diagnostics")]
        {
            let failed = usize::from(policy.indices && result.indices.is_none())
                + usize::from(policy.positions && result.positions.is_none());
            crate::trial_counts::RT_NO_SIGNATURE.add(failed as u64);
        }
        tracing::info!(
            ?policy, indices = result.indices.is_some(), positions = result.positions.is_some(),
            "RT decode indirect signatures available"
        );
        result
    }

    pub(super) fn indices(&self, list: &HostList, requests: usize, fixed: bool) -> Phase<'_, 5> {
        Phase::new(self.indices.as_ref(), list, requests, fixed, self.pooled.then_some(&INDEX_CALLS))
    }

    pub(super) fn positions(&self, list: &HostList, requests: usize, fixed: bool) -> Phase<'_, 4> {
        Phase::new(self.positions.as_ref(), list, requests, fixed, self.pooled.then_some(&POSITION_CALLS))
    }
}

// The first decision preventing indirect issue, or a successful group
// (including its direct prefix). NoOutput never reaches the decode cursor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Route {
    Fixed, NoProgram, FewRequests, ManyRequests, NoScratch, ShortRoom, NoStaging,
    FewMisses, NoFit, Layout, ListType, Reservation, Grouped,
    #[cfg(feature = "local-performance")]
    NoOutput,
}

pub(super) struct Phase<'a, const N: usize> {
    batch: Result<Batch<'a, N>, Route>,
    #[cfg(feature = "local-performance")]
    requests: usize,
    #[cfg(feature = "local-performance")]
    direct: usize,
}

impl<'a, const N: usize> Phase<'a, N> {
    fn new(
        program: Option<&'a Program<N>>, list: &HostList, requests: usize, fixed: bool,
        home: Option<&'static Slot<Call<N>>>,
    ) -> Self {
        let batch = if fixed {
            Err(Route::Fixed)
        } else if let Some(p) = program {
            Batch::start(p, requests, || list.decoder_argument_room(p.policy.space), home)
        } else {
            Err(Route::NoProgram)
        };
        Self {
            batch,
            #[cfg(feature = "local-performance")]
            requests,
            #[cfg(feature = "local-performance")]
            direct: 0,
        }
    }

    // Called only by the cursor's miss callback. False leaves the existing
    // immediate dispatch in charge. No per-row atomics or profiling checks.
    #[inline]
    pub(super) fn stage(&mut self, source: u64, output: u64, words: [u32; N], groups: u32) -> bool {
        if let Ok(batch) = &mut self.batch {
            batch.push(source, output, words, groups);
            return true;
        }
        #[cfg(feature = "local-performance")]
        {
            self.direct += 1;
        }
        false
    }

    /// # Safety
    /// If any calls were staged, the matching pass remains bound with
    /// disjoint outputs, live inputs, and no intervening work.
    pub(super) unsafe fn finish(self, list: &HostList, inputs: &mut Option<input_writes::Inputs<N>>) {
        let result = self.batch.map(|batch| {
            // SAFETY: this phase staged every miss and emitted no commands.
            let (grouped, route) = unsafe { batch.finish(list, inputs) };
            (route, batch.calls.len(), grouped)
        });
        #[cfg(feature = "local-performance")]
        if self.requests != 0 {
            crate::local_performance::coverage::record(|c| {
                let (route, misses, grouped) = result.unwrap_or_else(|r| (r, self.direct, 0));
                c.decode::<N>(route, self.requests, misses, grouped);
            });
        }
        #[cfg(not(feature = "local-performance"))]
        let _ = result;
    }
}

#[derive(Clone, Copy, Debug)]
struct Call<const N: usize> {
    source: u64,
    output: u64,
    words: [u32; N],
    groups: u32,
}

impl<const N: usize> Call<N> {
    fn encode(self) -> [u32; WORDS] {
        let mut row = [0; WORDS];
        row[..N].copy_from_slice(&self.words);
        row[N] = self.source as u32;
        row[N + 1] = (self.source >> 32) as u32;
        row[N + 2] = self.output as u32;
        row[N + 3] = (self.output >> 32) as u32;
        row[4 + N..7 + N].copy_from_slice(&[self.groups, 1, 1]);
        row
    }
}

fn eligible<const N: usize>(calls: &[Call<N>], minimum: usize) -> bool {
    if !matches!(N, 4 | 5) || !(minimum..=MAX).contains(&calls.len()) || calls.is_empty() {
        return false;
    }
    let mut end = 0;
    for call in calls {
        if call.source == 0 || call.source % 16 != 0 || call.output == 0 || call.output % 256 != 0
            || call.output < end || call.words[0] == 0
            || !(1..=D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION).contains(&call.groups)
        {
            return false;
        }
        let count = call.words[0];
        let (bytes, groups) = if N == 5 {
            (decoded_indices(count), count.div_ceil(2).div_ceil(64))
        } else {
            (decoded_positions(count), count.div_ceil(64))
        };
        if groups != call.groups {
            return false;
        }
        let Some(stop) = call.output.checked_add(bytes) else { return false };
        end = stop;
    }
    true
}

const KEEP: usize = 256;
type Staging<const N: usize> = Storage<Call<N>, KEEP>;

thread_local! {
    static INDEX_CALLS: std::cell::Cell<Vec<Call<5>>> = const { std::cell::Cell::new(Vec::new()) };
    static POSITION_CALLS: std::cell::Cell<Vec<Call<4>>> = const { std::cell::Cell::new(Vec::new()) };
}

struct Batch<'a, const N: usize> {
    program: &'a Program<N>,
    calls: Staging<N>,
    limit: usize,
}

fn staging_limit(policy: Policy, requests: usize, room: impl FnOnce() -> Option<u64>) -> Result<usize, Route> {
    if requests < policy.min {
        return Err(Route::FewRequests);
    }
    if requests > MAX {
        return Err(Route::ManyRequests);
    }
    if policy.space == DecoderSpace::Grow {
        return Ok(MAX);
    }
    let bytes = room().ok_or(Route::NoScratch)?;
    let records = (bytes / u64::from(STRIDE)).min(MAX as u64) as usize;
    (records >= policy.min).then_some(records).ok_or(Route::ShortRoom)
}

fn suffix(policy: Policy, count: usize, limit: usize) -> usize {
    if count < policy.min || count > MAX || limit < policy.min || (!policy.tail && count > limit) {
        return 0;
    }
    count.min(limit)
}

fn reserve_group<const N: usize, T>(
    policy: Policy, calls: &[Call<N>], limit: usize, valid_list: impl FnOnce() -> bool,
    reserve: impl FnOnce(usize, DecoderSpace) -> Option<T>,
) -> Result<(usize, T), Route> {
    let count = suffix(policy, calls.len(), limit);
    if count == 0 {
        return Err(if calls.len() < policy.min { Route::FewMisses } else { Route::NoFit });
    }
    if !eligible(calls, policy.min) {
        return Err(Route::Layout);
    }
    if !valid_list() {
        return Err(Route::ListType);
    }
    let range = reserve(count * WORDS, policy.space).ok_or(Route::Reservation)?;
    Ok((count, range))
}

impl<'a, const N: usize> Batch<'a, N> {
    fn start(
        program: &'a Program<N>, capacity: usize, room: impl FnOnce() -> Option<u64>,
        home: Option<&'static Slot<Call<N>>>,
    ) -> Result<Self, Route> {
        let limit = staging_limit(program.policy, capacity, room);
        #[cfg(feature = "diagnostics")]
        if matches!(limit, Err(Route::NoScratch | Route::ShortRoom)) {
            crate::trial_counts::RT_SMALL_GAP.add(1);
        }
        let limit = limit?;
        let mut calls = Staging::new(home, capacity);
        calls.try_reserve_exact(capacity).map_err(|_| Route::NoStaging)?;
        Ok(Self { program, calls, limit })
    }

    #[inline]
    fn push(&mut self, source: u64, output: u64, words: [u32; N], groups: u32) {
        // Each original request can issue at most once, including on
        // fallback from compact storage to the ordinary reservation.
        debug_assert!(self.calls.len() < self.calls.capacity());
        self.calls.push(Call { source, output, words, groups });
    }

    /// # Safety
    /// The original phase must still be bound. All sources and outputs
    /// remain valid for execution. No previous input writes or new work
    /// on the list may intervene in a collected phase.
    unsafe fn finish(&self, list: &HostList, inputs: &mut Option<input_writes::Inputs<N>>) -> (usize, Route) {
        // SAFETY: decoder_arguments grants an exclusive list-owned range
        // for the requested words. Ready holds the matching program.
        let (grouped, route) = unsafe {
            self.record(&list.list, inputs, |words, space| {
                let range = list.decoder_arguments(words, space);
                #[cfg(feature = "diagnostics")]
                if range.is_none() {
                    crate::trial_counts::RT_ALLOC_REFUSED.add(1);
                }
                range
            })
        };
        #[cfg(feature = "diagnostics")]
        if grouped == 0 {
            crate::trial_counts::RT_REPLAY_ROWS.add(self.calls.len() as u64);
        } else {
            let rows = if N == 5 { &crate::trial_counts::RT_INDEX_ROWS } else { &crate::trial_counts::RT_POSITION_ROWS };
            rows.add(grouped as u64);
            crate::trial_counts::RT_GROUPS.add(1);
            crate::trial_counts::RT_DIRECT_PREFIX.add((self.calls.len() - grouped) as u64);
        }
        if grouped != 0 {
            self.program.used.call_once(|| {
                tracing::info!(
                    constants = N, count = grouped, direct = self.calls.len() - grouped,
                    "RT decode indirect group used"
                );
            });
        }
        (grouped, route)
    }

    /// # Safety
    /// Same phase and lifetime requirements as finish. On success the
    /// callback supplies a valid, exclusive mapped range of the requested
    /// word count at the given buffer offset, held through execution.
    /// The caller must end the phase here and discard the input tracker.
    unsafe fn record(
        &self, list: &ID3D12GraphicsCommandList, inputs: &mut Option<input_writes::Inputs<N>>,
        reserve: impl FnOnce(usize, DecoderSpace) -> Option<(ID3D12Resource, u64, *mut u8)>,
    ) -> (usize, Route) {
        // Resolve every fallible decision, including the second check of
        // the live upload cursor, before emitting even the first command.
        let valid_list = || {
            // SAFETY: the caller holds this live list.
            matches!(unsafe { list.GetType() }, D3D12_COMMAND_LIST_TYPE_DIRECT | D3D12_COMMAND_LIST_TYPE_COMPUTE)
        };
        let reservation = reserve_group(self.program.policy, &self.calls, self.limit, valid_list, reserve);
        let (grouped, range, route) = match reservation {
            Ok((count, range)) => (count, Some(range), Route::Grouped),
            Err(reason) => (0, None, reason),
        };
        let (direct, indirect) = self.calls.split_at(self.calls.len() - grouped);
        for call in direct {
            // SAFETY: same live phase and arguments as the original direct loop.
            unsafe {
                if !input_writes::bind(inputs, list, call.source, call.words) {
                    list.SetComputeRoot32BitConstants(0, N as u32, call.words.as_ptr().cast(), 0);
                    list.SetComputeRootShaderResourceView(1, call.source);
                }
                list.SetComputeRootUnorderedAccessView(2, call.output);
                list.Dispatch(call.groups, 1, 1);
            }
        }
        if let Some((buffer, offset, data)) = range {
            debug_assert_eq!(offset % 4, 0);
            // SAFETY: exactly one tightly packed row per remaining call.
            // Write only. The resource and program stay live. ExecuteIndirect
            // clears the touched roots, so nothing may follow in this phase.
            unsafe {
                for (i, call) in indirect.iter().enumerate() {
                    let row = call.encode();
                    std::ptr::copy_nonoverlapping(
                        row.as_ptr().cast::<u8>(), data.add(i * STRIDE as usize), STRIDE as usize,
                    );
                }
                list.ExecuteIndirect(
                    &self.program.signature, grouped as u32, &buffer, offset, None::<&ID3D12Resource>, 0,
                );
            }
        }
        (grouped, route)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Each case has its own environment and OnceLocks. Simulate only the
    // final release-plan decision, never a D3D12 device or driver.
    #[cfg(feature = "windows-performance")]
    #[test]
    fn public_decoder_trials_require_the_whole_request_and_accepted_device() {
        use crate::local_performance::combined;
        use crate::rt::instance_search::trial_value;
        const CASE: &str = "LARP_TEST_DEVICE_DECISION";
        let Ok(case) = std::env::var(CASE) else {
            for case in ["partial", "unsupported", "supported"] {
                let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
                cmd.args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
                    .env(CASE, case)
                    .envs(combined::EXPECTED.iter().copied())
                    .env_remove("VODKA_TEST_JOINT")
                    .env_remove("VODKA_TEST_RT_DECODE_PACK")
                    .env_remove("VODKA_TEST_RT_DECODE_COUNTS");
                if case == "partial" {
                    cmd.env_remove("LARP_MIP_RECORDS");
                }
                let out = cmd.output().unwrap();
                assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed;"),
                    "{case}: {}", String::from_utf8_lossy(&out.stderr));
            }
            return;
        };
        combined::publish(combined::requested(), false);
        assert!(!combined::approved());
        assert_eq!(policy(), None);
        assert_eq!(trial_value("LARP_RT_PACKED_READS"), None);
        combined::select_device(case != "unsupported");
        let accepted = case == "supported";
        assert_eq!(combined::approved(), accepted);
        for &(key, value) in combined::EXPECTED {
            assert_eq!(crate::trial_env::var(key).ok().as_deref(), accepted.then_some(value), "{key}");
        }
        assert!(crate::trial_env::var_os("LARP_UNLISTED_OPTION").is_none());
        let native = accepted && cfg!(windows) && !crate::vendor::runs_under_wine();
        assert_eq!(policy().map(|p| p.space), native.then_some(DecoderSpace::Reuse));
        assert_eq!(trial_value("LARP_RT_PACKED_READS").as_deref(), native.then_some("blocks"));
        assert_eq!(trial_value("LARP_RT_POSITION_READS").as_deref(), native.then_some("adjacent"));
        assert_eq!(retained::mode(false, false),
            if native { retained::Mode::Pooled } else { retained::Mode::Off });
    }

    #[test]
    fn staging_reuses_only_small_empty_vectors_and_respects_the_worker_bound() {
        INDEX_CALLS.with(|s| s.set(Vec::new()));
        let mut calls = Staging::new(Some(&INDEX_CALLS), 12);
        calls.try_reserve_exact(12).unwrap();
        calls.push(Call { source: 0x1000, output: 0x2000, words: [1, 0, 0, 22, 4096], groups: 1 });
        let p = calls.as_ptr();
        drop(calls);
        let mut full = Staging::new(Some(&INDEX_CALLS), MAX);
        full.try_reserve_exact(MAX).unwrap();
        assert_ne!(full.as_ptr(), p);
        drop(full);
        let again = Staging::new(Some(&INDEX_CALLS), 8);
        assert_eq!(again.as_ptr(), p);
        assert!(again.is_empty());
        let tables = 64 * (std::mem::size_of::<Option<(u64, [u32; 4], u64)>>()
            + std::mem::size_of::<Option<(u64, [u32; 5], u64)>>());
        let commands = KEEP * (std::mem::size_of::<Call<4>>() + std::mem::size_of::<Call<5>>());
        assert!(commands + tables + 2 * 1024 <= 28 * 1024);
    }

    #[test]
    fn require_an_independent_native_decoder_and_bounded_requests() {
        for name in ["indices", "positions", "both", "dense", "grow", "tail", "slack", "reuse", "guarded"] {
            let p = select(name, true, true, true, false).unwrap();
            assert_eq!(p.min, if name == "dense" { 32 } else { 8 });
            assert_eq!(p.indices, name != "positions");
            assert_eq!(p.positions, name != "indices");
            let space = match name {
                "slack" => DecoderSpace::Slack,
                "reuse" => DecoderSpace::Reuse,
                "guarded" => DecoderSpace::Guarded,
                "grow" => DecoderSpace::Grow,
                _ => DecoderSpace::Current,
            };
            assert_eq!(p.space, space);
            assert_eq!(p.tail, matches!(name, "tail" | "slack" | "reuse" | "guarded"));
            for skip in 0..4 {
                assert!(select(name, skip != 0, skip != 1, skip != 2, skip == 3).is_none());
            }
        }
        for name in ["0", "1", "", "Both", "both ", "on"] {
            assert!(select(name, true, true, true, false).is_none());
        }
    }

    #[test]
    fn decoder_preflight_classifies_request_and_scratch_limits_without_reserving() {
        let reuse = select("reuse", true, true, true, false).unwrap();
        for requests in [0, 1, 7, MAX + 1, usize::MAX] {
            let reason = if requests < 8 { Route::FewRequests } else { Route::ManyRequests };
            assert_eq!(staging_limit(reuse, requests, || panic!("no scratch probe")), Err(reason));
        }
        for requests in [8, MAX] {
            assert_eq!(staging_limit(reuse, requests, || None), Err(Route::NoScratch));
            assert_eq!(staging_limit(reuse, requests, || Some(0)), Err(Route::ShortRoom));
            assert_eq!(staging_limit(reuse, requests, || Some(383)), Err(Route::ShortRoom));
            assert_eq!(staging_limit(reuse, requests, || Some(384)), Ok(8));
        }
    }

    #[test]
    fn group_only_a_fitting_suffix_after_counting_real_misses() {
        let both = select("both", true, true, true, false).unwrap();
        let tail = select("tail", true, true, true, false).unwrap();
        let dense = select("dense", true, true, true, false).unwrap();
        let grow = select("grow", true, true, true, false).unwrap();
        assert_eq!(staging_limit(grow, MAX, || panic!("growth should skip the space check")), Ok(MAX));
        assert_eq!(staging_limit(tail, MAX, || Some(u64::MAX)), Ok(MAX));
        assert_eq!(staging_limit(dense, MAX, || Some(32 * 48 - 1)), Err(Route::ShortRoom));
        assert_eq!(staging_limit(dense, MAX, || Some(32 * 48)), Ok(32));
        for room in 0..=MAX + 1 {
            let bytes = room as u64 * 48 + 47;
            let limit = staging_limit(tail, MAX, || Some(bytes)).ok();
            assert_eq!(limit, (room >= 8).then_some(room.min(MAX)));
            assert_eq!(staging_limit(both, MAX, || Some(bytes)).ok(), limit);
            for misses in [0, 7, 8, 9, 32, room.saturating_sub(1), room, room + 1, MAX, MAX + 1] {
                let valid = (8..=MAX).contains(&misses) && room >= 8;
                let full = if valid && misses <= room { misses } else { 0 };
                let partial = if valid { misses.min(room) } else { 0 };
                assert_eq!(suffix(both, misses, limit.unwrap_or(0)), full);
                assert_eq!(suffix(tail, misses, limit.unwrap_or(0)), partial);
                for mode in ["slack", "reuse", "guarded"] {
                    let p = select(mode, true, true, true, false).unwrap();
                    assert_eq!(staging_limit(p, MAX, || Some(bytes)).ok(), limit);
                    assert_eq!(suffix(p, misses, limit.unwrap_or(0)), partial);
                }
            }
        }
    }

    #[test]
    fn indirect_layout_preserves_every_word_address_and_dispatch() {
        for (args, n) in [(arguments::<4>(), 4), (arguments::<5>(), 5)] {
            assert_eq!(args[0].Type, D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT);
            assert_eq!(args[1].Type, D3D12_INDIRECT_ARGUMENT_TYPE_SHADER_RESOURCE_VIEW);
            assert_eq!(args[2].Type, D3D12_INDIRECT_ARGUMENT_TYPE_UNORDERED_ACCESS_VIEW);
            assert_eq!(args[3].Type, D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH);
            // SAFETY: the tags above identify the active fields.
            unsafe {
                assert_eq!(args[1].Anonymous.ShaderResourceView.RootParameterIndex, 1);
                assert_eq!(args[2].Anonymous.UnorderedAccessView.RootParameterIndex, 2);
                let c = args[0].Anonymous.Constant;
                assert_eq!((c.RootParameterIndex, c.DestOffsetIn32BitValues, c.Num32BitValuesToSet), (0, 0, n));
            }
        }
        let source = 0x1020_3040_5060_7080;
        let output = 0x90a0_b0c0_d0e0_f000;
        let pos = Call { source, output, words: [65, 8, 12, 0], groups: 2 };
        let idx = Call { source, output, words: [129, 1, 4, 70000, 1024], groups: 2 };
        assert_eq!(pos.encode(), [65, 8, 12, 0, 0x50607080, 0x10203040, 0xd0e0f000, 0x90a0b0c0, 2, 1, 1, 0]);
        assert_eq!(idx.encode(), [129, 1, 4, 70000, 1024, 0x50607080, 0x10203040, 0xd0e0f000, 0x90a0b0c0, 2, 1, 1]);
        assert_eq!(std::mem::size_of_val(&idx.encode()), STRIDE as usize);
        assert!(eligible(&[pos], 1) && eligible(&[idx], 1));
    }

    #[test]
    fn one_invalid_or_overlapping_output_keeps_the_whole_phase_direct() {
        let mut calls: Vec<_> = (0..32u64).map(|i| Call {
            source: 0x10000 + i * 2048, output: 0x1000000 + i * 1024, words: [65, 8, 0, 0], groups: 2,
        }).collect();
        assert!(eligible(&calls, 32));
        assert!(eligible(&calls[..8], 8));
        assert!(!eligible(&calls[..7], 8));
        let end = calls[31];
        for bad in [
            Call { source: 0, ..end }, Call { source: end.source + 4, ..end },
            Call { output: 0, ..end }, Call { output: end.output - 256, ..end },
            Call { output: end.output + 4, ..end }, Call { output: u64::MAX - 255, ..end },
            Call { groups: 0, ..end }, Call { groups: 65536, ..end }, Call { groups: 1, ..end },
            Call { words: [0, 8, 0, 0], ..end },
        ] {
            calls[31] = bad;
            assert!(!eligible(&calls, 8), "{bad:?}");
        }
        calls[31] = end;
        calls.swap(8, 9);
        assert!(!eligible(&calls, 8));
    }

    #[test]
    fn decoder_replay_reason_keeps_checks_ordered_and_reserves_only_a_legal_suffix() {
        fn unexpected(_: usize, _: DecoderSpace) -> Option<()> {
            panic!("unexpected range reservation");
        }
        let reuse = select("reuse", true, true, true, false).unwrap();
        let full = select("both", true, true, true, false).unwrap();
        let mut calls: [Call<4>; 9] = std::array::from_fn(|i| Call {
            source: 0x1000 + i as u64 * 256, output: 0x10000 + i as u64 * 256,
            words: [3, 8, 0, 0], groups: 1,
        });
        let no_list = || -> bool { panic!("unexpected list probe") };
        for n in [0, 7] {
            assert_eq!(reserve_group(reuse, &calls[..n], 8, no_list, unexpected), Err(Route::FewMisses));
        }
        assert_eq!(reserve_group(full, &calls, 8, no_list, unexpected), Err(Route::NoFit));
        calls[0].source += 4; // Even a bad direct prefix rejects the whole group.
        assert_eq!(reserve_group(reuse, &calls, 8, no_list, unexpected), Err(Route::Layout));
        calls[0].source -= 4;
        assert_eq!(reserve_group(reuse, &calls, 8, || false, unexpected), Err(Route::ListType));
        let refused = reserve_group(reuse, &calls, 8, || true, |_, _| None::<()>);
        assert_eq!(refused, Err(Route::Reservation));
        let grouped = reserve_group(reuse, &calls, 8, || true, |n, space| Some((n, space)));
        assert_eq!(grouped, Ok((8, (8 * WORDS, DecoderSpace::Reuse))));
    }

    #[test]
    fn compact_hits_emit_only_actual_jobs_and_preserve_a_direct_tail() {
        use super::super::{DecodeCursor, RecentDecodes, position_key};
        let base = 0x1_0000_0000;
        for unique in [7, 8, 9, 31, 32] {
            let mut cursor = DecodeCursor { base, at: 0, packed: true };
            let mut cache = RecentDecodes::default();
            let mut calls = Vec::new();
            #[cfg(feature = "local-performance")]
            let mut bypass = Phase::<4> { batch: Err(Route::NoScratch), requests: 4 * unique as usize, direct: 0 };
            for i in 0..unique {
                let source = base + 0x8000 + 4096 * i;
                let words = position_key(3, 8, 0);
                for _ in 0..4 {
                    let result = cursor.output(&mut cache, source, words, decoded_positions(3), |output| {
                        #[cfg(feature = "local-performance")]
                        assert!(!bypass.stage(source, output, words, 1));
                        calls.push(Call { source, output, words, groups: 1 });
                    });
                    assert_eq!(result, base + 256 * i);
                }
            }
            assert_eq!(calls.len(), unique as usize);
            #[cfg(feature = "local-performance")]
            assert_eq!((bypass.direct, bypass.requests - bypass.direct), (calls.len(), 3 * calls.len()));
            assert_eq!(cursor.at, 256 * unique);
            for min in [8, 32] {
                assert_eq!(eligible(&calls, min), unique as usize >= min);
            }
        }
    }

    // One full padded group at the end of every input and output, even
    // for 129 vertices. Leave a visible guard in each destination slot.
    const SLOT: usize = 4096;
    const COUNT: usize = 12;
    const BYTES: usize = SLOT * COUNT;

    fn verify<const N: usize>(
        device: &ID3D12Device, pass: &Pass, kind: D3D12_COMMAND_LIST_TYPE,
        input: &[u8], roots: &[([u32; N], u32)], expected: &[u8], mode: &str,
        home: Option<&'static Slot<Call<N>>>,
    ) {
        use super::super::cpu_overhaul_tests::warp_heap_buffer;
        use crate::host::transition;
        let buffer = |bytes, heap| warp_heap_buffer(device, bytes as u64, heap).expect("WARP buffer");
        let (policy, room, grouped) = match mode {
            "full" => ("both", COUNT, COUNT),
            #[cfg(feature = "local-performance")]
            "first" => ("reuse", COUNT, COUNT),
            "tail" => ("tail", 8, 8),
            "refuse" => ("tail", 8, 0),
            "slack" => ("slack", 8, 8),
            "reuse" => ("reuse", 8, 8),
            "guarded" => ("guarded", 8, 8),
            "stale" => ("slack", 8, 0),
            _ => unreachable!(),
        };
        let program = Program::<N>::make(device, pass, select(policy, true, true, true, false).unwrap())
            .expect("decoder command signature");
        assert_eq!((input.len(), roots.len(), expected.len()), (BYTES, COUNT, BYTES));
        let first = mode == "first";
        let offset = if first { 0 } else { 16 };
        let in_buffer = buffer(BYTES, D3D12_HEAP_TYPE_UPLOAD);
        let poison = buffer(BYTES * 2, D3D12_HEAP_TYPE_UPLOAD);
        let output = buffer(BYTES * 2, D3D12_HEAP_TYPE_DEFAULT);
        let visible = offset + room * STRIDE as usize;
        let width = if mode == "guarded" { 8 * visible } else { visible };
        let args = if first {
            buffer(256 << 10, D3D12_HEAP_TYPE_GPU_UPLOAD)
        } else {
            buffer(width, D3D12_HEAP_TYPE_UPLOAD)
        };
        let readback = buffer(BYTES * 2, D3D12_HEAP_TYPE_READBACK);

        // SAFETY: every source and destination span is backed through the
        // entire launch, including inactive lanes. Direct and indirect
        // phases write disjoint halves. The helper holds every reference.
        unsafe {
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: kind, ..Default::default()
            }).unwrap();
            let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).unwrap();
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &alloc, Some(&pass.pso)).unwrap();
            let mut ptr = std::ptr::null_mut();
            in_buffer.Map(0, None, Some(&mut ptr)).unwrap();
            std::ptr::copy_nonoverlapping(input.as_ptr(), ptr.cast::<u8>(), BYTES);
            in_buffer.Unmap(0, None);
            poison.Map(0, None, Some(&mut ptr)).unwrap();
            ptr.cast::<u8>().write_bytes(0xcd, BYTES * 2);
            poison.Unmap(0, None);
            list.ResourceBarrier(&[transition(&output, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST)]);
            list.CopyBufferRegion(&output, 0, &poison, 0, (BYTES * 2) as u64);
            list.ResourceBarrier(&[transition(
                &output, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )]);
            let mut argument_ptr = std::ptr::null_mut();
            args.Map(0, None, Some(&mut argument_ptr)).unwrap();
            let skipped = matches!(mode, "slack" | "reuse" | "stale");
            let mut staging = crate::host::decoder_space::Fixture::new(
                &args, argument_ptr.cast(), offset as u64, skipped,
            );
            let space = program.policy.space;
            if !first {
                assert_eq!(staging.room(space), (room * STRIDE as usize) as u64);
            }
            // Seed the spare with a stale record. Require the same empty
            // allocation on entry and after recording, even on refusal.
            let saved = home.map(|slot| {
                let mut v = Staging::new(Some(slot), COUNT);
                v.try_reserve_exact(COUNT).unwrap();
                v.push(Call { source: 0, output: 0, words: [u32::MAX; N], groups: 0 });
                let p = v.as_ptr();
                drop(v);
                p
            });
            let mut batch = Batch::start(&program, COUNT, || {
                Some(if first { 256 << 10 } else { staging.room(space) })
            }, home).unwrap();
            assert!(batch.calls.is_empty());
            if let Some(p) = saved {
                assert_eq!(p, batch.calls.as_ptr());
            }
            list.SetComputeRootSignature(&pass.root);
            for (i, &(words, groups)) in roots.iter().enumerate() {
                let source = in_buffer.GetGPUVirtualAddress() + (i * SLOT) as u64;
                let out = output.GetGPUVirtualAddress() + (i * SLOT) as u64;
                list.SetComputeRoot32BitConstants(0, N as u32, words.as_ptr().cast(), 0);
                list.SetComputeRootShaderResourceView(1, source);
                list.SetComputeRootUnorderedAccessView(2, out);
                list.Dispatch(groups, 1, 1);
                batch.push(source, out + BYTES as u64, words, groups);
            }
            assert!(eligible(&batch.calls, program.policy.min));
            argument_ptr.cast::<u8>().write_bytes(0, offset);
            if matches!(mode, "refuse" | "stale") {
                // Consume this range after the hint but before the live
                // reservation. The full phase must replay directly.
                assert!(staging.reserve(space, room * WORDS).is_some());
            }
            let pass_id = if N == 5 { input_writes::Pass::Indices } else { input_writes::Pass::Positions };
            let mut inputs = Some(input_writes::test_span::<N>(pass_id));
            let mut reserved = false;
            let (count, route) = batch.record(&list, &mut inputs, |words, requested| {
                assert_eq!(words, room * WORDS);
                assert_eq!(requested, space);
                reserved = true;
                #[cfg(feature = "local-performance")]
                if first {
                    let (next, slice) = crate::host::decoder_space::Fixture::attach_card(
                        &args, argument_ptr.cast(), words,
                    );
                    staging = next;
                    return Some(slice);
                }
                let result = staging.reserve(requested, words);
                if let Some((_, at, data)) = result.as_ref() {
                    assert_eq!(*at, offset as u64);
                    assert_eq!(*data, argument_ptr.cast::<u8>().add(offset));
                }
                result
            });
            assert!(reserved);
            assert_eq!(count, grouped);
            assert_eq!(route, if grouped == 0 { Route::Reservation } else { Route::Grouped });
            drop(batch);
            if let Some(p) = saved {
                let spare = Staging::new(home, COUNT);
                assert!(spare.is_empty());
                assert_eq!(p, spare.as_ptr());
            }
            if first {
                let used = (COUNT * STRIDE as usize) as u64;
                assert_eq!(staging.room(space), (256 << 10) - used);
                let (_, after, _) = staging.reserve(space, WORDS).unwrap();
                assert_eq!(after, used);
            } else {
                assert_eq!(staging.room(space), 0);
            }
            drop(staging);
            args.Unmap(0, None);
            list.ResourceBarrier(&[transition(
                &output, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            list.CopyBufferRegion(&readback, 0, &output, 0, (BYTES * 2) as u64);
            list.Close().unwrap();
            let (readback, ..) = crate::device_test::submit(
                device, &queue, &alloc, &list,
                (readback, in_buffer, poison, output, args, program.signature.clone(), pass.root.clone(), pass.pso.clone()),
            );
            readback.Map(0, None, Some(&mut ptr)).unwrap();
            let result = std::slice::from_raw_parts(ptr.cast::<u8>(), BYTES * 2);
            let direct = result[..BYTES].iter().zip(expected).position(|(a, b)| a != b);
            let grouped = result[BYTES..].iter().zip(expected).position(|(a, b)| a != b);
            readback.Unmap(0, None);
            assert_eq!((direct, grouped), (None, None), "decoder {N} on {kind:?}, {mode}");
        }
    }

    #[test]
    #[ignore = "isolated WARP decoder dispatch parity"]
    fn warp_compares_indirect_geometry_on_direct_and_compute_queues() {
        use super::super::{DECODE, DECODE_ROOT, POSITIONS, POSITIONS_ROOT, pass};
        let device = crate::device_test::warp().expect("WARP device");
        let indices = pass(&device, "test indices", DECODE, &DECODE_ROOT).unwrap();
        let positions = pass(&device, "test positions", POSITIONS, &POSITIONS_ROOT).unwrap();
        compare_decoders(device, indices, positions, false);
    }

    #[cfg(feature = "local-performance")]
    #[test]
    #[ignore = "WARP indirect parity for the selected combined decoders"]
    fn warp_combined_indirect_geometry_on_direct_and_compute_queues() {
        let device = crate::device_test::warp().expect("WARP device");
        let indices = super::super::packed_reads::combined_fixture(&device);
        let positions = super::super::position_reads::combined_fixture(&device);
        compare_decoders(device, indices, positions, false);
    }

    #[cfg(all(windows, feature = "local-performance", not(any(feature = "continuation", feature = "diagnostics"))))]
    #[test]
    #[ignore = "isolated native decoder test with GPU upload memory"]
    fn native_decoder_first_uses_a_private_mapped_chunk_on_both_queues() {
        let device = crate::device_test::local_device().expect("matching local D3D12 adapter");
        let indices = super::super::packed_reads::combined_fixture(&device);
        let positions = super::super::position_reads::combined_fixture(&device);
        compare_decoders(device, indices, positions, true);
    }

    fn compare_decoders(device: ID3D12Device, indices: Pass, positions: Pass, native: bool) {
        use super::super::{index_key, position_key};
        let mut ib = vec![0u8; BYTES];
        let mut vb = vec![0u8; BYTES];
        let mut decoded = vec![0xcdu8; BYTES];
        let mut xyz = vec![0xcdu8; BYTES];
        let mut ir = Vec::new();
        let mut vr = Vec::new();
        let write = |buf: &mut [u8], at: usize, value: u32| {
            buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
        };
        for (i, n) in [1usize, 2, 3, 4, 5, 7, 17, 63, 64, 65, 128, 129].into_iter().enumerate() {
            let base = i * SLOT;
            let bias = (i % 4) * 4;
            let start = base + bias;
            let swap = i % 2 != 0;
            let first = 28;
            let stream = first + 4 * n;
            assert!(bias + stream + 8 <= SLOT);
            write(&mut ib, start, 1);
            write(&mut ib, start + 4, n as u32);
            let a = (i * 3 + 1) as u16;
            for (offset, value) in [a, a + 1, a + 2, a + 3].into_iter().enumerate() {
                let at = start + stream + 2 * offset;
                ib[at..at + 2].copy_from_slice(&value.to_le_bytes());
            }
            for triangle in 0..n {
                write(&mut ib, start + first + triangle * 4, (1 << 7) | (2 << 14));
                let order = if swap { [a + 2, a + 1, a] } else { [a, a + 1, a + 2] };
                for (j, value) in order.into_iter().enumerate() {
                    let at = base + triangle * 6 + j * 2;
                    decoded[at..at + 2].copy_from_slice(&value.to_le_bytes());
                }
            }
            if n % 2 != 0 {
                decoded[base + n * 6..base + n * 6 + 6].fill(0);
            }
            ir.push((index_key(n as u32, swap, bias as u64, 1024, (stream + 8) as u32), n.div_ceil(128) as u32));

            let stride = if swap { 12 } else { 8 };
            assert!(bias + 32 + n.div_ceil(64) * 64 * stride <= SLOT);
            assert!(n.div_ceil(64) * 64 * 12 < SLOT);
            for j in 0..3 {
                write(&mut vb, start + j * 4, (i as f32).to_bits());
                write(&mut vb, start + 16 + j * 4, 1.0f32.to_bits());
            }
            write(&mut vb, start + 12, 2);
            for v in 0..n {
                let at = start + 32 + v * stride;
                write(&mut vb, at, ((v as u32 + 1) << 8) | 3);
                write(&mut vb, at + 4, 7 << 16);
                for (j, value) in [v + 1, 3, 7].into_iter().enumerate() {
                    write(&mut xyz, base + v * 12 + j * 4, ((value + i) as f32).to_bits());
                }
            }
            vr.push((position_key(n as u32, stride as u32, bias as u64), n.div_ceil(64) as u32));
        }
        for kind in [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COMPUTE] {
            if native {
                for pooled in [false, true] {
                    verify(&device, &indices, kind, &ib, &ir, &decoded, "first", pooled.then_some(&INDEX_CALLS));
                    verify(&device, &positions, kind, &vb, &vr, &xyz, "first", pooled.then_some(&POSITION_CALLS));
                }
            }
            for mode in ["full", "tail", "refuse", "slack", "reuse", "guarded", "stale"] {
                for pooled in [false, true] {
                    verify(&device, &indices, kind, &ib, &ir, &decoded, mode, pooled.then_some(&INDEX_CALLS));
                    verify(&device, &positions, kind, &vb, &vr, &xyz, mode, pooled.then_some(&POSITION_CALLS));
                }
            }
        }
        if native {
            eprintln!("Hardware decoder dispatch verified for 1088 direct and 448 indirect outputs");
        } else {
            eprintln!("WARP decoder dispatch verified for 992 direct and 352 indirect outputs");
        }
    }
}
