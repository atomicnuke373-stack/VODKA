//! Optional CPU lookup for a pending batch and a single fed snapshot.
//! Positions live only as long as the corresponding append-only slice.
//! Every candidate is checked against the original full pointer.

use super::{Batch, Buffer, Global, Texture, subresources_overlap, texture_conflict};
use std::ffi::c_void;
use std::sync::OnceLock;

type Address = *mut c_void;
const BUCKETS: usize = 128;
const MIN: usize = 16;
const LIMIT: usize = 4096;
const WORK: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Off,
    Texture,
    Snapshot,
    Combined,
}

fn select(value: &str, native: bool, clean: bool, hardware: bool, isolated: bool) -> Mode {
    if !(native && clean && hardware && isolated) {
        return Mode::Off;
    }
    match value {
        "texture" => Mode::Texture,
        "snapshot" => Mode::Snapshot,
        "combined" => Mode::Combined,
        _ => Mode::Off,
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let Ok(value) = crate::trial_env::var("LARP_BARRIER_SEARCH") else { return Mode::Off };
        select(
            &value,
            cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
            std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
            std::env::var("LARP_RT").as_deref() == Ok("hardware"),
            std::env::var_os("VODKA_TEST_JOINT").is_none() && !crate::joint::active(),
        )
    })
}

#[cfg(feature = "diagnostics")]
fn verify(mode: Mode, proposal: bool, control: bool) -> bool {
    use crate::trial_counts as count;
    match mode {
        Mode::Texture => count::BS_TEXTURE.add(1),
        Mode::Snapshot => count::BS_SNAPSHOT.add(1),
        Mode::Combined => count::BS_COMBINED.add(1),
        Mode::Off => return control,
    }
    count::BS_CHECK.add(1);
    #[cfg(test)]
    assert_eq!(proposal, control);
    if proposal != control {
        count::BS_MISMATCH.add(1);
    }
    control
}

fn bucket(key: Address) -> usize {
    let address = key as usize as u64;
    let v = (address as u32).wrapping_add(((address >> 32) as u32).wrapping_mul(0x045d_9f3b));
    ((v ^ (v >> 16)).wrapping_mul(0x9e37_79b1) >> (32 - BUCKETS.ilog2())) as usize
}

// Store the heads and the links in one allocation. Zero ends a chain.
// The index never owns a resource and cannot influence output order.
#[derive(Default)]
struct Index {
    words: Vec<u16>,
}

impl Index {
    fn len(&self) -> usize {
        self.words.len().saturating_sub(BUCKETS)
    }

    fn clear(&mut self) {
        self.words.clear();
        if self.words.capacity() > BUCKETS + super::MOST_RECORDS as usize {
            self.words = Vec::new();
        }
    }

    fn extend<T>(&mut self, items: &[T], key: impl Fn(&T) -> Address) -> bool {
        let old = self.len();
        if items.len() < old || items.len() > LIMIT {
            return false;
        }
        if self.words.capacity() < BUCKETS + items.len() {
            let target = BUCKETS + items.len().max(64).next_power_of_two();
            if self.words.try_reserve_exact(target - self.words.len()).is_err() {
                return false;
            }
        }
        if self.words.is_empty() {
            self.words.resize(BUCKETS, 0);
        }
        for (offset, item) in items[old..].iter().enumerate() {
            let slot = bucket(key(item));
            let previous = self.words[slot];
            self.words.push(previous);
            self.words[slot] = (old + offset + 1) as u16;
        }
        true
    }

    fn any(&self, address: Address, mut matches: impl FnMut(usize) -> bool) -> bool {
        let mut link = self.words[bucket(address)];
        while link != 0 {
            let i = usize::from(link) - 1;
            if matches(i) {
                return true;
            }
            link = self.words[BUCKETS + i];
        }
        false
    }
}

// An enclosing rectangle is useful for long runs on one resource. It
// can prove absence only. Never infer flattened or invalid coordinates.
fn envelope(a: [u32; 6], b: [u32; 6]) -> Option<[u32; 6]> {
    let mut out = [0; 6];
    for i in [0, 2, 4] {
        if a[i + 1] == 0 || b[i + 1] == 0 {
            return None;
        }
        let end = a[i].checked_add(a[i + 1])?.max(b[i].checked_add(b[i + 1])?);
        out[i] = a[i].min(b[i]);
        out[i + 1] = end - out[i];
    }
    Some(out)
}

#[derive(Default)]
struct Textures {
    index: Index,
    checked: usize,
    work: usize,
    single: Option<[u32; 6]>,
    refused: bool,
}

