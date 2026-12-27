//! G49 is a separate xjaudit census of four G17 failures. No result here
//! participates in dispatch eligibility, complete sets, pair proofs or PSOs.
use super::{Facts, HostHeap, Miss, Observed, Sample, StagedMemo, State, View, retained_facts};
use crate::descriptor::{Record, host::TextureUse, stage, stage::encoded as entry};
use crate::draw::{STAGED_MEMO_HAS_CARRIED, StagedScope};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_SRV_DIMENSION_TEXTURE2D,
};

const INPUTS: [usize; 4] = [4, 10, 15, 17];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind { Placed, Mip }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Reject { Slot, Unnamed, Memo, Ambiguous, NoCarry, Scope }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Untyped { NoView, Mip, Cast, Alias, Twin, Mismatch, Backing, Shape, Format }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Local(Reject),
    Stage(entry::Reject),
    Identity(Result<Facts, Untyped>),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Observation {
    kind: Option<Kind>,
    outcome: Outcome,
}
pub(super) type Observations = [Option<Observation>; INPUTS.len()];

pub(super) fn observe(rows: &Sample, mut probe: impl FnMut(usize) -> Observation) -> Observations {
    INPUTS.map(|i| matches!(rows[i], Err(Miss::Encoded)).then(|| probe(i)))
}

// Read only the matching set and way's optional carry. StagedMemo deliberately
// leaves old details in place when a no-carry record replaces a previous entry.
fn lookup(m: &StagedMemo, index: u32) -> Result<(Kind, Option<Record>), Reject> {
    if !m.enabled || m.first_valid == 0 || m.epoch < m.first_valid { return Err(Reject::Memo); }
    let mut found = None;
    for (set, ways) in m.data.entries.iter().enumerate() {
        for (way, &e) in ways.iter().enumerate() {
            if e.epoch != m.epoch || e.slot != index { continue; }
            if found.is_some() { return Err(Reject::Ambiguous); }
            found = Some((set, way, e));
        }
    }
    let (set, way, e) = found.ok_or(Reject::Memo)?;
    if e.key == 0 || StagedMemo::index(e.key) != set || e.shape != 2 || !e.texture()
        || e.bias() != 0 || e.flags & !(1 | STAGED_MEMO_HAS_CARRIED) != 0
    {
        return Err(Reject::Memo);
    }
    if m.data.entries.iter().flatten().filter(|x| x.epoch == m.epoch && x.key == e.key).count() != 1 {
        return Err(Reject::Ambiguous);
    }
    let generation = (e.key >> 32) as u32;
    let kind = match generation >> 30 {
        2 => Kind::Placed,
        3 => Kind::Mip,
        _ => return Err(Reject::Memo),
    };
    let record = e.has_carried().then(|| Record {
        generation, i: e.key as u32, carried: m.data.details[set][way],
    });
    Ok((kind, record))
}

// A direct root may not be backed by a bundle copy, even a matching one.
fn bound(
    region: (u32, u32), index: u32, target: u32, meta: impl Fn(u32) -> (u8, u8),
    named: impl FnOnce(usize) -> bool,
) -> Result<usize, Reject> {
    let slot = stage::numbered_in(region.0, region.1, index).ok_or(Reject::Slot)?;
    if index != target || meta(index) != (2, 0) || meta(target) != (2, 0) {
        return Err(Reject::Slot);
    }
    if !named(slot) { return Err(Reject::Unnamed); }
    Ok(slot)
}

fn current(scope: StagedScope) -> bool {
    scope.list_id != 0 && scope.live_serial != 0 && scope.heap_key != 0
        && scope.moved == stage::moved() && scope.seq == stage::seq() && scope.published == stage::published()
}

// make_inner constructs a direct placed texture SRV from exactly the first
// ten normalized words. Event paths may translate its mip range. Require the
// retained direct view itself and the very same published host copy. A bare
// placed record, shape or texture format never establishes the actual view.
fn direct_words<'a>(kind: Kind, v: &View, t: Option<&'a TextureUse>) -> Result<&'a View, Untyped> {
    if kind == Kind::Mip { return Err(Untyped::Mip); }
    let t = t.ok_or(Untyped::NoView)?;
    if t.side.cast { return Err(Untyped::Cast); }
    if t.side.alias.is_some() { return Err(Untyped::Alias); }
    if t.side.twin.is_some() { return Err(Untyped::Twin); }
    let shown = t.placed.as_ref().ok_or(Untyped::NoView)?;
    let (View::Placed(false, resource, d), View::Shader(id, Some(words))) = (v, shown) else {
        return Err(Untyped::Mismatch);
    };
    if *id == 0 || words[..] != d[..10] { return Err(Untyped::Mismatch); }
    if resource[0] != D3D12_RESOURCE_DIMENSION_TEXTURE2D.0 as u32
        || words[1] != D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32
    {
        return Err(Untyped::Shape);
    }
    Ok(shown)
}

