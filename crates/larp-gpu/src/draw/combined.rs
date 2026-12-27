//! Joint audit only. Captures upper-bound screens for image fusion and batching.
//! No output, view, command, or timing changes. No worker logging.
mod conditions;
pub(crate) mod cell_bound;
mod temporal;
pub(super) mod ground_use;
use self::conditions::{Pass, Route, Texture, adjacent, extent, linked};
use super::{
    Arg, At, Built, Described, HostList, HostPipeline, InputKey, OWN_SHIFT, Own, ResourceType,
    Root, RootType, Sent, Source, State, TableScratch, This, UsedResource, View, entry_kind,
};
use crate::descriptor::{DecodedRecord, stage};
use crate::pipeline::host::Stage;
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING, D3D12_SRV_DIMENSION_TEXTURE2D,
    D3D12_UAV_DIMENSION_TEXTURE2D,
};
use windows::core::Interface;

const BINS: usize = 17;
static TOTAL: [AtomicU64; BINS] = [const { AtomicU64::new(0) }; BINS];

pub(crate) fn report(frame: u64) {
    if !crate::joint::auditing() {
        return;
    }
    cell_bound::report(frame);
    temporal::report(frame);
    ground_use::report(frame);
    let [
        watched,
        missing,
        blocked,
        dispatched,
        image_shape,
        image_views,
        image_link,
        direct,
        indexed,
        mesh,
        indirect,
        same_state,
        root_written,
        pairs,
        indexed_pairs,
        mesh_pairs,
        contiguous,
    ] = TOTAL.each_ref().map(|n| n.load(Relaxed));
    tracing::info!(
        frame,
        watched,
        missing,
        blocked,
        dispatched,
        image_shape,
        image_views,
        image_link,
        "joint adjacency: cumulative command and image screens"
    );
    tracing::info!(
        frame,
        direct,
        indexed,
        mesh,
        indirect,
        same_state,
        root_written,
        pairs,
        indexed_pairs,
        mesh_pairs,
        contiguous,
        "joint adjacency: cumulative graphics screens"
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    Draw,
    Indexed,
    Mesh,
    Indirect,
    Dispatch,
    Setup,
    Stop,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Graphics {
    list: u64,
    part: u64,
    pso: usize,
    root: usize,
    heaps: [usize; 2],
    target: usize,
    depth: usize,
    depth_state: u32,
    refresh: (u64, u64),
    epochs: (u64, u64, u64, u64),
    visited: u64,
    vertex: Option<InputKey>,
    index: Option<InputKey>,
}

#[derive(Clone, Copy)]
enum Issued {
    Blocked,
    Dispatch,
    Shape,
    Image(Pass),
    Geometry(Graphics, Route),
}

#[derive(Clone, Copy)]
struct Ticket {
    op: Op,
    wrote: bool,
    bad: bool,
    issue: Option<Issued>,
}

thread_local! {
    static CURRENT: Cell<Option<Ticket>> = const { Cell::new(None) };
}

// One straight run of the thin interpreter. Never crosses a host call,
// chunk, list, abandonment poll that actually skips, or an unknown opcode.
#[derive(Default)]
pub(crate) struct Track {
    prior: Option<Issued>,
    counts: [u64; BINS],
}

impl Drop for Track {
    fn drop(&mut self) {
        for (n, total) in self.counts.iter().zip(&TOTAL) {
            if *n != 0 {
                total.fetch_add(*n, Relaxed);
            }
        }
    }
}

pub(crate) struct Scope<'a> {
    track: &'a mut Track,
    saved: Option<Ticket>,
}

impl Track {
    pub(crate) fn step(&mut self, op: Op) -> Option<Scope<'_>> {
        if op == Op::Setup && matches!(self.prior, Some(Issued::Image(_))) {
            return None;
        }
        if matches!(op, Op::Stop | Op::Setup) {
            self.prior = None;
            return None;
        }
        self.counts[0] += 1;
        let mut saved = CURRENT.take();
        if let Some(s) = saved.as_mut() {
            s.bad = true;
        }
        CURRENT.set(Some(Ticket {
            op,
            wrote: false,
            bad: saved.is_some(),
            issue: None,
        }));
        Some(Scope { track: self, saved })
    }

    fn finish(&mut self, now: Option<Issued>, wrote: bool) {
        let previous = self.prior.take();
        match now {
            None => self.counts[1] += 1,
            Some(Issued::Blocked) => self.counts[2] += 1,
            Some(Issued::Dispatch) => self.counts[3] += 1,
            Some(Issued::Shape) => {
                self.counts[3] += 1;
                self.counts[4] += 1;
            }
            Some(Issued::Image(b)) => {
                self.counts[3] += 1;
                self.counts[4] += 1;
                self.counts[5] += 1;
                if matches!(previous, Some(Issued::Image(a)) if linked(a,b)) {
                    self.counts[6] += 1;
                } else {
                    self.prior = now;
                }
            }
            Some(Issued::Geometry(b, route)) => {
                let class = match route {
                    Route::Draw => 0,
                    Route::Indexed => 1,
                    Route::Mesh => 2,
                    Route::Indirect { .. } => 3,
                };
                self.counts[7 + class] += 1;
                if let Some(Issued::Geometry(a, r)) = previous
                    && a == b
                    && adjacent(r, route)
                {
                    self.counts[11] += 1;
                    if !wrote {
                        self.counts[13 + class] += 1;
                        return;
                    }
                    self.counts[12] += 1;
                }
                self.prior = now;
            }
        }
    }
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        let item = CURRENT.replace(self.saved);
        match item {
            Some(t) if !t.bad => self.track.finish(t.issue, t.wrote),
            _ => self.track.finish(None, false),
        }
    }
}

