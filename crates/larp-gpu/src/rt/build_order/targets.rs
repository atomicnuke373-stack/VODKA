//! Defer destination lookup until a scoped barrier consumes it. Every
//! accepted writer already has an owning Generation in Recordings.

use super::{Mode, requested};
use crate::rt::{Generation, SCOPED_UAV_LIMIT, collect_build_resource};
use smallvec::SmallVec;
use std::cell::OnceCell;
use std::sync::Arc;
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::Interface;

type Writes = [(u64, Arc<Generation>)];
type Selection = SmallVec<[(usize, usize); 4]>;

// The first extra distinct resource forces a global wait. Keep that row
// so the normal barrier builder makes the decision, including when later
// scratch, staging or input resources cause the overflow instead.
fn select(ids: impl Iterator<Item = usize>) -> Selection {
    let mut rows = Selection::new();
    let mut last = None;
    for (i, id) in ids.enumerate() {
        if last.replace(id) == Some(id) || rows.iter().any(|&(_, old)| old == id) {
            continue;
        }
        rows.push((i, id));
        if rows.len() > SCOPED_UAV_LIMIT {
            break;
        }
    }
    rows
}

fn matches_original(rows: &Selection, original: impl Iterator<Item = usize>) -> bool {
    rows.iter().map(|&(_, id)| id).eq(original.take(SCOPED_UAV_LIMIT + 1))
}

pub(in crate::rt) struct Targets {
    mode: Option<Mode>,
    held: Vec<ID3D12Resource>,
}

impl Targets {
    pub(in crate::rt) fn new() -> Self {
        Self { mode: requested(), held: Vec::new() }
    }

    fn borrow(&self) -> bool {
        matches!(self.mode, Some(Mode::Borrow | Mode::Combined))
    }

    pub(in crate::rt) fn record(&mut self, resource: &ID3D12Resource) {
        if !self.borrow() {
            collect_build_resource(&mut self.held, resource);
        }
    }

    // Consume the publisher so a cached selection cannot outlive the
    // immutable list that supplied its indices or be applied to a new list.
    pub(in crate::rt) fn finish(self, writes: &Writes) -> View<'_> {
        let borrow = self.borrow();
        let check = self.mode == Some(Mode::Check);
        let view = View { writes, borrow, held: self.held, selected: OnceCell::new() };
        #[cfg(feature = "diagnostics")]
        if check {
            crate::trial_counts::TARGET_CHECK.add(1);
        }
        if check && !matches_original(view.selection(), view.held.iter().map(|r| r.as_raw() as usize)) {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::TARGET_MISMATCH.add(1);
            static FIRST: std::sync::Once = std::sync::Once::new();
            FIRST.call_once(|| tracing::warn!("DXR destination order mismatch, using the original resources"));
        }
        view
    }
}

pub(in crate::rt) struct View<'a> {
    writes: &'a Writes,
    borrow: bool,
    held: Vec<ID3D12Resource>,
    selected: OnceCell<Selection>,
}

