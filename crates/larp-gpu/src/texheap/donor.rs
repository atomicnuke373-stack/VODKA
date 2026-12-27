//! Private 7 GiB memory comparison. Observe home-pool misses or authorize
//! one no-growth placement attempt. No card query or ownership change here.
use super::{ALLOCATOR, BLOCK_COMPACT, D3D12_RESOURCE_DESC, HRESULT, c_void};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

unsafe extern "C" {
    pub(super) fn larp_d3d12ma_texture_donor(
        heaps: *mut c_void,
        device: *mut c_void,
        desc: *const D3D12_RESOURCE_DESC,
        state: i32,
        exchange: i32,
        texture: *mut *mut c_void,
        bytes: *mut u64,
        how: *mut u32,
        saved: *mut u64,
        observation: *mut u32,
    ) -> HRESULT;
    #[cfg(test)]
    fn larp_d3d12ma_donor_selfcheck() -> u32;
}

fn eligible(mode: Option<bool>, block: u64, requested: u64, guards: [bool; 4]) -> Option<bool> {
    mode.filter(|_| block == BLOCK_COMPACT && requested == 7 << 30 && guards == [true; 4])
}

#[inline]
pub(super) fn admitted(block: u64) -> Option<bool> {
    let mode = crate::joint::texture_donor()?;
    eligible(
        Some(mode),
        block,
        crate::cardmem::effective_budget(u64::MAX),
        [
            crate::cardmem::budget_trial::observing(),
            crate::cardmem::budget_trial::simulating(),
            crate::dlss::survey_native_now(),
            crate::cardmem::budget_trial::donor_target(),
        ],
    )
}

// All counters describe completed calls only. misses = home pool by index
// BEFORE its stock growth retry. results follows donor25::Result exactly.
// A provisional range isn't an installed texture until the shim returns
// success with its COM Piece attached. A cumulative allocation size is
// neither a residency reading nor an estimate of peak savings.
#[derive(Default)]
struct Book {
    started: AtomicU64,
    finished: AtomicU64,
    misses: [AtomicU64; 5],
    results: [AtomicU64; 12],
    retry: AtomicU64,
    eligible_bytes: AtomicU64,
    installed: AtomicU64,
    installed_bytes: AtomicU64,
    failed: AtomicU64,
    bad: AtomicU64,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Snapshot {
    calls: u64,
    misses: [u64; 5],
    results: [u64; 12],
    retry: u64,
    eligible_bytes: u64,
    installed: u64,
    installed_bytes: u64,
    failed: u64,
    bad: u64,
}

impl Book {
    fn publish(&self, exchange: bool, [home, outcome]: [u32; 2], how: u32, bytes: u64, ok: bool) {
        self.started.fetch_add(1, SeqCst);
        let invalid = home > 5
            || outcome > 11
            || (outcome != 0 && home != 1)
            || (outcome == 1 && exchange)
            || (outcome >= 3 && !exchange)
            || (outcome == 8 && ok)
            || (outcome != 0 && (!(131_073..=1_048_576).contains(&bytes) || bytes % 65_536 != 0))
            || (ok
                && (!matches!(how, 0 | 1 | 2 | 4 | 5)
                    || (home != 0 && ((how & 4 != 0) != (home == 3)))
                    || (how & 3 == 1) != (home != 0 && outcome != 7)
                    || (outcome == 7 && how != 0)));
        if invalid {
            self.bad.fetch_add(1, SeqCst);
        } else if home != 0 {
            self.misses[home as usize - 1].fetch_add(1, SeqCst);
            self.results[outcome as usize].fetch_add(1, SeqCst);
            if outcome != 0 {
                self.eligible_bytes.fetch_add(bytes, SeqCst);
            }
            if ok && how & 3 == 1 {
                self.retry.fetch_add(1, SeqCst);
            }
            if ok && outcome == 7 {
                self.installed.fetch_add(1, SeqCst);
                self.installed_bytes.fetch_add(bytes, SeqCst);
            }
        }
        if !ok {
            self.failed.fetch_add(1, SeqCst);
        }
        self.finished.fetch_add(1, SeqCst);
    }