pub(super) fn root_emit() {
    if let Some(mut t) = CURRENT.get() {
        t.wrote = true;
        CURRENT.set(Some(t));
    }
}

// No Cell borrow across a metadata lookup. A second or mismatched issue
// invalidates the ticket, so it cannot be a bridge to the next command.
fn issued(op: Op, read: impl FnOnce() -> Issued) {
    let Some(mut item) = CURRENT.get() else {
        return;
    };
    if item.issue.is_some() || item.op != op || item.bad {
        item.bad = true;
    } else {
        let result = read();
        let Some(updated) = CURRENT.get() else { return };
        item = updated;
        item.bad |= item.issue.is_some() || item.op != op;
        item.issue = Some(result);
    }
    CURRENT.set(Some(item));
}

fn stock(s: &State, list: &HostList, p: &HostPipeline, compute: bool) -> bool {
    let bp = usize::from(compute);
    p.compute == compute
        && s.kept_list == list.id()
        && s.sent.epochs[bp].0 == list.id()
        && s.host_pipeline != 0
        && s.host_pipeline == p.pso.as_raw() as usize
        && s.host_roots[bp] != 0
        && s.host_roots[bp] == p.root.as_raw() as usize
        && p.bind_trace.is_none()
        && p.trial.is_none()
        && p.draw_trial.is_none()
        && p.raw.is_none()
        && p.bias.is_none()
        && p.rtas_params == 0
        && !crate::rrraw::configured()
        && !crate::rrraw::armed()
        && !list.queries().open()
        && !s.quad_hidden
        && s.quad_mask.is_none()
}

