//! Isolate unrelated first uses within each of the original lock stripes.
//! One process-wide choice covers every live object and worker. The base
//! stripe and publication flag retain their original meanings.

use super::{FIRST_BIND_LOCKS, FIRST_BIND_STRIPES, first_bind_stripe};
use std::sync::{Mutex, OnceLock};

const LANES: usize = 64;
const _: () = assert!(FIRST_BIND_STRIPES == 64 && LANES == 64);
const WIDE: usize = FIRST_BIND_STRIPES * LANES;
const SPREAD: usize = WIDE * 16;
const _: () = assert!(WIDE == 4096 && SPREAD == 65536);
// All threads use one process-wide policy. Keep the first 4096 cells
// in their original order for the wide control. No heap allocation or
// migration of an active key is necessary.
static LOCKS: [Mutex<()>; SPREAD] = [const { Mutex::new(()) }; SPREAD];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Original,
    Handoff,
    Wide,
    Spread,
}

fn select(raw: Option<&str>, allowed: impl FnOnce() -> bool) -> Choice {
    match raw {
        Some("1") => Choice::Handoff,
        Some("wide") => if allowed() { Choice::Wide } else { Choice::Original },
        Some("spread") => if allowed() { Choice::Spread } else { Choice::Original },
        _ => Choice::Original,
    }
}

fn allowed() -> bool {
    cfg!(target_os = "windows")
        && !crate::vendor::runs_under_wine()
        && std::env::var("LARP_NO_MODS").as_deref() == Ok("1")
        && std::env::var("LARP_RT").as_deref() == Ok("hardware")
        && !crate::joint::active()
        && std::env::var_os("VODKA_TEST_JOINT").is_none()
}

// The original index drops four address bits. A second multiplicative
// index keeps bit 3 and uses a different multiplier so a repeating stride
// in the first sequence need not repeat in the second. No alignment
// assumption is required for correctness. Collisions just share a lock.
fn address(key: usize) -> (usize, usize) {
    let mixed = (key as u64 >> 3).wrapping_mul(0xD1B5_4A32_D192_ED03);
    let lane = first_bind_stripe(key) * LANES + (mixed >> 58) as usize;
    let page = ((mixed >> 54) & 15) as usize;
    (lane, page)
}

fn index(key: usize) -> usize {
    address(key).0
}

// The next four bits only separate keys which used the same wide
// lock. Space the sixteen alternatives by WIDE cells so they do not
// contend on a single cache line.
fn spread(key: usize) -> usize {
    let (lane, page) = address(key);
    lane + page * WIDE
}

fn resolve(mode: Choice, key: usize) -> (&'static Mutex<()>, bool, usize) {
    match mode {
        Choice::Original => (&FIRST_BIND_LOCKS[first_bind_stripe(key)], false, FIRST_BIND_STRIPES),
        Choice::Handoff => (&FIRST_BIND_LOCKS[first_bind_stripe(key)], true, FIRST_BIND_STRIPES),
        Choice::Wide => (&LOCKS[index(key)], true, WIDE),
        Choice::Spread => (&LOCKS[spread(key)], true, SPREAD),
    }
}

