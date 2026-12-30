//! Keep insertion, job publication and removal serialized per full
//! pipeline name. The ordinary path still shares a single map. A trial
//! may split unrelated names and skip a known empty bucket.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

type Entries = Option<HashMap<String, Arc<[u8]>>>;

pub(super) struct Queue {
    entries: Mutex<Entries>,
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    occupied: Option<std::sync::atomic::AtomicBool>,
}

impl Queue {
    pub(super) const fn new() -> Self {
        Self {
            entries: Mutex::new(None),
            #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
            occupied: None,
        }
    }

    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    const fn striped() -> Self {
        Self {
            entries: Mutex::new(None),
            occupied: Some(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Entries> {
        #[cfg(all(feature = "compiler-trials", feature = "diagnostics", not(feature = "continuation")))]
        if self.occupied.is_some() {
            use std::sync::TryLockError;
            use std::sync::atomic::Ordering::Relaxed;
            counts::LOCKS.fetch_add(1, Relaxed);
            crate::trial_counts::BLOB_LOCKS.add(1);
            match self.entries.try_lock() {
                Ok(guard) => return guard,
                Err(TryLockError::Poisoned(error)) => return error.into_inner(),
                Err(TryLockError::WouldBlock) => {
                    counts::BUSY.fetch_add(1, Relaxed);
                    crate::trial_counts::BLOB_BUSY.add(1);
                }
            }
        }
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn query<T>(&self, name: &str, found: impl FnOnce(&Arc<[u8]>) -> T) -> Option<T> {
        #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
        if let Some(live) = &self.occupied
            && !live.load(std::sync::atomic::Ordering::Acquire)
        {
            #[cfg(feature = "diagnostics")]
            counts::EMPTY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::BLOB_EMPTY.add(1);
            return None;
        }
        let guard = self.lock();
        guard.as_ref()?.get(name).map(found)
    }

    // The caller has already reserved the bytes. Hold this lock through
    // the channel send so two replacements cannot reverse their order.
    pub(super) fn publish<T>(&self, name: &str, blob: &Arc<[u8]>, send: impl FnOnce() -> T) -> T {
        let mut guard = self.lock();
        #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
        if let Some(live) = &self.occupied {
            // Announce before insertion, while holding the same lock as
            // the last removal. A concurrent positive lookup takes it too.
            live.store(true, std::sync::atomic::Ordering::Release);
        }
        guard.get_or_insert_with(HashMap::new).insert(name.to_owned(), Arc::clone(blob));
        send()
    }

    pub(super) fn forget(&self, name: &str, blob: &Arc<[u8]>) {
        let mut guard = self.lock();
        if let Some(entries) = guard.as_mut()
            && entries.get(name).is_some_and(|entry| Arc::ptr_eq(entry, blob))
        {
            entries.remove(name);
            #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
            if entries.is_empty() && let Some(live) = &self.occupied {
                live.store(false, std::sync::atomic::Ordering::Release);
            }
        }
    }
}

#[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
mod stripes {
    use super::Queue;
    use super::super::hex_pair;

    const COUNT: usize = 128;
    #[repr(align(64))]
    struct Bucket(Queue);

    static TABLE: [Bucket; COUNT] = [const { Bucket(Queue::striped()) }; COUNT];

    pub(super) fn index(name: &str) -> usize {
        let bytes = name.as_bytes();
        let (Some(head), Some(tail)) = (bytes.first_chunk::<2>(), bytes.last_chunk::<2>()) else {
            return 0;
        };
        usize::from(hex_pair(head).unwrap_or(0) ^ hex_pair(tail).unwrap_or(0)) & (COUNT - 1)
    }

    pub(super) fn queue(name: &str) -> &'static Queue {
        &TABLE[index(name)].0
    }
}

pub(super) fn named(_name: &str) -> &'static Queue {
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    if super::reads::striped() {
        return stripes::queue(_name);
    }
    &super::QUEUED
}

#[cfg(all(feature = "compiler-trials", feature = "diagnostics", not(feature = "continuation")))]
mod counts {
    use std::sync::atomic::AtomicU64;
    pub(super) static EMPTY: AtomicU64 = AtomicU64::new(0);
    pub(super) static LOCKS: AtomicU64 = AtomicU64::new(0);
    pub(super) static BUSY: AtomicU64 = AtomicU64::new(0);
}

#[cfg(all(feature = "compiler-trials", feature = "diagnostics", not(feature = "continuation")))]
pub(super) fn report(checkpoint: &'static str) {
    use std::sync::atomic::Ordering::Relaxed;
    tracing::info!(
        checkpoint,
        empty_lookups = counts::EMPTY.load(Relaxed),
        locks = counts::LOCKS.load(Relaxed),
        busy = counts::BUSY.load(Relaxed),
        "pipeline blobs: pending map trial"
    );
}

#[cfg(all(test, feature = "compiler-trials", not(feature = "continuation")))]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering::Acquire;

    fn live(queue: &Queue) -> bool {
        queue.occupied.as_ref().unwrap().load(Acquire)
    }

    fn data(n: u8) -> Arc<[u8]> {
        Arc::from([n; 16])
    }

    #[test]
    fn routing_keeps_the_full_name_even_when_both_ends_collide() {
        for name in ["", "x", "00", "test-refused-queued-blob", "é12"] {
            assert!(stripes::index(name) < 128);
        }
        let mut totals = [0; 128];
        for a in 0..=255 {
            for b in 0..=255 {
                let name = format!("{a:02x}{:028x}{b:02x}", 0);
                totals[stripes::index(&name)] += 1;
            }
        }
        assert_eq!(totals, [512; 128]);
        let a = "01000000000000000000000000000001";
        let b = "02000000000000000000000000000002";
        assert!(std::ptr::eq(stripes::queue(a), stripes::queue(b)));
        assert!(!std::ptr::eq(stripes::queue(a), stripes::queue("01000000000000000000000000000002")));
        let q = Queue::striped();
        let (x, y) = (data(7), data(8));
        q.publish(a, &x, || ());
        q.publish(b, &y, || ());
        assert_eq!(q.query(a, |v| v[0]), Some(7));
        q.forget(a, &x);
        assert!(live(&q));
        assert!(q.query(a, Arc::clone).is_none());
        assert_eq!(q.query(b, |v| v[0]), Some(8));
        q.forget(b, &y);
        assert!(!live(&q));
    }

    #[test]
    fn stale_and_failed_sends_cannot_remove_a_newer_identical_payload() {
        for q in [Queue::new(), Queue::striped()] {
            let first = data(3);
            let second = data(3);
            assert_eq!(first, second);
            assert!(!Arc::ptr_eq(&first, &second));
            assert!(!q.publish("a", &first, || false));
            let held = q.query("a", Arc::clone).unwrap();
            q.publish("a", &second, || ());
            q.forget("a", &first);
            assert!(Arc::ptr_eq(&q.query("a", Arc::clone).unwrap(), &second));
            q.forget("a", &second);
            assert!(q.query("a", Arc::clone).is_none());
            assert!(Arc::ptr_eq(&held, &first));
        }
    }

    #[test]
    fn the_only_live_name_is_published_before_the_channel_send() {
        use std::sync::mpsc::channel;
        let q = Queue::striped();
        let blob = data(9);
        assert!(!live(&q));
        let (ready, observed) = channel();
        let (resume, waiting) = channel();
        std::thread::scope(|scope| {
            let queue = &q;
            let bytes = &blob;
            let sender = scope.spawn(move || queue.publish("key", bytes, || {
                ready.send(()).unwrap();
                waiting.recv().unwrap();
            }));
            observed.recv().unwrap();
            let published = live(&q);
            let locked = q.entries.try_lock().is_err();
            resume.send(()).unwrap();
            sender.join().unwrap();
            assert!(published && locked);
        });
        assert_eq!(q.query("key", |v| v[0]), Some(9));
        q.forget("key", &blob);
        assert!(!live(&q));
    }

    #[test]
    fn concurrent_replacements_follow_the_send_order_on_the_same_name() {
        use std::sync::mpsc::channel;
        for q in [Queue::new(), Queue::striped()] {
            let (tx, rx) = channel();
            std::thread::scope(|scope| {
                for thread in 0u8..4 {
                    let out = tx.clone();
                    let queue = &q;
                    scope.spawn(move || {
                        for n in 0u8..32 {
                            let bytes = data(thread * 32 + n);
                            queue.publish("shared", &bytes, || out.send(bytes.clone()).unwrap());
                        }
                    });
                }
            });
            drop(tx);
            let jobs: Vec<_> = rx.into_iter().collect();
            assert_eq!(jobs.len(), 128);
            let last = jobs.last().unwrap();
            for job in &jobs {
                assert!(Arc::ptr_eq(&q.query("shared", Arc::clone).unwrap(), last));
                q.forget("shared", job);
            }
            assert!(q.query("shared", Arc::clone).is_none());
        }
    }

    #[test]
    fn independent_names_can_publish_while_the_first_send_is_held() {
        let a = Queue::striped();
        let b = Queue::striped();
        let x = data(17);
        let y = data(29);
        a.publish("one", &x, || {
            b.publish("two", &y, || ());
            assert_eq!(b.query("two", |v| v[0]), Some(29));
            b.forget("two", &y);
            assert!(!live(&b));
        });
        assert!(live(&a));
        assert_eq!(a.query("one", |v| v[0]), Some(17));
        a.forget("one", &x);
        assert!(!live(&a));
    }
}
