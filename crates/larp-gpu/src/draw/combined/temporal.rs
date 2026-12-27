//! G17, unscored and observational only. The authored program promotes all
//! 20 SRVs individually and all 11 UAVs as one table. Follow the *submitted*
//! handles, including unchanged-root hits and bundle subranges. A retained
//! title table mirror alone says nothing about these promoted views.
mod encoded;

use super::super::{FlatBundleCache, StagedMemo};
use super::{
    Arg, HostList, HostPipeline, ImageBinding, ResourceType, Sent, Stage, State, View, named_texture,
    stock,
};
use crate::descriptor::{self, DecodedRecord, host::{HostHeap, UAV_SHAPE}, stage};
use std::sync::{Mutex, atomic::{AtomicU64, Ordering::Relaxed}};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32G32B32A32_FLOAT;

pub(super) const KEY: &str = "34fb51b8a0312e82";
const CODE: &str = "99cfa89d93b86fe8f2664bc7ecda3cfe94ea91f6be99514e01d6ebf615c98113";
const SRV: usize = 20;
const UAV: usize = 11;
const N: usize = SRV + UAV;
const T9: usize = 9;
const U1: usize = SRV + 1;
// The only actual view format in the synthetic four-tap harness, for
// both roles. Neither a CPU model nor an integer fixture is an extension.
const HARNESS: u32 = DXGI_FORMAT_R32G32B32A32_FLOAT.0 as u32;
const INPUTS: [(u8, u32); SRV] = [
    (0,86), (0,56), (1,2), (1,6), (1,15), (0,58), (0,65), (1,1), (1,14), (1,4),
    (1,9), (1,7), (1,8), (0,80), (1,11), (1,5), (1,3), (1,13), (1,12), (1,10),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Miss {
    Root,
    Copy,
    Slot,
    Memo,
    Generation,
    Backing,
    Format,
    Shape,
    Encoded,
}
type Observed<T> = Result<T, Miss>;

fn exact_code(code: &[u8]) -> bool {
    if code.len() != 14_836 || &code[..4] != b"DXBC"
        || code[24..28] != (code.len() as u32).to_le_bytes()
    {
        return false;
    }
    let mut h = blake3::Hasher::new();
    h.update(&code[..4]).update(&code[20..]);
    h.finalize().to_hex().as_str() == CODE
}

fn authored(stage: &Stage) -> bool {
    if stage.shader.hash != KEY || stage.shader.stage != "compute"
        || stage.quad || stage.lean || stage.fallback || stage.plan.inline.is_some()
        || stage.plan.needs_inline_v2 || !stage.matches_source_program(0x34fb51b8a0312e82)
    {
        return false;
    }
    let t = stage.translated();
    // The approved code is itself the shipped authored replacement.
    // Replaced DXIL is never shed and its accessor cannot reload from disk.
    t.replaced && t.host.stage == larp_shader::HwStage::Cs
        && stage.shader.dxil_bytes(false, false).is_some_and(|code| exact_code(&code))
}

fn exact_plan(stage: &Stage) -> bool {
    let h = &stage.translated().host;
    let Some(bundle) = &stage.promoted_uav_bundle else { return false };
    if h.promoted_bundle != 0 || stage.promoted_bundle.is_some()
        || h.promoted_table_srvs.len() != SRV || stage.promoted_table_srvs.len() != SRV
        || h.promoted_table_uavs.len() != UAV || !stage.promoted_table_uavs.is_empty()
        || bundle.entries.len() != UAV || usize::from(bundle.count) != UAV || bundle.param >= 64
    {
        return false;
    }
    let mut params = 1u64 << bundle.param;
    for (i, &(slot, entry)) in INPUTS.iter().enumerate() {
        let (shift, s, e, shape, param) = stage.promoted_table_srvs[i];
        if h.promoted_table_srvs[i] != (i as u8, slot, entry, 2)
            || (shift, s, e, shape) != (0xff, slot, entry, 2)
            || param >= 64 || params & (1 << param) != 0
        {
            return false;
        }
        params |= 1 << param;
    }
    (0..UAV).all(|i| {
        let entry = 16 + i as u32;
        h.promoted_table_uavs[i] == (i as u8, 1, entry, 2)
            && bundle.entries[i] == (i as u8, 0xff, 1, entry, 2)
    })
}

// Sent::visited includes replay and elided writes. These are handles, not
// GPU memory reads. Do not accept an unvisited root from a previous dispatch.
fn root_slot(sent: &Sent, param: u32, base: u64, step: u64) -> Observed<u32> {
    let bit = 1u64.checked_shl(param).ok_or(Miss::Root)?;
    let t = sent.slots[1][param as usize];
    if sent.visited & sent.valid[1] & bit == 0 || sent.dirty[1] & bit != 0
        || t.kind != Some(Arg::Table) || t.value == 0 || base == 0 || step == 0
    {
        return Err(Miss::Root);
    }
    let bytes = t.value.checked_sub(base).ok_or(Miss::Root)?;
    if bytes % step != 0 { return Err(Miss::Root); }
    (bytes / step).try_into().map_err(|_| Miss::Root)
}

// A direct run must fit entirely in staging. Otherwise require one live
// copy that contains the whole range. Never follow a chained or split copy.
fn sources(cache: &FlatBundleCache, held: &[(usize,u32,u32)], heap: usize, region: (u32,u32), first: u32)
    -> Observed<[u32; UAV]>
{
    let last = first.checked_add(UAV as u32 - 1).ok_or(Miss::Copy)?;
    if stage::numbered_in(region.0, region.1, first).is_some() {
        stage::numbered_in(region.0, region.1, last).ok_or(Miss::Copy)?;
        return Ok(std::array::from_fn(|i| first + i as u32));
    }
    let end = region.0.checked_add(region.1).ok_or(Miss::Copy)?;
    if (first < end && last >= region.0) || cache.copies.len() > 2048 || held.len() > 4096
        || held.iter().filter(|&&(key, start, len)| key == heap && start <= first
            && start.checked_add(len).is_some_and(|limit| last < limit)).count() != 1
    {
        return Err(Miss::Copy);
    }
    let mut found = None;
    for c in cache.copies.iter().filter(|c| c.heap == heap) {
        let limit = c.first.checked_add(c.len.try_into().map_err(|_| Miss::Copy)?).ok_or(Miss::Copy)?;
        if c.first > last || limit <= first { continue; }
        if found.is_some() || !c.uav || first < c.first || last >= limit {
            return Err(Miss::Copy);
        }
        let at = c.offset.checked_add((first - c.first) as usize).ok_or(Miss::Copy)?;
        let slice = cache.pool.get(at..at.checked_add(UAV).ok_or(Miss::Copy)?).ok_or(Miss::Copy)?;
        found = Some(slice.try_into().map_err(|_| Miss::Copy)?);
    }
    found.ok_or(Miss::Copy)
}

// The memo is only a reverse index, never authority for a live descriptor.
// Its key is (generation << 32) | record index. Re-encode the record header
// locally for the existing ordinary-only, nonblocking descriptor check.
// No view may be resolved by walking title memory, placing or making it.
fn record_header(memo: &StagedMemo, word: u32, shape: u8) -> Observed<[u64;4]> {
    let mut rows = memo.data.entries.iter().flatten().filter(|e|
        e.epoch == memo.epoch && e.slot == word && e.key != 0);
    let e = rows.next().ok_or(Miss::Memo)?;
    // HostHeap tags a typed texture UAV with UAV_SHAPE | 2. Its
    // read-readiness bit is clear even when the backing is a texture.
    // A memo hit supplies identity only. inspect must still find the
    // same live non-null TextureUse and its matching descriptor.
    let read = match shape {
        2 => true,
        x if x == (UAV_SHAPE | 2) => false,
        _ => return Err(Miss::Memo),
    };
    if rows.next().is_some() || e.shape != shape || e.texture() != read || e.bias() != 0 {
        return Err(Miss::Memo);
    }
    let generation = e.key >> 32;
    // The two high tags identify PLACED and MIP, not registry
    // generations. Never reconstruct a carry or take these records.
    if matches!(generation >> 30, 2 | 3) { return Err(Miss::Encoded); }
    if generation == 0 || generation >> 30 != 0 { return Err(Miss::Generation); }
    // The last five words have no meaning for an ordinary staged generation.
    Ok([(e.key << 32) | u64::from(u32::from_le_bytes(*b"vVIE")), generation, 0, 0])
}

// Pure projection of srv_desc / uav_desc and the format part of fits,
// only after a real non-null descriptor was confirmed. Never call fits,
// target_format, stores or a capability query from an observer. For an
// otherwise unsupported family mismatch, a successful direct view proves
// the stand-in branch only for the three exact mappings below.
fn final_format(own: u32, requested: u32, uav: bool, casts: &[u32]) -> Observed<u32> {
    use crate::resource::{DEPTH_FORMATS, SRGB, family, pc_format};
    let mut view = pc_format(requested);
    if own == 0 || own > 115 || view == 0 || view > 115
        || DEPTH_FORMATS.iter().any(|&(d, _)| own == d)
    {
        return Err(Miss::Format);
    }
    if uav && let Some(&(_, linear)) = SRGB.iter().find(|&&(s, _)| s == view) {
        view = linear;
    }
    if !uav && own != view && casts.contains(&view) { return Ok(view); }
    if family(view) != family(own) {
        return match (view, own) {
            (86 | 115, 28) | (67, 10) => Ok(own),
            _ => Err(Miss::Format),
        };
    }
    let typeless = family(own) == own && family(own + 1) == own;
    if typeless && view == own { return Err(Miss::Format); }
    Ok(if typeless { view } else { own })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Facts {
    resource: u32, format: u32, base_width: u32, base_height: u32, width: u32, height: u32,
    resource_mips: u16, mip: u32, levels: u32, plane: u32, samples: u32,
    // Exact SRV descriptor fields, including every component and the
    // sign of zero. UAVs have neither field and use identity sentinels.
    mapping: u32, min_lod_bits: u32,
}

fn describe(v: &View, uav: bool, desc: D3D12_RESOURCE_DESC, casts: &[u32]) -> Observed<Facts> {
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || desc.DepthOrArraySize != 1
        || desc.SampleDesc.Count != 1 || desc.SampleDesc.Quality != 0
        || desc.Width == 0 || desc.Width > 16384 || desc.Height == 0 || desc.Height > 16384
        || desc.MipLevels == 0 || desc.MipLevels > 15
        || (uav && desc.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 == 0)
        || (!uav && desc.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 != 0)
    {
        return Err(Miss::Shape);
    }
    let resource = desc.Format.0 as u32;
    let identity = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
    let (requested, mip, levels, plane, mapping, clamp) = match (uav, v) {
        (false, View::Shader(r, Some(d))) if *r != 0 && d[1] == D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32 =>
            (d[0], d[4], d[5], d[6], d[2], d[7]),
        (true, View::Unordered(r, 0, Some(d))) if *r != 0 && d[1] == D3D12_UAV_DIMENSION_TEXTURE2D.0 as u32 =>
            (d[0], d[2], 1, d[3], identity, 0),
        (false, View::Shader(r, None)) if *r != 0 => (resource, 0, u32::MAX, 0, identity, 0),
        (true, View::Unordered(r, 0, None)) if *r != 0 => (resource, 0, 1, 0, identity, 0),
        _ => return Err(Miss::Shape),
    };
    let remaining = u32::from(desc.MipLevels).checked_sub(mip).ok_or(Miss::Shape)?;
    let levels = if levels == u32::MAX { remaining } else { levels };
    if levels == 0 || levels > remaining || plane > 1 || mapping >> 12 != 1
        || (0..4).any(|c| (mapping >> (3*c)) & 7 > 5)
    {
        return Err(Miss::Shape);
    }
    Ok(Facts {
        resource, format: final_format(resource, requested, uav, casts)?,
        base_width: desc.Width as u32, base_height: desc.Height,
        width: ((desc.Width as u32) >> mip).max(1), height: (desc.Height >> mip).max(1),
        resource_mips: desc.MipLevels, mip, levels, plane, samples: desc.SampleDesc.Count,
        mapping, min_lod_bits: clamp,
    })
}

fn inspect(s: &State, heap: &HostHeap, region: (u32,u32), word: u32, target: u32, uav: bool)
    -> Observed<(Facts, usize)>
{
    let shape = if uav { UAV_SHAPE | 2 } else { 2 };
    if stage::numbered_in(region.0, region.1, word).is_none()
        || heap.slot_meta(word) != (shape, 0) || heap.slot_meta(target) != (shape, 0)
    {
        return Err(Miss::Slot);
    }
    let words = record_header(&s.staged_memo, word, shape)?;
    let view = descriptor::joint_captured_view(words).ok_or(Miss::Generation)?;
    let Some(DecodedRecord::Staged(record)) = descriptor::record_from_words(words) else {
        return Err(Miss::Generation);
    };
    let taken = stage::find(&record, &s.live).ok_or(Miss::Generation)?;
    let role = if uav {
        ResourceType::Uav
    } else {
        ResourceType::Srv
    };
    let object = named_texture(
        word,
        region,
        |n| s.seen.named.test(n),
        || ImageBinding::of(&taken, &view, role),
    )
    .ok_or(Miss::Backing)?;
    Ok((retained_facts(&taken, &view, uav)?, object))
}

// Both observers reach this point only after a successful named_texture
// check. The kept resource is the one the current staged slot shows.
fn retained_facts(taken: &stage::Taken, view: &View, uav: bool) -> Observed<Facts> {
    let copy = taken.texture().and_then(|t| t.side.copy.as_ref()).ok_or(Miss::Backing)?;
    // SAFETY: Taken pins the actual non-null resource for this live list.
    // GetDesc reads its immutable metadata. Never map, query support or modify.
    describe(view, uav, unsafe { copy.texture.GetDesc() }, copy.casts())
}

pub(super) fn listed_format(taken: &stage::Taken, view: &View, uav: bool) -> Option<u32> {
    retained_facts(taken, view, uav).ok().map(|f| f.format)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Refused { Selection, Code, Plan, Grid, Scope, Registry, Threads }

type Sample = [Observed<(Facts, usize)>; N];

fn group_call(groups: [u32;3], shape: Option<[u32;3]>, clamped: bool, threads: bool) -> Result<(), Refused> {
    // A thread-count call may have normalized to exactly this group grid.
    if threads { return Err(Refused::Threads); }
    if clamped || groups != [430,360,1] || groups[0] > crate::indirect::PART || shape != Some([8,4,1]) {
        return Err(Refused::Grid);
    }
    Ok(())
}

fn sample(s: &State, list: &HostList, p: &HostPipeline, groups: [u32;3], clamped: bool, threads: bool)
    -> Result<(Sample, encoded::Observations), Refused>
{
    let [stage] = p.stages.as_slice() else { return Err(Refused::Selection) };
    if !stock(s, list, p, true) || p.mesh || p.quad_stage || s.raw_list != list.id()
        || crate::vendor::policy().compute_run_limit != 0
    {
        return Err(Refused::Selection);
    }
    if !authored(stage) { return Err(Refused::Code); }
    if !exact_plan(stage) { return Err(Refused::Plan); }
    group_call(groups, stage.translated().threads, clamped, threads)?;
    let live = s.live.serial();
    let key = s.host_heaps[0];
    let scope = s.staged_memo.scope;
    if key == 0 || key != s.heaps[0] || key != s.last_staged_heap.0 || key != scope.heap_key
        || live == 0 || live != s.seen.live || live != scope.live_serial
        || list.id() != s.seen.list || list.id() != scope.list_id || !s.staged_memo.enabled
    {
        return Err(Refused::Scope);
    }
    let region = s.last_staged_heap.1.ok_or(Refused::Scope)?;
    let heap = descriptor::joint_staged_heap(region).ok_or(Refused::Registry)?;
    let base = heap.gpu_handle(0).ptr;
    let step = heap.gpu_handle(1).ptr.checked_sub(base).ok_or(Refused::Registry)?;
    let get = |param| root_slot(&s.sent, param, base, step);
    let bundle = stage.promoted_uav_bundle.as_ref().ok_or(Refused::Plan)?;
    let output = get(bundle.param).and_then(|first| {
        sources(&s.bundle_cache, &s.dynamic, key, region, first).map(|src| (first, src))
    });
    let rows: Sample = std::array::from_fn(|i| {
        let (word, target) = if i < SRV {
            let slot = get(stage.promoted_table_srvs[i].4)?;
            (slot, slot)
        } else {
            let (first, src) = output?;
            // sources already checked last = first + UAV - 1.
            (src[i-SRV], first + (i-SRV) as u32)
        };
        inspect(s, &heap, region, word, target, i >= SRV)
    });
    // Observe only the four selected misses after all G17 decisions are final.
    // The individually promoted SRVs are their own source and destination.
    let extra = encoded::observe(&rows, |i| {
        encoded::probe(s, &heap, region, get(stage.promoted_table_srvs[i].4))
    });
    Ok((rows, extra))
}

#[derive(Default, Clone, Copy)]
struct Row {
    first: Option<(u64, Facts)>,
    change: Option<(u64, Facts)>,
    hits: u64,
    different: u64,
    misses: [u64;8],
    encoded: u64,
    fresh: u8,
}
// Two resolved, distinct backing objects on this one dispatch. This is
// only a descriptor observation. It says nothing about earlier history,
// physical aliasing, the other 29 views or any shader substitution.
#[derive(Default, Clone, Copy)]
struct Pair {
    distinct: u64,
    full: u64,
    first: Option<(u64, [u32; 4])>,
    changed: u64,
}

impl Pair {
    fn add(&mut self, sample: u64, views: &Sample) {
        let (Ok((input, a)), Ok((output, b))) = (views[T9], views[U1]) else {
            return;
        };
        if a == 0 || b == 0 || a == b {
            return;
        }
        self.distinct += 1;
        let exact = |f: Facts| {
            (f.base_width, f.base_height, f.width, f.height) == (3440, 1440, 3440, 1440)
                && f.resource != 0
                && f.format != 0
                && f.resource_mips == 1
                && f.mip == 0
                && f.levels == 1
                && f.plane == 0
                && f.samples == 1
                && f.mapping == D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING
                && f.min_lod_bits == 0
        };
        if !exact(input) || !exact(output) {
            return;
        }
        self.full += 1;
        let formats = [input.resource, input.format, output.resource, output.format];
        if let Some((_, first)) = self.first {
            self.changed += u64::from(first != formats);
        } else {
            self.first = Some((sample, formats));
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Audit {
    encoded: encoded::Counts,
    matched: Pair,
    refused: [u64;7],
    sampled: u64,
    pair: u64,
    outputs: u64,
    complete: u64,
    duplicates: u64,
    repeated_input: u64,
    typed_pair_views: u64,
    harness_views: u64,
    rows: [Row;N],
}

fn footprint(f: Facts, half: bool) -> bool {
    (f.width, f.height) == (if half { (1720,720) } else { (3440,1440) })
        && f.mip == 0 && f.plane == 0 && f.samples == 1 && f.min_lod_bits == 0 && f.mapping & 7 == 0
}

// Same texture grid as inSize / outSize of the synthetic producer.
fn expected(i: usize) -> (u32, u32) {
    match i {
        1 => (215, 90),
        13 => (1, 1),
        11 | 18 | 19 | 30 => (1720, 720),
        _ => (3440, 1440),
    }
}

// A descriptor contract only. This does not cover sampler state, CBV
// payloads, physical aliasing, capability masks, or history provenance.
// Every binding must be proved on this very dispatch. The two stricter
// screens differ only on the other 29 formats and the resource backing.
fn typed_views(views: &Sample) -> (bool, bool) {
    let mut exact = true;
    for (i, item) in views.iter().enumerate() {
        let Ok((f, id)) = *item else { return (false, false) };
        if id == 0 || views[..i].iter().any(|v| matches!(v, Ok((_, old)) if *old == id))
            || f.mip != 0 || f.levels != 1 || f.plane != 0 || f.samples != 1
            || (f.width, f.height) != expected(i) || (f.base_width, f.base_height) != expected(i)
            || (i < SRV && (f.mapping != D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING || f.min_lod_bits != 0))
            || ((i == T9 || i == U1) && f.format != HARNESS)
        {
            return (false, false);
        }
        exact &= f.format == HARNESS && f.resource == HARNESS && f.resource_mips == 1;
    }
    (true, exact)
}

impl Audit {
    fn record(&mut self, result: Result<Sample, Refused>) {
        let views = match result {
            Ok(v) => v,
            Err(reason) => {
                self.refused[reason as usize] += 1;
                return;
            }
        };
        self.sampled += 1;
        self.matched.add(self.sampled, &views);
        for (row, item) in self.rows.iter_mut().zip(views) {
            match item {
                Err(Miss::Encoded) => {
                    // Keep the original eight-bin payload and split out a
                    // subset of generation misses in the extra audit line.
                    row.misses[Miss::Generation as usize] += 1;
                    row.encoded += 1;
                }
                Err(miss) => row.misses[miss as usize] += 1,
                Ok((fact, _)) => {
                    row.hits += 1;
                    match row.first {
                        None => {
                            row.first = Some((self.sampled, fact));
                            row.fresh |= 1;
                        }
                        Some((_, original)) if original != fact => {
                            row.different += 1;
                            if row.change.is_none() {
                                row.change = Some((self.sampled, fact));
                                row.fresh |= 2;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        let mut duplicate = false;
        for i in SRV..N {
            if let Ok((_, out)) = views[i] {
                duplicate |= views[..i].iter().any(|v| matches!(v, Ok((_, id)) if *id == out));
            }
        }
        self.duplicates += u64::from(duplicate);
        self.repeated_input += u64::from((1..SRV).any(|i| {
            matches!(views[i], Ok((_, id)) if views[..i].iter().any(|v| matches!(v, Ok((_, prev)) if *prev == id)))
        }));
        self.complete += u64::from(views.iter().all(Result::is_ok));
        let (pair, exact) = typed_views(&views);
        self.typed_pair_views += u64::from(pair);
        self.harness_views += u64::from(exact);
        // Retain the original loose shape counts separately. Integer
        // matches, multiple mips and partial coverage can satisfy them.
        if let (Ok((input, a)), Ok((output, b))) = (views[T9], views[U1])
            && a != b && input.format == output.format
            && footprint(input, false) && footprint(output, false)
        {
            self.pair += 1;
        }
        self.outputs += u64::from(!duplicate && views[SRV..].iter().enumerate().all(|(i, view)| {
            matches!(view, Ok((f, _)) if footprint(*f, i == 10))
        }));
        // Every backing identity dies with this sample. Distinct resource
        // objects do not prove distinct physical allocations or a temporal
        // link. No counter is permission to alter shader code or grouping.
    }
}

static AUDIT: Mutex<Option<Audit>> = Mutex::new(None);
static BUSY: AtomicU64 = AtomicU64::new(0);

#[cold]
#[inline(never)]
pub(super) fn observe(s: &State, list: &HostList, p: &HostPipeline, groups: [u32;3], clamped: bool, threads: bool) {
    let result = sample(s, list, p, groups, clamped, threads);
    if let Ok(mut a) = AUDIT.try_lock() {
        let audit = a.get_or_insert_with(Audit::default);
        match result {
            Ok((rows, extra)) => {
                audit.record(Ok(rows));
                audit.encoded.record(extra);
            }
            Err(reason) => audit.record(Err(reason)),
        }
    } else {
        BUSY.fetch_add(1, Relaxed);
    }
}

pub(super) fn report(frame: u64) {
    let snapshot = {
        let Ok(mut held) = AUDIT.try_lock() else { return };
        let Some(a) = held.as_mut() else { return };
        let result = *a;
        for row in &mut a.rows { row.fresh = 0; }
        result
    };
    let mut misses = [0u64;8];
    for (i, row) in snapshot.rows.iter().enumerate() {
        for (total, count) in misses.iter_mut().zip(row.misses) { *total += count; }
        for (mask, event) in [(1, row.first), (2, row.change)] {
            if row.fresh & mask == 0 { continue; }
            let Some((sample, f)) = event else { continue };
            let component_mapping = (i < SRV).then_some(f.mapping);
            let min_lod_bits = (i < SRV).then_some(f.min_lod_bits);
            tracing::info!(
                frame, sample, first_change = mask == 2, uav = i >= SRV, register = i % SRV,
                resource_format = f.resource, resource_mips = f.resource_mips,
                view_format = f.format, base_width = f.base_width, base_height = f.base_height,
                width = f.width, height = f.height,
                mip = f.mip, levels = f.levels, plane = f.plane, samples = f.samples,
                ?component_mapping, ?min_lod_bits,
                "joint temporal: confirmed static view"
            );
        }
    }
    let pair = snapshot.matched;
    let (first_sample, [t9_resource, t9_format, u1_resource, u1_format]) =
        pair.first.unwrap_or_default();
    tracing::info!(
        frame, sampled = snapshot.sampled, distinct = pair.distinct, full = pair.full,
        first_sample, t9_resource, t9_format, u1_resource, u1_format, differing = pair.changed,
        encoded = ?snapshot.rows.map(|row| row.encoded),
        "joint temporal: paired direct descriptors"
    );
    let [selection, code, plan, grid, scope, registry, thread_calls] = snapshot.refused;
    let [roots, copies, slots, memos, generations, backings, formats, shapes] = misses;
    tracing::info!(
        frame, selection, code, plan, grid, scope, registry, thread_calls, busy = BUSY.load(Relaxed),
        sampled = snapshot.sampled, pair_shape = snapshot.pair, outputs_shape = snapshot.outputs,
        complete = snapshot.complete, repeated_backing = snapshot.duplicates, repeated_input = snapshot.repeated_input,
        typed_pair_views = snapshot.typed_pair_views, harness_views = snapshot.harness_views,
        roots, copies, slots, memos, generations, backings, formats, shapes,
        t9_miss = ?snapshot.rows[T9].misses, u1_miss = ?snapshot.rows[U1].misses,
        hits = ?snapshot.rows.map(|r| r.hits), changed = ?snapshot.rows.map(|r| r.different),
        "joint temporal: cumulative pinned direct screens"
    );
    snapshot.encoded.report(frame, |i| snapshot.rows[i].encoded);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporal_requires_the_approved_payload_and_the_actual_root() {
        assert!(!exact_code(&[]));
        let mut other = vec![0; 14836];
        other[..4].copy_from_slice(b"DXBC");
        other[24..28].copy_from_slice(&14836u32.to_le_bytes());
        assert!(!exact_code(&other));
        let mut s = Sent::default();
        let check = |s: &Sent| root_slot(s, 3, 1024, 32);
        assert_eq!(check(&s), Err(Miss::Root));
        assert!(s.update(true, 3, Arg::Table, 1088));
        assert_eq!(check(&s), Ok(2));
        s.visited = 0;
        assert_eq!(check(&s), Err(Miss::Root));
        assert!(!s.update(true, 3, Arg::Table, 1088));
        assert_eq!(check(&s), Ok(2));
        assert_eq!(root_slot(&s, 64, 1024, 32), Err(Miss::Root));
        assert_eq!(root_slot(&s, 3, 1024, 0), Err(Miss::Root));
        s.dirty[1] = 8;
        assert_eq!(check(&s), Err(Miss::Root));
        for (kind, at) in [(Arg::Srv, 1088), (Arg::Table, 1089), (Arg::Table, 992), (Arg::Table, u64::MAX-31)] {
            s.update(true, 3, kind, at);
            assert_eq!(check(&s), Err(Miss::Root));
        }
    }

    #[test]
    fn temporal_bundle_rejects_partial_ambiguous_expired_and_unheld_copies() {
        let mut cache = FlatBundleCache::default();
        let held = [(8, 40, 32)];
        let resolve = |c: &FlatBundleCache, first| sources(c, &held, 8, (100, 80), first);
        let expected: [u32; UAV] = std::array::from_fn(|i| 101 + i as u32);
        assert_eq!(resolve(&cache, 101), Ok(expected));
        for start in [99, 170, u32::MAX, 41] { assert_eq!(resolve(&cache, start), Err(Miss::Copy)); }
        let slots: Vec<_> = (100..113).collect();
        cache.insert(1, 8, true, &slots, 40);
        assert_eq!(resolve(&cache, 41), Ok(expected));
        assert_eq!(resolve(&cache, 43), Err(Miss::Copy));
        assert_eq!(sources(&cache, &[], 8, (100,80), 41), Err(Miss::Copy));
        assert_eq!(sources(&cache, &[(9,40,32)], 8, (100,80), 41), Err(Miss::Copy));
        cache.copies[0].uav = false;
        assert_eq!(resolve(&cache, 41), Err(Miss::Copy));
        cache.copies[0].uav = true;
        cache.insert(2, 8, true, &slots, 43);
        assert_eq!(resolve(&cache, 41), Err(Miss::Copy));
        cache.clear();
        assert_eq!(resolve(&cache, 41), Err(Miss::Copy));
    }

    #[test]
    fn temporal_memo_recovers_only_unique_ordinary_current_keys() {
        let mut m = StagedMemo::default();
        m.enabled = true;
        let mut r = descriptor::Record { i: 19, generation: 14, carried: [0;5] };
        m.insert(&r, 120, true, 2, 0);
        let words = record_header(&m, 120, 2).unwrap();
        let Some(DecodedRecord::Staged(got)) = descriptor::record_from_words(words) else { panic!() };
        assert_eq!(StagedMemo::key(&got), StagedMemo::key(&r));
        assert_eq!(record_header(&m, 120, UAV_SHAPE | 2), Err(Miss::Memo));
        m.advance(true);
        assert_eq!(record_header(&m, 120, 2), Err(Miss::Memo));
        r.generation = 1 << 30;
        m.insert(&r, 120, true, 2, 0);
        assert_eq!(record_header(&m, 120, 2), Err(Miss::Generation));
        r.generation = 15;
        m.insert(&r, 120, true, 2, 0);
        assert_eq!(record_header(&m, 120, 2), Err(Miss::Memo));
    }

    fn surface() -> D3D12_RESOURCE_DESC {
        let mut d = D3D12_RESOURCE_DESC::default();
        d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        d.Format.0 = 39;
        d.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        d.Width = 3440;
        d.Height = 1440;
        d.SampleDesc.Count = 1;
        d.DepthOrArraySize = 1;
        d.MipLevels = 2;
        d
    }

    fn input() -> [u32;10] {
        [41, D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
         0, 0, 1, 0, 0, 0, 0]
    }

    #[test]
    fn temporal_uav_memo_is_an_identity_hint_only_never_a_buffer_or_stale_slot() {
        let mut memo = StagedMemo::default();
        memo.enabled = true;
        let mut record = descriptor::Record {
            i: 25,
            generation: 9,
            carried: [0; 5],
        };
        let write = UAV_SHAPE | 2;
        memo.insert(&record, 103, false, write, 0);
        let words = record_header(&memo, 103, write).unwrap();
        let Some(DecodedRecord::Staged(found)) = descriptor::record_from_words(words) else {
            panic!()
        };
        assert_eq!(StagedMemo::key(&found), StagedMemo::key(&record));
        assert_eq!(record_header(&memo, 103, 2), Err(Miss::Memo));
        memo.advance(true);
        assert_eq!(record_header(&memo, 103, write), Err(Miss::Memo));
        for (shape, bit, shift) in [
            (2, false, 0),
            (write, true, 0),
            (write, false, 4),
            (UAV_SHAPE | 10, false, 0),
            (UAV_SHAPE | 11, false, 0),
        ] {
            memo.insert(&record, 103, bit, shape, shift);
            assert_eq!(record_header(&memo, 103, shape), Err(Miss::Memo));
        }
        memo.insert(&record, 103, false, write, 0);
        record.generation += 1;
        memo.insert(&record, 103, false, write, 0);
        assert_eq!(record_header(&memo, 103, write), Err(Miss::Memo));
    }

    #[test]
    fn temporal_keeps_encoded_views_out_of_ordinary_generation_proof() {
        let mut seen = Audit::default();
        for tag in [2u32, 3] {
            let mut memo = StagedMemo::default();
            memo.enabled = true;
            let r = descriptor::Record {
                i: 7,
                generation: (tag << 30) | 3,
                carried: [11; 5],
            };
            memo.insert(&r, 103, true, 2, 0);
            assert_eq!(record_header(&memo, 103, 2), Err(Miss::Encoded));
            let mut views = synthetic_views();
            views[4] = Err(Miss::Encoded);
            views[10] = Err(Miss::Generation);
            seen.record(Ok(views));
        }
        for i in [4, 10] {
            assert_eq!(seen.rows[i].misses[Miss::Generation as usize], 2);
        }
        assert_eq!(
            (seen.rows[4].encoded, seen.rows[10].encoded, seen.complete),
            (2, 0, 0)
        );
    }

    #[test]
    fn temporal_pair_is_same_dispatch_and_does_not_upgrade_the_float_harness() {
        let mut desc = surface();
        desc.Format.0 = 62;
        desc.MipLevels = 1;
        let mut read = input();
        read[0] = 62;
        let mut write = [0u32; 10];
        write[0] = 62;
        write[1] = D3D12_UAV_DIMENSION_TEXTURE2D.0 as u32;
        let srv = View::Shader(4, Some(read));
        let uav = View::Unordered(6, 0, Some(write));
        let a = describe(&srv, false, desc, &[]).unwrap();
        let b = describe(&uav, true, desc, &[]).unwrap();
        assert_eq!(describe(&uav, false, desc, &[]), Err(Miss::Shape));
        assert_eq!(describe(&srv, true, desc, &[]), Err(Miss::Shape));
        let mut denied = desc;
        denied.Flags = D3D12_RESOURCE_FLAG_NONE;
        assert_eq!(describe(&uav, true, denied, &[]), Err(Miss::Shape));
        let mut stats = Audit::default();
        let mut views = synthetic_views();
        views[T9] = Ok((a, 30_001));
        views[U1] = Err(Miss::Memo);
        stats.record(Ok(views));
        views[T9] = Err(Miss::Generation);
        views[U1] = Ok((b, 30_002));
        stats.record(Ok(views));
        views[T9] = Ok((a, 30_002));
        stats.record(Ok(views));
        assert_eq!((stats.matched.distinct, stats.matched.full), (0, 0));
        views[T9] = Ok((a, 30_001));
        stats.record(Ok(views));
        assert_eq!(stats.matched.first, Some((4, [62; 4])));
        assert_eq!((stats.matched.distinct, stats.matched.full), (1, 1));
        assert_eq!((stats.typed_pair_views, stats.harness_views), (0, 0));
        for wrong in [
            Facts { plane: 1, ..b },
            Facts { samples: 2, ..b },
            Facts {
                base_width: 1720,
                ..b
            },
            Facts { width: 1720, ..b },
            Facts {
                resource_mips: 2,
                ..b
            },
            Facts { levels: 2, ..b },
            Facts {
                min_lod_bits: 1 << 31,
                ..b
            },
            Facts { mapping: 0, ..b },
        ] {
            views[U1] = Ok((wrong, 30_002));
            stats.record(Ok(views));
            assert_eq!(stats.matched.full, 1);
        }
        views[4] = Err(Miss::Generation);
        views[U1] = Ok((
            Facts {
                format: 42,
                resource: 42,
                ..b
            },
            30_002,
        ));
        stats.record(Ok(views));
        assert_eq!((stats.matched.full, stats.matched.changed), (2, 1));
        assert_eq!(stats.matched.first, Some((4, [62; 4])));
        assert_eq!((stats.typed_pair_views, stats.harness_views), (0, 0));
    }

    #[test]
    fn temporal_matches_typed_substitution_without_equating_views_and_resources() {
        assert_eq!(final_format(39, 41, false, &[]), Ok(41));
        assert_eq!(final_format(39, 42, true, &[]), Ok(42));
        assert_eq!(final_format(41, 42, false, &[]), Ok(41));
        assert_eq!(final_format(41, 42, false, &[42]), Ok(42));
        assert_eq!(final_format(41, 42, true, &[42]), Ok(41));
        assert_eq!(final_format(27, 29, true, &[]), Ok(28));
        assert_eq!(final_format(10, 67, true, &[]), Ok(10));
        for (own, view) in [(39, 39), (39, 0), (41, 10), (40, 41), (0, 2)] {
            assert_eq!(final_format(own, view, false, &[]), Err(Miss::Format));
        }
        let srv = |d| describe(&View::Shader(1, Some(d)), false, surface(), &[]);
        let mut words = input();
        let f = srv(words).unwrap();
        assert_eq!((f.resource, f.format), (39,41));
        assert!(footprint(f, false));
        // Mip one has the same dimensions as a half-size target, but is
        // not that target's base mip. Keep that distinction in both checks.
        words[4] = 1;
        let mip = srv(words).unwrap();
        assert_eq!((mip.width, mip.height, mip.mip), (1720, 720, 1));
        assert!(!footprint(mip, true));
        let mut half = surface();
        half.Width = 1720;
        half.Height = 720;
        half.MipLevels = 1;
        let half_view = |d| describe(&View::Shader(1, Some(d)), false, half, &[]).unwrap();
        let mut mapped = input();
        assert!(footprint(half_view(mapped), true));
        mapped[2] ^= 1;
        assert!(!footprint(half_view(mapped), true));
        words[4] = 2;
        assert_eq!(srv(words), Err(Miss::Shape));
        let mut u = [0;10];
        u[0] = 41;
        u[1] = D3D12_UAV_DIMENSION_TEXTURE2D.0 as u32;
        assert_eq!(describe(&View::Unordered(2, 0, Some(u)), true, surface(), &[]), Ok(f));
        assert_eq!(describe(&View::Unordered(0, 0, Some(u)), true, surface(), &[]), Err(Miss::Shape));
        assert_eq!(describe(&View::Shader(2, Some(input())), true, surface(), &[]), Err(Miss::Shape));
        let mut ms = surface();
        ms.SampleDesc.Count = 4;
        assert_eq!(describe(&View::Shader(2, Some(input())), false, ms, &[]), Err(Miss::Shape));
    }

    #[test]
    fn temporal_partial_evidence_never_claims_all_outputs() {
        let a = describe(&View::Shader(1, Some(input())), false, surface(), &[]).unwrap();
        let mut views: Sample = std::array::from_fn(|i| Ok((a, i + 1)));
        views[N-1] = Ok((Facts { width: 1720, height: 720, ..a }, N));
        let mut stats = Audit::default();
        stats.record(Ok(views));
        assert_eq!((stats.pair, stats.complete, stats.outputs), (1,1,1));
        views[U1] = Ok((a, T9+1));
        stats.record(Ok(views));
        assert_eq!((stats.pair, stats.duplicates, stats.outputs), (1,1,1));
        views[U1] = Err(Miss::Backing);
        views[T9] = Ok((Facts { format: 42, ..a }, T9+1));
        stats.record(Ok(views));
        assert_eq!((stats.pair, stats.complete, stats.outputs), (1,2,1));
        assert_eq!(stats.rows[U1].misses[Miss::Backing as usize], 1);
        assert_eq!(stats.rows[T9].different, 1);
        stats.record(Err(Refused::Code));
        assert_eq!(stats.refused[Refused::Code as usize], 1);
        assert_eq!(stats.sampled, 3);
    }

    fn synthetic_views() -> Sample {
        let mut d = surface();
        d.Format.0 = HARNESS as i32;
        d.MipLevels = 1;
        let mut words = input();
        words[0] = HARNESS;
        let f = describe(&View::Shader(1, Some(words)), false, d, &[]).unwrap();
        std::array::from_fn(|i| {
            let (w, h) = match i {
                1 => (3440/16, 1440/16),
                13 => (1, 1),
                11 | 18 | 19 => (3440/2, 1440/2),
                _ if i == SRV + 10 => (3440/2, 1440/2),
                _ => (3440, 1440),
            };
            Ok((Facts { width: w, height: h, base_width: w, base_height: h, ..f }, i+1))
        })
    }

    #[test]
    fn temporal_rejects_normalized_thread_calls_and_nonstock_grids() {
        let stock = [430, 360, 1];
        let shape = Some([8, 4, 1]);
        assert_eq!(group_call(stock, shape, false, false), Ok(()));
        assert_eq!(group_call(stock, shape, false, true), Err(Refused::Threads));
        assert_eq!(group_call(stock, shape, true, false), Err(Refused::Grid));
        assert_eq!(group_call(stock, None, false, false), Err(Refused::Grid));
        assert_eq!(group_call([430,180,1], Some([8,8,1]), false, false), Err(Refused::Grid));
    }

    #[test]
    fn temporal_equal_integer_or_scalar_views_and_extra_mips_are_only_shapes() {
        let good = synthetic_views();
        assert_eq!(typed_views(&good), (true, true));
        let mut a = Audit::default();
        a.record(Ok(good));
        for fmt in [42, 41, 10] {
            let mut v = good;
            for i in [T9, U1] {
                let (f, _) = v[i].as_mut().unwrap();
                f.resource = fmt;
                f.format = fmt;
            }
            a.record(Ok(v));
            assert_eq!(typed_views(&v), (false, false));
        }
        let mut v = good;
        let (f, _) = v[T9].as_mut().unwrap();
        f.resource_mips = 2;
        assert_eq!(typed_views(&v), (true, false));
        v[T9].as_mut().unwrap().0.levels = 2;
        assert_eq!(typed_views(&v), (false, false));
        a.record(Ok(v));
        assert_eq!((a.pair, a.outputs, a.complete), (5, 5, 5));
        assert_eq!((a.typed_pair_views, a.harness_views), (1, 1));
        for i in [T9, U1] {
            let mut v = good;
            v[i].as_mut().unwrap().0.format = 42;
            assert_eq!(typed_views(&v), (false, false));
        }
        let mut v = good;
        v[4].as_mut().unwrap().0.format = 10;
        v[4].as_mut().unwrap().0.resource = 10;
        assert_eq!(typed_views(&v), (true, false));
    }

    #[test]
    fn temporal_all_bindings_must_be_known_distinct_and_exact_size() {
        for i in 0..N {
            let mut v = synthetic_views();
            v[i] = Err(Miss::Slot);
            assert_eq!(typed_views(&v), (false, false));
            v = synthetic_views();
            v[i].as_mut().unwrap().1 = (i+1) % N + 1;
            assert_eq!(typed_views(&v), (false, false));
            v = synthetic_views();
            v[i].as_mut().unwrap().1 = 0;
            assert_eq!(typed_views(&v), (false, false));
            v = synthetic_views();
            let f = &mut v[i].as_mut().unwrap().0;
            f.width += 1;
            f.base_width += 1;
            assert_eq!(typed_views(&v), (false, false));
            v = synthetic_views();
            v[i].as_mut().unwrap().0.plane = 1;
            assert_eq!(typed_views(&v), (false, false));
        }
    }

    #[test]
    fn temporal_first_and_first_change_preserve_actual_mappings_and_lod_bits() {
        for i in 0..SRV {
            let good = synthetic_views();
            for channel in 1..4 {
                let mut v = good;
                v[i].as_mut().unwrap().0.mapping ^= 1 << (3*channel);
                assert_eq!(typed_views(&v), (false, false));
            }
            let mut a = Audit::default();
            let mut v = good;
            // Keep red and the non-default status unchanged. A second
            // non-identity mapping must still count as metadata drift.
            v[i].as_mut().unwrap().0.mapping ^= 1 << 3;
            let first = v[i].unwrap().0;
            a.record(Ok(v));
            v[i].as_mut().unwrap().0.mapping ^= 1 << 6;
            let second = v[i].unwrap().0;
            a.record(Ok(v));
            a.record(Ok(good));
            assert_eq!(a.rows[i].first, Some((1, first)));
            assert_eq!(a.rows[i].change, Some((2, second)));
            assert_eq!((a.rows[i].fresh, a.rows[i].different), (3,2));
            assert_eq!((a.typed_pair_views, a.harness_views), (1,1));
            let mut a = Audit::default();
            let mut v = good;
            for bits in [0x8000_0000u32, 0x3f80_0000, 0x4000_0000] {
                v[i].as_mut().unwrap().0.min_lod_bits = bits;
                a.record(Ok(v));
                assert_eq!(typed_views(&v), (false, false));
            }
            assert_eq!(a.rows[i].first.unwrap().1.min_lod_bits, 0x8000_0000);
            assert_eq!(a.rows[i].change.unwrap().1.min_lod_bits, 0x3f80_0000);
            assert_eq!(a.rows[i].different, 2);
        }
    }
}
