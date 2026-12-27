//! Private memory trials. Estimate how much of the shared tiled heap
//! actually needs backing, preserving every existing physical equality.
//! This is a model only. No D3D objects, tile updates or owner lifetimes
//! change here. The existing layout lock serializes construction and use.
//!
//! Keep the contiguous whole-placement prefix fixed. A tile touched by any
//! unsuitable map stays backed, even if a suitable map also reaches it.
//! Exclude the previously measured private slots in BOTH arms. Assign each
//! other physical index once, at its first request, in 16 MiB blocks.
//! Charge full maps before creation, even on failures and short mappings.
//! Dropping a resource or replacing its owner never refunds anything.

use super::{PAGE, State};
use std::collections::HashMap;
use std::sync::Arc;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
    D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, D3D12_TEXTURE_LAYOUT_UNKNOWN,
};

const TILE: u64 = PAGE as u64;
const BLOCK: usize = (16 << 20) / PAGE;
const MAX_TILES: usize = ((4_u64 << 30) / TILE) as usize;
const MAX_MEMBERS: usize = 2048;
const MAX_REFS: usize = 8 * MAX_TILES;
const ABSENT: u32 = u32::MAX;
const FIXED: u32 = 0;

// Only single-sample, ordinary 2-D or buffer mappings with 64 KiB
// alignment and no policy exclusions. Never infer a claim from format
// or matching dimensions alone.
pub(super) fn supported(desc: &D3D12_RESOURCE_DESC, alignment: u64, excluded: bool) -> bool {
    let flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0
        | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0
        | D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0;
    !excluded
        && alignment == TILE
        && (desc.Alignment == 0 || desc.Alignment == TILE)
        && desc.Width != 0
        && desc.Height != 0
        && desc.DepthOrArraySize != 0
        && desc.MipLevels != 0
        && desc.SampleDesc.Count == 1
        && desc.SampleDesc.Quality == 0
        && desc.Flags.0 & !flags == 0
        && ((desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && desc.Layout == D3D12_TEXTURE_LAYOUT_UNKNOWN)
            || (desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER && desc.Layout == D3D12_TEXTURE_LAYOUT_ROW_MAJOR))
}

pub(super) struct Member<'a> {
    pub(super) address: usize,
    pub(super) bytes: u64,
    pub(super) alignment: u64,
    pub(super) offset: u64,
    pub(super) map: Option<&'a Arc<[u32]>>,
    pub(super) probe: bool,
    pub(super) private: bool,
    pub(super) deferred: bool,
}

#[derive(Default, Clone, Copy)]
struct Tile {
    fixed: bool,
    private: bool,
    references: u32,
    last: u32,
}

struct Slot {
    // A CPU-only map already owned by this layout. No allocation or
    // sorting on the request path. Cache projected calls across reopens.
    map: Arc<[u32]>,
    updates: Option<u64>,
}