fn graphics(s: &State, list: &HostList, p: &HostPipeline, route: Route) -> Issued {
    let mesh = matches!(route, Route::Mesh | Route::Indirect { kind: 10, .. });
    let indexed = matches!(route, Route::Indexed | Route::Indirect { kind: 1, .. });
    if !stock(s, list, p, false)
        || p.mesh != mesh
        || p.samples != 1
        || p.quad_stage
        || p.stages.is_empty()
        || s.pending_replay
        || s.dirty_targets
        || s.sent.visited & (!s.sent.valid[0] | s.sent.dirty[0]) != 0
        || (mesh && crate::meshdrain::on())
        || (!mesh && (s.topology != 4 || s.host_topology != Some(4)))
        || (indexed && s.input_index.is_none())
        || (p.slots != 0 && s.input_vertex.is_none())
        || p.stages.iter().any(|stage| {
            let t = stage.translated();
            t.stores
                || t.stores_images
                || t.stores_by_address
                || t.replaced
                || !stage.root_uavs.is_empty()
                || !stage.promoted_table_uavs.is_empty()
                || stage.promoted_uav_bundle.is_some()
                || t.used
                    .iter()
                    .any(|u| matches!(u.kind, ResourceType::Uav | ResourceType::Other(_)))
        })
    {
        return Issued::Blocked;
    }
    let target = match s.targets.as_slice() {
        [t] if *t != 0 => *t,
        [] if s.depth != 0 => 0,
        _ => return Issued::Blocked,
    };
    Issued::Geometry(
        Graphics {
            list: list.id(),
            part: s.part,
            pso: s.host_pipeline,
            root: s.host_roots[0],
            heaps: s.host_heaps,
            target,
            depth: s.depth,
            depth_state: s.depth_state,
            refresh: list.refresh_key(),
            epochs: (
                list.id(),
                list.indirect_epoch(),
                list.texture_writes(),
                list.rt_write_epoch(),
            ),
            visited: s.sent.visited,
            vertex: s.input_vertex,
            index: s.input_index,
        },
        route,
    )
}

pub(super) fn small(
    s: &State,
    list: &HostList,
    op: Op,
    count: u32,
    instances: u32,
    original: bool,
) {
    issued(op, || {
        let route = match op {
            Op::Draw if (1..=96).contains(&count) => Route::Draw,
            Op::Indexed if (1..=96).contains(&count) => Route::Indexed,
            Op::Mesh if count == 1 => Route::Mesh,
            _ => return Issued::Blocked,
        };
        if !original || instances != 1 {
            return Issued::Blocked;
        }
        let Some(p) = crate::pipeline::peek_host_pipeline(s.pipeline as This) else {
            return Issued::Blocked;
        };
        graphics(s, list, p, route)
    });
}

pub(super) fn records(
    s: &State,
    list: &HostList,
    p: &HostPipeline,
    stream: (u32, usize, u64, u32),
    ordinary: bool,
) {
    issued(Op::Indirect, || {
        let (kind, buffer, at, stride) = stream;
        if !ordinary || !matches!(kind, 0 | 1 | 10) {
            return Issued::Blocked;
        }
        graphics(
            s,
            list,
            p,
            Route::Indirect {
                kind,
                buffer,
                at,
                stride,
            },
        )
    });
}

