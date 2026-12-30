//! Promote a verified disk hit by moving the private payload vector
//! after a successful destination write. Keep the on-disk header, path
//! and any initialized tail outside the decoded working set.

use super::{MAX_RECORD_BYTES, Miss, Source, ZlibReclaim, pressure, reuse};
use std::collections::TryReserveError;

#[derive(Clone, Copy)]
pub(in crate::modules::dstorage) struct Plan {
    size: usize,
    minimum: usize,
    limit: usize,
}

impl Plan {
    fn select(miss: &Miss, minimum: Option<usize>, clear: bool) -> Option<Self> {
        let minimum = minimum?;
        let admission = miss.0?;
        let size = admission.key.size as usize;
        let limit = admission.limit;
        if !clear || !matches!(admission.key.source, Source::File { .. })
            || !(minimum..=MAX_RECORD_BYTES.min(limit)).contains(&size)
            || !admission.current()
        {
            return None;
        }
        Some(Self { size, minimum, limit })
    }

    pub(in crate::modules::dstorage) fn for_miss(miss: &Miss) -> Option<Self> {
        let minimum = reuse::mode().record_minimum()?;
        Self::select(
            miss, Some(minimum),
            !cfg!(feature = "continuation") && !larp_gpu::joint::active()
                && !super::prefetch::enabled() && pressure() == ZlibReclaim::Off,
        )
    }

    #[cfg(test)]
    pub(in crate::modules::dstorage) fn fixture(size: usize) -> Self {
        Self { size, minimum: 256 << 10, limit: MAX_RECORD_BYTES }
    }

    pub(in crate::modules::dstorage) fn prepare(self, len: usize) -> Option<Vec<u8>> {
        self.prepare_with(len, pressure(), super::take_record_spare, Vec::try_reserve_exact)
    }

    fn prepare_with(
        self, len: usize, policy: ZlibReclaim,
        take: impl FnOnce(usize, usize) -> Option<Vec<u8>>,
        reserve: impl FnOnce(&mut Vec<u8>, usize) -> Result<(), TryReserveError>,
    ) -> Option<Vec<u8>> {
        if policy != ZlibReclaim::Off || !(self.minimum..=self.size).contains(&len) {
            return None;
        }
        let mut bytes = take(self.size, self.limit).unwrap_or_default();
        // Use the original full destination charge even for a short
        // payload. An existing initialized prefix may come from eviction.
        if bytes.capacity() < self.size {
            let extra = self.size - bytes.len();
            reserve(&mut bytes, extra).ok()?;
        }
        if bytes.capacity() > self.limit {
            return None;
        }
        let warm = bytes.len().min(len);
        bytes.resize(len, 0);
        note_prepare(len, warm);
        Some(bytes)
    }
}

impl Miss {
    pub(in crate::modules::dstorage) fn remember_read(self, stored: super::super::store::Stored) {
        match stored.into_prepared() {
            Ok(data) => self.remember_prepared(data),
            Err(original) => self.remember_stored(original.bytes()),
        }
    }

    fn remember_prepared(self, data: Vec<u8>) {
        let Some(admission) = self.0 else { return };
        if admission.current() && pressure() == ZlibReclaim::Off
            && data.len() <= admission.key.size as usize && data.capacity() <= admission.limit
        {
            #[cfg(test)]
            LAST_MOVE.set(Some(data.as_ptr() as usize));
            note_handoff(data.len());
            admission.remember(data);
        }
    }
}

#[cfg(feature = "diagnostics")]
mod counts {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    pub(super) static ATTEMPTS: AtomicU64 = AtomicU64::new(0);
    pub(super) static INITIALIZED: AtomicU64 = AtomicU64::new(0);
    pub(super) static REUSED: AtomicU64 = AtomicU64::new(0);
    pub(super) static MOVED: AtomicU64 = AtomicU64::new(0);
    pub(super) static MOVED_BYTES: AtomicU64 = AtomicU64::new(0);
    pub(super) static RETRIED: AtomicU64 = AtomicU64::new(0);