fn project(kind: Kind, taken: &stage::Taken) -> Result<Facts, Untyped> {
    let shown = direct_words(kind, taken.view(), taken.texture())?;
    // This requires the retained host copy (checked against the published
    // resource in stage::encoded) and its actual immutable description.
    retained_facts(taken, shown, false).map_err(|e| match e {
        Miss::Format => Untyped::Format,
        Miss::Shape => Untyped::Shape,
        _ => Untyped::Backing,
    })
}

pub(super) fn probe(
    s: &State, heap: &HostHeap, region: (u32, u32), root: Observed<u32>,
) -> Observation {
    let mut kind = None;
    let mut read = || -> Result<Outcome, Reject> {
        let index = root.map_err(|_| Reject::Slot)?;
        let check = || bound(region, index, index, |i| heap.slot_meta(i), |n| s.seen.named.test(n));
        let slot = check()?;
        let (tag, record) = lookup(&s.staged_memo, index)?;
        kind = Some(tag);
        let r = record.ok_or(Reject::NoCarry)?;
        // sample already checked the live list, heap and sent root. The memo,
        // sent state and named bits remain immutably borrowed for this call.
        let scope = s.staged_memo.scope;
        if !current(scope) { return Err(Reject::Scope); }
        let result = entry::inspect(&r, &s.live, scope.live_serial, index, slot, |t| project(tag, t));
        if !current(scope) { return Err(Reject::Scope); }
        if check()? != slot { return Err(Reject::Slot); }
        Ok(match result {
            Err(reason) => Outcome::Stage(reason),
            Ok(typed) => Outcome::Identity(typed),
        })
    };
    let outcome = read().unwrap_or_else(Outcome::Local);
    Observation { kind, outcome }
}

#[derive(Clone, Copy, Default)]
struct Row {
    seen: u64,
    placed: u64,
    mip: u64,
    identity: u64,
    typed: u64,
    changed: u64,
    first: Option<Facts>,
    local: [u64; Reject::Scope as usize + 1],
    entry: [u64; entry::REASONS],
    untyped: [u64; Untyped::Format as usize + 1],
}

#[derive(Clone, Copy, Default)]
pub(super) struct Counts([Row; INPUTS.len()]);

impl Counts {
    pub(super) fn record(&mut self, observations: Observations) {
        for (row, item) in self.0.iter_mut().zip(observations) {
            let Some(item) = item else { continue };
            row.seen += 1;
            match item.kind {
                Some(Kind::Placed) => row.placed += 1,
                Some(Kind::Mip) => row.mip += 1,
                None => {}
            }
            match item.outcome {
                Outcome::Local(why) => row.local[why as usize] += 1,
                Outcome::Stage(why) => row.entry[why as usize] += 1,
                Outcome::Identity(proof) => {
                    row.identity += 1;
                    match proof {
                        Err(why) => row.untyped[why as usize] += 1,
                        Ok(facts) => {
                            row.typed += 1;
                            if *row.first.get_or_insert(facts) != facts { row.changed += 1; }
                        }
                    }
                }
            }
        }
    }

