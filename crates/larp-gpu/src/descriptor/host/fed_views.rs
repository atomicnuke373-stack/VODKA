//! CPU-only descriptors of one permanent fed buffer. No title slots,
//! contents, GPU handles, command lists or resource addresses are cached.
use std::sync::{Mutex, atomic::{AtomicU64, Ordering::Relaxed}};

const WAYS: usize = 4;
const SETS: usize = 1024;
const HINTS: usize = 8 * SETS;
pub(super) const SLOTS: u32 = (SETS * WAYS) as u32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Route {
    Direct,
    Busy,
    Filled,
    Hit,
    Refused,
}

#[cfg(all(test, windows, not(any(feature = "continuation", feature = "diagnostics"))))]
mod benchmark;

#[derive(Clone, Copy, Default)]
struct Entry {
    offset: u64,
    elements: u32,
}

#[derive(Default)]
struct Set {
    entries: [Entry; WAYS],
    hand: u8,
}

pub(super) struct Table {
    seen: Vec<AtomicU64>,
    sets: Vec<Mutex<Set>>,
}

#[inline]
fn parts(offset: u64, elements: u32) -> (usize, u32, usize) {
    let v = (offset >> 4) ^ u64::from(elements).wrapping_mul(0x517c_c1b7_2722_0a95);
    let word = (v ^ (v >> 32)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let probe = (word >> (64 - HINTS.ilog2())) as usize;
    let set = ((word >> 20) as usize) & (SETS - 1);
    (probe, (word as u32) | 1, set)
}

impl Table {
    pub(super) fn try_new() -> Option<Self> {
        // The optional CPU heap and both metadata arrays can fail independently.
        let mut seen = Vec::new();
        let mut sets = Vec::new();
        seen.try_reserve_exact(HINTS).ok()?;
        sets.try_reserve_exact(SETS).ok()?;
        seen.resize_with(HINTS, AtomicU64::default);
        sets.resize_with(SETS, Mutex::default);
        Some(Self { seen, sets })
    }

    /// Always write the caller's own destination. On a failed scratch
    /// write retry in the original slot. Its refusal takes the ordinary
    /// null-and-retry path, and neither failure authorizes a future copy.
    #[inline]
    pub(super) fn write<H: Copy>(
        &self,
        offset: u64,
        len: u64,
        dst: H,
        source: impl Fn(u32) -> H,
        create: impl Fn(H) -> bool,
        copy: impl FnOnce(H, H),
    ) -> (Route, bool) {
        let route = self.route(offset, len, |i| create(source(i)), |i| copy(dst, source(i)));
        let made = matches!(route, Route::Hit | Route::Filled) || create(dst);
        (route, made)
    }

    /// Hints can race, collide or forget a request. They only decide
    /// whether to try. Exact keys under the lock are the only proof.
    #[inline]
    fn route(
        &self,
        offset: u64,
        len: u64,
        make: impl FnOnce(u32) -> bool,
        copy: impl FnOnce(u32),
    ) -> Route {
        if offset & 15 != 0 || len & 3 != 0 || len == 0 || len / 4 > u64::from(u32::MAX)
            || offset.checked_add(len).is_none()
        {
            return Route::Direct;
        }
        let elements = (len / 4) as u32;
        let (probe, tag, group) = parts(offset, elements);
        let hint = &self.seen[probe];
        let recent = hint.load(Relaxed);
        if recent as u32 != tag {
            hint.store((recent << 32) | u64::from(tag), Relaxed);
            if (recent >> 32) as u32 != tag {
                return Route::Direct;
            }
        }

        // Never wait for another recorder. An admitted key must stay in
        // the same CPU slot until the descriptor copy completes.
        let Ok(mut set) = self.sets[group].try_lock() else { return Route::Busy };
        for (way, e) in set.entries.iter().enumerate() {
            if e.offset == offset && e.elements == elements {
                copy((group * WAYS + way) as u32);
                return Route::Hit;
            }
        }

        let next = usize::from(set.hand);
        let slot = (group * WAYS + next) as u32;
        // A failed creation might have changed the prior contents too.
        set.entries[next] = Entry::default();
        if !make(slot) {
            return Route::Refused;
        }
        set.entries[next] = Entry { offset, elements };
        set.hand = ((next + 1) % WAYS) as u8;
        copy(slot);
        Route::Filled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    fn no_make(_: u32) -> bool { panic!("unexpected creation") }
    fn no_copy(_: u32) { panic!("unexpected copy") }

    #[test]
    fn fed_view_warms_only_on_a_second_observation_and_retries_refusals() {
        let t = Table::try_new().unwrap();
        let last = Cell::new(SLOTS);
        assert_eq!(t.route(0, 64, no_make, no_copy), Route::Direct);
        assert_eq!(t.route(0, 64, |_| false, no_copy), Route::Refused);
        assert_eq!(t.route(0, 64, |_| false, no_copy), Route::Refused);
        let made = |i| { assert!(i < SLOTS); last.set(i); true };
        let copied = |i| assert_eq!(last.get(), i);
        assert_eq!(t.route(0, 64, made, copied), Route::Filled);
        assert_eq!(t.route(0, 64, no_make, copied), Route::Hit);
        assert_eq!(t.route(0, 68, no_make, no_copy), Route::Direct);
        assert_eq!(t.route(1 << 32, 64, no_make, no_copy), Route::Direct);
        assert_eq!(t.route(0, 64, no_make, copied), Route::Hit);
    }

    #[test]
    fn fed_view_scratch_failure_goes_back_to_the_original_destination() {
        let t = Table::try_new().unwrap();
        let dst = SLOTS + 3;
        let made = Cell::new(0);
        let create = |i| {
            made.set(made.get() + 1);
            i == dst
        };
        let publish = |to, from| {
            assert_eq!(to, dst);
            assert!(from < SLOTS);
        };
        let slots = |n| n;
        assert_eq!(t.write(512, 48, dst, slots, create, publish), (Route::Direct, true));
        assert_eq!(made.get(), 1);
        assert_eq!(t.write(512, 48, dst, slots, create, publish), (Route::Refused, true));
        assert_eq!(made.get(), 3);
        assert_eq!(t.write(512, 48, dst, slots, |_| false, publish), (Route::Refused, false));
        assert_eq!(t.write(512, 48, dst, slots, |i| i < SLOTS, publish), (Route::Filled, true));
        assert_eq!(t.write(512, 48, dst, slots, no_make, publish), (Route::Hit, true));
    }

    #[test]
    fn fed_view_unsupported_ranges_always_reach_existing_path() {
        let t = Table::try_new().unwrap();
        for (offset, len) in [(1, 16), (4, 8), (0, 0), (0, 6), (0, 1 << 34), (u64::MAX - 15, 16)] {
            for _ in 0..3 {
                assert_eq!(t.route(offset, len, no_make, no_copy), Route::Direct);
            }
        }
        let valid = [(u64::MAX - 15, 12), (0, 4 * u64::from(u32::MAX)), (1 << 41, 4)];
        for (offset, len) in valid {
            let mut called = false;
            assert_eq!(t.route(offset, len, no_make, no_copy), Route::Direct);
            assert_eq!(t.route(offset, len, |_| true, |_| called = true), Route::Filled);
            assert!(called);
        }
    }

    #[test]
    fn fed_view_collision_retires_the_old_cpu_source_before_replacement() {
        let t = Table::try_new().unwrap();
        let keys: Vec<_> = (0..).map(|n: u64| n * 16).filter(|&off| parts(off, 16).2 == 0).take(WAYS + 1).collect();
        let mut slots = [None; WAYS];
        for (j, &offset) in keys.iter().take(WAYS).enumerate() {
            assert_eq!(t.route(offset, 64, no_make, no_copy), Route::Direct);
            let fill = |i: u32| { slots[i as usize] = Some(offset); true };
            assert_eq!(t.route(offset, 64, fill, |i| assert_eq!(i as usize, j)), Route::Filled);
        }
        let last = keys[WAYS];
        assert_eq!(t.route(last, 64, no_make, no_copy), Route::Direct);
        assert_eq!(t.route(last, 64, |i| { slots[i as usize] = None; false }, no_copy), Route::Refused);
        // The failed overwrite may already have destroyed the old descriptor.
        // Force a positive hint for the evicted key. It may never authorize a copy.
        let (probe, tag, _) = parts(keys[0], 16);
        t.seen[probe].store(u64::from(tag), Relaxed);
        assert_eq!(t.route(keys[0], 64, |_| false, no_copy), Route::Refused);
        let (probe, tag, _) = parts(last, 16);
        t.seen[probe].store(u64::from(tag), Relaxed);
        assert_eq!(t.route(last, 64, |i| { slots[i as usize] = Some(last); true }, |_| {}), Route::Filled);
        assert_eq!(t.route(last, 64, no_make, |i| assert_eq!(slots[i as usize], Some(last))), Route::Hit);
    }

    #[test]
    fn fed_view_false_hint_and_same_set_cannot_change_a_range() {
        let t = Table::try_new().unwrap();
        let offset = 2048;
        let first = 16;
        let group = parts(offset, first).2;
        // Same resource and address, same bucket, different length.
        let other = (first + 1..).find(|&n| parts(offset, n).2 == group).unwrap();
        let force = |n| {
            let (probe, tag, _) = parts(offset, n);
            t.seen[probe].store(u64::from(tag), Relaxed);
        };
        let fill = |n| {
            force(n);
            let mut slot = SLOTS;
            let r = t.route(offset, u64::from(n) * 4, |_| true, |i| slot = i);
            assert_eq!(r, Route::Filled);
            slot
        };
        let a = fill(first);
        let b = fill(other);
        assert_ne!(a, b);
        for (n, slot) in [(first, a), (other, b)] {
            force(n);
            assert_eq!(t.route(offset, u64::from(n) * 4, no_make, |i| assert_eq!(i, slot)), Route::Hit);
        }
    }

    #[test]
    fn fed_view_busy_or_interrupted_copy_never_waits_or_reuses_the_entry() {
        let t = Table::try_new().unwrap();
        assert_eq!(t.route(64, 4, no_make, no_copy), Route::Direct);
        assert_eq!(t.route(64, 4, |_| true, |_| {}), Route::Filled);
        let again = || t.route(64, 4, no_make, no_copy);
        std::thread::scope(|scope| {
            let during_copy = |_| {
                assert_eq!(again(), Route::Busy);
                assert_eq!(scope.spawn(again).join().unwrap(), Route::Busy);
            };
            assert_eq!(t.route(64, 4, no_make, during_copy), Route::Hit);
        });
        assert!(catch_unwind(AssertUnwindSafe(|| t.route(64, 4, no_make, |_| panic!("interrupted")))).is_err());
        assert_eq!(again(), Route::Busy);
    }

    #[test]
    fn fed_view_replay_preserves_the_descriptor_at_every_copy() {
        let t = Table::try_new().unwrap();
        let slots = vec![Cell::new(None); SLOTS as usize];
        let mut n = 0x1bce_a271_f60d_f15a_u64;
        let mut hits = 0;
        let mut refused = 0;
        for j in 0..80_000 {
            n = n.rotate_left(25).wrapping_mul(0x517c_c1b7_2722_0a95).wrapping_add(1);
            let k = if j % 4 == 0 { n % 55 } else { n % 7901 };
            let key = (k * 32 + ((k & 1) << 36), 4 * (1 + k % 16));
            let copied = Cell::new(false);
            let result = t.route(
                key.0,
                key.1,
                |i| {
                    let ok = !n.is_multiple_of(7);
                    slots[i as usize].set(ok.then_some(key));
                    ok
                },
                |i| {
                    assert!(!copied.replace(true));
                    assert_eq!(slots[i as usize].get(), Some(key));
                },
            );
            assert_eq!(copied.get(), matches!(result, Route::Filled | Route::Hit));
            hits += u32::from(result == Route::Hit);
            refused += u32::from(result == Route::Refused);
        }
        assert!(hits > 15000 && refused > 100);
    }
}
