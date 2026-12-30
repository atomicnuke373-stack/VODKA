//! Group the same already-clamped dispatches using a signature that sets
//! only USER_GROUP_BASE. Use the ordinary split reservation and budget.

use super::{
    Clamp, FINAL_GATHER, IN_PARTS, PART, PART_BYTES, SPLIT, SPLIT_BYTES, SplitFlags,
    clamp, clamp_into_at, host, make_from, single, validate_layout,
};
use crate::host::HostList;
use crate::pipeline::host::HostPipeline;
use std::sync::OnceLock;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

#[cfg(test)]
mod readback;

const STRIDE: u32 = 16;
const SHORT: u32 = 4;
const ROWS: u64 = 5 * 4;
const THIRD_FULL: u64 = 14 * 4;
const FINAL_FLAGS: u64 = 15 * 4;
const LAST: u64 = 17 * 4;
const _: () = assert!(SPLIT == 6 && PART_BYTES == 12 && LAST + 4 == SPLIT_BYTES);
const _: () = assert!(ROWS + 4 * PART_BYTES == LAST && ROWS + 3 * PART_BYTES == THIRD_FULL);
const _: () = assert!(SHORT as u64 * STRIDE as u64 <= SPLIT_BYTES);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Observe,
    Short,
    Prefix,
    Combined,
}

fn select(value: &str, native: bool, clean: bool, hardware: bool, mixed: bool) -> Option<Mode> {
    if !native || !clean || !hardware || mixed {
        return None;
    }
    Some(match value {
        "observe" => Mode::Observe,
        "short" => Mode::Short,
        "prefix" => Mode::Prefix,
        "combined" => Mode::Combined,
        _ => return None,
    })
}

fn mode() -> Option<Mode> {
    static MODE: OnceLock<Option<Mode>> = OnceLock::new();
    *MODE.get_or_init(|| select(
        &crate::trial_env::var("LARP_SPLIT_COMMANDS").ok()?,
        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
        std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
        std::env::var("LARP_RT").as_deref() == Ok("hardware"),
        crate::joint::active() || std::env::var_os("VODKA_TEST_JOINT").is_some(),
    ))
}

pub(crate) fn requested() -> bool {
    mode().is_some()
}

fn accepts(mode: Mode, n: u32) -> bool {
    (2..=SPLIT).contains(&n) && match mode {
        Mode::Observe | Mode::Combined => true,
        Mode::Short => n <= SHORT,
        Mode::Prefix => n > SHORT,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Root {
    param: u32,
    index: u32,
    width: u32,
}

impl Root {
    fn checked((param, index): (u32, u32), (slot, width): (u32, u32)) -> Option<Self> {
        (param == slot && param < 64 && index < width && width <= 64 && width.is_multiple_of(4))
            .then_some(Self { param, index, width })
    }

    fn arguments(self) -> [D3D12_INDIRECT_ARGUMENT_DESC; 2] {
        let mut constant = D3D12_INDIRECT_ARGUMENT_DESC {
            Type: D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT, ..Default::default()
        };
        constant.Anonymous.Constant = D3D12_INDIRECT_ARGUMENT_DESC_0_1 {
            RootParameterIndex: self.param,
            DestOffsetIn32BitValues: self.index,
            Num32BitValuesToSet: 1,
        };
        let dispatch = D3D12_INDIRECT_ARGUMENT_DESC {
            Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, ..Default::default()
        };
        [constant, dispatch]
    }

    fn create(self, device: &ID3D12Device, root: &ID3D12RootSignature) -> Option<ID3D12CommandSignature> {
        let args = self.arguments();
        let desc = D3D12_COMMAND_SIGNATURE_DESC {
            ByteStride: STRIDE, NumArgumentDescs: 2, pArgumentDescs: args.as_ptr(), NodeMask: 0,
        };
        let mut signature: Option<ID3D12CommandSignature> = None;
        // SAFETY: the checked location belongs to this compute root.
        // The two descriptors and root stay live during creation.
        unsafe { device.CreateCommandSignature(&desc, root, &mut signature) }.ok()?;
        signature
    }
}

// Permanently own the matching roots and the successful signatures,
// including while a queue replays an older list. Cache a refusal too.
// Never call the driver while initializing a slot or holding a lock.
struct Entry {
    root: ID3D12RootSignature,
    location: Root,
    command: Option<ID3D12CommandSignature>,
}

fn cached<'a, T>(
    slots: &'a [OnceLock<T>], matches: impl Fn(&T) -> bool, create: impl FnOnce() -> T,
) -> Option<&'a T> {
    for (i, slot) in slots.iter().enumerate() {
        if let Some(entry) = slot.get() {
            if matches(entry) {
                return Some(entry);
            }
            continue;
        }
        let mut pending = create();
        for candidate in &slots[i..] {
            match candidate.set(pending) {
                Ok(()) => return candidate.get(),
                Err(value) => pending = value,
            }
            if let Some(entry) = candidate.get().filter(|entry| matches(entry)) {
                return Some(entry);
            }
        }
        break;
    }
    None
}