    // Bounded aggregate lines outside the existing try_lock. No worker logs,
    // record words, pointers, physical slots, entry numbers or resource IDs.
    pub(super) fn report(&self, frame: u64, expected: impl Fn(usize) -> u64) {
        for (register, r) in INPUTS.into_iter().zip(&self.0) {
            let expected = expected(register);
            if expected == 0 && r.seen == 0 { continue; }
            tracing::info!(
                frame, register, expected, seen = r.seen, placed = r.placed, mip = r.mip,
                identity = r.identity, typed = r.typed, different = r.changed,
                pre = ?r.local, entry = ?r.entry, untyped = ?r.untyped,
                "G49 encoded SRV v1"
            );
            if let Some(f) = r.first {
                tracing::info!(
                    frame, register, resource_format = f.resource, view_format = f.format,
                    width = f.width, height = f.height, mip = f.mip, levels = f.levels, plane = f.plane,
                    base_width = f.base_width, base_height = f.base_height,
                    resource_mips = f.resource_mips, samples = f.samples,
                    mapping = f.mapping, min_lod_bits = f.min_lod_bits,
                    "G49 first confirmed Texture2D SRV v1"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptor::host::{TextureSide, UAV_SHAPE};
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING, D3D12_RESOURCE_DESC,
    };

    fn memo() -> (StagedMemo, Record) {
        let mut m = StagedMemo::default();
        m.enabled = true;
        // Opaque fixture payload for memo tests. The independent stage
        // fixtures use true entry_words and check their complete integrity.
        let r = Record { i: 4, generation: (2 << 30) | 7, carried: [17, 13, 0, 2, 55] };
        m.insert(&r, 104, true, 2, 0);
        (m, r)
    }

    #[test]
    fn encoded_temporal_reads_only_the_current_way_and_never_recovers_a_missing_carry() {
        let (mut m, mut r) = memo();
        let key = StagedMemo::key(&r);
        let set = StagedMemo::index(key);
        for way in [0, 1] {
            let (kind, got) = lookup(&m, 104).unwrap();
            let got = got.unwrap();
            assert_eq!((kind, StagedMemo::key(&got), got.carried), (Kind::Placed, key, r.carried));
            if way == 0 {
                m.data.entries[set].swap(0, 1);
                m.data.details[set].swap(0, 1);
                m.data.details[set][0] = [99; 5];
            }
        }
        assert_eq!(super::super::record_header(&m, 104, 2), Err(Miss::Encoded));
        let old = r.carried;
        r.carried = [0; 5];
        m.insert(&r, 104, true, 2, 0);
        assert_eq!(m.data.details[set][1], old);
        assert!(matches!(lookup(&m, 104), Ok((Kind::Placed, None))));
        m.advance(true);
        assert!(matches!(lookup(&m, 104), Err(Reject::Memo)));
        r.generation = (3 << 30) | 7;
        m.insert(&r, 104, true, 2, 0);
        assert!(matches!(lookup(&m, 104), Ok((Kind::Mip, None))));
        m.enabled = false;
        assert!(matches!(lookup(&m, 104), Err(Reject::Memo)));
    }

    #[test]
    fn encoded_temporal_rejects_ambiguous_stale_misplaced_biased_or_write_entries() {
        let (mut m, r) = memo();
        let set = StagedMemo::index(StagedMemo::key(&r));
        let other = set ^ 1;
        let row = m.data.entries[set][0];
        m.data.entries[other][0] = row;
        assert!(matches!(lookup(&m, 104), Err(Reject::Ambiguous)));
        m.data.entries[other][0].slot = 105;
        assert!(matches!(lookup(&m, 104), Err(Reject::Ambiguous)));
        assert!(matches!(lookup(&m, 105), Err(Reject::Memo)));
        m.data.entries[other][0].epoch = 0;
        assert!(lookup(&m, 104).is_ok());
        m.data.entries[set][0].flags |= 0x80;
        assert!(matches!(lookup(&m, 104), Err(Reject::Memo)));
        for (texture, shape, shift) in [(true, 2, 1), (false, 2, 0), (true, UAV_SHAPE | 2, 0)] {
            m.insert(&r, 104, texture, shape, shift);
            assert!(matches!(lookup(&m, 104), Err(Reject::Memo)));
        }
        for generation in [7, (1 << 30) | 7] {
            let (mut m, mut r) = memo();
            m.advance(false);
            r.generation = generation;
            m.insert(&r, 104, true, 2, 0);
            assert!(matches!(lookup(&m, 104), Err(Reject::Memo)));
        }
    }

    #[test]
    fn encoded_temporal_requires_both_direct_slots_zero_shift_and_current_naming() {
        let check = |i, dst, shape, shift, named| {
            bound((100, 10), i, dst, |_| (shape, shift), |n| named && n == 4)
        };
        assert_eq!(check(104, 104, 2, 0, true), Ok(4));
        assert_eq!(check(104, 104, 2, 0, false), Err(Reject::Unnamed));
        for (i, dst, shape, shift) in [
            (99, 99, 2, 0), (110, 110, 2, 0), (104, 105, 2, 0),
            (104, 104, 2, 1), (104, 104, UAV_SHAPE | 2, 0), (104, 104, 0, 0),
        ] {
            assert_eq!(check(i, dst, shape, shift, true), Err(Reject::Slot));
        }
        let count = std::cell::Cell::new(0);
        let moving = |_| {
            count.set(count.get() + 1);
            if count.get() == 1 { (2, 0) } else { (0, 0) }
        };
        assert_eq!(bound((100, 10), 104, 104, moving, |_| true), Err(Reject::Slot));
    }

    fn fixture() -> (View, TextureUse, D3D12_RESOURCE_DESC) {
        let mut resource = [0; 14];
        resource[0] = D3D12_RESOURCE_DIMENSION_TEXTURE2D.0 as u32;
        let words = [
            41, D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            0, 0, 1, 0, 0, 0, 0,
        ];
        let mut desc = [0; 16];
        desc[..10].copy_from_slice(&words);
        let t = TextureUse { placed: Some(View::Shader(1, Some(words))), side: TextureSide::default() };
        let mut d = D3D12_RESOURCE_DESC::default();
        d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        d.Format.0 = 39;
        d.Width = 3440;
        d.Height = 1440;
        d.DepthOrArraySize = 1;
        d.MipLevels = 1;
        d.SampleDesc.Count = 1;
        (View::Placed(false, resource, desc), t, d)
    }

    #[test]
    fn encoded_temporal_requires_direct_retained_words_and_never_infers_event_mips() {
        let (view, mut t, desc) = fixture();
        let read = |t: &TextureUse| {
            let shown = direct_words(Kind::Placed, &view, Some(t))?;
            super::super::describe(shown, false, desc, &[]).map_err(|_| Untyped::Format)
        };
        assert_eq!(read(&t).unwrap().format, 41);
        assert_eq!(direct_words(Kind::Mip, &view, Some(&t)), Err(Untyped::Mip));
        assert_eq!(direct_words(Kind::Placed, &view, None), Err(Untyped::NoView));
        t.side.cast = true;
        assert_eq!(read(&t), Err(Untyped::Cast));
        t.side.cast = false;
        t.side.alias = Some(1);
        assert_eq!(read(&t), Err(Untyped::Alias));
        t.side.alias = None;
        let Some(View::Shader(_, Some(words))) = t.placed.take() else { panic!() };
        assert_eq!(read(&t), Err(Untyped::NoView));
        for i in 0..10 {
            let mut changed = words;
            changed[i] ^= 1;
            t.placed = Some(View::Shader(1, Some(changed)));
            assert_eq!(read(&t), Err(Untyped::Mismatch));
        }
        for wrong in [View::Shader(0, Some(words)), View::Shader(1, None), View::Unordered(1, 0, Some(words))] {
            t.placed = Some(wrong);
            assert_eq!(read(&t), Err(Untyped::Mismatch));
        }
    }

    #[test]
    fn encoded_temporal_is_additive_only_and_reconciles_all_failure_bins() {
        let (_, t, d) = fixture();
        let fact = super::super::describe(t.placed.as_ref().unwrap(), false, d, &[]).unwrap();
        let mut rows: Sample = [Err(Miss::Generation); super::super::N];
        for i in [4, 10, 15, 17, 19, super::super::U1] { rows[i] = Err(Miss::Encoded); }
        let mut audit = super::super::Audit::default();
        for typed in [fact, Facts { levels: 2, ..fact }] {
            let extra = observe(&rows, |i| Observation {
                kind: Some(Kind::Placed),
                outcome: match i {
                    4 => Outcome::Local(Reject::NoCarry),
                    10 => Outcome::Stage(entry::Reject::Generation),
                    15 => Outcome::Identity(Err(Untyped::NoView)),
                    17 => Outcome::Identity(Ok(typed)),
                    _ => panic!("unselected register"),
                },
            });
            audit.record(Ok(rows));
            audit.encoded.record(extra);
        }
        for (i, r) in INPUTS.into_iter().zip(audit.encoded.0) {
            assert_eq!(audit.rows[i].encoded, r.seen);
            assert_eq!(audit.rows[i].misses[Miss::Generation as usize], 2);
            assert_eq!(audit.rows[i].hits, 0);
            assert_eq!(r.seen, r.local.iter().sum::<u64>() + r.entry.iter().sum::<u64>() + r.identity);
            assert_eq!(r.identity, r.typed + r.untyped.iter().sum::<u64>());
        }
        assert_eq!(audit.encoded.0[0].local[Reject::NoCarry as usize], 2);
        assert_eq!(audit.encoded.0[1].entry[entry::Reject::Generation as usize], 2);
        assert_eq!(audit.encoded.0[2].untyped[Untyped::NoView as usize], 2);
        let last = audit.encoded.0[3];
        assert_eq!((last.typed, last.changed, last.first), (2, 1, Some(fact)));
        assert_eq!((audit.complete, audit.pair, audit.outputs, audit.harness_views), (0, 0, 0, 0));
        let ordinary = [Err(Miss::Generation); super::super::N];
        assert_eq!(observe(&ordinary, |_| panic!()), [None; 4]);
    }
}