    pub(super) fn report() {
        let attempts = ATTEMPTS.load(Relaxed);
        if attempts != 0 {
            tracing::info!(
                attempts, initialized_bytes = INITIALIZED.load(Relaxed), reused_bytes = REUSED.load(Relaxed),
                retries = RETRIED.load(Relaxed), moved = MOVED.load(Relaxed), moved_bytes = MOVED_BYTES.load(Relaxed),
                "dstorage: cumulative split store reads"
            );
        }
    }
}

fn note_prepare(_len: usize, _warm: usize) {
    #[cfg(feature = "diagnostics")]
    {
        use std::sync::atomic::Ordering::Relaxed;
        counts::ATTEMPTS.fetch_add(1, Relaxed);
        larp_gpu::trial_counts::RECORD_STARTED.add(1);
        counts::INITIALIZED.fetch_add((_len - _warm) as u64, Relaxed);
        larp_gpu::trial_counts::RECORD_INIT_BYTES.add((_len - _warm) as u64);
        counts::REUSED.fetch_add(_warm as u64, Relaxed);
        larp_gpu::trial_counts::RECORD_WARM_BYTES.add(_warm as u64);
    }
}

fn note_handoff(_len: usize) {
    #[cfg(feature = "diagnostics")]
    {
        use std::sync::atomic::Ordering::Relaxed;
        counts::MOVED.fetch_add(1, Relaxed);
        larp_gpu::trial_counts::RECORD_MOVED.add(1);
        counts::MOVED_BYTES.fetch_add(_len as u64, Relaxed);
        larp_gpu::trial_counts::RECORD_MOVED_BYTES.add(_len as u64);
    }
}

pub(in crate::modules::dstorage) fn retry() {
    #[cfg(feature = "diagnostics")]
    counts::RETRIED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    #[cfg(feature = "diagnostics")]
    larp_gpu::trial_counts::RECORD_RETRY.add(1);
}

#[cfg(feature = "diagnostics")]
pub(in crate::modules::dstorage) fn report() {
    counts::report();
}


