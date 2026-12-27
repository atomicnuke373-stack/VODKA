//! Observation only. The marker belongs to the PSO built from this CS, not
//! a mutable table or a later cache reload. No path may consume these counts
//! to select a shader. A recording snapshot cannot prove GPU-time ordering.
use super::super::{FlatBundleCache, HostViewKey, StagedMemo};
use super::{
    Arg, Described, HostList, HostPipeline, OWN_SHIFT, Own, ResourceType, Root, RootType, Sent,
    Stage, State, View, entry_kind, placed_word, stock, temporal,
};
use crate::descriptor::{
    self, DecodedRecord,
    host::{HostHeap, UAV_SHAPE},
    stage,
};
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering::Relaxed},
};
use windows::{Win32::Graphics::Direct3D12::*, core::Interface};

const KEY: &str = "776d835da5ffa646";
const CODE: &str = "f79498d072e942357bb963b65cf5bc374cf70bb7d48377556c613113426e7640";
const SLOTS: usize = 11; // t6, u0..u7, then both heap-indexed stores.
const WORD: usize = 5; // cb0[1].y
const FIRST: usize = 16;
const END: usize = FIRST + 2;
const MAX_SLOTS: u32 = 1_000_000;
const _: () = assert!(
    larp_shader::emit::SLOT_TABLES == 252 && larp_shader::emit::PROMOTED_TABLE_SRV_SPACE == 2
);