fn signature(
    device: &ID3D12Device, root: &ID3D12RootSignature, location: Root,
) -> Option<&'static ID3D12CommandSignature> {
    static ENTRIES: [OnceLock<Entry>; 64] = [const { OnceLock::new() }; 64];
    cached(
        &ENTRIES,
        |entry| entry.root.as_raw() == root.as_raw() && entry.location == location,
        || Entry { root: root.clone(), location, command: location.create(device, root) },
    )?.command.as_ref()
}

// Up to four records fit in the ordinary 72-byte reservation. For
// five or six parts, emit a full-row prefix count and one variable
// record. Only one-dimensional work can have a nonempty prefix.
// The remaining thirteen words hold complete ordinary rows and
// predicates for any later fallback. No second reservation is needed.
const WRITE: &str = r#"    if (!active) {
        return;
    }
    if (over) {
        groups = uint3(0, 0, 0);
    }
    uint limit_parts = min(SPLIT, max(2u, (has_count >> 8u) & 7u));
    if (limit_parts <= 4u) {
        for (uint k = 0u; k < limit_parts; k++) {
            uint shift = k * PART;
            uint offset = k * 4u;
            dst_args[offset] = shift;
            dst_args[offset + 1u] = groups.x > shift ? min(PART, groups.x - shift) : 0u;
            dst_args[offset + 2u] = groups.y;
            dst_args[offset + 3u] = groups.z;
        }
        return;
    }
    uint complete = 0u;
    if (groups.y == 1u && groups.z == 1u) {
        complete = min(limit_parts - 1u, (max(1u, groups.x) - 1u) / PART);
    }
    uint last_base = complete * PART;
    dst_args[0] = complete;
    dst_args[1] = last_base;
    dst_args[2] = min(PART, groups.x - last_base);
    dst_args[3] = groups.y;
    dst_args[4] = groups.z;
    uint rows = limit_parts == 5u ? 4u : 3u;
    for (uint i = 0u; i < rows; i++) {
        uint base = i * PART;
        uint at = 5u + 3u * i;
        dst_args[at] = groups.x > base ? min(PART, groups.x - base) : 0u;
        dst_args[at + 1u] = groups.y;
        dst_args[at + 2u] = groups.z;
    }
    if (limit_parts == 5u) {
        dst_args[17] = complete == 4u ? 1u : 0u;
    } else {
        dst_args[14] = complete > 3u ? 1u : 0u;
        dst_args[15] = complete == 3u ? 1u : 0u;
        dst_args[16] = complete == 4u ? 1u : 0u;
        dst_args[17] = complete == 5u ? 1u : 0u;
    }
}
"#;

fn source(scalar: bool) -> String {
    if scalar {
        single::with_output(WRITE)
    } else {
        super::program_source(
            SPLIT, super::GROUP_ENTRY, super::GROUP_INIT, super::GROUP_CHARGE, super::GROUP_REPORT, WRITE,
        )
    }
}

fn writer(device: &ID3D12Device) -> Option<&'static (Clamp, bool)> {
    static WRITER: OnceLock<Option<(Clamp, bool)>> = OnceLock::new();
    WRITER.get_or_init(|| {
        let scalar = single::supports_split(clamp()?);
        if let Ok(pass) = make_from(device, &source(scalar)) {
            return Some((pass, scalar));
        }
        if scalar && let Ok(pass) = make_from(device, &source(false)) {
            tracing::warn!("Using the group shader for packed dispatches");
            return Some((pass, false));
        }
        tracing::warn!("Packed argument writer unavailable, keeping the ordinary split");
        None
    }).as_ref()
}

fn full_rows() -> [[u32; 4]; SPLIT as usize - 1] {
    std::array::from_fn(|i| [i as u32 * PART, PART, 1, 1])
}