impl Textures {
    fn clear(&mut self) {
        self.index.clear();
        self.checked = 0;
        self.work = 0;
        self.single = None;
        self.refused = false;
    }

    fn extend(&mut self, queued: &[Texture]) -> bool {
        let old = self.index.len();
        if !self.index.extend(queued, |a| a.resource) {
            self.refused = true;
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::BS_FALLBACK.add(1);
            return false;
        }
        if old == 0 {
            self.single = Some(queued[0].sub);
        }
        for record in &queued[old..] {
            let Some(range) = self.single else { break };
            self.single = if record.resource == queued[0].resource {
                envelope(range, record.sub)
            } else {
                None
            };
        }
        true
    }

    // No producer changes entries between appends. The current group
    // has already passed its boundary test. The first group of a new
    // batch may contain a split or discard and must be checked here.
    fn proposed(&mut self, queued: &[Texture], incoming: &[Texture]) -> bool {
        if self.checked > queued.len() {
            self.clear();
        }
        if queued[self.checked..].iter().any(Texture::ordering_boundary) {
            return true;
        }
        self.checked = queued.len();
        if incoming.is_empty() || queued.is_empty() {
            return false;
        }
        self.work = self.work.saturating_add(queued.len().saturating_mul(incoming.len()));
        if self.refused || queued.len() < MIN || self.work < WORK || !self.extend(queued) {
            return super::overlap(queued, incoming);
        }
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::BS_TABLE.add(1);
        if let Some(cover) = self.single {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::BS_SINGLE.add(1);
            return incoming.iter().any(|b| {
                b.resource == queued[0].resource && subresources_overlap(cover, b.sub)
                    && queued.iter().any(|a| subresources_overlap(a.sub, b.sub))
            });
        }
        incoming.iter().any(|b| {
            self.index.any(b.resource, |i| {
                let a = &queued[i];
                a.resource == b.resource && subresources_overlap(a.sub, b.sub)
            })
        })
    }

    fn conflict(&mut self, queued: &[Texture], incoming: &[Texture], mode: Mode) -> bool {
        if !matches!(mode, Mode::Texture | Mode::Combined) {
            return texture_conflict(queued, incoming);
        }
        #[cfg(feature = "diagnostics")]
        let prefix = self.checked.min(queued.len());
        let answer = self.proposed(queued, incoming);
        #[cfg(feature = "diagnostics")]
        if prefix != 0 || self.index.len() != 0 {
            crate::trial_counts::BS_PREFIX.add(prefix as u64);
            return verify(mode, answer, texture_conflict(queued, incoming));
        }
        answer
    }
}

// Keep the extra CPU storage only on a pending list or folding walk.
// The many finalized batches retain their original size and contents.
#[derive(Default)]
pub(crate) struct Pending {
    batch: Batch,
    search: Textures,
}

impl std::ops::Deref for Pending {
    type Target = Batch;

    fn deref(&self) -> &Batch {
        &self.batch
    }
}

impl Pending {
    pub(crate) fn clear(&mut self) {
        self.batch.clear();
        self.search.clear();
    }

    pub(crate) fn try_merge(&mut self, globals: &[Global], textures: &[Texture]) -> bool {
        self.merge(globals, textures, super::mixed_barriers_enabled(), mode())
    }

    fn merge(&mut self, globals: &[Global], textures: &[Texture], mixed: bool, selection: Mode) -> bool {
        let search = &mut self.search;
        self.batch.merge_with(globals, textures, mixed, |queued, incoming| {
            search.conflict(queued, incoming, selection)
        })
    }
}

pub(super) struct Sources {
    index: Index,
    mode: Mode,
}

impl Sources {
    pub(super) fn new(count: usize) -> Self {
        let mode = if count > MIN { mode() } else { Mode::Off };
        Self { mode, index: Index::default() }
    }

