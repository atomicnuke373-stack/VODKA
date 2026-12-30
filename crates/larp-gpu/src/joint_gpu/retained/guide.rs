//! Hints for the second walk of one immutable decoder request stream.
//! No addresses, resource references or positive equality results survive.
//! Every read must still match the complete key in the newly built table.

use super::{Mode, SLOTS};
use crate::rt::record_storage::{Slot, Storage};

const LIMIT: usize = 1024;
const READ: u8 = 64;
const MISS: u8 = 128;
const UNUSED: u8 = 192;
const _: () = assert!(SLOTS == READ as usize);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Action {
    Hash,
    Slot(usize),
    Skip,
}

pub(super) struct Guide {
    ops: Storage<u8, LIMIT>,
    next: Option<usize>,
    trim: bool,
}

impl Guide {
    #[cfg(test)]
    pub(super) fn new(mode: Mode) -> Option<Self> {
        Self::reserve(mode, None)
    }

    pub(super) fn reserve(mode: Mode, home: Option<&'static Slot<u8>>) -> Option<Self> {
        if !matches!(mode, Mode::Indexed | Mode::Guided | Mode::Pooled) {
            return None;
        }
        let mut ops = Storage::new(home, LIMIT);
        if ops.try_reserve_exact(LIMIT).is_err() {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::RT_GUIDE_REFUSED.add(1);
            return None;
        }
        Some(Self { ops, next: None, trim: matches!(mode, Mode::Guided | Mode::Pooled) })
    }

    fn remember(&mut self, op: u8) {
        if self.next.is_none() {
            if self.ops.len() < LIMIT {
                self.ops.push(op);
            } else {
                // A later untracked lookup may use any earlier store.
                // Keep all stores and hash normally beyond this prefix.
                self.trim = false;
            }
        }
    }

    pub(super) fn saved(&mut self, at: usize) {
        debug_assert!(at < SLOTS);
        self.remember(at as u8);
    }

    pub(super) fn looked(&mut self, at: Option<usize>) {
        debug_assert!(at.is_none_or(|i| i < SLOTS));
        self.remember(at.map_or(MISS, |i| READ + i as u8));
    }

    pub(super) fn seal(&mut self) {
        debug_assert!(self.next.is_none());
        if self.trim {
            // Walk backwards. Each successful lookup needs the nearest
            // preceding store to that slot, even if many lookups share it.
            let mut needed = 0u64;
            for op in self.ops.iter_mut().rev() {
                if *op < READ {
                    let bit = 1u64 << *op;
                    if needed & bit == 0 {
                        *op = UNUSED;
                    }
                    needed &= !bit;
                } else if *op < MISS {
                    needed |= 1u64 << (*op - READ);
                }
            }
            debug_assert_eq!(needed, 0, "forecast must start with an empty table");
        }
        self.next = Some(0);
    }

    pub(super) fn action(&mut self, saving: bool) -> Action {
        let action = self.choose(saving);
        #[cfg(feature = "diagnostics")]
        if self.next.is_some() {
            use crate::trial_counts as counts;
            let counter = match (saving, action) {
                (true, Action::Slot(_)) => &counts::RT_GUIDE_WRITE,
                (false, Action::Slot(_)) => &counts::RT_GUIDE_READ,
                (true, Action::Skip) => &counts::RT_GUIDE_UNUSED,
                (false, Action::Skip) => &counts::RT_GUIDE_MISS,
                (_, Action::Hash) => &counts::RT_GUIDE_EXTRA,
            };
            counter.add(1);
        }
        action
    }