// One unambiguous placement in the final list chunk. A cached private
// placement reports Source::Table too, but its chunk or offset differs.
// A fresh private list retains a CPU image: only accept unchanged words.
fn placed_word(
    tables: &TableScratch,
    built: &Built,
    slot: u8,
    entry: usize,
    root: u32,
    chunk: usize,
) -> Option<u32> {
    let mut matches = tables.starts.iter().filter(|p| p.slot == slot);
    let p = matches.next()?;
    if matches.next().is_some()
        || chunk == 0
        || p.chunk != chunk
        || entry >= p.len
        || p.offset % 4 != 0
        || u32::try_from(p.offset).ok()?.checked_mul(8)? != root
    {
        return None;
    }
    let word = *built.words.get(entry)?;
    match p.source {
        Source::Table(At::Slot(id))
            if id == slot && p.chunk == built.chunk && p.offset == built.offset
                && p.len == built.words.len() => Some(word),
        Source::Own(start) => {
            let words = tables.words.get(start..start.checked_add(p.len)?)?;
            (words[entry] == word).then_some(word)
        }
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct ImageBinding {
    index: u32,
    matches: bool,
    texture: bool,
    direct: bool,
    backing: Option<usize>,
}

// The staging texture bit describes SRV read readiness, not resource
// identity. A UAV always has this bit clear, including texture UAVs.
// This role check only runs on a retained, non-null TextureUse. Neither
// the bit nor a Texture2D descriptor alone proves a backing exists.
fn image_role(kind: ResourceType, view: &View, read_texture: bool) -> bool {
    match (kind, view) {
        (ResourceType::Srv, View::Shader(r, d)) if *r != 0 && read_texture => d
            .as_ref()
            .is_none_or(|x| x[1] == D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32),
        (ResourceType::Uav, View::Unordered(r, 0, d)) if *r != 0 && !read_texture => d
            .as_ref()
            .is_none_or(|x| x[1] == D3D12_UAV_DIMENSION_TEXTURE2D.0 as u32),
        _ => false,
    }
}

impl ImageBinding {
    fn of(taken: &stage::Taken, view: &View, kind: ResourceType) -> Option<Self> {
        let t = taken.texture()?;
        Some(Self {
            index: taken.index(),
            matches: taken.view() == view,
            texture: image_role(kind, view, taken.is_texture()),
            direct: t.placed.is_none() && !t.side.cast && t.side.twin.is_none() && t.side.alias.is_none(),
            backing: t.side.copy.as_ref().map(|c| c.texture.as_raw() as usize),
        })
    }
}

// A retained CPU record is not proof that its texture made it into the
// descriptor heap. Own::Refused binds a null of the requested type, and
// Own::Deferred is a retry placeholder. Only accept a currently answering
// texture in this list's named staged range. This excludes the title-null
// slot, private descriptors and inline heap offsets. OWED is independent:
// texture UAVs legitimately owe another readable() check at their next use.
fn active_slot(
    meta: u32,
    word: u32,
    region: (u32, u32),
    named: impl FnOnce(usize) -> bool,
    lookup: impl FnOnce() -> Option<ImageBinding>,
) -> Option<usize> {
    if meta >> OWN_SHIFT != Own::None as u32 {
        return None;
    }
    named_texture(word, region, named, lookup)
}

fn named_texture(
    word: u32,
    region: (u32, u32),
    named: impl FnOnce(usize) -> bool,
    lookup: impl FnOnce() -> Option<ImageBinding>,
) -> Option<usize> {
    let n = stage::numbered_in(region.0, region.1, word)?;
    if !named(n) {
        return None;
    }
    let bound = lookup()?;
    if bound.index != word || !bound.matches || !bound.texture || !bound.direct {
        return None;
    }
    bound.backing.filter(|&p| p != 0)
}

fn sent_base(sent: &Sent, table: u32, constants: u32, word: usize) -> Option<u32> {
    if table >= 64 || constants >= 64 || table == constants {
        return None;
    }
    let t = sent.slots[1][table as usize];
    if sent.valid[1] & sent.visited & (1 << table) == 0
        || sent.dirty[1] & (1 << table) != 0
        || t.kind != Some(Arg::Table) || t.value == 0
        || sent.valid[1] & (1 << constants) == 0
        || sent.slots[1][constants as usize].kind != Some(Arg::Constants)
    {
        return None;
    }
    let (_, values) = sent.const_params[1].iter().find(|(p, _)| *p == constants)?;
    values.words().get(word).copied()
}

// Only the list consumed by the unpromoted static resource is evidence of
// its binding. A promoted SRV can still have a shadow entry in this list.
fn listed_base(s: &State, stage: &Stage, u: &UsedResource, entry: u32) -> Option<u32> {
    let key = (u.slot, entry);
    if stage.promoted_srvs.iter().any(|&(_, slot, k, ..)| (slot, k) == key)
        || stage.promoted_table_srvs.iter().any(|&(_, slot, k, ..)| (slot, k) == key)
        || stage.promoted_bundle.as_ref().is_some_and(|b| {
            b.entries.iter().any(|&(_, _, slot, k, _)| (slot, k) == key)
        })
    {
        return None;
    }
    let plan = stage.plan.tables.iter().find(|p| p.slot == u.slot)?;
    if plan.named.get(entry as usize) != Some(&Some(u.kind)) || plan.halves.contains(&entry) {
        return None;
    }
    let (constants, count) = stage.user_data?;
    let mut roots = stage.root_srvs.iter().filter(|&&(id, _)| id == larp_shader::emit::SLOT_TABLES);
    let &(_, table) = roots.next()?;
    let mut bases = stage.translated().host.user_data.iter()
        .filter(|v| v.root == RootType::Table && v.slot == u.slot);
    let word = bases.next()?.index as usize;
    if roots.next().is_some() || bases.next().is_some() || word >= count as usize {
        return None;
    }
    let base = sent_base(&s.sent, table, constants, word)?;
    (s.scratch.made.get(u.slot) == Some(base)).then_some(base)
}

// Conservative evidence uses transient snapshots that are already in the
// binding state. No guest slot reread, placed resolution, GPU pointer
// dereference, or metadata creation is permitted by this observer.
fn image(s: &State, list: &HostList, stage: &Stage, u: &UsedResource) -> Option<Texture> {
    if u.root != RootType::Table || u.dwords != 8 || u.table_offset_dwords % 8 != 0 {
        return None;
    }
    let slot = usize::from(u.slot);
    let &Root::Table(table) = s.roots_ref(true).get(slot)? else {
        return None;
    };
    let held = s.table_slots[1].get(slot)?;
    let Described::Transient(layout) = held.described else {
        return None;
    };
    let b = &held.built;
    let entry = u.table_offset_dwords / 8;
    if table == 0
        || table != held.table
        || layout == 0
        || b.layout != layout
        || !b.made
        || b.prior
        || b.part != s.part
        || b.list != list.id()
        || b.heap == 0
        || b.heap != s.heaps[0]
        || b.heap != s.host_heaps[0]
        || b.heap != s.last_staged_heap.0
        || b.heap != s.last_list_view.0
        || b.live == 0
        || b.live != s.live.serial()
        || b.live != s.seen.live
        || b.list != s.seen.list
        || entry >= b.count
    {
        return None;
    }
    let i = usize::from(*b.at.get(entry as usize)?).checked_sub(1)?;
    let meta = *b.entries.get(i)?;
    if meta & crate::tablefill::INDEX != entry || entry_kind(meta) != u.kind {
        return None;
    }
    let base = listed_base(s, stage, u, entry)?;
    let word = placed_word(
        s.scratch.tables.as_deref()?, b, u.slot, entry as usize, base, s.last_list_view.1,
    )?;
    let words = *b.records.get(i)?;
    // This nonblocking lookup rejects placed/MIP records *before* find,
    // so the latter can only read an existing ordinary generation.
    let view = crate::descriptor::joint_captured_view(words)?;
    let DecodedRecord::Staged(record) = crate::descriptor::record_from_words(words)? else {
        return None;
    };
    // The ordinary staged texture is kept only for non-null views where
    // any copy is the actual backing of that descriptor. A texture-shaped
    // record alone (including a typed null) does not establish this.
    // Compare host resource identities only while this same list is live.
    let mut retained = None;
    let object = active_slot(
        meta,
        word,
        s.last_staged_heap.1?,
        |n| s.seen.named.test(n),
        || {
            let taken = stage::find(&record, &s.live)?;
            let binding = ImageBinding::of(&taken, &view, u.kind)?;
            retained = Some(taken);
            Some(binding)
        },
    )?;
    let (guest, format) = match (u.kind, &view) {
        (ResourceType::Uav, View::Unordered(r, 0, Some(d)))
            if d[1] == D3D12_UAV_DIMENSION_TEXTURE2D.0 as u32 && d[2] == 0 && d[3] == 0 =>
        {
            (r, d[0])
        }
        (ResourceType::Srv, View::Shader(r, Some(d)))
            if d[1] == D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32
                && d[2] == D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING
                && d[4] == 0
                && d[5] == 1
                && d[6] == 0
                && d[7] == 0 =>
        {
            (r, d[0])
        }
        _ => return None,
    };
    // G32 compares producer and consumer formats. A declared format can
    // differ from the actual retained view after host format projection.
    if *guest == 0
        || format == 0
        || temporal::listed_format(retained.as_ref()?, &view, u.kind == ResourceType::Uav)?
            != format
    {
        return None;
    }
    Some(Texture { object, format })
}

pub(super) fn dispatch(
    s: &State,
    list: &HostList,
    p: &HostPipeline,
    groups: [u32; 3],
    clamped: bool,
    threads: bool,
) {
    // Successful direct dispatch, even when there is no adjacency ticket.
    if crate::joint::auditing() && p.stages.first().is_some_and(|stage| stage.shader.hash == temporal::KEY) {
        temporal::observe(s, list, p, groups, clamped, threads);
    }
    issued(Op::Dispatch, || {
        let [stage] = p.stages.as_slice() else {
            return Issued::Dispatch;
        };
        if clamped
            || groups[0] > crate::indirect::PART
            || !stock(s, list, p, true)
            || crate::vendor::policy().compute_run_limit != 0
            || !stage.plan.lists
            || !stage.root_uavs.is_empty()
            || !stage.promoted_table_uavs.is_empty()
            || stage.promoted_uav_bundle.is_some()
            || stage.plan.inline.is_some()
        {
            return Issued::Dispatch;
        }
        let t = stage.translated();
        if !t.stores_images
            || t.stores_by_address
            || t.stores
            || t.replaced
            || !t.host.root_indexed_views.is_empty()
            || t.used
                .iter()
                .any(|u| matches!(u.kind, ResourceType::Other(_)))
        {
            return Issued::Dispatch;
        }
        let Some(grid) = t.threads.and_then(|threads| extent(groups, threads)) else {
            return Issued::Dispatch;
        };
        let mut reads = t.used.iter().filter(|u| u.kind == ResourceType::Srv);
        let mut writes = t.used.iter().filter(|u| u.kind == ResourceType::Uav);
        let (Some(src), Some(dst), None, None) =
            (reads.next(), writes.next(), reads.next(), writes.next())
        else {
            return Issued::Dispatch;
        };
        let Some(input) = image(s, list, stage, src) else {
            return Issued::Shape;
        };
        let Some(output) = image(s, list, stage, dst) else {
            return Issued::Shape;
        };
        if input.object == output.object {
            return Issued::Shape;
        }
        Issued::Image(Pass {
            list: list.id(),
            part: s.part,
            grid,
            input,
            output,
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joint_observer_distinguishes_uav_texture_from_buffer_and_wrong_role() {
        let mut u = [0u32; 10];
        u[0] = 62;
        u[1] = D3D12_UAV_DIMENSION_TEXTURE2D.0 as u32;
        let mut r = u;
        r[1] = D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32;
        let write = View::Unordered(17, 0, Some(u));
        let read = View::Shader(17, Some(r));
        assert!(image_role(ResourceType::Uav, &write, false));
        assert!(image_role(ResourceType::Srv, &read, true));
        assert!(!image_role(ResourceType::Uav, &write, true));
        assert!(!image_role(ResourceType::Srv, &read, false));
        assert!(!image_role(ResourceType::Uav, &read, false));
        assert!(!image_role(ResourceType::Srv, &write, true));
        for wrong in [
            View::Unordered(17, 1, Some(u)),
            View::Unordered(0, 0, Some(u)),
            View::Constant(17, 32),
            View::Placed(true, [0; 14], [0; 16]),
        ] {
            assert!(!image_role(ResourceType::Uav, &wrong, false));
        }
        u[1] = 1; // D3D12_UAV_DIMENSION_BUFFER
        r[1] = 1; // D3D12_SRV_DIMENSION_BUFFER
        assert!(!image_role(
            ResourceType::Uav,
            &View::Unordered(17, 0, Some(u)),
            false
        ));
        assert!(!image_role(
            ResourceType::Srv,
            &View::Shader(17, Some(r)),
            true
        ));
        assert!(!image_role(ResourceType::Srv, &View::Shader(0, None), true));
    }

    #[test]
    fn joint_observer_rejects_stale_texture_or_missing_backing_even_for_uav() {
        let v = View::Unordered(7, 0, None);
        let a = ImageBinding {
            index: 403,
            matches: true,
            texture: image_role(ResourceType::Uav, &v, false),
            direct: true,
            backing: Some(73),
        };
        let check = |b| active_slot(super::super::OWED, 403, (400, 8), |n| n == 3, || Some(b));
        assert_eq!(check(a), Some(73));
        for bad in [
            ImageBinding { index: 404, ..a },
            ImageBinding {
                matches: false,
                ..a
            },
            ImageBinding { direct: false, ..a },
            ImageBinding { backing: None, ..a },
            ImageBinding {
                backing: Some(0),
                ..a
            },
        ] {
            assert_eq!(check(bad), None);
        }
    }

    #[test]
    fn image_requires_a_live_named_staged_texture_not_a_refused_or_deferred_slot() {
        let answer = ImageBinding {
            index: 103, matches: true, texture: true, direct: true, backing: Some(27),
        };
        let check = |meta, word, current| {
            active_slot(meta, word, (100, 5), |n| n == 3, || current)
        };
        assert_eq!(check(0, 103, Some(answer)), Some(27));
        // Texture UAV readiness is deliberately not cached by Seen::ready.
        assert_eq!(check(super::super::OWED, 103, Some(answer)), Some(27));
        for own in [Own::Refused, Own::Deferred, Own::View, Own::Place] {
            // A valid snapshot and a matching answer still cannot certify a
            // typed null or a private slot. Never even consult the answer.
            let meta = (own as u32) << OWN_SHIFT;
            assert_eq!(active_slot(meta, 103, (100, 5), |_| true, || unreachable!()), None);
        }
        for word in [0, 99, 102, 105, u32::MAX] {
            assert_eq!(check(0, word, Some(ImageBinding { index: word, ..answer })), None);
        }
        assert_eq!(check(0, 103, None), None);
        for invalid in [
            ImageBinding { index: 104, ..answer },
            ImageBinding { matches: false, ..answer },
            ImageBinding { texture: false, ..answer },
            ImageBinding { direct: false, ..answer },
            ImageBinding { backing: None, ..answer },
            ImageBinding { backing: Some(0), ..answer },
        ] {
            assert_eq!(check(0, 103, Some(invalid)), None);
        }
        assert_eq!(active_slot(0, 103, (100, 5), |_| false, || unreachable!()), None);
    }

    #[test]
    fn image_requires_the_selected_word_in_the_final_chunk_and_exact_table() {
        let make = || super::super::Placed {
            slot: 2, source: Source::Table(At::Slot(2)), len: 2, offset: 64, chunk: 7,
        };
        let mut t = TableScratch::default();
        let b = Built { chunk: 7, offset: 64, words: vec![101, 103], ..Default::default() };
        let check = |t: &TableScratch| placed_word(t, &b, 2, 1, 512, 7);
        assert_eq!(check(&t), None);
        t.starts.push(make());
        assert_eq!(check(&t), Some(103));
        assert_eq!(placed_word(&t, &b, 2, 1, 512, 8), None);
        assert_eq!(placed_word(&t, &b, 2, 1, 480, 7), None);
        assert_eq!(placed_word(&t, &b, 2, 2, 512, 7), None);
        t.starts.push(make());
        assert_eq!(check(&t), None);
        t.starts.pop();
        t.starts[0].offset = 128;
        // Cached private placements can report Source::Table despite
        // using a different physical image from the current Built.
        assert_eq!(placed_word(&t, &b, 2, 1, 1024, 7), None);
        t.starts[0] = make();
        for source in [Source::Table(At::Persistent(0)), Source::Table(At::Slot(1))] {
            t.starts[0].source = source;
            assert_eq!(check(&t), None);
        }
        t.starts[0].source = Source::Own(1);
        t.words = vec![0, 101, 103];
        assert_eq!(check(&t), Some(103));
        t.words[2] = 105;
        assert_eq!(check(&t), None);
        t.words.pop();
        assert_eq!(check(&t), None);
        t.starts[0].source = Source::Own(usize::MAX);
        assert_eq!(check(&t), None);
    }

    #[test]
    fn image_accepts_an_unchanged_root_hit_but_rejects_an_unknown_or_dirty_table() {
        let mut s = Sent::default();
        assert!(s.update(true, 3, Arg::Table, 17));
        assert!(s.update(true, 5, Arg::Constants, 0));
        s.const_words_mut(1, 5).set_words(&[0, 512]);
        s.visited = 0;
        assert_eq!(sent_base(&s, 3, 5, 1), None);
        assert!(!s.update(true, 3, Arg::Table, 17));
        assert_eq!(sent_base(&s, 3, 5, 1), Some(512));
        assert_eq!(sent_base(&s, 3, 5, 0), Some(0));
        assert_eq!(sent_base(&s, 3, 5, 2), None);
        assert_eq!(sent_base(&s, 5, 3, 1), None);
        assert_eq!(sent_base(&s, 3, 64, 1), None);
        s.dirty[1] = 1 << 3;
        assert_eq!(sent_base(&s, 3, 5, 1), None);
        s.dirty[1] = 0;
        s.forget(true, 5);
        assert_eq!(sent_base(&s, 3, 5, 1), None);
    }

    fn small_key() -> Graphics {
        Graphics {
            list: 1,
            part: 2,
            pso: 3,
            root: 4,
            heaps: [5, 6],
            target: 7,
            depth: 0,
            depth_state: 0,
            refresh: (1, 2),
            epochs: (1, 2, 3, 4),
            visited: 3,
            vertex: None,
            index: None,
        }
    }

    fn fire(t: &mut Track, g: Graphics, wrote: bool) {
        let _scope = t.step(Op::Draw).unwrap();
        if wrote {
            root_emit();
        }
        issued(Op::Draw, || Issued::Geometry(g, Route::Draw));
    }

    #[test]
    fn pairs_are_disjoint_and_the_second_cannot_emit_a_root() {
        let mut t = Track::default();
        let g = small_key();
        fire(&mut t, g, true);
        fire(&mut t, g, true);
        fire(&mut t, g, false);
        fire(&mut t, g, false);
        assert_eq!(t.counts[0], 4);
        assert_eq!(t.counts[11], 2);
        assert_eq!(t.counts[12], 1);
        assert_eq!(t.counts[13], 1);
    }

    #[test]
    fn setup_skip_nested_or_duplicate_issue_cannot_bridge_geometry() {
        let g = small_key();
        let mut t = Track::default();
        fire(&mut t, g, false);
        drop(t.step(Op::Setup));
        fire(&mut t, g, false);
        drop(t.step(Op::Stop));
        fire(&mut t, g, false);
        drop(t.step(Op::Draw));
        fire(&mut t, g, false);
        {
            let _a = t.step(Op::Draw).unwrap();
            let mut nested = Track::default();
            fire(&mut nested, g, false);
            issued(Op::Draw, || Issued::Geometry(g, Route::Draw));
        }
        fire(&mut t, g, false);
        {
            let _a = t.step(Op::Draw).unwrap();
            issued(Op::Draw, || Issued::Geometry(g, Route::Draw));
            issued(Op::Draw, || Issued::Geometry(g, Route::Draw));
        }
        fire(&mut t, g, false);
        fire(&mut t, Graphics { root: 100, ..g }, false);
        fire(&mut t, g, false);
        fire(&mut t, Graphics { part: 200, ..g }, false);
        assert_eq!(t.counts[13], 0);
        assert_eq!(t.counts[1], 3);
        assert!(CURRENT.get().is_none());
    }

    #[test]
    fn only_image_views_can_cross_setup() {
        let mut t = Track::default();
        let tex = |object| Texture { object, format: 10 };
        let a = Pass {
            list: 1,
            part: 1,
            grid: [8, 8],
            input: tex(1),
            output: tex(2),
        };
        let b = Pass {
            input: tex(2),
            output: tex(3),
            ..a
        };
        let push = |t: &mut Track, p| {
            let _scope = t.step(Op::Dispatch).unwrap();
            issued(Op::Dispatch, || Issued::Image(p));
        };
        push(&mut t, a);
        drop(t.step(Op::Setup));
        push(&mut t, b);
        push(&mut t, a);
        drop(t.step(Op::Stop));
        push(&mut t, b);
        assert_eq!(t.counts[5], 4);
        assert_eq!(t.counts[6], 1);
    }
}