pub(super) struct Book {
    slots: HashMap<usize, Slot>,
    assigned: Vec<u32>,
    shared: Vec<bool>,
    seen: Vec<u64>,
    row: Row,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Row {
    layout: u64,
    defer: bool,
    invalid: bool,
    members: u64,
    probes: u64,
    opened: u64,
    issued: u64,
    held: u64,
    alignment: u64,
    protected: u64,
    whole: u64,
    remainder: u64,
    fixed: u64,
    available: u64,
    shared: u64,
    charged: u64,
    shared_charged: u64,
    extra: u64,
    widest: u64,
    burst: u64,
}

fn count(bytes: u64) -> Option<usize> {
    if bytes == 0 || !bytes.is_multiple_of(TILE) || bytes / TILE > MAX_TILES as u64 {
        return None;
    }
    Some((bytes / TILE) as usize)
}

impl Book {
    pub(super) fn build<'a>(
        held: u64,
        defer: bool,
        members: impl Iterator<Item = Member<'a>>,
    ) -> Option<Self> {
        let cap = count(held)?;
        let mut pages = vec![Tile::default(); cap];
        let mut top = 0usize;
        let mut whole = 0usize;
        let mut alignment = 1usize;
        let mut refs = 0usize;
        let mut protected = 0usize;
        let mut all = std::collections::HashSet::new();
        let mut slots = HashMap::new();
        for m in members {
            let n = count(m.bytes)?;
            let align = count(m.alignment)?;
            refs = refs.checked_add(n)?;
            if refs > MAX_REFS || !align.is_power_of_two() || align > 64 || all.len() >= MAX_MEMBERS
                || !all.insert(m.address) || m.deferred != (m.private && defer) || (m.private && m.probe)
            {
                return None;
            }
            let Some(map) = m.map else {
                if m.private || m.probe || !m.offset.is_multiple_of(m.alignment) {
                    return None;
                }
                let end = usize::try_from(m.offset.checked_add(m.bytes)? / TILE).ok()?;
                if end > cap {
                    return None;
                }
                // All placements precede the suffix, including their
                // alignment holes. No dependence on enumeration order.
                whole = whole.max(end);
                alignment = alignment.max(align);
                continue;
            };
            if m.offset != 0 || ((m.private || m.probe) && align != 1) {
                return None;
            }
            if m.private {
                protected = protected.checked_add(n)?;
            }
            if m.deferred {
                if !map.is_empty() {
                    return None;
                }
                continue;
            }
            if map.len() != n {
                return None;
            }
            for &key in map.iter() {
                let i = key as usize;
                let tile = pages.get_mut(i)?;
                if tile.private || (m.private && tile.references != 0) || tile.last == all.len() as u32 {
                    return None;
                }
                top = top.max(i + 1);
                tile.private = m.private;
                tile.fixed |= !m.probe;
                tile.references += 1;
                tile.last = all.len() as u32;
            }
            if m.probe {
                slots.insert(m.address, Slot { map: Arc::clone(map), updates: None });
            }
        }
        top = top.max(whole);
        // Match heap_dimensions() exactly. An eager private map that
        // aliases even one whole tile invalidates this projection.
        if all.is_empty() || top.max(1).next_multiple_of(alignment) != cap || pages[..whole].iter().any(|p| p.private) {
            return None;
        }
        let mut assigned = vec![FIXED; cap];
        let mut shared = vec![false; cap];
        let mut available = 0usize;
        let mut multi = 0usize;
        for i in whole..top {
            let p = &pages[i];
            if p.references == 0 || p.fixed {
                continue;
            }
            available += 1;
            assigned[i] = ABSENT;
            shared[i] = p.references > 1;
            multi += usize::from(shared[i]);
        }
        // Rebuild the same hypothetical common pool in either arm.
        // Round the two heaps independently. Leave a minimal fixed heap.
        let unrounded = top.checked_sub(if defer { 0 } else { protected })?;
        let remainder = unrounded.max(1).next_multiple_of(alignment);
        let fixed = unrounded.checked_sub(available)?.max(1).next_multiple_of(alignment);
        let row = Row {
            defer,
            held: cap as u64,
            alignment: alignment as u64,
            protected: protected as u64,
            whole: whole as u64,
            remainder: remainder as u64,
            fixed: fixed as u64,
            available: available as u64,
            shared: multi as u64,
            members: all.len() as u64,
            probes: slots.len() as u64,
            ..Row::default()
        };
        Some(Self { slots, assigned, shared, seen: vec![0; 1 + available.div_ceil(BLOCK)], row })
    }

    pub(super) fn request(&mut self, address: usize) {
        let Some(slot) = self.slots.get_mut(&address) else { return };
        let r = &mut self.row;
        if r.invalid || r.issued >= u64::from(u32::MAX) {
            r.invalid = true;
            return;
        }
        r.issued += 1;
        let updates = if let Some(n) = slot.updates {
            n
        } else {
            let before = r.charged.div_ceil(BLOCK as u64);
            let mut updates = 0u64;
            for &index in slot.map.iter() {
                // Build checked every index against both vectors. Write
                // each assigned ordinal once, regardless of alias count.
                let p = index as usize;
                let entry = &mut self.assigned[p];
                if *entry == ABSENT {
                    r.charged += 1;
                    r.shared_charged += u64::from(self.shared[p]);
                    *entry = r.charged as u32;
                }
                let heap = (*entry as usize).div_ceil(BLOCK);
                let Some(mark) = self.seen.get_mut(heap) else {
                    r.invalid = true;
                    return;
                };
                if *mark != r.issued {
                    *mark = r.issued;
                    updates += 1;
                }
            }
            r.burst = r.burst.max(r.charged.div_ceil(BLOCK as u64) - before);
            r.opened += 1;
            slot.updates = Some(updates);
            updates
        };
        // Each map uses at least one backing. This counts potential
        // UpdateTileMappings calls on full maps, not submitted commands.
        r.extra += updates - 1;
        r.widest = r.widest.max(updates);
    }
}

