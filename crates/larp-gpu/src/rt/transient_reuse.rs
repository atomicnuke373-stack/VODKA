//! RT-only variation on the existing spare pools. No waiting, new
//! allocations or reads of a driver object while the pool lock is held.

use std::sync::{OnceLock, atomic::{AtomicBool, Ordering}};

use super::{TransientKind, TransientSpares};

const PAGE: u64 = 64 << 10;
const EXTRA: u64 = 512 << 10;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Mode {
    pub(super) sample: bool,
    pub(super) empty: bool,
    borrow: bool,
}

fn choose(value: &str, windows: bool, hardware: bool, unmodified: bool, mixed: bool) -> Mode {
    if !windows || !hardware || !unmodified || mixed {
        return Mode::default();
    }
    Mode {
        sample: matches!(value, "sample" | "locks" | "combined"),
        empty: matches!(value, "empty" | "locks" | "combined"),
        borrow: matches!(value, "borrow" | "combined"),
    }
}

pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let Ok(value) = crate::trial_env::var("LARP_RT_TRANSIENT_POOL") else { return Mode::default() };
        choose(
            &value,
            cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
            std::env::var("LARP_RT").as_deref() == Ok("hardware"),
            std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
            crate::joint::active() || ["VODKA_TEST_JOINT", "VODKA_TEST_RT_DECODE_PACK", "VODKA_TEST_RT_DECODE_COUNTS"]
                .iter().any(|k| std::env::var_os(k).is_some()),
        )
    })
}

// Start unknown. Only a real detach of all three kinds certifies empty.
// Before any subsequent insertion, invalidate under that very same lock.
static EMPTY: AtomicBool = AtomicBool::new(false);

impl Mode {
    pub(super) fn hint(self) -> Option<&'static AtomicBool> {
        self.empty.then_some(&EMPTY)
    }
}

// One outstanding oversized loan per kind, even across an empty-pool
// drain. Ownership follows the list hold, including cancellation and
// replay. A failed attempt leaves the spare in the pool.
static BUSY: [AtomicBool; 3] = [const { AtomicBool::new(false) }; 3];

pub(super) struct Loan<'a>(&'a AtomicBool);

impl Drop for Loan<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl<'a> Loan<'a> {
    fn claim(flag: &'a AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).ok()?;
        Some(Self(flag))
    }
}

// A capacity match is a signal about demand, never a lifetime proof.
// Eight alternating misses and rejected returns of the same placed size
// must precede a loan. A second take or an unrelated return breaks the run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Ready,
    Asked,
    Out,
}

pub(super) struct History {
    cap: u64,
    refusals: u8,
    phase: Phase,
    lent: u64,
    priority: u64,
    remaining: u8,
}

impl History {
    pub(super) const fn new() -> Self {
        Self { cap: 0, refusals: 0, phase: Phase::Ready, lent: 0, priority: 0, remaining: 0 }
    }

    fn reset_run(&mut self) {
        self.cap = 0;
        self.refusals = 0;
        self.phase = Phase::Ready;
    }

    // A loan can come back while larger jobs are still using other
    // spares. Had the caller allocated its requested size, that smaller
    // return could now have stayed and prevented the next run of misses.
    // Leave room for one such return when both would fit. The slot holds
    // no backing, expires after two full rounds and dies on every drain.
    fn protect(&mut self, cap: u64, loan: bool, slots: usize, available: u64) -> bool {
        if self.priority != 0 {
            if self.priority == cap || self.remaining == 0 {
                self.priority = 0;
            } else {
                self.remaining -= 1;
            }
        }
        if loan {
            let wanted = std::mem::take(&mut self.lent);
            if wanted != 0 && self.phase != Phase::Out && slots >= 2
                && cap.saturating_add(wanted) <= available
            {
                self.priority = wanted;
                self.remaining = 64;
                #[cfg(feature = "diagnostics")]
                crate::trial_counts::RTP_RESERVED.add(1);
            }
        }
        self.priority != 0 && (slots < 2 || cap.saturating_add(self.priority) > available)
    }

