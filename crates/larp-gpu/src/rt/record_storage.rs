//! Bounded CPU vectors for one synchronous recording. Take the vector out
//! of its thread-local cell before visiting any driver or recorder code.
//! A nested recording can always start from an empty, independent vector.

use std::cell::Cell;
use std::ops::{Deref, DerefMut};
use std::thread::LocalKey;

pub(crate) type Slot<T> = LocalKey<Cell<Vec<T>>>;

pub(crate) struct Storage<T: Copy + 'static, const MAX: usize> {
    values: Vec<T>,
    home: Option<&'static Slot<T>>,
}

impl<T: Copy + 'static, const MAX: usize> Storage<T, MAX> {
    pub(crate) fn new(home: Option<&'static Slot<T>>, requested: usize) -> Self {
        // An exceptional batch must not consume and then discard the
        // normal spare. It keeps the ordinary fallible allocation path.
        #[cfg(feature = "diagnostics")]
        let requested_pool = home.is_some();
        let home = home.filter(|_| (1..=MAX).contains(&requested));
        let mut values = home.and_then(|slot| slot.try_with(Cell::take).ok()).unwrap_or_default();
        values.clear();
        #[cfg(feature = "diagnostics")]
        if requested_pool {
            use crate::trial_counts as counts;
            if home.is_none() {
                counts::RT_POOL_BYPASS.add(1);
            } else if values.capacity() >= requested {
                counts::RT_POOL_READY.add(1);
                counts::RT_POOL_READY_BYTES.add((requested * std::mem::size_of::<T>()) as u64);
            } else {
                counts::RT_POOL_SHORT.add(1);
            }
        }
        #[cfg(feature = "diagnostics")]
        if values.capacity() >= requested && requested != 0 {
            static FIRST: std::sync::Once = std::sync::Once::new();
            FIRST.call_once(|| tracing::info!(
                capacity = values.capacity(), requested,
                "RT recording reused CPU vector capacity"
            ));
        }
        Self { values, home }
    }

    pub(crate) fn ordinary() -> Self {
        Self { values: Vec::new(), home: None }
    }
}

impl<T: Copy + 'static, const MAX: usize> Deref for Storage<T, MAX> {
    type Target = Vec<T>;
    fn deref(&self) -> &Vec<T> {
        &self.values
    }
}

impl<T: Copy + 'static, const MAX: usize> DerefMut for Storage<T, MAX> {
    fn deref_mut(&mut self) -> &mut Vec<T> {
        &mut self.values
    }
}

impl<T: Copy + 'static, const MAX: usize> Drop for Storage<T, MAX> {
    fn drop(&mut self) {
        let Some(home) = self.home else { return };
        if !(1..=MAX).contains(&self.values.capacity()) {
            return;
        }
        self.values.clear();
        // There is no live borrow during another allocation or release.
        // A thread being torn down can refuse access. In that case the
        // ordinary Vec destructor releases the allocation here.
        let _ = home.try_with(|slot| {
            let old = slot.take();
            if old.capacity() >= self.values.capacity() {
                slot.set(old);
            } else {
                slot.set(std::mem::take(&mut self.values));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        static LOCAL: Cell<Vec<u64>> = const { Cell::new(Vec::new()) };
    }

    type Words = Storage<u64, 256>;

    fn take(n: usize) -> Words {
        let mut v = Words::new(Some(&LOCAL), n);
        assert!(v.is_empty());
        v.try_reserve_exact(n).unwrap();
        v
    }

    #[test]
    fn returned_capacity_is_empty_and_never_shared_by_nested_work() {
        LOCAL.with(|s| s.set(Vec::new()));
        let mut a = take(64);
        a.extend(0..64);
        let p = a.as_ptr();
        {
            let mut b = take(16);
            assert_ne!(p, b.as_ptr());
            b.resize(16, 42);
            assert_eq!(a[15], 15);
        }
        drop(a);
        let a = take(2);
        assert_eq!(p, a.as_ptr());
        let mut b = take(128);
        let q = b.as_ptr();
        b.resize(128, u64::MAX);
        drop(b);
        drop(a);
        let v = take(17);
        assert_eq!(v.as_ptr(), q);
    }

    #[test]
    fn oversized_and_disabled_batches_leave_the_normal_spare_alone() {
        LOCAL.with(|s| s.set(Vec::new()));
        let spare = take(128);
        let p = spare.as_ptr();
        drop(spare);
        let large = take(257);
        assert_ne!(large.as_ptr(), p);
        let mut disabled = Words::new(None, 64);
        disabled.try_reserve_exact(64).unwrap();
        assert_ne!(disabled.as_ptr(), p);
        drop(large);
        drop(disabled);
        let mut v = take(128);
        assert_eq!(v.as_ptr(), p);
        v.try_reserve_exact(257).unwrap();
        drop(v);
        assert_eq!(LOCAL.with(Cell::take).capacity(), 0);
    }

    #[test]
    fn failed_reservation_and_reentry_leave_prior_values_private() {
        LOCAL.with(|s| s.set(Vec::new()));
        let mut a = take(64);
        a.push(0x1234);
        let p = a.as_ptr();
        assert!(a.try_reserve_exact(usize::MAX).is_err());
        assert_eq!(a.as_slice(), &[0x1234]);
        drop(a);
        let b = take(64);
        assert_eq!(p, b.as_ptr());
        let mut other = Words::ordinary();
        other.push(100);
        assert!(b.is_empty());
    }

    #[test]
    fn entries_are_local_to_the_recording_thread() {
        LOCAL.with(|s| s.set(Vec::new()));
        let spare = take(64);
        let p = spare.as_ptr();
        drop(spare);
        std::thread::spawn(|| {
            let mut own = Words::new(Some(&LOCAL), 16);
            assert_eq!(own.capacity(), 0);
            own.try_reserve_exact(16).unwrap();
            own.push(42);
        }).join().unwrap();
        assert_eq!(take(64).as_ptr(), p);
    }
}