pub(super) fn sample(s: &State) -> Option<Row> {
    let [layout] = s.layouts.as_slice() else { return None };
    if s.retired_tiles.layouts != 0 {
        return None;
    }
    let book = layout.isolated.as_ref()?.blocks.as_ref()?;
    Some(Row { layout: layout.id, ..book.row })
}

impl Row {
    pub(super) fn report(self, frame: u64, crossing: Option<u64>) {
        // All quantities of backing are 64 KiB pages. The two sizes
        // reported are already rounded to their respective alignments.
        tracing::info!(
            frame, layout = self.layout, defer = self.defer,
            peak = crossing.is_some(), used = crossing.unwrap_or_default(),
            invalid = self.invalid, members = self.members, probes = self.probes,
            opened = self.opened, issued = self.issued, held = self.held,
            alignment = self.alignment, protected = self.protected,
            whole = self.whole, remainder = self.remainder, fixed = self.fixed,
            available = self.available, shared = self.shared, charged = self.charged,
            shared_charged = self.shared_charged, extra = self.extra,
            widest = self.widest, burst = self.burst,
            "joint shared tile model"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapped(key: usize, map: &Arc<[u32]>) -> Member<'_> {
        Member {
            address: key, bytes: map.len() as u64 * TILE, alignment: TILE, offset: 0,
            map: Some(map), probe: true, private: false, deferred: false,
        }
    }

    fn whole(key: usize, start: u64, count: u64) -> Member<'static> {
        Member {
            address: key, bytes: count * TILE, alignment: TILE, offset: start * TILE,
            map: None, probe: false, private: false, deferred: false,
        }
    }

