//! Isolate unrelated first uses within each of the original lock stripes.
//! One process-wide choice covers every live object and worker. The base
//! stripe and publication flag retain their original meanings.

use super::{FIRST_BIND_LOCKS, FIRST_BIND_STRIPES, first_bind_stripe};
use std::sync::{Mutex, OnceLock};

const LANES: usize = 64;
const _: () = assert!(FIRST_BIND_STRIPES == 64 && LANES == 64);
static WIDE: [Mutex<()>; FIRST_BIND_STRIPES * LANES] =
    [const { Mutex::new(()) }; FIRST_BIND_STRIPES * LANES];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Original,
    Handoff,
    Wide,
}

fn select(raw: Option<&str>, allowed: impl FnOnce() -> bool) -> Choice {
    match raw {
        Some("1") => Choice::Handoff,
        Some("wide") if allowed() => Choice::Wide,
        _ => Choice::Original,
    }
}

fn allowed() -> bool {
    cfg!(target_os = "windows")
        && !crate::host::on_wine()
        && std::env::var("LARP_NO_MODS").as_deref() == Ok("1")
        && std::env::var("LARP_RT").as_deref() == Ok("hardware")
        && !crate::joint::active()
        && std::env::var_os("VODKA_TEST_JOINT").is_none()
}

// The original index drops four address bits. A second multiplicative
// index keeps bit 3 and uses a different multiplier so a repeating stride
// in the first sequence need not repeat in the second. No alignment
// assumption is required for correctness. Collisions just share a lock.
fn index(key: usize) -> usize {
    let mixed = (key as u64 >> 3).wrapping_mul(0xD1B5_4A32_D192_ED03);
    first_bind_stripe(key) * LANES + (mixed >> 58) as usize
}

fn resolve(mode: Choice, key: usize) -> (&'static Mutex<()>, bool) {
    match mode {
        Choice::Original => (&FIRST_BIND_LOCKS[first_bind_stripe(key)], false),
        Choice::Handoff => (&FIRST_BIND_LOCKS[first_bind_stripe(key)], true),
        Choice::Wide => (&WIDE[index(key)], true),
    }
}

pub(super) fn turn(key: usize) -> (&'static Mutex<()>, bool, usize) {
    static MODE: OnceLock<Choice> = OnceLock::new();
    let mode = MODE.get_or_init(|| {
        select(std::env::var("LARP_PSO_BIND_HANDOFF").ok().as_deref(), allowed)
    });
    let (lock, handoff) = resolve(*mode, key);
    let stripes = if *mode == Choice::Wide { WIDE.len() } else { FIRST_BIND_LOCKS.len() };
    (lock, handoff, stripes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::FirstBind;

    #[test]
    fn explicit_wide_only_and_ordinary_control_identity() {
        for value in [None, Some(""), Some("0"), Some("Wide"), Some("wide ")] {
            assert_eq!(select(value, || unreachable!()), Choice::Original);
        }
        assert_eq!(select(Some("1"), || unreachable!()), Choice::Handoff);
        assert_eq!(select(Some("wide"), || false), Choice::Original);
        assert_eq!(select(Some("wide"), || true), Choice::Wide);
        for key in [0usize, 7, 8, 16, 512, usize::MAX] {
            let original = &FIRST_BIND_LOCKS[first_bind_stripe(key)];
            for (choice, handoff) in [(Choice::Original, false), (Choice::Handoff, true)] {
                let (lock, release) = resolve(choice, key);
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
                    let (lock, handoff) = resolve(Choice::Wide, key);
                    assert!(handoff && std::ptr::eq(lock, &WIDE[at]));
                    assert!(std::ptr::eq(lock, resolve(Choice::Wide, key).0));
                }
            }
        }
        assert!(occupied.into_iter().filter(|&value| value).count() > WIDE.len() / 2);
        assert_ne!(index(0x1000), index(0x1008));
    }

    #[test]
    fn collision_and_same_object_wait_for_publication() {
        use std::sync::mpsc::{channel, sync_channel};
        use std::time::Duration;
        let key = 0x12_3000;
        let neighbour = key + 8;
        let collision = (1..=1_000_000).map(|i| key + 16 * i)
            .find(|&k| index(k) == index(key)).expect("second address in the same lane");
        let (lock, handoff) = resolve(Choice::Wide, key);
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
