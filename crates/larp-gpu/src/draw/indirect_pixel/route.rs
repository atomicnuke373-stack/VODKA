//! Audit-only distribution of the host-generated b0[18] packed byte shifts.
//! No draw choice, PSO, descriptor lookup, title data read or shader activation.
use super::{A, B, Binding, Key, Stage, emit, padding};
use crate::draw::{Arg, Sent};
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, AtomicU64, Ordering::{Acquire, Relaxed, Release}, fence},
};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE, D3D12_ROOT_PARAMETER_TYPE_SRV,
    D3D12_ROOT_PARAMETER1, D3D12_SHADER_VISIBILITY_PIXEL,
};

// These are the four active V25 ordinary rows. The two A meshes are
// observations only and do not acquire runtime pin status here.
pub(super) fn watched(k: Key) -> bool {
    let (size, ms) = match (k.pixel, k.mesh, k.pso) {
        (A, 0x0a2e_a81c_a59d_6510, 0xcd69a57969dd796c8493cfd44573fc07) =>
            (22946, "0ea2858110518fee888b8aa88f05e5e9e680e6dfad771341d90251db444b5292"),
        (A, 0x29f7_805f_fefc_2e63, 0x061183eb5bd70cfcf4a923440a2bbf69) =>
            (26450, "7b601459f830f8a9c1646cf099e30edc7b52336ece5d17813eba2c6cd2e2a08f"),
        (B, 0xfd08_d25a_8c75_5b78, 0x349f8c25e8caec4abe8d3adcf0e80190) =>
            (24088, "43da33b3683fab6f2618cac8a081471a84fb93a81e956e78dc3a53c21fc13ced"),
        (B, 0x18bb_b989_c875_c8fb, 0xdf200ed450678f38c8583ab9cfe3dd5c) =>
            (27660, "b1cb12c1f69972a782fb232cb56faa908672f33f31dc248b9a8939d95519329e"),
        _ => return false,
    };
    let (bytes, cost, root) = if k.pixel == A {
        (78883, 35, "74e05b94c78b865c824e394f4e1f36634757a8186020274153a42c8dadeee4dd")
    } else {
        (85661, 36, "63a3a88fa9d1de44a3bdfce0b0ef150dff08411e2e2e8ff3fa8f4af8913644b4")
    };
    k.param == 5 && k.shape == [size, 26, bytes, cost]
        && (k.pixel == A || k.mesh_pinned)
        && super::pin(k.pixel, bytes as usize, k.ps.to_hex().as_str(), cost)
        && k.ms.to_hex().as_str() == ms && k.root.to_hex().as_str() == root
}

pub(super) fn direct(before: Binding, after: Binding, kept: u64, requested: u32, groups: u32) -> bool {
    before == after && before.sig == (0, 0, 0) && after.list == kept && kept != 0
        && after.title != 0 && after.pso != 0 && after.root != 0
        && requested == groups && (1..=65_535).contains(&groups)
}

// Byte offsets from emit/lower.rs::view_shift. Fields 5 and 6 have no
// consumer or producer on either pinned image. Never reinterpret t252.
const FIELDS: u16 = 0xff9f;
const SPARE: u32 = 0x0000_3c00;

fn unit(word: u32, lane: usize) -> usize {
    ((word >> (2 * lane)) & 3) as usize
}

