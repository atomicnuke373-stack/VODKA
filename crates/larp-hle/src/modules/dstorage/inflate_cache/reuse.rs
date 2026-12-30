//! Keep the same shard limits, second chances and exact buffer ordering.
//! Compare bookkeeping, scratch and optional verified store reads. Keep the codec unchanged.
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Off,
    Entries,
    Spares,
    Both,
    Workers,
    Workers64,
    Scratch,
    Combined,
    Records,
    RecordsLarge,
    CombinedRecords,
}

impl Mode {
    pub(super) fn record_minimum(self) -> Option<usize> {
        match self {
            Self::Records | Self::CombinedRecords => Some(256 << 10),
            Self::RecordsLarge => Some(1 << 20),
            _ => None,
        }
    }

    pub(super) fn loan_minimum(self) -> Option<usize> {
        match self {
            Self::Workers => Some(128 << 10),
            Self::Workers64 => Some(64 << 10),
            _ => None,
        }
    }

    pub(super) fn entries(self) -> bool {
        matches!(self, Self::Entries | Self::Both | Self::Workers | Self::Workers64 | Self::Combined | Self::CombinedRecords)
    }

    pub(super) fn spares(self) -> bool {
        matches!(self, Self::Spares | Self::Both | Self::Workers | Self::Workers64 | Self::Combined | Self::CombinedRecords)
    }

    fn scratch_for(self, combined: bool) -> bool {
        // Worker loans and cold intermediate storage have separate owners.
        // Leave store-record reads alone so recovery can use its exact key.
        (combined && self == Self::Workers64)
            || matches!(self, Self::Scratch | Self::Combined | Self::CombinedRecords)
    }

    pub(super) fn scratch(self) -> bool {
        #[cfg(feature = "local-performance")]
        let combined = larp_gpu::joint::combined_experiments();
        #[cfg(not(feature = "local-performance"))]
        let combined = false;
        self.scratch_for(combined)
    }
}

fn select(request: Option<&str>, no_mods: Option<&str>, joint: bool) -> Mode {
    match (request, no_mods, joint) {
        (Some("entries"), Some("1"), false) => Mode::Entries,
        (Some("spares"), Some("1"), false) => Mode::Spares,
        (Some("both"), Some("1"), false) => Mode::Both,
        (Some("workers"), Some("1"), false) => Mode::Workers,
        (Some("workers64"), Some("1"), false) => Mode::Workers64,
        (Some("scratch"), Some("1"), false) => Mode::Scratch,
        (Some("combined"), Some("1"), false) => Mode::Combined,
        (Some("records"), Some("1"), false) => Mode::Records,
        (Some("records_large"), Some("1"), false) => Mode::RecordsLarge,
        (Some("combined_records"), Some("1"), false) => Mode::CombinedRecords,
        _ => Mode::Off,
    }
}

#[inline]
pub(super) fn mode() -> Mode {
    if cfg!(feature = "continuation") {
        return Mode::Off;
    }
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let Ok(request) = std::env::var("LARP_INFLATE_REUSE") else { return Mode::Off };
        select(
            Some(&request),
            std::env::var("LARP_NO_MODS").ok().as_deref(),
            std::env::var_os("VODKA_TEST_JOINT").is_some(),
        )
    })
}