pub(crate) fn control(stages: &[Stage], cs: &[u8], ordinary: bool) -> Option<bool> {
    let [st] = stages else { return None };
    if st.shader.hash != KEY {
        return None;
    }
    // A matching PSO built before activation stays explicitly unverified.
    Some(
        crate::joint::auditing()
            && ordinary
            && st.shader.stage == "compute"
            && !st.quad
            && !st.lean
            && !st.fallback
            && !st.plan.needs_inline_v2
            && st.plan.inline.is_none()
            && !st.translated().replaced
            && st.translated().host.stage == larp_shader::HwStage::Cs
            && st.translated().threads == Some([8, 4, 1])
            && st.matches_source_program(0x776d835da5ffa646)
            && cs.len() == 48_612
            && super::super::root_observer::fingerprint(cs)
                .is_some_and(|h| h.to_hex().as_str() == CODE),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Stop {
    Code,
    Binding,
    Nonstandard,
    Scope,
    Crossed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Miss {
    Plan,
    Root,
    Copy,
    List,
    Range,
    Record,
    Generation,
    Slot,
    Backing,
    View,
}
type Checked<T> = Result<T, Miss>;

// Keys are compared only inside one live sample. Neither the aggregate nor
// the log retains an address, an index, an allocation ID or a descriptor.
#[derive(Clone, Copy)]
struct Image {
    guest: usize,
    resource: usize,
    committed: bool,
    shape: [u32; 6], // input width, height, resource/view formats and mip counts
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pair {
    Same,
    Unknown,
    Separate,
}

fn pair(a: Image, b: Image) -> Pair {
    if a.resource == 0 || b.resource == 0 || a.guest == 0 || b.guest == 0 {
        Pair::Unknown
    } else if a.resource == b.resource || a.guest == b.guest {
        Pair::Same
    } else if a.committed || b.committed {
        // A private committed allocation cannot be shared with another
        // resource. Two different placed/tiled objects can still overlap.
        Pair::Separate
    } else {
        Pair::Unknown
    }
}

fn root(sent: &Sent, param: u32, base: u64, step: u64) -> Checked<u32> {
    let bit = 1u64.checked_shl(param).ok_or(Miss::Root)?;
    let t = sent.slots[1][param as usize];
    if sent.visited & sent.valid[1] & bit == 0
        || sent.dirty[1] & bit != 0
        || t.kind != Some(Arg::Table)
        || base == 0
        || step == 0
    {
        return Err(Miss::Root);
    }
    let delta = t.value.checked_sub(base).ok_or(Miss::Root)?;
    if delta % step != 0 || delta / step >= u64::from(MAX_SLOTS) {
        return Err(Miss::Root);
    }
    Ok((delta / step) as u32)
}

fn held(ranges: &[(usize, u32, u32)], heap: usize, first: u32, end: u32) -> bool {
    if ranges.len() > 4096 || heap == 0 || end > MAX_SLOTS || first >= end {
        return false;
    }
    let mut found = false;
    for &(k, start, count) in ranges {
        if k != heap {
            continue;
        }
        let Some(limit) = start.checked_add(count) else {
            return false;
        };
        if limit <= first || start >= end {
            continue;
        }
        if found || first < start || limit < end {
            return false;
        }
        found = true;
    }
    found
}

// Follow the final table, including a subrange of an earlier flat copy.
// Require the whole bound range to have a single unambiguous origin.
fn sources<const N: usize>(
    cache: &FlatBundleCache,
    ranges: &[(usize, u32, u32)],
    heap: usize,
    region: (u32, u32),
    first: u32,
    n: u8,
    offsets: [u8; N],
    uav: bool,
) -> Checked<[(u32, u32); N]> {
    let end = first.checked_add(u32::from(n)).ok_or(Miss::Copy)?;
    let limit = region.0.checked_add(region.1).ok_or(Miss::Copy)?;
    if n == 0 || end > MAX_SLOTS || offsets.iter().any(|&i| i >= n) {
        return Err(Miss::Copy);
    }
    let target = offsets.map(|i| first + u32::from(i));
    if first >= region.0 && end <= limit {
        return Ok(target.map(|slot| (slot, slot)));
    }
    if (first < limit && end > region.0)
        || cache.copies.len() > 2048
        || !held(ranges, heap, first, end)
    {
        return Err(Miss::Copy);
    }
    let mut found = None;
    for c in cache.copies.iter().filter(|c| c.heap == heap) {
        let hi = c
            .first
            .checked_add(c.len.try_into().map_err(|_| Miss::Copy)?)
            .ok_or(Miss::Copy)?;
        if hi <= first || c.first >= end {
            continue;
        }
        if found.is_some() || c.uav != uav || first < c.first || hi < end {
            return Err(Miss::Copy);
        }
        let at = c
            .offset
            .checked_add((first - c.first) as usize)
            .ok_or(Miss::Copy)?;
        let slice = cache
            .pool
            .get(at..at.checked_add(usize::from(n)).ok_or(Miss::Copy)?)
            .ok_or(Miss::Copy)?;
        found = Some(std::array::from_fn(|i| {
            (slice[usize::from(offsets[i])], target[i])
        }));
    }
    found.ok_or(Miss::Copy)
}

fn reverse(memo: &StagedMemo, index: u32, shape: u8) -> Checked<[u64; 4]> {
    let mut rows = memo
        .data
        .entries
        .iter()
        .flatten()
        .filter(|e| e.epoch == memo.epoch && e.slot == index && e.key != 0);
    let row = rows.next().ok_or(Miss::Record)?;
    if rows.next().is_some()
        || row.shape != shape
        || row.texture() != (shape == 2)
        || row.has_carried()
        || row.bias() != 0
    {
        return Err(Miss::Record);
    }
    let generation = row.key >> 32;
    if generation == 0 || generation >> 30 != 0 {
        return Err(Miss::Generation);
    }
    Ok([
        (row.key << 32) | u64::from(u32::from_le_bytes(*b"vVIE")),
        generation,
        0,
        0,
    ])
}

fn valid_view(d: &D3D12_RESOURCE_DESC, v: &View, shape: u8) -> Checked<usize> {
    let volume = shape == (UAV_SHAPE | 4);
    let dimension = if volume {
        D3D12_RESOURCE_DIMENSION_TEXTURE3D
    } else {
        D3D12_RESOURCE_DIMENSION_TEXTURE2D
    };
    if d.Dimension != dimension
        || d.Width == 0
        || d.Width > 16_384
        || d.Height == 0
        || d.Height > 16_384
        || d.DepthOrArraySize == 0
        || (!volume && d.DepthOrArraySize != 1)
        || d.MipLevels == 0
        || d.MipLevels > 15
        || d.SampleDesc.Count != 1
        || d.SampleDesc.Quality != 0
        || d.Format.0 == 0
    {
        return Err(Miss::View);
    }
    if shape == 2 {
        let View::Shader(r, desc) = v else {
            return Err(Miss::View);
        };
        if *r == 0
            || d.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 != 0
            || desc.as_ref().is_some_and(|x| {
                x[1] != D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32
                    || x[2] != D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING
                    || x[4] != 0
                    || x[5] == 0
                    || (x[5] != u32::MAX && x[5] > u32::from(d.MipLevels))
                    || x[6] != 0
                    || x[7] != 0
            })
        {
            return Err(Miss::View);
        }
        return Ok(*r);
    }
    let View::Unordered(r, 0, desc) = v else {
        return Err(Miss::View);
    };
    if *r == 0 || d.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 == 0 {
        return Err(Miss::View);
    }
    if let Some(x) = desc {
        if x[2] >= u32::from(d.MipLevels) {
            return Err(Miss::View);
        }
        if volume {
            let depth = (u32::from(d.DepthOrArraySize) >> x[2]).max(1);
            if x[1] != D3D12_UAV_DIMENSION_TEXTURE3D.0 as u32
                || x[3] >= depth
                || x[4] == 0
                || (x[4] != u32::MAX && x[4] > depth - x[3])
            {
                return Err(Miss::View);
            }
        } else if x[1] != D3D12_UAV_DIMENSION_TEXTURE2D.0 as u32 || x[3] != 0 {
            return Err(Miss::View);
        }
    }
    Ok(*r)
}

struct Scope<'a> {
    s: &'a State,
    st: &'a Stage,
    heap: &'a HostHeap,
    key: usize,
    region: (u32, u32),
    base: u64,
    step: u64,
}

impl Scope<'_> {
    fn root(&self, param: u32) -> Checked<u32> {
        root(&self.s.sent, param, self.base, self.step)
    }

    fn image(&self, src: u32, dst: u32, shape: u8, exact: Option<[u64; 4]>) -> Checked<Image> {
        let n = stage::numbered_in(self.region.0, self.region.1, src).ok_or(Miss::Slot)?;
        if !self.s.seen.named.test(n)
            || self.heap.slot_meta(src) != (shape, 0)
            || self.heap.slot_meta(dst) != (shape, 0)
        {
            return Err(Miss::Slot);
        }
        let words = match exact {
            Some(w) => w,
            None => reverse(&self.s.staged_memo, src, shape)?,
        };
        // joint_captured_view rejects placed/MIP/carry before find. The
        // already live list protects a Kept record, not a newly staged view.
        let view = descriptor::joint_captured_view(words).ok_or(Miss::Generation)?;
        let Some(DecodedRecord::Staged(r)) = descriptor::record_from_words(words) else {
            return Err(Miss::Generation);
        };
        let t = stage::find(&r, &self.s.live).ok_or(Miss::Generation)?;
        if t.index() != src || t.view() != &view || t.is_texture() != (shape == 2) {
            return Err(Miss::Slot);
        }
        let use_ = t.texture().ok_or(Miss::Backing)?;
        if use_.placed.is_some()
            || use_.side.cast
            || use_.side.alias.is_some()
            || use_.side.twin.is_some()
        {
            return Err(Miss::Backing);
        }
        let copy = use_.side.copy.as_ref().ok_or(Miss::Backing)?;
        if copy.rest().is_some() {
            return Err(Miss::Backing);
        }
        // SAFETY: the matching Kept descriptor pins this non-null host copy
        // for the current list. Only read its immutable resource description.
        let d = unsafe { copy.texture.GetDesc() };
        let guest = valid_view(&d, &view, shape)?;
        let info = if shape == 2 {
            let format = temporal::listed_format(&t, &view, false).ok_or(Miss::View)?;
            let mips = u32::from(d.MipLevels);
            let levels = match &view {
                View::Shader(_, Some(v)) if v[5] != u32::MAX => v[5],
                _ => mips,
            };
            [
                d.Width as u32,
                d.Height,
                d.Format.0 as u32,
                format,
                mips,
                levels,
            ]
        } else {
            [0; 6]
        };
        if descriptor::joint_captured_view(words).as_ref() != Some(&view) {
            return Err(Miss::Generation);
        }
        Ok(Image {
            guest,
            resource: copy.texture.as_raw() as usize,
            committed: copy.cell_committed,
            shape: info,
        })
    }

    fn input(&self) -> Checked<Image> {
        let h = &self.st.translated().host;
        if h.promoted_table_srvs.len() != 31
            || usize::from(h.promoted_bundle) > 31
            || h.promoted_table_srvs
                .iter()
                .enumerate()
                .any(|(i, v)| usize::from(v.0) != i)
        {
            return Err(Miss::Plan);
        }
        let (own, bundled) = h.table_srv_split();
        let (_, slot, entry, shape) = h.promoted_table_srvs[6];
        if shape != 2 || self.st.promoted_table_srvs.len() != own.len() {
            return Err(Miss::Plan);
        }
        let (src, dst) = if own.len() > 6 {
            let (shift, k, e, kind, param) = self.st.promoted_table_srvs[6];
            if (shift, k, e, kind) != (0xff, slot, entry, shape) {
                return Err(Miss::Plan);
            }
            let index = self.root(param)?;
            (index, index)
        } else {
            let bundle = self.st.promoted_bundle.as_ref().ok_or(Miss::Plan)?;
            let (first, count) = h.bundle_range().ok_or(Miss::Plan)?;
            let offset = 6u8.checked_sub(first).ok_or(Miss::Plan)?;
            if bundle.count != count
                || bundle.entries.len() != bundled.len()
                || bundle.entries.iter().filter(|v| v.0 == offset).count() != 1
                || !bundle.entries.contains(&(offset, 0xff, slot, entry, shape))
            {
                return Err(Miss::Plan);
            }
            sources(
                &self.s.bundle_cache,
                &self.s.dynamic,
                self.key,
                self.region,
                self.root(bundle.param)?,
                count,
                [offset],
                false,
            )?[0]
        };
        self.image(src, dst, shape, None)
    }

    fn outputs(&self) -> Checked<[(u32, u32); 8]> {
        let h = &self.st.translated().host;
        let bundle = self.st.promoted_uav_bundle.as_ref().ok_or(Miss::Plan)?;
        if bundle.count != 8
            || bundle.entries.len() != 8
            || h.promoted_table_uavs.len() != 8
            || !self.st.promoted_table_uavs.is_empty()
            || !self.st.root_uavs.is_empty()
        {
            return Err(Miss::Plan);
        }
        for i in 0..8u8 {
            let shape = if i < 2 { 4 } else { 2 };
            let &(_, slot, entry, kind) = h
                .promoted_table_uavs
                .iter()
                .find(|v| v.0 == i)
                .ok_or(Miss::Plan)?;
            if kind != shape || !bundle.entries.contains(&(i, 0xff, slot, entry, kind)) {
                return Err(Miss::Plan);
            }
        }
        sources(
            &self.s.bundle_cache,
            &self.s.dynamic,
            self.key,
            self.region,
            self.root(bundle.param)?,
            8,
            [0, 1, 2, 3, 4, 5, 6, 7],
            true,
        )
    }

    // The other two stores are NOT u8 and u9. Both heap indices come
    // from consecutive words of one byte-address load from t252,space1.
    fn dynamic(&self) -> Checked<[(u32, [u64; 4]); 2]> {
        let s = self.s;
        let st = self.st;
        let h = &st.translated().host;
        let (constants, count) = st.user_data.ok_or(Miss::Plan)?;
        if !st.plan.lists || count <= WORD as u32 || count > 64 {
            return Err(Miss::Plan);
        }
        let mut fields = h.user_data.iter().filter(|u| u.index as usize == WORD);
        let field = fields.next().ok_or(Miss::Plan)?;
        if field.root != RootType::Table || fields.next().is_some() {
            return Err(Miss::Plan);
        }
        let slot = field.slot;
        let mut roots = st
            .root_srvs
            .iter()
            .filter(|v| v.0 == larp_shader::emit::SLOT_TABLES);
        let &(_, table) = roots.next().ok_or(Miss::Plan)?;
        if roots.next().is_some() || table == constants {
            return Err(Miss::Plan);
        }
        let bit = 1u64.checked_shl(constants).ok_or(Miss::Root)?;
        let mut applied = s.sent.const_params[1]
            .iter()
            .filter(|(p, _)| *p == constants);
        let values = applied.next().ok_or(Miss::Root)?.1.words();
        if s.sent.valid[1] & bit == 0
            || s.sent.dirty[1] & bit != 0
            || s.sent.slots[1][constants as usize].kind != Some(Arg::Constants)
            || applied.next().is_some()
            || values.len() != count as usize
        {
            return Err(Miss::Root);
        }
        let base = values[WORD];
        if s.scratch.made.get(slot) != Some(base) {
            return Err(Miss::Root);
        }
        let view = self.root(table)?;
        let (heap, chunk, index) = s.last_list_view;
        if self.key != heap
            || chunk == 0
            || index != view
            || s.list_views.get(&(heap, chunk)) != Some(&view)
            || !held(&s.dynamic, heap, view, view + 1)
            || self.heap.slot_meta(view) != (11, 0)
            || !s.flags.host_view_cache
            || s.host_views.capacity() > 4096
        {
            return Err(Miss::List);
        }
        let mut raw = s.host_views.iter().filter(|(_, i)| **i == view);
        let Some((
            &HostViewKey::Raw {
                heap: k,
                resource,
                offset: 0,
                len,
                write_shadow: false,
            },
            _,
        )) = raw.next()
        else {
            return Err(Miss::List);
        };
        if raw.next().is_some() || k != heap || resource != chunk {
            return Err(Miss::List);
        }
        let mut plans = st.plan.tables.iter().filter(|p| p.slot == slot);
        let plan = plans.next().ok_or(Miss::Plan)?;
        if plans.next().is_some() {
            return Err(Miss::Plan);
        }
        let &Root::Table(handle) = s.roots_ref(true).get(usize::from(slot)).ok_or(Miss::List)?
        else {
            return Err(Miss::List);
        };
        let table = s.table_slots[1].get(usize::from(slot)).ok_or(Miss::List)?;
        let Described::Transient(layout) = table.described else {
            return Err(Miss::List);
        };
        let b = &table.built;
        let scope = s.staged_memo.scope;
        if handle == 0
            || handle != table.table
            || layout == 0
            || b.layout != layout
            || !b.made
            || b.prior
            || b.part != s.part
            || b.list != scope.list_id
            || b.live != scope.live_serial
            || b.heap != heap
            || b.counts.moved != scope.moved
            || b.revision != (scope.seq, scope.published)
        {
            return Err(Miss::List);
        }
        let tables = s.scratch.tables.as_deref().ok_or(Miss::List)?;
        if tables.starts.len() > 256 {
            return Err(Miss::List);
        }
        let placed = tables
            .starts
            .iter()
            .find(|p| p.slot == slot)
            .ok_or(Miss::List)?;
        range(base, placed.offset, placed.len, len, b.count)?;
        let mut pair = [(0, [0; 4]); 2];
        for (j, row) in pair.iter_mut().enumerate() {
            let at = FIRST + j;
            let entry = at as u32;
            let pos = usize::from(*b.at.get(at).ok_or(Miss::Range)?)
                .checked_sub(1)
                .ok_or(Miss::Record)?;
            let meta = *b.entries.get(pos).ok_or(Miss::Record)?;
            if meta & crate::tablefill::INDEX != entry
                || entry_kind(meta) != ResourceType::Uav
                || meta >> OWN_SHIFT != Own::None as u32
                || plan
                    .named
                    .get(at)
                    .copied()
                    .flatten()
                    .is_some_and(|k| k != ResourceType::Uav)
                || plan.halves.contains(&entry)
            {
                return Err(Miss::Record);
            }
            let word = placed_word(tables, b, slot, at, base, chunk).ok_or(Miss::List)?;
            // Require all high bits clear and no clamped index: the IR
            // masks each word to 28 bits and applies UMin(index,999999).
            if word >= MAX_SLOTS {
                return Err(Miss::Range);
            }
            *row = (word, *b.records.get(pos).ok_or(Miss::Record)?);
        }
        Ok(pair)
    }
}

fn range(base: u32, offset: u64, words: usize, bytes: u64, count: u32) -> Checked<()> {
    if count < END as u32
        || words < END
        || base % 32 != 0
        || offset != u64::from(base) / 8
        || bytes % 4 != 0
        || bytes / 4 > u64::from(u32::MAX)
    {
        return Err(Miss::Range);
    }
    let full = (words as u64)
        .checked_mul(4)
        .and_then(|n| offset.checked_add(n))
        .ok_or(Miss::Range)?;
    let end = ((base >> 5) << 2)
        .checked_add(4 * END as u32)
        .ok_or(Miss::Range)?;
    if full > bytes || u64::from(end) > full {
        return Err(Miss::Range);
    }
    Ok(())
}

fn stamp() -> [u64; 4] {
    [
        crate::frame::current(),
        stage::moved(),
        stage::seq(),
        stage::published(),
    ]
}

type Sample = [Checked<Image>; SLOTS];

pub(crate) struct Ticket {
    control: bool,
    frame: u64,
}

#[inline]
pub(crate) fn begin(p: &HostPipeline) -> Option<Ticket> {
    let control = p.cell_bound?;
    crate::joint::auditing().then(|| Ticket {
        control,
        frame: crate::frame::current(),
    })
}

fn sample(
    s: &State,
    list: &HostList,
    p: &HostPipeline,
    ticket: Ticket,
    standard: bool,
) -> Result<Sample, Stop> {
    if !ticket.control {
        return Err(Stop::Code);
    }
    if !standard {
        return Err(Stop::Nonstandard);
    }
    let [st] = p.stages.as_slice() else {
        return Err(Stop::Binding);
    };
    if !stock(s, list, p, true)
        || p.mesh
        || p.quad_stage
        || p.pixel_trial.is_some()
        || s.raw_list != list.id()
        || crate::vendor::policy().compute_run_limit != 0
        || s.sent.epochs[1]
            != (
                list.id(),
                list.indirect_epoch(),
                list.texture_writes(),
                list.rt_write_epoch(),
            )
    {
        return Err(Stop::Binding);
    }
    let start = stamp();
    if ticket.frame != start[0] {
        return Err(Stop::Crossed);
    }
    let scope = s.staged_memo.scope;
    let key = s.host_heaps[0];
    let live = s.live.serial();
    if !s.staged_memo.enabled
        || key == 0
        || key != scope.heap_key
        || key != s.heaps[0]
        || key != s.last_staged_heap.0
        || list.id() != s.seen.list
        || list.id() != scope.list_id
        || live == 0
        || live != s.seen.live
        || live != scope.live_serial
        || start[1..] != [scope.moved, scope.seq, scope.published]
    {
        return Err(Stop::Scope);
    }
    let region = s.last_staged_heap.1.ok_or(Stop::Scope)?;
    let heap = descriptor::joint_staged_heap(region).ok_or(Stop::Scope)?;
    let base = heap.gpu_handle(0).ptr;
    let step = heap
        .gpu_handle(1)
        .ptr
        .checked_sub(base)
        .ok_or(Stop::Scope)?;
    let bound = Scope {
        s,
        st,
        heap: &heap,
        key,
        region,
        base,
        step,
    };
    let input = bound.input();
    let outputs = bound.outputs();
    let dynamic = bound.dynamic();
    let result = std::array::from_fn(|i| match i {
        0 => input,
        1..=8 => {
            let (a, b) = outputs?[i - 1];
            bound.image(a, b, UAV_SHAPE | if i < 3 { 4 } else { 2 }, None)
        }
        _ => {
            let (a, w) = dynamic?[i - 9];
            bound.image(a, a, UAV_SHAPE | 2, Some(w))
        }
    });
    if stamp() != start {
        return Err(Stop::Crossed);
    }
    Ok(result)
}

// Three API routes. No indirect count, arguments or visibility inferred.
#[derive(Default, Clone, Copy)]
struct Totals {
    calls: [u64; 3],
    sampled: [u64; 3],
    separate: [u64; 3],
    stops: [u64; 5],
    known: [u64; SLOTS],
    misses: [u64; 10],
    alias: u64,
    pooled: u64,
    partial: u64,
    first: [u32; 6],
    different: u64,
    grid: [u32; 3],
    other_grid: u64,
}

impl Totals {
    fn add(&mut self, route: usize, groups: [u32; 3], result: Result<Sample, Stop>) {
        self.calls[route] += 1;
        let row = match result {
            Ok(views) => views,
            Err(stop) => {
                self.stops[stop as usize] += 1;
                return;
            }
        };
        self.sampled[route] += 1;
        if route == 0 {
            if self.grid == [0; 3] {
                self.grid = groups;
            }
            if self.grid != groups {
                self.other_grid += 1;
            }
        }
        for (i, v) in row.iter().enumerate() {
            match v {
                Ok(_) => self.known[i] += 1,
                Err(m) => self.misses[*m as usize] += 1,
            }
        }
        let Ok(src) = row[0] else {
            self.partial += 1;
            return;
        };
        if self.first == [0; 6] {
            self.first = src.shape;
        }
        if self.first != src.shape {
            self.different += 1;
        }
        let mut alias = false;
        let mut pooled = false;
        for dst in row[1..].iter().flatten() {
            match pair(src, *dst) {
                Pair::Same => alias = true,
                Pair::Unknown => pooled = true,
                Pair::Separate => {}
            }
        }
        if alias {
            self.alias += 1;
        } else if row.iter().any(Result::is_err) {
            self.partial += 1;
        } else if pooled {
            self.pooled += 1;
        } else {
            self.separate[route] += 1;
        }
    }
}

static TOTALS: Mutex<Option<Totals>> = Mutex::new(None);
static BUSY: AtomicU64 = AtomicU64::new(0);

fn record(route: usize, groups: [u32; 3], result: Result<Sample, Stop>) {
    if let Ok(mut g) = TOTALS.try_lock() {
        g.get_or_insert_with(Totals::default)
            .add(route, groups, result);
    } else {
        BUSY.fetch_add(1, Relaxed);
    }
}

#[cold]
pub(crate) fn direct(
    s: &State,
    list: &HostList,
    p: &HostPipeline,
    ticket: Ticket,
    groups: [u32; 3],
    clamped: bool,
    threads: bool,
) {
    if !crate::joint::auditing() {
        return;
    }
    let standard = !clamped && !groups.contains(&0) && groups[0] <= crate::indirect::PART;
    record(
        usize::from(threads),
        groups,
        sample(s, list, p, ticket, standard),
    );
}

#[cold]
pub(crate) fn indirect(
    s: &State,
    list: &HostList,
    p: &HostPipeline,
    ticket: Ticket,
    ordinary: bool,
) {
    if !crate::joint::auditing() {
        return;
    }
    record(2, [0; 3], sample(s, list, p, ticket, ordinary));
}

pub(super) fn report(frame: u64) {
    if !crate::joint::auditing() {
        return;
    }
    // One coherent cumulative snapshot. A missed heartbeat or any lost
    // sample invalidates the receiver. No logging under the sample lock.
    let snapshot = {
        let Ok(guard) = TOTALS.try_lock() else {
            BUSY.fetch_add(1, Relaxed);
            return;
        };
        (*guard).unwrap_or_default()
    };
    let Totals {
        calls,
        sampled,
        separate,
        stops,
        known,
        misses,
        alias,
        pooled,
        partial,
        first,
        different,
        grid,
        other_grid,
    } = snapshot;
    let busy = BUSY.load(Relaxed);
    tracing::info!(frame, key = %KEY, code = %CODE, ?calls, ?sampled, ?separate, ?stops,
        ?known, ?misses, alias, pooled, partial, ?first, different, ?grid, other_grid, busy,
        "cell binding snapshot v1");
}

#[cfg(test)]
mod tests;