impl View<'_> {
    fn selection(&self) -> &Selection {
        self.selected.get_or_init(|| select(self.writes.iter().map(|(_, g)| g.resource.as_raw() as usize)))
    }

    // Read the cell after the final wait. Observing it must not create
    // a selection on a global-only path.
    #[cfg(feature = "diagnostics")]
    pub(in crate::rt) fn report(&self) {
        use crate::trial_counts as c;
        if self.borrow {
            c::TARGET_DEFERRED.add(self.writes.len() as u64);
            if let Some(rows) = self.selected.get() {
                c::TARGET_SELECTED.add(rows.len() as u64);
                c::TARGET_OVERFLOW.add(u64::from(rows.len() > SCOPED_UAV_LIMIT));
            } else {
                c::TARGET_SKIPPED.add(1);
            }
        }
    }

    // A global barrier does not poll its iterator. The first scoped wait
    // fills the cache once. Subsequent clones see the same live resources.
    pub(in crate::rt) fn iter(&self) -> impl Iterator<Item = &ID3D12Resource> + Clone {
        self.held.iter().chain(self.borrow.then_some(self).into_iter().flat_map(|view| {
            view.selection().iter().map(move |&(i, _)| &view.writes[i].1.resource)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rt::{build_barriers, rt_barriers};
    use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_BARRIER, D3D12_RESOURCE_BARRIER_TYPE_UAV};

    #[test]
    fn destination_indices_keep_first_seen_rows_and_all_pointer_bits() {
        let high = 1usize << (usize::BITS - 1);
        let ids = [17, 17, 9, 17, high | 17, 9, 9, 2, 2, high | 17];
        let rows = select(ids.into_iter());
        assert_eq!(rows.as_slice(), &[(0, 17), (2, 9), (4, high | 17), (7, 2)]);
        assert!(!rows.spilled());
        assert!(matches_original(&rows, [17, 9, high | 17, 2].into_iter()));
        assert!(!matches_original(&rows, [9, 17, high | 17, 2].into_iter()));
        assert!(!matches_original(&rows, [17, 9, 2].into_iter()));
        assert!(select(std::iter::empty()).is_empty());
    }

    #[test]
    fn overflow_stops_after_the_first_resource_that_requires_a_global_wait() {
        let max = SCOPED_UAV_LIMIT;
        let source = (0..=max).flat_map(|id| [id; 16]);
        let mut visited = 0;
        let rows = select(source.inspect(|_| visited += 1));
        assert_eq!(visited, max * 16 + 1);
        assert_eq!(rows.len(), max + 1);
        assert!(matches_original(&rows, 0..(max + 6000)));
        assert!(!matches_original(&rows, 0..max));
        assert!(!matches_original(&select(0..max), 0..=max));
        assert_eq!(select((0..max).cycle().take(4096)).len(), max);
    }

    #[test]
    fn global_paths_never_poll_the_deferred_list_and_check_keeps_the_original() {
        for mode in [None, Some(Mode::Runs), Some(Mode::Inline), Some(Mode::Check),
            Some(Mode::Borrow), Some(Mode::Combined)]
        {
            let view = Targets { mode, held: Vec::new() }.finish(&[]);
            let targets = view.iter();
            assert_eq!(rt_barriers(false, targets.clone()).len(), 1);
            #[cfg(feature = "diagnostics")]
            view.report();
            assert_eq!(view.borrow, matches!(mode, Some(Mode::Borrow | Mode::Combined)));
            assert_eq!(view.selected.get().is_some(), mode == Some(Mode::Check));
            assert_eq!(rt_barriers(true, targets).len(), 1);
            assert_eq!(view.selected.get().is_some(), view.borrow || mode == Some(Mode::Check));
        }
    }

    fn ids(barriers: &[D3D12_RESOURCE_BARRIER]) -> Vec<Option<usize>> {
        barriers.iter().map(|barrier| {
            assert_eq!(barrier.Type, D3D12_RESOURCE_BARRIER_TYPE_UAV);
            // SAFETY: the tag was checked and the test still owns all buffers.
            unsafe { barrier.Anonymous.UAV.pResource.as_ref().map(|r| r.as_raw() as usize) }
        }).collect()
    }

    #[test]
    #[ignore = "requires isolated D3D12 WARP resources"]
    fn warp_matches_destination_barriers_and_the_first_global_overflow() {
        use crate::rt::cpu_overhaul_tests::{structure, warp_buffer_of};
        let device = crate::device_test::warp().expect("D3D12 WARP device");
        let buffers: Vec<_> = (0..36).map(|_| warp_buffer_of(&device, 256).expect("buffer")).collect();
        let mut cases = 0;
        for n in [1usize, 4, 16, 31, 32, 33, 36] {
            let mut writes = Vec::new();
            for i in 0..(n * 3) {
                let id = if i < n { n - 1 - i } else { (i / 4) % n };
                let gpu = 0x10000 + i as u64 * 256;
                writes.push((gpu, Arc::new(Generation {
                    allocation: i as u64, build: i as u64, list: 1, data: structure(&buffers[id], gpu, false),
                })));
            }
            let mut original = Vec::new();
            for (_, g) in &writes {
                collect_build_resource(&mut original, &g.resource);
            }
            for mode in [Mode::Borrow, Mode::Combined, Mode::Check] {
                let mut list = Targets { mode: Some(mode), held: Vec::new() };
                for (_, g) in &writes {
                    list.record(&g.resource);
                }
                assert_eq!(list.held.len(), if mode == Mode::Check { n } else { 0 });
                let view = list.finish(&writes);
                let cursor = view.iter();
                let global = build_barriers(false, cursor.clone(), [&buffers[35]].into_iter());
                assert_eq!(ids(&global), [None]);
                assert_eq!(view.selected.get().is_some(), mode == Mode::Check);
                let first = build_barriers(false, cursor.clone(), std::iter::empty());
                let expected = build_barriers(false, original.iter(), std::iter::empty());
                assert_eq!(ids(&first), ids(&expected));
                assert_eq!(first.len(), if n > SCOPED_UAV_LIMIT { 1 } else { n });
                let cached = view.selected.get().expect("selected").as_ptr();
                let extra = [&buffers[0], &buffers[35], &buffers[34]];
                let with_inputs = rt_barriers(true, cursor.clone().chain(extra));
                assert_eq!(ids(&with_inputs), ids(&rt_barriers(true, original.iter().chain(extra))));
                let with_scratch = build_barriers(true, cursor, extra.into_iter());
                assert_eq!(ids(&with_scratch), ids(&build_barriers(true, original.iter(), extra.into_iter())));
                assert_eq!(view.selected.get().unwrap().as_ptr(), cached);
                cases += 1;
            }
        }
        assert_eq!(cases, 21);
        eprintln!("WARP build targets verified 21 resource lists across global and scoped barriers");
    }
}