    fn ask(&mut self, cap: u64, blocked: bool) -> bool {
        if self.cap != cap || self.phase != Phase::Ready || !blocked {
            self.reset_run();
        }
        if !blocked {
            return false;
        }
        self.cap = cap;
        self.phase = Phase::Asked;
        self.priority == 0 && self.refusals >= 8
    }

    fn finish(&mut self, cap: u64, loan: bool, refused: bool) {
        if loan && self.phase == Phase::Out && !refused {
            self.phase = Phase::Ready;
        } else if !loan && self.phase == Phase::Asked && cap == self.cap && refused {
            self.phase = Phase::Ready;
            self.refusals = self.refusals.saturating_add(1);
        } else {
            self.reset_run();
        }
    }
}

fn duplicate<T>(buffers: &[(u64, T)], need: u64, cap: u64, limit: u64) -> Option<usize> {
    // Preserve an equal-sized spare and prefer the smallest eligible
    // capacity. Bound both heap share and absolute overhang.
    let floor = need.saturating_mul(4).max(256 << 10);
    let bound = (limit / 4).min(cap.saturating_add(EXTRA));
    if floor >= bound {
        return None;
    }
    let mut first = None;
    let mut smallest = u64::MAX;
    let mut repeated = false;
    for (i, (width, _)) in buffers.iter().enumerate() {
        if *width <= floor || *width > bound {
            continue;
        }
        if *width < smallest {
            smallest = *width;
            first = Some(i);
            repeated = false;
        } else if *width == smallest {
            repeated = true;
        }
    }
    first.filter(|_| repeated)
}

fn select<'a, T>(
    pool: &mut TransientSpares<T>, need: u64, limit: u64, gate: &'a AtomicBool, borrow: bool,
) -> (Option<(u64, T)>, Option<Loan<'a>>) {
    let ordinary = pool.take(need);
    if !borrow {
        return (ordinary, None);
    }
    if ordinary.is_some() {
        pool.history.reset_run();
        return (ordinary, None);
    }
    let cap = need.next_multiple_of(PAGE);
    let blocked = !pool.room(cap, limit);
    if !pool.history.ask(cap, blocked) {
        return (None, None);
    }
    #[cfg(feature = "diagnostics")]
    crate::trial_counts::RTP_ELIGIBLE.add(1);
    let Some(i) = duplicate(&pool.buffers, need, cap, limit) else { return (None, None) };
    if cap.saturating_mul(u64::from(pool.history.refusals)) < pool.buffers[i].0 {
        return (None, None);
    }
    let Some(loan) = Loan::claim(gate) else { return (None, None) };
    pool.history.phase = Phase::Out;
    pool.history.lent = cap;
    let spare = pool.remove(i);
    #[cfg(feature = "diagnostics")]
    {
        crate::trial_counts::RTP_LOAN.add(1);
        crate::trial_counts::RTP_EXTRA_BYTES.add(spare.0 - cap);
    }
    (Some(spare), Some(loan))
}

pub(super) fn take<T>(
    pool: &mut TransientSpares<T>, kind: TransientKind, need: u64, limit: u64, policy: Mode,
) -> (Option<(u64, T)>, Option<Loan<'static>>) {
    let result = select(pool, need, limit, &BUSY[kind as usize], policy.borrow);
    #[cfg(feature = "diagnostics")]
    if result.0.is_none() {
        crate::trial_counts::RTP_MISS.add(1);
        crate::trial_counts::RTP_MISS_BYTES.add(need.next_multiple_of(PAGE));
    } else if result.1.is_none() {
        crate::trial_counts::RTP_FIT.add(1);
    }
    result
}

fn offer<T>(
    pool: &mut TransientSpares<T>, cap: u64, buffer: T, limit: u64,
    loan: bool, borrow: bool, hint: Option<&AtomicBool>,
) -> Option<T> {
    if let Some(flag) = hint {
        flag.store(false, Ordering::Release);
    }
    let protect = borrow && pool.history.protect(
        cap, loan, 32 - pool.buffers.len(), limit.saturating_sub(pool.bytes),
    );
    let excess = if protect {
        #[cfg(feature = "diagnostics")]
        if pool.room(cap, limit) {
            crate::trial_counts::RTP_YIELD.add(1);
        }
        Some(buffer)
    } else {
        pool.put(cap, buffer, limit)
    };
    if borrow {
        pool.history.finish(cap, loan, excess.is_some());
    }
    #[cfg(feature = "diagnostics")]
    if excess.is_some() {
        crate::trial_counts::RTP_REFUSED.add(1);
    }
    excess
}