#[cfg(test)]
thread_local! {
    pub(in crate::modules::dstorage) static LAST_MOVE: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Key, Spares};
    use reuse::Mode;

    fn file(size: usize) -> Miss {
        let source = Source::File { generation: 99, offset: 100, bytes: 128 };
        Miss::new(Key { source, size: size as u32 }, MAX_RECORD_BYTES)
    }

    #[test]
    fn records_require_an_admitted_file_miss_and_sufficient_budget() {
        for mode in [Mode::Off, Mode::Entries, Mode::Spares, Mode::Both, Mode::Scratch, Mode::Combined] {
            assert!(mode.record_minimum().is_none());
        }
        for (mode, minimum) in [
            (Mode::Records, 256 << 10), (Mode::RecordsLarge, 1 << 20), (Mode::CombinedRecords, 256 << 10),
        ] {
            let threshold = mode.record_minimum();
            assert_eq!(threshold, Some(minimum));
            assert!(Plan::select(&file(minimum), threshold, true).is_some());
            assert!(Plan::select(&file(minimum - 1), threshold, true).is_none());
            assert!(Plan::select(&file(MAX_RECORD_BYTES + 1), threshold, true).is_none());
            assert!(Plan::select(&file(minimum), threshold, false).is_none());
            assert!(Plan::select(&Miss(None), threshold, true).is_none());
            let memory = Key { source: Source::Memory([1; 32]), size: minimum as u32 };
            assert!(Plan::select(&Miss::new(memory, MAX_RECORD_BYTES), threshold, true).is_none());
            let key = file(minimum).0.unwrap().key;
            assert!(Plan::select(&Miss::new(key, minimum - 1), threshold, true).is_none());
        }
    }

    #[test]
    fn prepared_records_cannot_refill_a_released_cache() {
        use super::super::{release_decoded, shard, tests::alone_with_env};

        if !alone_with_env("LARP_TEST_ZLIB_LATE_RECORD", &[]) {
            return;
        }
        let size = 256 << 10;
        let late = file(size);
        let key = late.0.unwrap().key;
        let cached = || shard(&key).lock().unwrap().get(&key);
        let plan = Plan::select(&late, Some(size), true).unwrap();
        let prepared = plan.prepare(size).unwrap();
        // A split read has allocated its payload before another worker's
        // allocation failure. The pressure policy stays off throughout.
        release_decoded();
        assert!(Plan::select(&late, Some(size), true).is_none());
        late.remember_prepared(prepared);
        assert!(cached().is_none());
        assert_eq!(LAST_MOVE.get(), None);

        let fresh = file(size);
        let mut bytes = Plan::select(&fresh, Some(size), true).unwrap().prepare(size).unwrap();
        bytes.fill(0x71);
        let ptr = bytes.as_ptr();
        fresh.remember_prepared(bytes);
        let value = cached().unwrap();
        assert_eq!(value.as_ptr(), ptr);
        assert!(value.iter().all(|&byte| byte == 0x71));
    }

    #[test]
    fn pressure_and_bad_lengths_skip_the_optional_allocation() {
        let plan = Plan::fixture(1 << 20);
        for (n, policy) in [
            (0, ZlibReclaim::Off), ((256 << 10) - 1, ZlibReclaim::Off),
            ((1 << 20) + 1, ZlibReclaim::Off), (1 << 20, ZlibReclaim::Adaptive), (1 << 20, ZlibReclaim::Full),
        ] {
            assert!(plan.prepare_with(n, policy, |_, _| panic!("took a spare"), |_, _| panic!("reserved")).is_none());
        }
        let result = plan.prepare_with(1 << 20, ZlibReclaim::Off, |_, _| None,
            |v, _| v.try_reserve_exact(usize::MAX));
        assert!(result.is_none());
    }

    #[test]
    fn short_records_keep_the_destination_charge_and_no_tail() {
        let size = 1 << 20;
        let plan = Plan::fixture(size);
        let fresh = plan.prepare_with(size / 2, ZlibReclaim::Off, |_, _| None, Vec::try_reserve_exact).unwrap();
        assert_eq!((fresh.len(), fresh.capacity()), (size / 2, size));
        assert!(fresh.iter().all(|&b| b == 0));
        for initialized in [size / 4, 3 * size / 4, size] {
            let mut old = vec![0xbb; size];
            old.truncate(initialized);
            let addr = old.as_ptr();
            let bytes = plan.prepare_with(size / 2, ZlibReclaim::Off,
                |_, _| Some(old), |_, _| panic!("allocated twice")).unwrap();
            assert_eq!(bytes.as_ptr(), addr);
            assert_eq!((bytes.len(), bytes.capacity()), (size / 2, size));
            let kept = initialized.min(size / 2);
            assert!(bytes[..kept].iter().all(|&b| b == 0xbb));
            assert!(bytes[kept..].iter().all(|&b| b == 0));
        }
    }

    #[test]
    fn only_record_reads_can_take_an_initialized_spare() {
        for fast in [false, true] {
            let mut spares = Spares::new();
            spares.put_with(vec![0x7e; 4096], true);
            let a = if fast { spares.take_using::<true>(4096) } else { spares.take(4096) }.unwrap();
            assert_eq!((a.len(), a.capacity(), spares.bytes), (0, 4096, 0));
            spares.put_with(vec![0xc1; 8192], true);
            let b = if fast { spares.take_initialized::<true>(8192) } else { spares.take_initialized::<false>(8192) }.unwrap();
            assert_eq!((b.len(), b.capacity(), spares.bytes), (8192, 8192, 0));
            spares.put(b);
            assert!(spares.take_initialized::<false>(8192).unwrap().is_empty());
        }
    }
}