    pub(super) fn contains(&mut self, before: &[Buffer], src: Address) -> bool {
        let flat = || before.iter().any(|b| b.resource == src);
        if before.len() < MIN || !matches!(self.mode, Mode::Snapshot | Mode::Combined) {
            return flat();
        }
        if !self.index.extend(before, |b| b.resource) {
            self.mode = Mode::Off;
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::BS_FALLBACK.add(1);
            return flat();
        }
        let found = self.index.any(src, |i| before[i].resource == src);
        #[cfg(feature = "diagnostics")]
        let found = {
            crate::trial_counts::BS_SOURCE.add(1);
            verify(self.mode, found, flat())
        };
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::barriers::{
        ACCESS_NO_ACCESS, ACCESS_SHADER_RESOURCE, ACCESS_UNORDERED_ACCESS, Capture, FULL,
        LAYOUT_UNDEFINED, SYNC_COMPUTE_SHADING, SYNC_SPLIT, WHOLE,
    };

    fn record(resource: usize, mip: u32) -> Texture {
        Texture {
            sync: [SYNC_COMPUTE_SHADING; 2],
            access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
            layout: [20, 21],
            resource: resource as Address,
            sub: [mip, 1, 0, 1, 0, 1],
            flags: 0,
        }
    }

    fn same(a: &Batch, b: &Batch) {
        assert_eq!(a.globals, b.globals);
        assert_eq!(a.prefix, b.prefix);
        assert_eq!(a.textures.len(), b.textures.len());
        for (x, y) in a.textures.iter().zip(&b.textures) {
            assert_eq!((x.sync, x.access, x.layout, x.resource, x.sub, x.flags),
                (y.sync, y.access, y.layout, y.resource, y.sub, y.flags));
        }
    }

    #[test]
    fn search_requires_the_exact_mode_and_all_runtime_guards() {
        for mask in 0..16 {
            for (name, expected) in [
                ("texture", Mode::Texture), ("snapshot", Mode::Snapshot), ("combined", Mode::Combined),
                ("1", Mode::Off), ("", Mode::Off), ("Combined", Mode::Off), ("texture ", Mode::Off),
            ] {
                let selected = select(name, mask & 1 != 0, mask & 2 != 0, mask & 4 != 0, mask & 8 != 0);
                assert_eq!(selected, if mask == 15 { expected } else { Mode::Off });
            }
        }
    }

    #[test]
    fn colliding_high_bits_keep_every_exact_position_through_growth_and_clear() {
        let key = 0x2000usize as Address;
        let entries: Vec<_> = (1u64..).map(|i| ((i << 32) + (i << 5) + 0x2000) as Address)
            .filter(|&item| bucket(item) == bucket(key)).take(230).collect();
        let mut index = Index::default();
        for n in [1, 15, 16, 31, 64, 65, 129, 230] {
            assert!(index.extend(&entries[..n], |&item| item));
            assert_eq!(index.len(), n);
            assert!(!index.any(key, |i| entries[i] == key));
            for i in 0..entries.len() {
                assert_eq!(index.any(entries[i], |j| entries[i] == entries[j]), i < n);
            }
        }
        assert!(!index.extend(&entries[..10], |&item| item));
        index.clear();
        assert!(index.extend(&[key], |&item| item));
        assert!(index.any(key, |i| i == 0));
        let full = vec![key; LIMIT + 1];
        assert!(index.extend(&full[..LIMIT], |&item| item));
        assert!(index.any(key, |i| i == LIMIT - 1));
        assert!(index.any(key, |i| i == 0));
        assert!(!index.extend(&full, |&item| item));
        assert_eq!(index.len(), LIMIT);
        index.clear();
        assert_eq!(index.words.capacity(), 0);
    }

    #[test]
    fn a_rectangular_cover_only_rejects_definitely_disjoint_subresources() {
        let mut search = Textures::default();
        let mut queued: Vec<_> = (0..128).map(|n| record(91, n * 2)).collect();
        assert!(!search.proposed(&queued, &[record(91, 255)]));
        assert_eq!(search.single, Some([0, 255, 0, 1, 0, 1]));
        for mip in 0..300 {
            for key in [91, 92] {
                let q = record(key, mip);
                assert_eq!(search.proposed(&queued, &[q]), key == 91 && mip < 255 && mip % 2 == 0);
            }
        }
        for sub in [
            WHOLE, [1, 0, 0, 0, 0, 0], [u32::MAX, 2, 0, 1, 0, 1], [900, 1, 0, 0, 0, 1],
            [42, 1, 0, 1, 0, 0], [255, 1, 0, 1, 0, 1], [100, 1, 0, 1, 1, 1],
        ] {
            let q = Texture { sub, ..record(91, 0) };
            assert_eq!(search.proposed(&queued, &[q]), texture_conflict(&queued, &[q]));
        }
        queued.push(record(92, 999));
        assert!(search.proposed(&queued, &[record(92, 999)]));
        assert_eq!(search.single, None);
        for sub in [WHOLE, [u32::MAX, 1, 0, 1, 0, 1], [50, 1, 0, 0, 0, 1]] {
            search.clear();
            let mut invalid = vec![record(91, 23); 130];
            invalid[100].sub = sub;
            assert!(search.proposed(&invalid, &[record(91, 777)]));
            assert_eq!(search.single, None);
        }
    }

    #[test]
    fn a_new_batch_cannot_inherit_checked_boundaries_or_an_old_chain() {
        let mut actual = Pending::default();
        for changed in 0..5 {
            actual.clear();
            let first: Vec<_> = (0..160).map(|i| record(1000 + i, 0)).collect();
            assert!(actual.merge(&[], &first, true, Mode::Texture));
            assert!(actual.merge(&[], &[record(999, 4)], true, Mode::Texture));
            assert!(actual.search.index.len() >= 160);
            assert!(!actual.merge(&[], &[record(999, 4)], true, Mode::Texture));
            actual.clear();
            assert_eq!(actual.search.checked, 0);
            assert_eq!(actual.search.index.len(), 0);
            let mut next = first;
            match changed {
                0 => next[55].flags = 1,
                1 => next[22].sync[1] = SYNC_SPLIT,
                2 => next[150].access[0] = ACCESS_NO_ACCESS,
                3 => next[0].layout[0] = LAYOUT_UNDEFINED,
                _ => next[130].resource = 77usize as Address,
            }
            assert!(actual.merge(&[], &next, true, Mode::Texture));
            let prior = actual.batch.clone();
            assert!(!actual.merge(&[], &[record(77, 0)], true, Mode::Texture));
            same(&actual, &prior);
        }
        let large = vec![record(66, 4); LIMIT + 1];
        let mut search = Textures::default();
        assert!(!search.proposed(&large, &[record(67, 4)]));
        assert!(search.refused);
        assert!(search.proposed(&large, &[record(66, 4)]));
    }

    #[test]
    fn live_and_folded_merges_match_reference_bytes_for_every_accepted_and_rejected_group() {
        let read = Global { sync: [SYNC_COMPUTE_SHADING; 2], access: [ACCESS_SHADER_RESOURCE; 2] };
        let write = Global { access: [ACCESS_UNORDERED_ACCESS; 2], ..read };
        for selection in [Mode::Off, Mode::Snapshot, Mode::Texture, Mode::Combined] {
            for mixed in [true, false] {
                let mut control = Batch::default();
                let mut actual = Pending::default();
                let mut indexed = 0;
                for i in 0..1800usize {
                    let global = match i % 71 {
                        21 | 37 => Some(read),
                        43 => Some(write),
                        69 => Some(FULL),
                        _ => None,
                    };
                    let mut input: Vec<_> = (0..(i % 7)).map(|j| {
                        let mut b = record(90 + (i * 397 + j) % 57, ((i + j) % 31) as u32);
                        if (i + j) % 151 == 0 {
                            b.sub = WHOLE;
                        } else if (i + j) % 187 == 0 {
                            b.flags = 1;
                        } else if (i + j) % 41 == 0 {
                            b.sub[4] = 1;
                        }
                        b
                    }).collect();
                    if i % 83 == 0 && !control.textures.is_empty() {
                        input.push(control.textures[0]);
                    }
                    let globals = global.as_slice();
                    let expected = control.try_merge_with(globals, &input, mixed);
                    assert_eq!(actual.merge(globals, &input, mixed, selection), expected);
                    same(&actual, &control);
                    indexed += usize::from(actual.search.index.len() != 0);
                    if !expected {
                        control.clear();
                        actual.clear();
                        assert!(control.try_merge_with(globals, &input, mixed));
                        assert!(actual.merge(globals, &input, mixed, selection));
                        same(&actual, &control);
                    }
                }
                assert_eq!(indexed > 0, matches!(selection, Mode::Texture | Mode::Combined));
            }
        }
    }

    #[test]
    fn source_detection_preserves_first_seen_order_for_copy_and_shader_snapshots() {
        for by in [Capture::Copy, Capture::Dispatch] {
            for compute in [true, false] {
                for mode in [Mode::Off, Mode::Texture, Mode::Snapshot, Mode::Combined] {
                    let mut src = Sources { index: Index::default(), mode };
                    let mut before = Vec::new();
                    let mut expected = Vec::new();
                    for i in 0..2700 {
                        let id = (i * 541 % 599) as usize;
                        let ptr = (id * 4096) as Address;
                        let seen = src.contains(&before, ptr);
                        assert_eq!(seen, expected.contains(&ptr));
                        if !seen {
                            expected.push(ptr);
                            before.push(by.source(compute, ptr));
                        }
                    }
                    assert_eq!(before.len(), 599);
                    assert_eq!(before.iter().map(|b| b.resource).collect::<Vec<_>>(), expected);
                    assert_eq!(src.index.len() > 0, matches!(mode, Mode::Snapshot | Mode::Combined));
                }
            }
        }
    }
}