pub(super) fn put<T>(
    pool: &mut TransientSpares<T>, cap: u64, buffer: T, limit: u64, loan: bool, policy: Mode,
) -> Option<T> {
    offer(pool, cap, buffer, limit, loan, policy.borrow, policy.hint())
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{TransientPools, drain_transients};
    use std::sync::Mutex;

    const MIB: u64 = 1 << 20;
    const LIMIT: u64 = 16 * MIB;
    const WIDE: u64 = MIB / 2;

    #[test]
    fn require_exact_selection_and_unmodified_native_hardware() {
        let pick = |s| choose(s, true, true, true, false);
        let all = Mode { empty: true, sample: true, borrow: true };
        assert_eq!(pick("combined"), all);
        assert_eq!(pick("locks"), Mode { borrow: false, ..all });
        for (s, empty, sample, borrow) in [
            ("sample", false, true, false), ("empty", true, false, false), ("borrow", false, false, true),
        ] {
            assert_eq!(pick(s), Mode { empty, sample, borrow });
        }
        for s in ["", "on", "1", "Combined", "locks ", " 0", "off", "false", "no"] {
            assert_eq!(pick(s), Mode::default());
        }
        for i in 0..15 {
            assert_eq!(
                choose("combined", i & 1 != 0, i & 2 != 0, i & 4 != 0, i & 8 == 0),
                Mode::default(),
            );
        }
    }

    fn pool() -> TransientSpares<u32> {
        let mut pool = TransientSpares::new();
        for i in 0..32 {
            assert_eq!(pool.put(WIDE, i, LIMIT), None);
        }
        pool
    }

    fn refuse(p: &mut TransientSpares<u32>, gate: &AtomicBool, rounds: usize) {
        for _ in 0..rounds {
            let (hit, ticket) = select(p, PAGE, LIMIT, gate, true);
            assert!(hit.is_none() && ticket.is_none());
            assert_eq!(offer(p, PAGE, 90, LIMIT, false, true, None), Some(90));
        }
    }

    #[test]
    fn only_matching_refusals_can_lend_and_backing_returns_at_full_size() {
        let gate = AtomicBool::new(false);
        let mut p = pool();
        refuse(&mut p, &gate, 8);
        for i in 0..64 {
            let (hit, loan) = select(&mut p, PAGE, LIMIT, &gate, true);
            let (width, id) = hit.unwrap();
            assert_eq!(width, WIDE);
            if i == 0 {
                assert_eq!(id, 0, "first on a tie");
            }
            assert!(loan.is_some() && gate.load(Ordering::Acquire));
            assert_eq!(p.bytes, LIMIT - WIDE);
            assert_eq!(offer(&mut p, width, id, LIMIT, true, true, None), None);
            assert_eq!(p.bytes, LIMIT);
            drop(loan);
            assert!(!gate.load(Ordering::Acquire));
        }
        let mut ids = p.buffers.into_iter().map(|(_, id)| id).collect::<Vec<_>>();
        ids.sort_unstable();
        assert_eq!(ids, (0..32).collect::<Vec<_>>());
    }

    #[test]
    fn an_overlap_or_changed_request_breaks_the_sequence_and_a_real_fit_wins() {
        let gate = AtomicBool::new(false);
        let mut p = pool();
        refuse(&mut p, &gate, 7);
        assert!(select(&mut p, PAGE, LIMIT, &gate, true).0.is_none());
        refuse(&mut p, &gate, 8);
        // The placed request must change, but remain below the ordinary
        // four-times fit. Exactly two pages already fit WIDE directly.
        let (miss, ticket) = select(&mut p, PAGE + 1, LIMIT, &gate, true);
        assert!(miss.is_none() && ticket.is_none());
        assert_eq!(p.history.cap, 2 * PAGE);
        assert_eq!(p.history.refusals, 0);
        let mut boundary = pool();
        let (fit, ticket) = select(&mut boundary, 2 * PAGE, LIMIT, &gate, true);
        assert_eq!(fit, Some((WIDE, 0)));
        assert!(ticket.is_none() && !gate.load(Ordering::Acquire));
        assert_eq!(offer(&mut boundary, WIDE, 0, LIMIT, false, true, None), None);
        refuse(&mut p, &gate, 8);
        let (item, ticket) = select(&mut p, MIB / 2, LIMIT, &gate, true);
        assert_eq!(item, Some((WIDE, 0)));
        assert!(ticket.is_none());
        assert_eq!(offer(&mut p, WIDE, 0, LIMIT, false, true, None), None);
        refuse(&mut p, &gate, 8);
        assert!(select(&mut p, PAGE, LIMIT, &gate, false).0.is_none());
        let mut space = pool();
        space.remove(0);
        assert!(!space.history.ask(PAGE, false));
        assert!(select(&mut space, PAGE, LIMIT, &gate, true).0.is_none());
        assert_eq!(offer(&mut space, PAGE, 55, LIMIT, false, true, None), None);
        assert_eq!(select(&mut space, PAGE, LIMIT, &gate, true).0, Some((PAGE, 55)));
    }

    #[test]
    fn the_smallest_candidate_needs_a_duplicate_and_two_ceiling_checks() {
        let choose = |slots: &[u64], need: u64, limit: u64| {
            let pairs = slots.iter().map(|&n| (n * PAGE, ())).collect::<Vec<_>>();
            duplicate(&pairs, need, need.next_multiple_of(PAGE), limit)
        };
        assert_eq!(choose(&[4, 4], PAGE, LIMIT), None);
        assert_eq!(choose(&[9, 9, 5, 6, 5], PAGE, LIMIT), Some(2));
        assert_eq!(choose(&[9, 9, 5, 6], PAGE, LIMIT), None);
        assert_eq!(choose(&[9, 9], PAGE, LIMIT), Some(0));
        assert_eq!(choose(&[10, 10], PAGE, LIMIT), None);
        assert_eq!(choose(&[8, 8], PAGE, 32 * PAGE), Some(0));
        assert_eq!(choose(&[8, 8], PAGE, 31 * PAGE), None);
        assert_eq!(choose(&[10, 10], 2 * PAGE, LIMIT), Some(0));
        assert_eq!(choose(&[25, 25], 6 * PAGE, LIMIT), None);
        assert_eq!(choose(&[5, 5], 256, 64 * MIB), Some(0));
    }

    #[test]
    fn overlap_keeps_room_for_a_small_return_without_allocating_it() {
        let mut p = pool();
        let gate = AtomicBool::new(false);
        refuse(&mut p, &gate, 8);
        let (held, loan) = select(&mut p, PAGE, LIMIT, &gate, true);
        let (other, _) = select(&mut p, WIDE, LIMIT, &gate, true);
        let (width, id) = held.unwrap();
        assert_eq!(offer(&mut p, width, id, LIMIT, true, true, None), None);
        drop(loan);
        assert_eq!((p.history.priority, p.bytes, p.buffers.len()), (PAGE, 31 * WIDE, 31));
        let (width, id) = other.unwrap();
        assert_eq!(offer(&mut p, width, id, LIMIT, false, true, None), Some(id));
        assert_eq!(offer(&mut p, PAGE, 100, LIMIT, false, true, None), None);
        assert_eq!((p.history.priority, p.bytes), (0, 31 * WIDE + PAGE));
        assert_eq!(select(&mut p, PAGE, LIMIT, &gate, true).0, Some((PAGE, 100)));
    }

    #[test]
    fn short_bursts_cannot_trigger_loans_and_unused_priority_expires() {
        let gate = AtomicBool::new(false);
        let mut p = pool();
        refuse(&mut p, &gate, 7);
        assert!(select(&mut p, PAGE, LIMIT, &gate, true).0.is_none());
        let mut h = History::new();
        h.lent = PAGE;
        assert!(!h.protect(WIDE, true, 2, WIDE + PAGE));
        for _ in 0..64 {
            assert!(h.protect(WIDE, false, 1, WIDE));
        }
        assert!(!h.protect(WIDE, false, 1, WIDE));
        assert_eq!(h.priority, 0);
        assert!(!h.protect(WIDE, true, 2, WIDE + PAGE));
        assert_eq!(h.priority, 0, "a pre-drain loan cannot reserve a new slot");
        h.lent = PAGE;
        assert!(!h.protect(WIDE, true, 1, LIMIT));
        assert_eq!(h.priority, 0);
        h.lent = PAGE;
        assert!(!h.protect(WIDE, true, 2, WIDE + PAGE - 1));
        assert_eq!(h.priority, 0);
    }

    #[test]
    fn one_loan_survives_a_drain_and_prevents_a_second_loan() {
        let gate = AtomicBool::new(false);
        let hint = AtomicBool::new(false);
        let mut p = pool();
        refuse(&mut p, &gate, 8);
        let (held, ticket) = select(&mut p, PAGE, LIMIT, &gate, true);
        assert_eq!(held, Some((WIDE, 0)));
        let pools = Mutex::new([p, TransientSpares::new(), TransientSpares::new()]);
        let mut released = 0;
        drain_transients(&pools, 0, Some(&hint), |spares, bytes| {
            assert_eq!(bytes, 31 * WIDE);
            released += spares.len();
        });
        assert_eq!(released, 31);
        let mut other = pool();
        refuse(&mut other, &gate, 9);
        drop(ticket);
        assert!(select(&mut other, PAGE, LIMIT, &gate, true).1.is_some());
        assert!(!gate.load(Ordering::Acquire));
    }

    #[test]
    fn reinsertion_during_release_invalidates_the_hint_before_unlock() {
        let hint = AtomicBool::new(false);
        let pools: Mutex<TransientPools<u32>> = Mutex::new([pool(), pool(), pool()]);
        let mut batches = 0;
        drain_transients(&pools, 0, Some(&hint), |group, bytes| {
            assert_eq!((group.len(), bytes), (32, LIMIT));
            if batches == 0 {
                assert!(hint.load(Ordering::Acquire));
                let mut guard = pools.try_lock().unwrap();
                assert_eq!(offer(&mut guard[2], PAGE, 81, LIMIT, false, true, Some(&hint)), None);
                assert!(!hint.load(Ordering::Acquire));
            }
            batches += 1;
        });
        assert_eq!(batches, 3);
        drain_transients(&pools, 0, Some(&hint), |group, bytes| {
            assert_eq!(group, [(PAGE, 81)]);
            assert_eq!(bytes, PAGE);
            batches += 1;
        });
        assert_eq!(batches, 4);
        assert!(hint.load(Ordering::Acquire));
        drain_transients(&pools, 0, Some(&hint), |_, _| panic!("second release"));
    }

    #[test]
    fn concurrent_drains_and_returns_lose_no_buffers() {
        let hint = AtomicBool::new(false);
        let pools: Mutex<TransientPools<usize>> = Mutex::new([const { TransientSpares::new() }; 3]);
        let seen = Mutex::new(Vec::new());
        let drain = || drain_transients(&pools, 0, Some(&hint), |group, bytes| {
            assert_eq!(bytes, group.len() as u64 * PAGE);
            seen.lock().unwrap().extend(group.into_iter().map(|(_, id)| id));
        });
        std::thread::scope(|scope| {
            for offset in 0..3 {
                let (pools, seen, hint) = (&pools, &seen, &hint);
                scope.spawn(move || {
                    for i in 0..256 {
                        let mut guard = pools.lock().unwrap();
                        let result = offer(&mut guard[offset], PAGE, offset * 256 + i, LIMIT, false, true, Some(hint));
                        drop(guard);
                        if let Some(id) = result {
                            seen.lock().unwrap().push(id);
                        }
                    }
                });
            }
            for _ in 0..256 { drain(); }
        });
        drain();
        let mut ids = seen.into_inner().unwrap();
        ids.sort_unstable();
        assert_eq!(ids, (0..768).collect::<Vec<_>>());
        assert!(pools.lock().unwrap().iter().all(|p| p.bytes == 0 && p.buffers.is_empty()));
    }
}