    fn choose(&mut self, saving: bool) -> Action {
        let Some(next) = self.next.as_mut() else { return Action::Hash };
        let Some(&op) = self.ops.get(*next) else { return Action::Hash };
        #[cfg(feature = "diagnostics")]
        if *next == 0 {
            static FIRST: std::sync::Once = std::sync::Once::new();
            FIRST.call_once(|| tracing::info!(
                operations = self.ops.len(), trim = self.trim,
                "RT decoder replay used overflow hints"
            ));
        }
        *next += 1;
        match (saving, op) {
            (true, UNUSED) | (false, MISS) => Action::Skip,
            (true, x) if x < READ => Action::Slot(x as usize),
            (false, x) if (READ..MISS).contains(&x) => Action::Slot((x - READ) as usize),
            _ => {
                // Different event kinds cannot occur for the same requests.
                // Do not use any further hints if the invariant is lost.
                *next = self.ops.len();
                debug_assert!(false, "changed decoder event order");
                Action::Hash
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_and_guided_preserve_shared_and_overwritten_producers() {
        use Action::*;
        for mode in [Mode::Indexed, Mode::Guided] {
            let mut guide = Guide::new(mode).unwrap();
            assert_eq!(guide.action(false), Hash);
            guide.looked(None);
            guide.saved(63);
            guide.saved(0);
            guide.saved(63);
            guide.looked(Some(63));
            guide.looked(Some(63));
            guide.saved(63);
            guide.looked(Some(0));
            guide.seal();
            let extra = if mode == Mode::Guided { Skip } else { Slot(63) };
            for (write, expected) in [
                (false, Skip), (true, extra), (true, Slot(0)), (true, Slot(63)),
                (false, Slot(63)), (false, Slot(63)), (true, extra), (false, Slot(0)),
            ] {
                assert_eq!(guide.action(write), expected);
            }
            assert_eq!(guide.action(true), Hash);
        }
        for mode in [Mode::Off, Mode::Direct, Mode::Spill, Mode::Adaptive, Mode::Compact] {
            assert!(Guide::new(mode).is_none());
        }
    }

    #[test]
    fn one_event_beyond_the_prefix_keeps_all_early_writes() {
        for n in [LIMIT - 1, LIMIT, LIMIT + 1, 2 * LIMIT] {
            let mut g = Guide::new(Mode::Guided).unwrap();
            let allocation = g.ops.as_ptr();
            g.saved(42);
            for _ in 1..n {
                g.looked(None);
            }
            if n > LIMIT {
                g.looked(Some(42));
            }
            g.seal();
            assert_eq!(g.ops.len(), n.min(LIMIT));
            assert_eq!(g.ops.as_ptr(), allocation);
            assert_eq!(g.action(true), if n > LIMIT { Action::Slot(42) } else { Action::Skip });
            for _ in 1..n.min(LIMIT) {
                assert_eq!(g.action(false), Action::Skip);
            }
            assert_eq!(g.action(false), Action::Hash);
        }
    }

    #[test]
    fn trimming_covers_every_short_collision_history() {
        // Store to slot zero or one, or query either of two keys per slot.
        // The reference includes overwrites, misses and repeated readers.
        for mut code in 0..8u32.pow(5) {
            let mut g = Guide::new(Mode::Guided).unwrap();
            let mut slots = [None; 2];
            let mut trace = [(false, 0usize, 0usize, false); 5];
            for item in &mut trace {
                let event = code as usize % 8;
                code /= 8;
                let (save, index, key) = (event < 4, event % 2, event % 4);
                let hit = slots[index] == Some(key);
                if save {
                    slots[index] = Some(key);
                    g.saved(index);
                } else {
                    g.looked(hit.then_some(index));
                }
                *item = (save, index, key, hit);
            }
            g.seal();
            let mut replay = [None; 2];
            for (save, index, key, hit) in trace {
                match g.action(save) {
                    Action::Slot(i) => {
                        assert_eq!(i, index);
                        if save {
                            replay[i] = Some(key);
                        } else {
                            assert!(hit);
                            assert_eq!(replay[i], Some(key));
                        }
                    }
                    Action::Skip => assert!(save || !hit),
                    Action::Hash => panic!("short trace lost a hint"),
                }
            }
        }
    }
}
