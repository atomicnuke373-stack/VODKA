//! Queue pressure trials for the single close worker. Only admission
//! changes. The original CAS, result publication, join and lease remain
//! authoritative. Never recycle merely because a list has been closed.

use super::{Arc, AtomicI32, AtomicU8, CAP, Closer, DONE, Ordering, QUEUED, Ticket, UNEXPECTED};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Policy {
    Original,
    Signal,
    Bounded,
    Reclaim,
    Wide,
}

impl Policy {
    fn capacity(self) -> usize {
        match self {
            Self::Original | Self::Signal => CAP,
            Self::Bounded | Self::Reclaim => 8,
            Self::Wide => 24,
        }
    }

    fn recycle(self) -> bool {
        matches!(self, Self::Reclaim | Self::Wide)
    }
}

fn select(value: &str, deferred: bool, native: bool, unmodified: bool, joint: bool) -> Policy {
    match (value, deferred, native, unmodified, joint) {
        ("signal", true, true, true, false) => Policy::Signal,
        ("bounded", true, true, true, false) => Policy::Bounded,
        ("reclaim", true, true, true, false) => Policy::Reclaim,
        ("wide", true, true, true, false) => Policy::Wide,
        _ => Policy::Original,
    }
}

pub(super) fn policy(value: &str) -> Policy {
    if !matches!(value, "signal" | "bounded" | "reclaim" | "wide") {
        return Policy::Original;
    }
    select(
        value,
        super::super::defer_close(),
        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
        std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
        crate::joint::active() || std::env::var_os("VODKA_TEST_JOINT").is_some(),
    )
}

#[cfg(feature = "diagnostics")]
static EVENTS: [super::AtomicU64; 7] = [const { super::AtomicU64::new(0) }; 7];

#[derive(Clone, Copy)]
enum Event { Allocated, Notified, Recycled, Held, Busy, Full, Stopped }

#[inline]
fn count(event: Event) {
    #[cfg(feature = "diagnostics")]
    EVENTS[event as usize].fetch_add(1, Ordering::Relaxed);
    #[cfg(not(feature = "diagnostics"))]
    let _ = event;
}

#[cfg(feature = "diagnostics")]
pub(super) fn line() {
    let totals = EVENTS.each_ref().map(|n| n.swap(0, Ordering::Relaxed));
    if totals.iter().any(|&n| n != 0) {
        let [allocated, notified, recycled, held, busy, full, stopped] = totals;
        tracing::info!(allocated, notified, recycled, held, busy, full, stopped, "command list close queue interval");
    }
}

pub(super) fn offer<T: Clone>(closer: &Closer<T>, list: &T) -> Option<Arc<Ticket<T>>> {
    let policy = closer.policy;
    debug_assert_ne!(policy, Policy::Original);
    let mut queue = if policy == Policy::Signal {
        closer.queue.lock().unwrap_or_else(|e| e.into_inner())
    } else if let Ok(guard) = closer.queue.try_lock() {
        guard
    } else {
        count(Event::Busy);
        return None;
    };
    if !closer.alive.load(Ordering::Acquire) {
        count(Event::Stopped);
        return None;
    }

    // Submission joins in reverse. A stolen close can finish while the
    // worker is still at the front. Replace only a terminal tail that the
    // queue exclusively owns. A worker, joiner or even a weak observer
    // blocks reuse. In particular keep every live result, including errors.
    if policy.recycle()
        && let Some(tail) = queue.back_mut()
        && tail.state.load(Ordering::Acquire) == DONE
    {
        if let Some(slot) = Arc::get_mut(tail) {
            let retired = std::mem::replace(slot, fresh(list));
            let ticket = Arc::clone(tail);
            drop(queue);
            // The old native reference can call into the driver on drop.
            drop(retired);
            count(Event::Recycled);
            return Some(ticket);
        }
        count(Event::Held);
    }
    if queue.len() >= policy.capacity() {
        count(Event::Full);
        return None;
    }

    let wake = queue.is_empty();
    let ticket = Arc::new(fresh(list));
    queue.push_back(Arc::clone(&ticket));
    drop(queue);
    // One worker waits only on the empty queue under the same lock.
    // Replacing a tail above also preserves the nonempty condition.
    if wake {
        closer.work.notify_one();
        count(Event::Notified);
    }
    count(Event::Allocated);
    Some(ticket)
}