pub(super) fn turn(key: usize) -> (&'static Mutex<()>, bool, usize) {
    static MODE: OnceLock<Choice> = OnceLock::new();
    let mode = MODE.get_or_init(|| {
        select(crate::trial_env::var("LARP_PSO_BIND_HANDOFF").ok().as_deref(), allowed)
    });
    resolve(*mode, key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::FirstBind;

    #[test]
    fn explicit_wide_only_and_ordinary_control_identity() {
        for value in [None, Some(""), Some("0"), Some("Wide"), Some("wide "), Some("Spread"), Some("spread ")] {
            assert_eq!(select(value, || unreachable!()), Choice::Original);
        }
        assert_eq!(select(Some("1"), || unreachable!()), Choice::Handoff);
        assert_eq!(select(Some("wide"), || false), Choice::Original);
        assert_eq!(select(Some("wide"), || true), Choice::Wide);
        assert_eq!(select(Some("spread"), || false), Choice::Original);
        assert_eq!(select(Some("spread"), || true), Choice::Spread);
        for key in [0usize, 7, 8, 16, 512, usize::MAX] {
            let original = &FIRST_BIND_LOCKS[first_bind_stripe(key)];
            for (choice, handoff) in [(Choice::Original, false), (Choice::Handoff, true)] {
                let (lock, release, count) = resolve(choice, key);
                assert_eq!(count, FIRST_BIND_STRIPES);
                assert_eq!(handoff, release);
                assert!(std::ptr::eq(original, lock));
            }
        }
    }

    #[test]
    fn subdividing_never_combines_previously_independent_addresses() {
        let mut occupied = [false; FIRST_BIND_STRIPES * LANES];
        for start in [0, 0x1234_5018usize, usize::MAX - 7] {
            for stride in [8usize, 16, 64, 256, 4096, 1 << 20, 17711 * 16, 46368 * 16] {
                for n in 0..4096 {
                    let key = start.wrapping_add(stride.wrapping_mul(n));
                    let at = index(key);
                    occupied[at] = true;
                    assert_eq!(at / LANES, first_bind_stripe(key));
                    let (lock, handoff, count) = resolve(Choice::Wide, key);
                    assert_eq!(count, WIDE);
                    assert!(handoff && std::ptr::eq(lock, &LOCKS[at]));
                    assert!(std::ptr::eq(lock, resolve(Choice::Wide, key).0));
                }
            }
        }
        assert!(occupied.into_iter().filter(|&value| value).count() > WIDE / 2);
        assert_ne!(index(0x1000), index(0x1008));
    }

    #[test]
    fn spread_splits_existing_lanes_without_merging_distinct_locks() {
        let mut occupied = vec![false; SPREAD];
        for start in [0, 0x1234_5018usize, usize::MAX - 7] {
            for stride in [8usize, 16, 64, 256, 4096, 1 << 20, 17711 * 16, 46368 * 16] {
                for n in 0..4096 {
                    let key = start.wrapping_add(stride.wrapping_mul(n));
                    let at = spread(key);
                    occupied[at] = true;
                    assert_eq!(at % WIDE, index(key));
                    assert_eq!(at % WIDE / LANES, first_bind_stripe(key));
                    let (lock, handoff, count) = resolve(Choice::Spread, key);
                    assert!(handoff && std::ptr::eq(lock, &LOCKS[at]));
                    assert!(std::ptr::eq(lock, resolve(Choice::Spread, key).0));
                    assert_eq!(count, SPREAD);
                }
            }
        }
        assert!(occupied.into_iter().filter(|&value| value).count() > SPREAD / 2);
    }

    #[test]
    fn spread_keeps_the_same_object_protected_while_an_old_collision_can_bind() {
        use std::sync::mpsc::channel;
        use std::time::Duration;
        use super::super::BindWait;
        let key = 0x12_3000;
        let separated = 0x13_7f70;
        let shared = 0x1e_3210;
        assert_eq!(index(key), index(separated));
        assert_ne!(spread(key), spread(separated));
        assert_eq!(spread(key), spread(shared));
        let (lock, handoff, count) = resolve(Choice::Spread, key);
        assert!(std::ptr::eq(lock, resolve(Choice::Spread, shared).0));
        let (second, _, _) = resolve(Choice::Spread, separated);
        let first = FirstBind::default();
        let other = FirstBind::default();
        let mut wait = BindWait::default();
        std::thread::scope(|scope| {
            let held = lock.lock().unwrap_or_else(|e| e.into_inner());
            let (notify, busy) = channel();
            let obj = &first;
            let observation = &mut wait;
            let worker = scope.spawn(move || {
                let held = observation.acquire(lock, &obj.0, count, || notify.send(()).unwrap());
                obj.after_lock(held, handoff, || {
                    assert!(obj.done());
                    assert!(lock.try_lock().is_ok());
                });
            });
            busy.recv_timeout(Duration::from_secs(15)).unwrap();
            other.after_lock(second.try_lock().unwrap(), handoff, || {
                assert!(!first.done());
                assert!(lock.try_lock().is_err());
                assert!(second.try_lock().is_err());
            });
            assert!(other.done());
            first.after_lock(held, handoff, || assert!(!first.done()));
            worker.join().unwrap();
        });
        assert_eq!((wait.state, wait.stripes), ("busy_done", SPREAD));
        assert!(first.done());
    }

    #[test]
    fn collision_and_same_object_wait_for_publication() {
        use std::sync::mpsc::{channel, sync_channel};
        use std::time::Duration;
        let key = 0x12_3000;
        let neighbour = key + 8;
        let collision = (1..=1_000_000).map(|i| key + 16 * i)
            .find(|&k| index(k) == index(key)).expect("second address in the same lane");
        let (lock, handoff, _) = resolve(Choice::Wide, key);
        assert_eq!(first_bind_stripe(key), first_bind_stripe(neighbour));
        assert_ne!(index(key), index(neighbour));
        assert!(std::ptr::eq(lock, resolve(Choice::Wide, collision).0));

        let first = FirstBind::default();
        let other = FirstBind::default();
        std::thread::scope(|scope| {
            let (ready, started) = sync_channel(0);
            let (release, start_return) = channel::<()>();
            let first_ref = &first;
            let worker = scope.spawn(move || {
                let held = lock.lock().unwrap_or_else(|e| e.into_inner());
                first_ref.after_lock(held, handoff, || {
                    ready.send(()).unwrap();
                    start_return.recv_timeout(Duration::from_secs(15)).unwrap();
                });
            });
            started.recv_timeout(Duration::from_secs(15)).unwrap();
            assert!(!first.done());
            assert!(resolve(Choice::Wide, key).0.try_lock().is_err());
            assert!(resolve(Choice::Wide, collision).0.try_lock().is_err());
            assert!(resolve(Choice::Wide, neighbour).0.try_lock().is_ok());
            release.send(()).unwrap();
            worker.join().unwrap();
        });
        assert!(first.done());
        first.after_lock(lock.lock().unwrap(), handoff, || assert!(lock.try_lock().is_ok()));
        other.after_lock(lock.lock().unwrap(), handoff, || {
            assert!(!other.done());
            assert!(lock.try_lock().is_err());
        });
        assert!(other.done());
    }
}