    fn snapshot(&self) -> Option<Snapshot> {
        for _ in 0..3 {
            let calls = self.finished.load(SeqCst);
            let value = Snapshot {
                calls,
                misses: self.misses.each_ref().map(|n| n.load(SeqCst)),
                results: self.results.each_ref().map(|n| n.load(SeqCst)),
                retry: self.retry.load(SeqCst),
                eligible_bytes: self.eligible_bytes.load(SeqCst),
                installed: self.installed.load(SeqCst),
                installed_bytes: self.installed_bytes.load(SeqCst),
                failed: self.failed.load(SeqCst),
                bad: self.bad.load(SeqCst),
            };
            if self.started.load(SeqCst) == calls {
                return Some(value);
            }
        }
        None
    }
}

static BOOK: std::sync::LazyLock<Book> = std::sync::LazyLock::new(Book::default);

pub(super) fn record(exchange: bool, observation: [u32; 2], how: u32, bytes: u64, ok: bool) {
    BOOK.publish(exchange, observation, how, bytes, ok);
}

// Current allocator blocks include retained empty blocks. Each pool is
// sampled under its own existing statistics lock. This isn't an atomic
// cross-pool snapshot or a local-residency/peak measurement.
fn pools() -> Option<([u64; 5], [u64; 5])> {
    let Some(a) = ALLOCATOR.get().and_then(Option::as_ref) else {
        return Some(([0; 5], [0; 5]));
    };
    let (mut count, mut pooled) = (0, 0);
    let mut pairs = super::PoolBytes::default();
    // SAFETY: the allocator stays alive, and the shim writes five pairs.
    unsafe {
        super::larp_d3d12ma_blocks(a.raw, &mut count, &mut pooled, pairs.as_mut_ptr());
    }
    let blocks = pairs.map(|v| v[0]);
    let taken = pairs.map(|v| v[1]);
    let sum = blocks.iter().try_fold(0u64, |a, b| a.checked_add(*b))?;
    (pooled == sum && pairs.iter().all(|v| v[0] >= v[1])).then_some((blocks, taken))
}

pub(crate) fn report(frame: u64, safe: bool) {
    let Some(exchange) = crate::joint::texture_donor() else {
        return;
    };
    let block = ALLOCATOR
        .get()
        .and_then(Option::as_ref)
        .map_or(0, |a| a.block);
    let active = safe && admitted(block) == Some(exchange);
    let Some(v) = BOOK.snapshot() else {
        tracing::info!(frame, "texture donor v1 busy");
        return;
    };
    let Some((blocks, taken)) = pools() else {
        tracing::info!(frame, "texture donor v1 invalid pools");
        return;
    };
    let Snapshot {
        calls,
        misses,
        results,
        retry,
        eligible_bytes,
        installed,
        installed_bytes,
        failed,
        bad,
    } = v;
    tracing::info!(
        frame,
        exchange,
        active,
        block,
        calls,
        ?misses,
        ?results,
        retry,
        eligible_bytes,
        installed,
        installed_bytes,
        failed,
        bad,
        ?blocks,
        ?taken,
        "texture donor v1"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn texture_donor_respects_confirmation_block_and_revocation() {
        let run = |mode, block, cap, guards| eligible(mode, block, cap, guards);
        let good = [true; 4];
        let seven = 7 << 30;
        for mode in [None, Some(false), Some(true)] {
            assert_eq!(run(mode, BLOCK_COMPACT, seven, good), mode);
            for i in 0..4 {
                let mut broken = good;
                broken[i] = false;
                assert_eq!(run(mode, BLOCK_COMPACT, seven, broken), None);
            }
            for cap in [0, seven - 1, seven + 1, 8 << 30, u64::MAX] {
                assert_eq!(run(mode, BLOCK_COMPACT, cap, good), None);
            }
            assert_eq!(run(mode, 16 << 20, seven, good), None);
            assert_eq!(run(mode, 64 << 20, seven, good), None);
        }
    }
    #[test]
    fn texture_donor_rejects_even_reserved_frame_generation_headroom() {
        use crate::cardmem::{TEST_GENERATED_EACH, budget_trial::donor_target};
        let saved = TEST_GENERATED_EACH.replace(Some(0));
        let zero = donor_target();
        TEST_GENERATED_EACH.set(Some(1));
        let one = donor_target();
        TEST_GENERATED_EACH.set(Some(4));
        let four = donor_target();
        TEST_GENERATED_EACH.set(saved);
        assert_eq!((zero, one, four), (true, false, false));
    }
    #[test]
    fn texture_donor_credits_only_final_success_and_reports_gaps() {
        let b = Book::default();
        let size = 512 << 10;
        b.publish(true, [1, 7], 0, size, true);
        b.publish(true, [1, 7], 0, size, false);
        b.publish(true, [1, 3], 1, size, true);
        b.publish(true, [4, 0], 1, 2 << 20, true);
        b.publish(true, [3, 0], 5, 4096, true);
        b.publish(true, [1, 8], 0, size, false);
        for why in 9..=11 {
            b.publish(true, [1, why], 1, size, true);
        }
        assert_eq!(
            b.snapshot(),
            Some(Snapshot {
                calls: 9,
                misses: [7, 0, 1, 1, 0],
                results: [2, 0, 0, 1, 0, 0, 0, 2, 1, 1, 1, 1],
                retry: 6,
                eligible_bytes: 7 * size,
                installed: 1,
                installed_bytes: size,
                failed: 2,
                bad: 0,
            })
        );
        for (mode, obs, how) in [
            (false, [1, 7], 0),
            (true, [0, 3], 1),
            (true, [2, 7], 0),
            (true, [1, 7], 1),
            (true, [1, 999], 0),
            (true, [13, 0], 0),
            (true, [1, 1], 1),
            (true, [3, 0], 1),
            (true, [1, 0], 5),
            (true, [0, 0], 5),
        ] {
            b.publish(mode, obs, how, size, true);
        }
        assert_eq!(b.snapshot().unwrap().bad, 10);
        b.started.fetch_add(1, SeqCst);
        assert_eq!(b.snapshot(), None);
        let ctrl = Book::default();
        ctrl.publish(false, [1, 1], 1, size, true);
        let summary = ctrl.snapshot().unwrap();
        assert_eq!(
            (
                summary.bad,
                summary.results[1],
                summary.retry,
                summary.installed
            ),
            (0, 1, 1, 0)
        );
    }
    #[test]
    fn texture_donor_native_probe_branches_without_a_device() {
        // SAFETY: synthetic stack objects, no D3D device or allocator.
        assert_eq!(unsafe { larp_d3d12ma_donor_selfcheck() }, 0);
    }
}