fn prefix_table() -> Option<&'static ID3D12Resource> {
    static TABLE: OnceLock<Option<ID3D12Resource>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let rows = full_rows();
        let bytes = std::mem::size_of_val(&rows);
        let (upload, data) = host()?.upload_buffer(crate::hostmem::Pool::Bind, bytes as u64)?;
        if data.is_null() {
            return None;
        }
        // SAFETY: upload_buffer mapped this entire range for writing.
        // Its contents are immutable after publication in TABLE.
        unsafe {
            std::ptr::copy_nonoverlapping(rows.as_ptr().cast::<u8>(), data, bytes);
            upload.Unmap(0, None);
        }
        Some(upload)
    }).as_ref()
}

// Build the device-wide writer and immutable prefix during ordinary
// startup. Per-root command signatures still require their live pipeline.
#[cfg(feature = "local-performance")]
pub(crate) fn prewarm(device: &ID3D12Device) {
    if !crate::local_performance::descriptors() {
        return;
    }
    let Some(mode) = mode() else { return };
    if mode == Mode::Observe {
        return;
    }
    let Some((_, scalar)) = writer(device) else { return };
    let prefix = matches!(mode, Mode::Prefix | Mode::Combined) && prefix_table().is_some();
    tracing::info!(?mode, scalar = *scalar, prefix, "graphics: packed split writer ready");
}

pub(crate) struct Batch<'a> {
    location: Root,
    parts: u32,
    command: &'a ID3D12CommandSignature,
    full: Option<&'a ID3D12Resource>,
}

impl Batch<'_> {
    pub(crate) fn width(&self) -> u32 {
        self.location.width
    }

    // A live image is required for the fast path. Restore the complete
    // block after each signature with a constant, including before the
    // variable tail. Never rebuild neighbouring values from title data.
    //
    // SAFETY: the caller bound this compute pipeline and root on a live
    // list. The ordinary signature is dispatch-only with 12-byte stride.
    // This batch belongs to the 72-byte range at the supplied offset,
    // written by our clamp and ordered for indirect access.
    pub(crate) unsafe fn issue(
        &self,
        list: &ID3D12GraphicsCommandList,
        ordinary: &ID3D12CommandSignature,
        args: &ID3D12Resource,
        at: u64,
        words: Option<&[u32]>,
    ) {
        let Root { param, index, width } = self.location;
        let words = words.filter(|w| w.len() == width as usize && w.get(index as usize) == Some(&0));
        // SAFETY: see caller contract. The full prefix has at most five
        // entries, and the final record is in words 1 through 4. The
        // short form uses at most 16 words. All offsets are word aligned.
        unsafe {
            if let Some(image) = words {
                if let Some(full) = self.full {
                    list.ExecuteIndirect(self.command, self.parts - 1, full, 0, Some(args), at);
                    list.SetComputeRoot32BitConstants(param, width, image.as_ptr().cast(), 0);
                    list.ExecuteIndirect(self.command, 1, args, at + 4, None, 0);
                } else {
                    list.ExecuteIndirect(self.command, self.parts, args, at, None, 0);
                }
                list.SetComputeRoot32BitConstants(param, width, image.as_ptr().cast(), 0);
                #[cfg(feature = "diagnostics")]
                crate::trial_counts::split(self.parts, true);
                #[cfg(feature = "local-performance")]
                {
                    static FIRST_GROUP: std::sync::Once = std::sync::Once::new();
                    FIRST_GROUP.call_once(|| tracing::info!(parts = self.parts, "graphics: grouped split commands issued"));
                }
            } else {
                // No fast command was issued. The first four rows of five
                // or three of six are ready to use. For six, word 17
                // selects both a full row at index 4 and the tail at 5.
                // A given index can never run both a full and a tail row.
                for i in 0..self.parts {
                    list.SetComputeRoot32BitConstant(param, i * PART, index);
                    let offset = u64::from(i);
                    if let Some(full) = self.full {
                        let rows = if self.parts == 5 { 4 } else { 3 };
                        if i < rows {
                            list.ExecuteIndirect(ordinary, 1, args, at + ROWS + offset * PART_BYTES, None, 0);
                        } else {
                            if i + 1 < self.parts {
                                let flag = if i == 3 { THIRD_FULL } else { LAST };
                                list.ExecuteIndirect(ordinary, 1, full, 4, Some(args), at + flag);
                            }
                            let tail = if self.parts == 5 { LAST } else { FINAL_FLAGS + (offset - 3) * 4 };
                            list.ExecuteIndirect(ordinary, 1, args, at + 8, Some(args), at + tail);
                        }
                    } else {
                        list.ExecuteIndirect(ordinary, 1, args, at + offset * u64::from(STRIDE) + 4, None, 0);
                    }
                }
                list.SetComputeRoot32BitConstant(param, 0, index);
                #[cfg(feature = "diagnostics")]
                crate::trial_counts::split(self.parts, false);
            }
        }
        #[cfg(feature = "local-performance")]
        crate::local_performance::coverage::record(|c| c.split(self.parts, words.is_some()));
    }
}