    fn private<'a>(key: usize, map: &'a Arc<[u32]>, n: u64, defer: bool) -> Member<'a> {
        Member { bytes: n * TILE, private: true, deferred: defer, probe: false, ..mapped(key, map) }
    }

    #[test]
    fn shared_blocks_mixed_whole_placement_and_alias_demands() {
        let a: Arc<[u32]> = vec![1, 3, 4, 5].into();
        let b: Arc<[u32]> = vec![2, 4, 6].into();
        let c: Arc<[u32]> = vec![5, 7].into();
        let items = [mapped(1, &a), mapped(2, &b), whole(3, 0, 3), Member { probe: false, ..mapped(4, &c) }];
        let mut book = Book::build(8 * TILE, false, items.into_iter()).unwrap();
        let r = book.row;
        assert_eq!((r.whole, r.fixed, r.available, r.shared), (3, 5, 3, 1));
        book.request(2);
        assert_eq!((book.row.charged, book.row.shared_charged), (2, 1));
        assert_eq!(book.assigned, [0, 0, 0, ABSENT, 1, 0, 2, 0]);
        book.request(1);
        book.request(2);
        book.request(3);
        book.request(4);
        let r = book.row;
        assert_eq!((r.opened, r.issued, r.charged, r.shared_charged), (2, 3, 3, 1));
        assert_eq!((r.extra, r.widest, r.burst), (3, 2, 1));
        assert_eq!(book.assigned, [0, 0, 0, 3, 1, 0, 2, 0]);
    }

    #[test]
    fn shared_blocks_same_remainder_without_private_bytes_in_either_arm() {
        for defer in [true, false] {
            let p: Arc<[u32]> = (if defer { vec![] } else { vec![2, 3] }).into();
            let tail: Arc<[u32]> = (if defer { vec![1, 2] } else { vec![1, 4] }).into();
            let items = [whole(1, 0, 1), private(2, &p, 2, defer), mapped(3, &tail)];
            let mut book = Book::build(if defer { 3 * TILE } else { 5 * TILE }, defer, items.into_iter()).unwrap();
            book.request(2);
            assert_eq!((book.row.protected, book.row.remainder, book.row.fixed), (2, 3, 1));
            assert_eq!((book.row.charged, book.row.available), (0, 2));
            book.request(3);
            assert_eq!((book.row.charged, book.row.issued), (2, 1));
        }
    }

    #[test]
    fn shared_blocks_rejects_detached_overlap_in_any_order() {
        let p: Arc<[u32]> = vec![1, 2].into();
        let b: Arc<[u32]> = vec![0, 1].into();
        for first in [true, false] {
            let mut v = [private(1, &p, 2, false), mapped(2, &b)];
            if !first {
                v.reverse();
            }
            assert!(Book::build(3 * TILE, false, v.into_iter()).is_none());
        }
        assert!(Book::build(3 * TILE, false, [private(1, &p, 2, false), whole(2, 0, 2)].into_iter()).is_none());
    }

    #[test]
    fn shared_blocks_inconsistent_layout_is_unknown() {
        let p: Arc<[u32]> = vec![0, 1].into();
        let duplicate: Arc<[u32]> = vec![1, 1].into();
        let empty: Arc<[u32]> = vec![].into();
        for bad in [
            mapped(1, &duplicate), mapped(1, &empty), private(1, &empty, 2, true),
            private(1, &empty, 2, false), whole(1, 1, 2),
            Member { offset: TILE, ..mapped(1, &p) },
            Member { alignment: 3 * TILE, ..mapped(1, &p) },
            Member { bytes: TILE - 1, ..mapped(1, &p) },
            Member { bytes: TILE, ..mapped(1, &p) },
            Member { bytes: 0, ..whole(1, 0, 1) },
            Member { offset: u64::MAX - TILE + 1, ..whole(1, 0, 1) },
        ] {
            assert!(Book::build(2 * TILE, false, [bad].into_iter()).is_none());
        }
        assert!(Book::build(2 * TILE, true, [private(1, &p, 2, true)].into_iter()).is_none());
        assert!(Book::build(2 * TILE, false, [mapped(1, &p), whole(1, 0, 1)].into_iter()).is_none());
        for bad_size in [0, TILE, 3 * TILE, TILE + 1, (MAX_TILES as u64 + 1) * TILE] {
            assert!(Book::build(bad_size, false, [mapped(1, &p)].into_iter()).is_none());
        }
    }

    #[test]
    fn shared_blocks_rounds_both_heap_sizes_and_pins_prefix_holes() {
        let tail: Arc<[u32]> = vec![0, 2, 4, 5, 6].into();
        let v = [Member { alignment: 4 * TILE, ..whole(1, 4, 1) }, mapped(2, &tail)];
        let mut b = Book::build(8 * TILE, false, v.into_iter()).unwrap();
        assert_eq!((b.row.whole, b.row.remainder, b.row.fixed, b.row.available), (5, 8, 8, 2));
        b.request(2);
        // Both would require the original 8-page base. Even two unused
        // tiles would save zero. A new block can be a real regression.
        assert_eq!(b.assigned[..5], [0; 5]);
        assert_eq!((b.row.charged, b.row.extra), (2, 1));
    }

    #[test]
    fn shared_blocks_counts_each_backing_once_per_map_across_boundaries() {
        let a: Arc<[u32]> = (1..=2 * BLOCK as u32).collect::<Vec<_>>().into();
        let b: Arc<[u32]> = vec![0, 17, BLOCK as u32, 1, 2 * BLOCK as u32, BLOCK as u32 + 1].into();
        let v = [whole(1, 0, 1), mapped(2, &a), mapped(3, &b)];
        let mut book = Book::build((2 * BLOCK as u64 + 1) * TILE, false, v.into_iter()).unwrap();
        book.request(2);
        book.request(3);
        book.request(3);
        let r = book.row;
        assert_eq!((r.extra, r.widest, r.burst), (5, 3, 2));
        assert_eq!(r.shared_charged, 5);
        assert_eq!(r.charged, 2 * BLOCK as u64);
        assert!(!r.invalid);
    }

    #[test]
    fn shared_blocks_limits_receipts_and_members() {
        let row = (0..=MAX_MEMBERS).map(|key| whole(key, 0, 1));
        assert!(Book::build(TILE, false, row).is_none());
        let large = (0..=8).map(|key| whole(key, 0, MAX_TILES as u64));
        assert!(Book::build(TILE * MAX_TILES as u64, false, large).is_none());
        let m: Arc<[u32]> = vec![0].into();
        let mut b = Book::build(TILE, false, [mapped(1, &m)].into_iter()).unwrap();
        b.row.issued = u64::from(u32::MAX);
        b.request(1);
        assert!(b.row.invalid);
    }

    #[test]
    fn shared_blocks_shape_exclusions_stay_backed() {
        let mut desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, Width: 128, Height: 128,
            DepthOrArraySize: 1, MipLevels: 1, ..Default::default()
        };
        desc.SampleDesc.Count = 1;
        assert!(supported(&desc, TILE, false));
        assert!(!supported(&desc, TILE, true));
        assert!(!supported(&desc, 2 * TILE, false));
        desc.Flags = super::super::D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL;
        assert!(!supported(&desc, TILE, false));
        desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        desc.SampleDesc.Count = 4;
        assert!(!supported(&desc, TILE, false));
        desc.SampleDesc.Count = 1;
        desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        assert!(!supported(&desc, TILE, false));
        desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        assert!(supported(&desc, TILE, false));
    }
}