fn fresh<T: Clone>(list: &T) -> Ticket<T> {
    Ticket {
        state: AtomicU8::new(QUEUED),
        hr: AtomicI32::new(UNEXPECTED),
        list: list.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::Joined;
    use std::sync::atomic::{AtomicBool, AtomicU32};
    use std::sync::Weak;

    const TRIALS: [Policy; 4] = [Policy::Signal, Policy::Bounded, Policy::Reclaim, Policy::Wide];

    fn make<T>(policy: Policy) -> Closer<T> {
        Closer { policy, ..Closer::new() }
    }

    struct Stop<'a, T>(&'a Closer<T>);

    impl<T> Drop for Stop<'_, T> {
        fn drop(&mut self) {
            let _guard = self.0.queue.lock().unwrap_or_else(|e| e.into_inner());
            self.0.alive.store(false, Ordering::Release);
            self.0.work.notify_all();
        }
    }

    #[test]
    fn requires_deferred_independent_native_trial() {
        for (value, expected) in ["signal", "bounded", "reclaim", "wide"].into_iter().zip(TRIALS) {
            assert_eq!(select(value, true, true, true, false), expected);
            assert_eq!(select(value, false, true, true, false), Policy::Original);
            assert_eq!(select(value, true, false, true, false), Policy::Original);
            assert_eq!(select(value, true, true, false, false), Policy::Original);
            assert_eq!(select(value, true, true, true, true), Policy::Original);
        }
        for value in ["", "1", "0", "true", " wide", "reclaim ", "Wide"] {
            assert_eq!(select(value, true, true, true, false), Policy::Original);
        }
        assert_eq!(TRIALS.map(Policy::capacity), [CAP, 8, 8, 24]);
    }

    #[test]
    fn only_a_finished_unobserved_tail_can_be_recycled() {
        for policy in [Policy::Reclaim, Policy::Wide] {
            let c = make(policy);
            let first = c.enqueue(&7).unwrap();
            let address = Arc::as_ptr(&first);
            assert_eq!(c.join(&first, |&n| -n), (Joined::Stolen, -7));
            drop(first);
            let next = c.enqueue(&11).unwrap();
            assert_eq!(Arc::as_ptr(&next), address);
            assert_eq!(next.state.load(Ordering::Acquire), QUEUED);
            assert_eq!(next.hr.load(Ordering::Relaxed), UNEXPECTED);
            assert_eq!(c.join(&next, |&n| n), (Joined::Stolen, 11));
            assert_eq!(c.queue.lock().unwrap().len(), 1);
            drop(next);
            drop(c.enqueue(&13).unwrap());
            // A queued ticket can itself be the only remaining owner.
            let last = c.enqueue(&17).unwrap();
            let q = c.queue.lock().unwrap();
            assert_eq!(q.len(), 2);
            assert_eq!(q[0].list, 13);
            assert!(Arc::ptr_eq(&q[1], &last));
        }
    }

    #[test]
    fn neither_a_live_result_nor_a_weak_observer_is_repurposed() {
        let c = make(Policy::Reclaim);
        let t = c.enqueue(&5).unwrap();
        assert!(c.run(&t, |_| -77));
        let second = c.enqueue(&6).unwrap();
        assert!(!Arc::ptr_eq(&t, &second));
        assert_eq!(c.join(&t, |_| unreachable!()), (Joined::Ready, -77));
        let observer = Arc::downgrade(&second);
        assert_eq!(c.join(&second, |_| 8), (Joined::Stolen, 8));
        drop(second);
        let third = c.enqueue(&7).unwrap();
        let old = observer.upgrade().unwrap();
        assert!(!Arc::ptr_eq(&third, &old));
        assert_eq!(old.list, 6);
        assert_eq!(c.join(&old, |_| unreachable!()), (Joined::Ready, 8));
    }

    #[test]
    fn retire_native_reference_outside_queue_lock() {
        #[derive(Clone)]
        struct Probe {
            closer: Weak<Closer<Probe>>,
            dropped: Arc<AtomicBool>,
        }
        impl Drop for Probe {
            fn drop(&mut self) {
                if let Some(c) = self.closer.upgrade() {
                    assert!(c.queue.try_lock().is_ok());
                    self.dropped.store(true, Ordering::Release);
                }
            }
        }
        let c = Arc::new(make(Policy::Reclaim));
        let old = Probe { closer: Arc::downgrade(&c), dropped: Arc::new(AtomicBool::new(false)) };
        let t = c.enqueue(&old).unwrap();
        assert_eq!(c.join(&t, |_| 0), (Joined::Stolen, 0));
        drop(t);
        assert!(!old.dropped.load(Ordering::Acquire));
        let _next = c.enqueue(&old).unwrap();
        assert!(old.dropped.load(Ordering::Acquire));
    }

    #[test]
    fn bound_preserves_all_live_slots_and_the_inline_fallback() {
        for policy in TRIALS {
            let c = make(policy);
            let n = policy.capacity();
            let tickets = (0..n).map(|i| c.enqueue(&i).unwrap()).collect::<Vec<_>>();
            assert!(c.enqueue(&n).is_none());
            let last = tickets.last().unwrap();
            assert_eq!(c.join(last, |_| -1), (Joined::Stolen, -1));
            assert!(c.enqueue(&n).is_none());
            assert_eq!(c.join(last, |_| unreachable!()), (Joined::Ready, -1));
            drop(tickets);
            assert_eq!(c.enqueue(&n).is_some(), policy.recycle());
            assert_eq!(c.queue.lock().unwrap().len(), n);
            drop(Stop(&c));
            assert!(c.enqueue(&0).is_none());
        }
    }

    #[test]
    fn contended_offer_leaves_no_partial_ticket() {
        for policy in [Policy::Bounded, Policy::Reclaim, Policy::Wide] {
            let c = make(policy);
            let guard = c.queue.lock().unwrap();
            std::thread::scope(|scope| {
                assert!(scope.spawn(|| c.enqueue(&1)).join().unwrap().is_none());
            });
            assert!(guard.is_empty());
            drop(guard);
            let t = c.enqueue(&2).unwrap();
            assert_eq!(c.join(&t, |&x| x), (Joined::Stolen, 2));
        }
    }

    #[test]
    fn empty_queue_wakes_worker_across_multiple_bursts() {
        for policy in TRIALS {
            let c = make(policy);
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::scope(|scope| {
                scope.spawn(|| c.worker(|&n| { tx.send(n).unwrap(); 0 }));
                let _stop = Stop(&c);
                for i in 0..32 {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    let t = loop {
                        if let Some(t) = c.enqueue(&i) { break t; }
                        assert!(std::time::Instant::now() < deadline);
                        std::thread::yield_now();
                    };
                    assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(), i);
                    assert_eq!(c.join(&t, |_| unreachable!()).1, 0);
                }
            });
        }
    }

    #[test]
    fn concurrent_bursts_preserve_single_close_and_each_result() {
        for policy in TRIALS {
            let c = make(policy);
            let counts = (0..4096).map(|_| AtomicU32::new(0)).collect::<Vec<_>>();
            let close = |&i: &usize| {
                counts[i].fetch_add(1, Ordering::Relaxed);
                -(i as i32)
            };
            std::thread::scope(|scope| {
                scope.spawn(|| c.worker(close));
                let _stop = Stop(&c);
                std::thread::scope(|senders| {
                    for lane in 0..4 {
                        let c = &c;
                        senders.spawn(move || {
                            for base in (lane..4096).step_by(64) {
                                let mut pending = Vec::new();
                                for i in (base..base + 64).step_by(4) {
                                    match c.enqueue(&i) {
                                        Some(t) => pending.push((i, t)),
                                        None => assert_eq!(close(&i), -(i as i32)),
                                    }
                                }
                                for (i, ticket) in pending.into_iter().rev() {
                                    assert_eq!(c.join(&ticket, close).1, -(i as i32));
                                }
                            }
                        });
                    }
                });
            });
            assert!(counts.iter().all(|n| n.load(Ordering::Relaxed) == 1));
        }
    }
}