// Even with raw reflections requested, unrelated dispatches in the local
// profile may use the grouped layout. Fail closed on an unknown hash, or
// on a program that could ever need the ordinary raw predicate.
fn independent(
    raw_active: bool, early: Option<u64>, current: impl FnOnce() -> Option<u64>,
) -> bool {
    if !raw_active && early.is_none() {
        return true;
    }
    #[cfg(feature = "local-performance")]
    { unrelated(crate::local_performance::descriptors(), early, current) }
    #[cfg(not(feature = "local-performance"))]
    { let _ = current; false }
}

#[cfg(feature = "local-performance")]
fn unrelated(local: bool, early: Option<u64>, current: impl FnOnce() -> Option<u64>) -> bool {
    local && early.or_else(current).is_some_and(|id| !crate::rrraw::state::may_use_indirect_arguments(id))
}

/// A grouped range must never be interpreted as ordinary triples. A
/// rejected grouping still needs a fresh check if the raw watcher started
/// after the initial negative sample. The pipeline's hash is immutable.
pub(crate) fn predicate_program(
    grouped: bool, early: Option<Option<u64>>, current: impl FnOnce() -> Option<u64>,
) -> Option<u64> {
    if grouped { None } else { early.flatten().or_else(current) }
}

/// Only a plain, already split nonrepeating dispatch can reach this path.
/// Complete every fallible selection before recording the writer. Never
/// fall back to the ordinary *layout* once this range has been written.
pub(crate) fn bound(
    list: &HostList, p: &HostPipeline, src: (&ID3D12Resource, u64),
    parts: u32, flags: SplitFlags, early_raw: Option<u64>,
) -> Option<(ID3D12Resource, u64, Batch<'static>)> {
    let mode = mode()?;
    if !accepts(mode, parts)
        || flags.0 & IN_PARTS == 0 || flags.0 & !(IN_PARTS | FINAL_GATHER) != 0
        || !p.compute || p.mesh || p.quad_stage || p.stages.len() != 1
        || p.bind_trace.is_some() || p.trial.is_some() || p.bias.is_some() || p.raw.is_some()
        || crate::vendor::policy().compute_run_limit != 0 || list.queries().open()
        || !independent(crate::rrraw::configured() || crate::rrraw::armed()
            || crate::rrraw::state::watching(), early_raw, || p.raw_program())
    {
        return None;
    }
    let location = Root::checked(p.group_base?, p.stages[0].user_data?)?;
    let spec = (2, PART_BYTES as u32, 1);
    validate_layout(spec, src.1, None)?;
    #[cfg(feature = "diagnostics")]
    crate::trial_counts::SPLIT_ELIGIBLE.add(1);
    if mode == Mode::Observe {
        return None;
    }
    let device = &host()?.device;
    let command = signature(device, &p.root, location)?;
    let full = if parts > SHORT { Some(prefix_table()?) } else { None };
    let (pass, _scalar) = writer(device)?;
    let budget = list.budget()?;
    let (dst, at) = list.indirect_slot(SPLIT_BYTES)?;
    let how = flags.0 | (parts << 8);
    if !clamp_into_at(list, pass, (&dst, at), budget, src, None, spec, how) {
        return None;
    }
    #[cfg(feature = "diagnostics")]
    {
        crate::trial_counts::SPLIT_PACKED.add(1);
        if *_scalar {
            crate::trial_counts::SPLIT_SCALAR.add(1);
        }
        crate::trial_counts::SPLIT_PARTS.add(u64::from(parts));
        if full.is_some() {
            crate::trial_counts::SPLIT_PREFIX.add(1);
        }
    }
    Some((dst, at, Batch { location, parts, command, full }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_split_skips_shader_lookups_without_reflections() {
        assert!(independent(false, None, || panic!("unnecessary hash parse")));
    }

    #[cfg(feature = "local-performance")]
    #[test]
    fn raw_writers_readers_and_end_of_chain_watches_keep_ordinary_arguments() {
        use crate::rrraw::state::*;
        const PLAIN: u64 = 0x52a9_ab76_0404_c260;
        assert!(!unrelated(false, Some(PLAIN), || panic!("local gate")));
        assert!(!unrelated(true, None, || None));
        for program in PROGRAMS.into_iter().chain(STOCK_ONLY).chain([
            RESOLVE, WATER_RESOLVE, ALPHA_RESOLVE, SSR_VARIANT, COMPUTE_TRACE, SPATIAL_FILTER,
        ]) {
            assert!(!unrelated(true, Some(program), || panic!("hash reread")), "{program:016x}");
            assert!(!unrelated(true, None, || Some(program)), "{program:016x}");
        }
        assert!(unrelated(true, Some(PLAIN), || panic!("hash reread")));
        assert!(unrelated(true, None, || Some(PLAIN)));
    }

    #[test]
    fn only_ordinary_ranges_may_enter_a_late_raw_watch() {
        let program = crate::rrraw::state::SPATIAL_FILTER;
        for early in [None, Some(None), Some(Some(program))] {
            assert_eq!(predicate_program(true, early, || panic!("grouped predicate")), None);
            assert_eq!(predicate_program(false, early, || Some(program)), Some(program));
        }
        assert_eq!(predicate_program(false, Some(Some(program)), || panic!("hash reread")), Some(program));
    }

    #[test]
    fn require_a_native_nonrepeating_split_and_an_explicit_mode() {
        for (name, choice) in [
            ("observe", Mode::Observe), ("combined", Mode::Combined),
            ("short", Mode::Short), ("prefix", Mode::Prefix),
        ] {
            for bits in 0..16 {
                let selected = select(name, bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
                assert_eq!(selected, (bits == 7).then_some(choice));
            }
            for n in 0..=8 {
                let valid = match choice {
                    Mode::Short => (2..=4).contains(&n),
                    Mode::Prefix => (5..=6).contains(&n),
                    _ => (2..=6).contains(&n),
                };
                assert_eq!(accepts(choice, n), valid);
            }
        }
        for bad in ["", "on", "1", "all", "prefix "] {
            assert_eq!(select(bad, true, true, true, false), None);
        }
    }

    #[test]
    fn constant_signature_addresses_one_checked_word_only() {
        for slot in [0, 7, 63, 64] {
            for width in 0..=68 {
                for index in 0..=width {
                    let root = Root::checked((slot, index), (slot, width));
                    let valid = slot < 64 && index < width && width <= 64 && width % 4 == 0;
                    assert_eq!(root.is_some(), valid);
                    assert!(Root::checked((slot, index), (slot + 1, width)).is_none());
                    if let Some(location) = root {
                        let args = location.arguments();
                        assert_eq!(args[0].Type, D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT);
                        assert_eq!(args[1].Type, D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH);
                        // SAFETY: argument zero is a constant.
                        let word = unsafe { args[0].Anonymous.Constant };
                        assert_eq!(word.RootParameterIndex, slot);
                        assert_eq!(word.DestOffsetIn32BitValues, index);
                        assert_eq!(word.Num32BitValuesToSet, 1);
                    }
                }
            }
        }
        assert_eq!(std::mem::size_of_val(&full_rows()), 80);
        for (i, row) in full_rows().into_iter().enumerate() {
            assert_eq!(row, [i as u32 * 65535, 65535, 1, 1]);
        }
    }

    #[test]
    fn signature_cache_allows_nested_requests_and_remembers_failure() {
        let slots = [const { OnceLock::<(u32, bool)>::new() }; 2];
        let first = cached(&slots, |row| row.0 == 1, || {
            let inner = cached(&slots, |row| row.0 == 2, || (2, false));
            assert_eq!(inner, Some(&(2, false)));
            (1, true)
        });
        assert_eq!(first, Some(&(1, true)));
        assert_eq!(cached(&slots, |row| row.0 == 2, || unreachable!()), Some(&(2, false)));
        assert!(cached(&slots, |row| row.0 == 3, || unreachable!()).is_none());
        assert_eq!(cached(&slots, |row| row.0 == 1, || unreachable!()), first);
    }

    #[test]
    fn racing_creators_only_publish_one_entry_for_the_same_root() {
        let slots = [const { OnceLock::<usize>::new() }; 4];
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for i in 0..4 {
                let (slots, gate) = (&slots, &barrier);
                scope.spawn(move || {
                    let _ = gate.wait();
                    for n in 0..40 {
                        let value = (n + i) % 4;
                        assert_eq!(cached(slots, |row| *row == value, || value), Some(&value));
                    }
                });
            }
        });
        let mut values = slots.iter().map(|row| *row.get().unwrap()).collect::<Vec<_>>();
        values.sort_unstable();
        assert_eq!(values, [0, 1, 2, 3]);
    }
}