// Keep the first equal-capacity choice. A larger, admissible candidate
// cannot terminate the search because a later one may waste fewer bytes.
pub(super) fn position(buffers: &[Vec<u8>], size: usize) -> Option<usize> {
    let limit = size.saturating_add(size / 8);
    let mut pos = None;
    let mut best = usize::MAX;
    for (i, item) in buffers.iter().enumerate() {
        let cap = item.capacity();
        if cap == size {
            return Some(i);
        }
        if cap > size && cap <= limit && cap < best {
            pos = Some(i);
            best = cap;
        }
    }
    pos
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Key, MAX_ENTRIES, Shard, Source, Spares};
    use std::sync::Arc;

    fn key(i: usize) -> Key {
        let source = if i % 2 == 0 {
            Source::File { generation: i as u64, offset: 8192, bytes: 2048 }
        } else {
            let mut hash = [0u8; 32];
            hash[..8].copy_from_slice(&(i as u64).to_le_bytes());
            Source::Memory(hash)
        };
        Key { source, size: 4096 }
    }

    #[test]
    fn only_the_full_worker_profile_adds_cold_inflate_storage_without_record_reads() {
        let m = select(Some("workers64"), Some("1"), false);
        assert_eq!(m.loan_minimum(), Some(64 << 10));
        assert_eq!(m.record_minimum(), None);
        assert!(m.entries() && m.spares() && m.scratch_for(true));
        assert!(!m.scratch_for(false));
        for other in [Mode::Off, Mode::Workers, Mode::Spares, Mode::Both, Mode::Entries, Mode::Records] {
            assert!(!other.scratch_for(true));
        }
        assert!(Mode::Combined.scratch_for(false));
    }

    #[test]
    fn default_and_joint_modes_are_excluded() {
        for (name, entries, spares, scratch) in [
            ("entries", true, false, false), ("spares", false, true, false), ("both", true, true, false),
            ("workers", true, true, false), ("workers64", true, true, false),
            ("scratch", false, false, true), ("combined", true, true, true),
            ("records", false, false, false), ("records_large", false, false, false),
            ("combined_records", true, true, true),
        ] {
            let m = select(Some(name), Some("1"), false);
            assert_eq!((m.entries(), m.spares(), m.scratch()), (entries, spares, scratch));
            assert_eq!(select(Some(name), None, false), Mode::Off);
            assert_eq!(select(Some(name), Some("1"), true), Mode::Off);
        }
        for name in [None, Some(""), Some("1"), Some("both ")] {
            assert_eq!(select(name, Some("1"), false), Mode::Off);
        }
    }

    #[test]
    fn search_keeps_order_and_the_first_smallest_fit() {
        let mut idle = Spares::new();
        // Keep pointers to distinguish identical capacities and verify removal order.
        for cap in [72, 70, 74, 64, 65, 64, 65, 72, 71, 69, 67] {
            idle.put(Vec::with_capacity(cap));
        }
        for size in [64, 64, 64, 65, 56, 60, 67, 66, 69, 70, 71, 72, 73, 74] {
            let expected = idle.idle.iter()
                .filter(|v| (size..=size + size / 8).contains(&v.capacity()))
                .min_by_key(|v| v.capacity())
                .map(|v| v.as_ptr());
            let before: Vec<_> = idle.idle.iter().map(Vec::as_ptr).collect();
            let actual = idle.take_using::<true>(size);
            assert_eq!(actual.as_ref().map(Vec::as_ptr), expected);
            assert_eq!(
                idle.idle.iter().map(Vec::as_ptr).collect::<Vec<_>>(),
                before.into_iter().filter(|p| Some(*p) != expected).collect::<Vec<_>>(),
            );
            assert_eq!(idle.bytes, idle.idle.iter().map(Vec::capacity).sum::<usize>());
        }
    }

    fn same(a: &Shard, b: &Shard) {
        assert_eq!(a.used, b.used);
        assert_eq!(a.order, b.order);
        assert_eq!(a.data.len(), b.data.len());
        for key in &a.order {
            let (first, old) = &a.data[key];
            let (second, new) = &b.data[key];
            assert!(Arc::ptr_eq(first, second));
            assert_eq!(old, new);
        }
        assert_eq!(b.used, b.data.values().map(|(v, _)| v.capacity()).sum::<usize>());
    }

    #[test]
    fn same_order_capacity_reference_bits_and_released_arcs_under_churn() {
        for budget in [32, 127, 511] {
            let (mut a, mut b) = (Shard::default(), Shard::default());
            for i in 0..2000 {
                let hot = key((i * 13 / 7) % 9);
                if i % 3 == 0 {
                    assert_eq!(a.get(&hot), b.get(&hot));
                }
                let k = if i % 5 == 0 { hot } else { key((i * 23) % 49) };
                let mut bytes = Vec::with_capacity(4 + (i * 19) % 95);
                bytes.push(i as u8);
                let value = Arc::new(bytes);
                let room = if i % 7 == 0 { 0 } else { 17 };
                let (mut x, mut y) = (Vec::with_capacity(room), Vec::with_capacity(room));
                a.insert(k, value.clone(), budget, &mut x);
                b.insert_using::<true>(k, value, budget, &mut y);
                if i % 79 == 78 {
                    a.trim(budget / 4, MAX_ENTRIES, &mut x);
                    b.trim(budget / 4, MAX_ENTRIES, &mut y);
                }
                assert_eq!(x.len(), y.len());
                for (left, right) in x.iter().zip(&y) {
                    assert!(Arc::ptr_eq(left, right));
                }
                same(&a, &b);
            }
        }
    }

    #[test]
    fn full_shard_duplicate_never_evicts_or_replaces_the_winner() {
        let mut s = Shard::default();
        let mut retired = Vec::with_capacity(MAX_ENTRIES);
        let budget = MAX_ENTRIES * 8;
        for i in 0..MAX_ENTRIES {
            s.insert_using::<true>(key(i), Arc::new(vec![1; 8]), budget, &mut retired);
            assert!(s.get(&key(i)).is_some());
        }
        let held = s.get(&key(0)).unwrap();
        s.insert_using::<true>(key(0), Arc::new(vec![2; 8]), budget, &mut retired);
        assert!(Arc::ptr_eq(&held, &s.get(&key(0)).unwrap()));
        assert!(retired.is_empty());
        s.insert_using::<true>(key(MAX_ENTRIES), Arc::new(vec![3; budget]), budget, &mut retired);
        assert_eq!(retired.len(), MAX_ENTRIES);
        assert!(Arc::ptr_eq(&held, &retired[0]));
        drop(retired);
        assert_eq!(held.as_slice(), &[1; 8]);
        assert_eq!((s.used, s.data.len(), s.order.len()), (budget, 1, 1));
    }
}