// G43 only covers A among these two PS images. Its U load from t130 in
// space 1 and its nine t3 reads in space 2 use independent fields.
fn g43(word: u32) -> usize {
    4 * unit(word, 2) + unit(word, 12)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reject { Host, Root, Table, Bundle, Owner, Alias }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Owners {
    fields: u16,
    textures: u8,
    roots: u64,
    tables: u64,
}

impl Owners {
    fn field(&mut self, lane: u8) -> Option<()> {
        let bit = 1u16.checked_shl(u32::from(lane))?;
        if FIELDS & bit == 0 || self.fields & bit != 0 { return None; }
        self.fields |= bit;
        Some(())
    }

    fn root(&mut self, lane: u8, param: u32) -> Option<()> {
        let bit = 1u64.checked_shl(param)?;
        if lane > 4 || (self.roots | self.tables) & bit != 0 { return None; }
        self.field(lane)?;
        self.roots |= bit;
        Some(())
    }

    fn table(&mut self, reg: u8, lane: u8, shape: u8, param: u32, bundled: bool) -> Option<()> {
        let bit = 1u64.checked_shl(param)?;
        if self.roots & bit != 0 || (!bundled && self.tables & bit != 0) {
            return None;
        }
        match (reg, shape, lane) {
            (0..=8, 11, index) if index == 15 - reg => self.field(index)?,
            // The second pixel shader has two additional Texture2D SRVs.
            // They own descriptors but have no byte shift. The high bit
            // selects the component type and must match the bound shape.
            (9 | 10, 2 | 0x82, 0xff) => {
                let texture = 1 << (reg - 9);
                if self.textures & texture != 0 { return None; }
                self.textures |= texture;
            }
            _ => return None,
        }
        self.tables |= bit;
        Some(())
    }

    fn covers(self, pixel: u64) -> bool {
        self.fields == FIELDS && matches!((pixel, self.textures), (A, 0) | (B, 3))
    }

    fn live(self, sent: &Sent, word: u32) -> bool {
        let mut bits = self.roots | self.tables;
        if self.fields != FIELDS || word & SPARE != 0 || self.roots.count_ones() != 5
            || self.tables == 0 || self.roots & self.tables != 0
            || sent.visited & sent.valid[0] & bits != bits || sent.dirty[0] & bits != 0
        {
            return false;
        }
        while bits != 0 {
            let i = bits.trailing_zeros();
            bits &= bits - 1;
            let arg = &sent.slots[0][i as usize];
            let root = self.roots & (1u64 << i) != 0;
            if arg.value == 0 || (root && arg.value & 15 != 0)
                || arg.kind != Some(if root { Arg::Srv } else { Arg::Table })
            {
                return false;
            }
        }
        true
    }
}

// Parameter kinds/visibility come from the exact ordinary root builder.
// No unsafe union reads. Host metadata and Stage must agree entry-for-entry.
fn owners(
    pixel: u64, m: &Stage, p: &Stage, params: &[D3D12_ROOT_PARAMETER1],
) -> Result<Owners, Reject> {
    let h = &p.translated().host;
    if emit::PROMOTED_SRV_BASE != 128 || emit::ROOT_CBV_SPACE != 1
        || emit::PROMOTED_TABLE_SRV_SPACE != 2 || !padding::matched_srvs(p)
        || h.promoted_srvs.len() != 5 || p.promoted_srvs.len() != 5
        || h.promoted_table_srvs.len() != if pixel == B { 11 } else { 9 }
        || !h.promoted_table_uavs.is_empty() || !p.promoted_table_uavs.is_empty()
        || p.promoted_uav_bundle.is_some()
    {
        return Err(Reject::Host);
    }
    let visible = |i: u32, ty| params.get(i as usize)
        .is_some_and(|v| v.ParameterType == ty && v.ShaderVisibility == D3D12_SHADER_VISIBILITY_PIXEL);
    let mut map = Owners::default();
    for &(lane, _, _, bytes, param) in &p.promoted_srvs {
        if bytes == 0 || (lane == 2 && p.shader.hash == "19acd330dacc8f32" && bytes < 1028)
            || !visible(param, D3D12_ROOT_PARAMETER_TYPE_SRV)
        {
            return Err(Reject::Root);
        }
        map.root(lane, param).ok_or(Reject::Root)?;
    }
    let (own, bundled) = h.table_srv_split();
    if p.promoted_table_srvs.len() != own.len() { return Err(Reject::Table); }
    for (&(reg, s, e, shape), &(lane, slot, entry, bound, param)) in own.iter().zip(&p.promoted_table_srvs) {
        if (s, e, shape) != (slot, entry, bound)
            || !visible(param, D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE)
        {
            return Err(Reject::Table);
        }
        map.table(reg, lane, shape, param, false).ok_or(Reject::Table)?;
    }
    match (h.bundle_range(), &p.promoted_bundle) {
        (None, None) if bundled.is_empty() && h.promoted_bundle == 0 => {}
        (Some((first, count)), Some(b)) if !bundled.is_empty() && b.count == count
            && b.entries.len() == bundled.len() && usize::from(h.promoted_bundle) == bundled.len()
            && visible(b.param, D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE)
            && b.param < 64 && map.tables & (1u64 << b.param) == 0 =>
        {
            for (&(reg, s, e, shape), &(offset, lane, slot, entry, bound)) in bundled.iter().zip(&b.entries) {
                if offset >= count || first.checked_add(offset) != Some(reg)
                    || (s, e, shape) != (slot, entry, bound)
                {
                    return Err(Reject::Bundle);
                }
                map.table(reg, lane, shape, b.param, true).ok_or(Reject::Bundle)?;
            }
        }
        _ => return Err(Reject::Bundle),
    }
    if !map.covers(pixel) { return Err(Reject::Owner); }
    let mask = map.roots | map.tables;
    let free = |i: u32| i < 64 && mask & (1u64 << i) == 0;
    if !padding::outside_roots(m, mask)
        || !m.root_srvs.iter().all(|r| free(r.1))
        || ![m, p].iter().all(|s| s.user_data.is_some_and(|(i, _)| free(i)))
        || !p.root_srvs.iter().chain(&p.root_cbvs).chain(&p.root_uavs).all(|r| free(r.1))
        || !p.promoted_cbvs.iter().all(|r| free(r.2))
        || !p.promoted_samplers.iter().all(|r| free(r.3))
    {
        return Err(Reject::Alias);
    }
    Ok(map)
}

const BINS: usize = 16;
#[derive(Default)]
struct Bin {
    tag: AtomicU64, // bit 32 marks occupancy. An actual zero is representable.
    count: AtomicU64,
    groups: AtomicU64,
}

impl Bin {
    fn add(&self, word: u32, groups: u32) -> bool {
        let tag = (1u64 << 32) | u64::from(word);
        let mut old = self.tag.load(Relaxed);
        if old == 0 {
            old = self.tag.compare_exchange(0, tag, Relaxed, Relaxed).err().unwrap_or(tag);
        }
        if old != tag { return false; }
        self.count.fetch_add(1, Relaxed);
        if groups != 0 { self.groups.fetch_add(u64::from(groups), Relaxed); }
        true
    }
}

#[derive(Default)]
struct Counts {
    started: AtomicU64,
    finished: AtomicU64,
    missing: AtomicU64,
    invalid: AtomicU64,
    words: [Bin; BINS],
    spill: AtomicU64,
    spill_groups: AtomicU64,
    // Usually all words fit in the dictionary. Only a spill needs 17
    // additional increments. Never silently conflate an overflow with zero.
    lanes: [[AtomicU64; 4]; 16],
    pair: [AtomicU64; 16],
}

#[derive(Default)]
struct Sample {
    n: u64,
    missing: u64,
    invalid: u64,
    words: [(u32, u64, u64); BINS],
    used: usize,
    spill: u64,
    groups: u64,
    lanes: [[u64; 4]; 16],
    pair: [u64; 16],
    stable: bool,
}

impl Counts {
    fn add(&self, word: Option<u32>, groups: u32, valid: bool) {
        self.started.fetch_add(1, Relaxed);
        fence(Release);
        if let Some(word) = word {
            // The word itself already passed the full command-local b0 check.
            // Require the separate live owner proof before using any fields.
            if !valid { self.invalid.fetch_add(1, Relaxed); }
            if !self.words.iter().any(|b| b.add(word, groups)) {
                self.spill.fetch_add(1, Relaxed);
                self.spill_groups.fetch_add(u64::from(groups), Relaxed);
                for (i, lane) in self.lanes.iter().enumerate() {
                    lane[unit(word, i)].fetch_add(1, Relaxed);
                }
                self.pair[g43(word)].fetch_add(1, Relaxed);
            }
        } else {
            self.missing.fetch_add(1, Relaxed);
        }
        self.finished.fetch_add(1, Release);
    }

    // Multi-writer cumulative snapshot. If a newer counter was seen, the
    // release/acquire fences also order its started increment. Do not retry,
    // and never treat a partial sample as an invariant.
    fn snapshot(&self) -> Sample {
        let mut s = Sample {
            n: self.finished.load(Acquire),
            missing: self.missing.load(Relaxed),
            invalid: self.invalid.load(Relaxed),
            spill: self.spill.load(Relaxed),
            groups: self.spill_groups.load(Relaxed),
            lanes: self.lanes.each_ref().map(|r| r.each_ref().map(|x| x.load(Relaxed))),
            pair: self.pair.each_ref().map(|v| v.load(Relaxed)),
            ..Sample::default()
        };
        for bin in &self.words {
            let tag = bin.tag.load(Relaxed);
            if tag == 0 { continue; }
            let word = tag as u32;
            let count = bin.count.load(Relaxed);
            let groups = bin.groups.load(Relaxed);
            s.words[s.used] = (word, count, groups);
            s.used += 1;
            s.groups += groups;
            for (i, lane) in s.lanes.iter_mut().enumerate() {
                lane[unit(word, i)] += count;
            }
            s.pair[g43(word)] += count;
        }
        fence(Acquire);
        s.stable = self.started.load(Relaxed) == s.n
            && s.n == s.missing + s.spill + s.words[..s.used].iter().map(|v| v.1).sum::<u64>()
            && s.lanes.iter().all(|r| r.iter().sum::<u64>() + s.missing == s.n)
            && s.pair.iter().sum::<u64>() + s.missing == s.n;
        s.words[..s.used].sort_unstable_by_key(|v| v.0);
        s
    }
}

impl Sample {
    // Descriptive invariants only. A future specialized shader would still
    // have to check both bits of EACH selected field on each issued command.
    fn fixed(&self) -> Option<(u32, u32)> {
        if !self.stable || self.n == 0 || self.invalid != 0 || self.missing != 0 { return None; }
        let (mut mask, mut value) = (0u32, 0u32);
        for (i, lane) in self.lanes.iter().enumerate() {
            if FIELDS & (1 << i) != 0 && let Some(n) = lane.iter().position(|&v| v == self.n) {
                mask |= 3 << (2 * i);
                value |= (n as u32) << (2 * i);
            }
        }
        Some((mask, value))
    }
}

#[derive(Default)]
pub(super) struct Watch {
    plan: OnceLock<Result<Owners, Reject>>,
    conflict: AtomicBool,
    direct: Counts,
    single: Counts,
}

impl Watch {
    pub(super) fn install(&self, key: Key, m: &Stage, p: &Stage, params: &[D3D12_ROOT_PARAMETER1]) {
        if !watched(key) { return; }
        let plan = owners(key.pixel, m, p, params);
        if *self.plan.get_or_init(|| plan) != plan { self.conflict.store(true, Release); }
    }

    pub(super) fn enabled(&self) -> bool {
        self.plan.get().is_some() && !self.conflict.load(Acquire)
    }

    // Audit may count a rejected layout. The trial must positively
    // establish all byte owners and their final root writes instead.
    pub(super) fn approved(&self, pixel: u64, sent: Option<&Sent>, word: u32) -> bool {
        self.enabled() && self.plan.get().is_some_and(|p| {
            p.is_ok_and(|m| m.covers(pixel) && sent.is_none_or(|s| m.live(s, word)))
        })
    }

    fn count(&self, counter: &Counts, word: Option<u32>, groups: u32, sent: &Sent) {
        let Some(&map) = self.plan.get() else { return };
        if self.conflict.load(Acquire) { return; }
        let valid = map.is_ok_and(|m| word.is_some_and(|w| m.live(sent, w)));
        counter.add(word, groups, valid);
    }

    pub(super) fn direct(&self, word: Option<u32>, groups: u32, sent: &Sent) {
        self.count(&self.direct, word, groups, sent);
    }

    pub(super) fn single(&self, word: Option<u32>, sent: &Sent) {
        self.count(&self.single, word, 0, sent);
    }

    pub(super) fn report(&self, frame: u64, key: Key, alias: bool, singles: u64) {
        let Some(&plan) = self.plan.get() else { return };
        for (indirect, ledger) in [(false, &self.direct), (true, &self.single)] {
            let s = ledger.snapshot();
            if s.n == 0 && (!indirect || singles == 0) { continue; }
            let tainted = alias || self.conflict.load(Acquire);
            let expected = indirect.then_some(singles);
            let fixed = s.fixed().filter(|_| !tainted && plan.is_ok() && (!indirect || s.n == singles));
            let g43_pairs = (fixed.is_some() && key.pixel == A).then_some(s.pair);
            tracing::info!(
                frame, mesh=format_args!("{:016x}",key.mesh), pixel=format_args!("{:016x}",key.pixel),
                pso=format_args!("{:032x}",key.pso), indirect, mesh_pinned=key.mesh_pinned,
                stable=s.stable, tainted, layout=?plan.err(), ?expected, seen=s.n, groups=s.groups,
                missing=s.missing, invalid=s.invalid, spill=s.spill, packed=?&s.words[..s.used],
                fields=?s.lanes, ?fixed, ?g43_pairs, "pixel route census v1"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{N, Words};

    fn binding() -> Binding {
        Binding { list: 9, title: 2, root: 3, pso: 4, sig: (0, 0, 0) }
    }

    #[test]
    fn pixel_route_rejects_indirect_identity_clamps_and_stale_direct_bindings() {
        let b = binding();
        assert!(direct(b, b, 9, 1, 1));
        assert!(direct(b, b, 9, 65535, 65535));
        for (kept, x, y) in [(8, 1, 1), (9, 0, 0), (9, 65536, 65535), (9, 65536, 65536)] {
            assert!(!direct(b, b, kept, x, y));
        }
        for stale in [
            Binding { sig: (10, 12, 1), ..b }, Binding { root: 0, ..b },
            Binding { title: 0, ..b }, Binding { pso: 0, ..b }, Binding { list: 10, ..b },
        ] {
            assert!(!direct(stale, stale, 9, 1, 1));
            assert!(!direct(b, stale, 9, 1, 1));
        }
    }

    #[test]
    fn pixel_route_pins_ordinary_mesh_pixel_pipeline_and_root_separately() {
        let k = Key {
            mesh: 0x18bb_b989_c875_c8fb, pixel: B, pso: 0xdf200ed450678f38c8583ab9cfe3dd5c,
            ms: blake3::Hash::from_hex("b1cb12c1f69972a782fb232cb56faa908672f33f31dc248b9a8939d95519329e").unwrap(),
            ps: blake3::Hash::from_hex("6ee9892ee5aaf2e2f7631e8869101eee7ed3eb5b542c233377c87804269d6e09").unwrap(),
            root: blake3::Hash::from_hex("63a3a88fa9d1de44a3bdfce0b0ef150dff08411e2e2e8ff3fa8f4af8913644b4").unwrap(),
            param: 5, shape: [27660, 26, 85661, 36], mesh_pinned: true,
        };
        assert!(watched(k));
        for bad in [
            Key { mesh: k.mesh + 1, ..k }, Key { pixel: A, ..k }, Key { pso: k.pso + 1, ..k },
            Key { ms: k.ps, ..k }, Key { ps: k.ms, ..k }, Key { root: k.ps, ..k },
            Key { param: 6, ..k }, Key { shape: [27660, 26, 85661, 35], ..k },
            Key { mesh_pinned: false, ..k },
        ] {
            assert!(!watched(bad));
        }
    }

    #[test]
    fn pixel_route_only_reads_packed_after_a_complete_unique_final_capture() {
        let mut x = [0; N];
        x[18] = 0x80c0_0014;
        let mut w = Words::default();
        w.record(&x, x[18]);
        assert_eq!(w.verified(Some(&x)), Some(x[18]));
        assert_eq!(w.verified(None), None);
        for i in 0..N {
            let mut altered = x;
            altered[i] ^= 1;
            assert_eq!(w.verified(Some(&altered)), None);
        }
        w.record(&x, x[18]);
        assert_eq!(w.verified(Some(&x)), None);
        for i in [17, 19] {
            let mut altered = x;
            altered[i] = 1;
            let mut bad = Words::default();
            bad.record(&altered, altered[18]);
            assert_eq!(bad.verified(Some(&altered)), None);
        }
        let mut bad = Words::default();
        bad.record(&x, 0);
        assert_eq!(bad.verified(Some(&x)), None);
    }

    fn fixture() -> (Owners, Sent) {
        let mut map = Owners::default();
        let mut sent = Sent::default();
        for root in [4, 1, 3, 0, 2] {
            let param = 6 + u32::from(root);
            map.root(root, param).unwrap();
            sent.update(false, param, Arg::Srv, 32);
        }
        for reg in 0..9 {
            map.table(reg, 15 - reg, 11, 11, true).unwrap();
        }
        sent.update(false, 11, Arg::Table, 64);
        (map, sent)
    }

    #[test]
    fn pixel_promoted_requires_accepted_live_owners_and_no_later_conflict() {
        let (map, mut sent) = fixture();
        let watch = Watch::default();
        let valid = |w: &Watch, s: &Sent| w.approved(A, Some(s), 1 << 30);
        assert!(!valid(&watch, &sent));
        assert!(watch.plan.set(Ok(map)).is_ok());
        assert!(valid(&watch, &sent));
        assert!(!watch.approved(B, Some(&sent), 1 << 30));
        sent.visited &= !(1 << 8);
        assert!(!valid(&watch, &sent));
        assert!(!sent.update(false, 8, Arg::Srv, 32));
        assert!(valid(&watch, &sent));
        watch.conflict.store(true, Release);
        assert!(!valid(&watch, &sent));
        let bad = Watch::default();
        assert!(bad.plan.set(Err(Reject::Alias)).is_ok());
        assert!(!valid(&bad, &sent));
    }

    #[test]
    fn pixel_route_typed_textures_need_live_descriptors_without_owning_a_shift() {
        let (mut map, mut sent) = fixture();
        assert!(map.covers(A) && !map.covers(B));
        assert!(map.table(9, 0xff, 2, 11, false).is_none());
        assert!(map.table(9, 0xff, 2, 8, true).is_none());
        map.table(9, 0xff, 2, 11, true).unwrap();
        assert!(!map.covers(A) && !map.covers(B));
        assert!(map.table(9, 0xff, 2, 12, false).is_none());
        map.table(10, 0xff, 0x82, 12, false).unwrap();
        assert!(map.covers(B) && !map.covers(A) && !map.covers(0));
        assert_eq!(map.fields, FIELDS);
        assert!(!map.live(&sent, 1 << 30));
        sent.update(false, 12, Arg::Table, 64);
        assert!(map.live(&sent, 1 << 30));
        assert!(!map.live(&sent, 1 << 12));
        sent.dirty[0] |= 1 << 12;
        assert!(!map.live(&sent, 1 << 30));
    }

    #[test]
    fn pixel_route_rejects_mixed_raw_and_texture_slots() {
        for (reg, lane, shape) in [
            (8, 0xff, 2), (9, 6, 2), (10, 5, 11), (9, 0xff, 11),
            (10, 0xff, 3), (11, 0xff, 2), (0, 15, 2), (0, 0xff, 11),
        ] {
            let mut map = Owners::default();
            assert!(map.table(reg, lane, shape, 0, false).is_none());
            assert_eq!(map, Owners::default());
        }
    }

    #[test]
    fn pixel_route_proves_all_owners_including_elided_updates_and_refuses_aliases() {
        let (map, mut sent) = fixture();
        let word = !SPARE;
        assert_eq!(map.fields, FIELDS);
        assert!(map.live(&sent, word));
        sent.visited &= !(1 << 8);
        assert!(!map.live(&sent, word));
        assert!(!sent.update(false, 8, Arg::Srv, 32));
        assert!(map.live(&sent, word));
        sent.valid[0] &= !(1 << 11);
        assert!(!map.live(&sent, word));
        sent.update(false, 11, Arg::Table, 64);
        sent.dirty[0] |= 1 << 8;
        assert!(!map.live(&sent, word));
        sent.dirty[0] = 0;
        for (param, kind, value) in [
            (8, Arg::Srv, 0), (8, Arg::Srv, 33), (11, Arg::Srv, 32),
            (8, Arg::Table, 64), (11, Arg::Table, 0),
        ] {
            let (_, mut s) = fixture();
            s.update(false, param, kind, value);
            assert!(!map.live(&s, word));
        }
        for bit in 10..14 { assert!(!map.live(&sent, 1 << bit)); }
        let mut partial = Owners::default();
        partial.root(2, 8).unwrap();
        assert!(partial.root(2, 9).is_none());
        assert!(partial.root(4, 8).is_none());
        assert!(partial.root(5, 9).is_none());
        assert!(partial.table(3, 12, 11, 8, true).is_none());
        assert!(partial.table(3, 11, 11, 11, false).is_none());
        assert!(partial.table(9, 6, 11, 11, false).is_none());
        partial.table(3, 12, 11, 11, false).unwrap();
        assert!(partial.table(4, 11, 11, 11, false).is_none());
        assert!(!partial.live(&sent, 0));
    }

    #[test]
    fn pixel_route_all_g43_pairs_remain_independent_across_words_and_wraps() {
        for root in 0..4u32 {
            for table in 0..4u32 {
                let word = (root << 4) | (table << 24) | (3 << 30) | 2;
                assert_eq!(g43(word), (root * 4 + table) as usize);
                assert_eq!(1024 + ((word >> 2) & 12), 1024 + 4 * root);
                let s = (word >> 22) & 12;
                assert_eq!(s, 4 * table);
                for u in [0u32, 21_474_579, 21_474_580, u32::MAX] {
                    for lane in [0u32, 255] {
                        let base = u.wrapping_add(lane).wrapping_mul(100);
                        for offset in [24, 28, 32, 52, 64, 68, 80, 84, 88] {
                            let old = base.wrapping_add(offset).min(0x7fff_ffc0 - s) + s;
                            let trial = if u <= 21_474_579 { base + s + offset } else { old };
                            assert_eq!(old, trial);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn pixel_route_spills_are_counted_and_each_fixed_mask_contains_complete_fields() {
        let c = Counts::default();
        for i in 0..32 { c.add(Some(i), 2, true); }
        c.add(Some(0), 5, true);
        let s = c.snapshot();
        assert!(s.stable);
        assert_eq!((s.n, s.used, s.spill, s.groups), (33, 16, 16, 69));
        assert_eq!(s.words[0], (0, 2, 7));
        assert_eq!(s.lanes[0], [9, 8, 8, 8]);
        assert_eq!(s.lanes[2], [17, 16, 0, 0]);
        assert_eq!((s.pair[0], s.pair[4]), (17, 16));
        assert_eq!(s.fixed(), Some((!SPARE & !0x3f, 0)));
        c.started.fetch_add(1, Relaxed);
        assert!(!c.snapshot().stable);
        assert_eq!(c.snapshot().fixed(), None);
    }

    #[test]
    fn pixel_route_direct_and_single_keep_separate_histories_and_fail_closed() {
        let w = Watch::default();
        let (map, sent) = fixture();
        w.direct(Some(0), 4, &sent);
        assert_eq!(w.direct.snapshot().n, 0);
        w.plan.set(Ok(map)).unwrap();
        let packed = 0x81c0_0014;
        w.direct(Some(packed), 4, &sent);
        w.single(Some(0), &sent);
        assert_eq!(w.direct.snapshot().fixed(), Some((!SPARE, packed)));
        assert_eq!(w.single.snapshot().fixed(), Some((!SPARE, 0)));
        w.single(Some(SPARE), &sent);
        assert_eq!(w.single.snapshot().fixed(), None);
        w.direct(None, 4, &sent);
        assert_eq!(w.direct.snapshot().fixed(), None);
        w.conflict.store(true, Release);
        w.single(Some(0), &sent);
        assert_eq!(w.single.snapshot().n, 2);
    }
}
