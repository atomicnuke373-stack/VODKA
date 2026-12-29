//! Development-only extension for a single decoder recording.
//! The original direct slots stay authoritative. A collision can preserve
//! the displaced result in a separate, bounded table. Never persist addresses.

use super::Extra;
use std::sync::{Once, OnceLock};

type Entry<const N: usize> = (u64, [u32; N], u64);
const SLOTS: usize = 64;
const MISS_LIMIT: u8 = 96;
const PAUSE: u8 = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Mode {
    Off,
    Direct,
    Spill,
    Adaptive,
    Compact,
}

fn select(
    request: Option<&str>, rt: Option<&str>, no_mods: Option<&str>, mixed: bool, native: bool,
) -> Mode {
    match (request, rt, no_mods, mixed, native) {
        (Some("direct"), Some("hardware"), Some("1"), false, true) => Mode::Direct,
        (Some("spill"), Some("hardware"), Some("1"), false, true) => Mode::Spill,
        (Some("adaptive"), Some("hardware"), Some("1"), false, true) => Mode::Adaptive,
        (Some("compact"), Some("hardware"), Some("1"), false, true) => Mode::Compact,
        _ => Mode::Off,
    }
}

pub(crate) fn mode(joint: bool, packed: bool) -> Mode {
    if joint || packed {
        return Mode::Off;
    }
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let Ok(request) = std::env::var("LARP_RT_DECODE_REUSE") else { return Mode::Off };
        let mixed = ["VODKA_TEST_JOINT", "VODKA_TEST_RT_DECODE_PACK", "VODKA_TEST_RT_DECODE_COUNTS"]
            .into_iter()
            .any(|key| std::env::var_os(key).is_some());
        select(
            Some(&request),
            std::env::var("LARP_RT").ok().as_deref(),
            std::env::var("LARP_NO_MODS").ok().as_deref(),
            mixed,
            cfg!(target_os = "windows") && !crate::host::on_wine(),
        )
    })
}

impl Mode {
    pub(crate) fn cache<const N: usize>(self, base: u64, bytes: u64, packed: bool) -> Option<Extra<N>> {
        // Four hot entries, one eviction, then a possible return.
        if self == Self::Off || bytes < 6 * 256 {
            return None;
        }
        let mut cache = Extra::new(base, bytes, packed)?;
        if matches!(self, Self::Spill | Self::Adaptive | Self::Compact) {
            cache.table = Some(Table::new(self == Self::Adaptive));
        }
        Some(cache)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Layout {
    Raw,
    Forecast,
    Packed,
}

impl<const N: usize> Extra<N> {
    // Reserve both tables before the dry run. No retry, resize or lazy
    // admission is permitted after choosing the smaller GPU allocation.
    pub(crate) fn forecast(stock: u64) -> Option<Self> {
        if !matches!(N, 4 | 5) || stock == 0 || stock & 255 != 0 {
            return None;
        }
        let mut table = Table::new(false);
        table.entries.try_reserve_exact(SLOTS).ok()?;
        table.entries.resize(SLOTS, None);
        Some(Self {
            base: 0,
            end: stock,
            slots: [None; 16],
            table: Some(table),
            layout: Layout::Forecast,
            hits: 0,
            bytes: 0,
        })
    }

    pub(crate) fn forecasting(&self) -> bool {
        self.layout == Layout::Forecast
    }

    pub(crate) fn for_recording(mut self, base: u64, bytes: u64) -> Option<Self> {
        if !self.forecasting() || base == 0 || bytes == 0 || bytes > self.end || (base | bytes) & 255 != 0 {
            return None;
        }
        let table = self.table.as_mut()?;
        if table.entries.len() != SLOTS || table.failed || table.adaptive {
            return None;
        }
        table.entries.fill(None);
        table.resume();
        self.slots.fill(None);
        self.hits = 0;
        self.bytes = 0;
        self.base = base;
        self.end = base.checked_add(bytes)?;
        self.layout = Layout::Packed;
        Some(self)
    }

    pub(crate) fn recording_end(&self) -> Option<u64> {
        (self.layout == Layout::Packed).then_some(self.end)
    }
}

// Mix high address bits and every root word. Collisions cost a miss only.
// This hash does not participate in the shader or pipeline cache identity.
fn slot<const N: usize>(src: u64, words: [u32; N]) -> usize {
    let mut key = ((src as u32) >> 4) ^ ((src >> 32) as u32);
    let factors = [0x9e37_79b9, 0x3c79_ac49, 0x1c69_b3f5, 0x85eb_ca6b, 0xc2b2_ae35];
    for (word, factor) in words.into_iter().zip(factors) {
        key ^= word.wrapping_mul(factor);
    }
    key = (key ^ (key >> 16)).wrapping_mul(0x7feb_352d);
    (key ^ (key >> 15)) as usize & (SLOTS - 1)
}

pub(super) struct Table<const N: usize> {
    entries: Vec<Option<Entry<N>>>,
    adaptive: bool,
    failed: bool,
    misses: u8,
    pause: u8,
}

impl<const N: usize> Table<N> {
    fn new(adaptive: bool) -> Self {
        Self { entries: Vec::new(), adaptive, failed: false, misses: 0, pause: 0 }
    }

    pub(super) fn keep(&mut self, item: Entry<N>) {
        if self.failed || self.pause > 0 {
            return;
        }
        if self.entries.is_empty() {
            if self.entries.try_reserve_exact(SLOTS).is_err() {
                self.failed = true;
                return;
            }
            self.entries.resize(SLOTS, None);
        }
        self.entries[slot(item.0, item.1)] = Some(item);
    }

    pub(super) fn resume(&mut self) {
        self.pause = 0;
        self.misses = 0;
    }

    pub(super) fn find(&mut self, src: u64, words: [u32; N]) -> Option<Entry<N>> {
        if self.entries.is_empty() {
            return None;
        }
        if self.pause > 0 {
            self.pause -= 1;
            return None;
        }
        if let Some(item) = self.entries[slot(src, words)]
            && (item.0, item.1) == (src, words)
        {
            self.resume();
            return Some(item);
        }
        if self.adaptive {
            self.misses += 1;
            if self.misses == MISS_LIMIT {
                self.misses = 0;
                self.pause = PAUSE;
            }
        }
        None
    }
}

pub(super) fn recovered() {
    #[cfg(feature = "diagnostics")]
    crate::trial_counts::RT_SPILL_HITS.add(1);
    static FIRST: Once = Once::new();
    FIRST.call_once(|| tracing::info!("RT decode reuse recovered a displaced result"));
}

pub(crate) fn reused() {
    #[cfg(feature = "diagnostics")]
    crate::trial_counts::RT_EXTRA_HITS.add(1);
    static FIRST: Once = Once::new();
    FIRST.call_once(|| tracing::info!("RT decode reuse found a result beyond the hot entries"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_native_development_only() {
        for (name, policy) in [("direct", Mode::Direct), ("spill", Mode::Spill), ("adaptive", Mode::Adaptive), ("compact", Mode::Compact)] {
            assert_eq!(select(Some(name), Some("hardware"), Some("1"), false, true), policy);
            assert_eq!(select(Some(name), Some("hardware"), Some("1"), true, true), Mode::Off);
            assert_eq!(select(Some(name), Some("hardware"), Some("1"), false, false), Mode::Off);
            assert_eq!(select(Some(name), None, Some("1"), false, true), Mode::Off);
            assert_eq!(select(Some(name), Some("hardware"), None, false, true), Mode::Off);
            assert!(policy.cache::<4>(256, 4096, true).is_none());
            assert!(policy.cache::<4>(256, 1280, false).is_none());
        }
        for request in [None, Some("1"), Some("auto"), Some("spill ")] {
            assert_eq!(select(request, Some("hardware"), Some("1"), false, true), Mode::Off);
        }
        assert_eq!(mode(true, false), Mode::Off);
        assert_eq!(mode(false, true), Mode::Off);
    }

    #[test]
    fn colliding_direct_slots_keep_the_newest_and_recover_older_disjoint_bytes() {
        let words = [65, 16, 8, 0];
        let a = 0x1000;
        let b = a | (1 << 32);
        assert_eq!(Extra::<4>::slot(a, words), Extra::<4>::slot(b, words));
        let mut x = Mode::Spill.cache(256, 8192, false).unwrap();
        let table = |x: &Extra<4>| x.table.as_ref().unwrap().entries.len();
        x.keep((a, words, 256));
        x.keep((a, words, 256));
        assert_eq!(table(&x), 0);
        x.keep((b, words, 1280));
        assert_eq!(table(&x), SLOTS);
        for next in [0, 256, 512, 1024, 1281, 8192, u64::MAX - 255] {
            assert!(x.find(a, words, next).is_none());
        }
        assert_eq!(x.find(a, words, 2304), Some(256));
        assert_eq!(x.find(b, words, 2304), Some(1280));
        assert_eq!((x.hits, x.bytes), (2, 2048));
        let fresh = Mode::Spill.cache::<4>(256, 8192, false).unwrap();
        assert!(fresh.table.unwrap().entries.is_empty());
    }

    #[test]
    fn compact_reset_preserves_storage_but_drops_every_prediction() {
        let mut x = Extra::forecast(8192).unwrap();
        let words = [65, 16, 8, 0];
        let src = 0x1000;
        let other = src | (1 << 32);
        x.keep((src, words, 0));
        x.keep((other, words, 1024));
        assert_eq!(x.find(src, words, 2048), Some(0));
        assert!(x.forecasting());
        let ptr = x.table.as_ref().unwrap().entries.as_ptr();
        let mut replay = x.for_recording(4096, 2048).unwrap();
        assert_eq!(replay.recording_end(), Some(6144));
        assert_eq!(replay.table.as_ref().unwrap().entries.as_ptr(), ptr);
        assert!(replay.slots.iter().all(Option::is_none));
        assert!(replay.table.as_ref().unwrap().entries.iter().all(Option::is_none));
        assert_eq!((replay.hits, replay.bytes), (0, 0));
        assert!(replay.find(src, words, 6144).is_none());
        replay.keep((src, words, 4096));
        replay.keep((other, words, 5120));
        // A terminal hit is legal, a further write or later cursor is not.
        assert_eq!(replay.find(src, words, 6144), Some(4096));
        assert_eq!(replay.find(other, words, 6144), Some(5120));
        assert!(replay.find(src, words, 6400).is_none());
        assert!(replay.find(src, words, 4608).is_none());
        assert!(replay.for_recording(8192, 2048).is_none());
    }

    #[test]
    fn compact_refuses_a_lost_table_or_an_unusable_reservation() {
        for (base, bytes) in [(0, 4096), (1, 4096), (256, 0), (256, 4097), (256, 8448), (u64::MAX - 255, 4096)] {
            assert!(Extra::<5>::forecast(8192).unwrap().for_recording(base, bytes).is_none());
        }
        for kind in 0..4 {
            let mut c = Extra::<5>::forecast(8192).unwrap();
            match kind {
                0 => c.table = None,
                1 => c.table.as_mut().unwrap().failed = true,
                2 => c.table.as_mut().unwrap().entries.clear(),
                _ => c.table.as_mut().unwrap().adaptive = true,
            }
            assert!(c.for_recording(256, 4096).is_none());
        }
        assert!(Extra::<5>::new(256, 8192, false).unwrap().for_recording(256, 4096).is_none());
    }

    #[test]
    fn the_hash_never_establishes_identity() {
        let words = [127, 1, 12, 310, 480];
        let src = 0x1000;
        let mut t = Table::new(false);
        t.keep((src, words, 256));
        for j in 0..5 {
            let mut other = words;
            other[j] ^= 1;
            // Even a collision in the selected bucket cannot reuse a partial key.
            t.entries[slot(src, other)] = Some((src, words, 256));
            assert!(t.find(src, other).is_none());
        }
        let high = src | (1 << 32);
        t.entries[slot(high, words)] = Some((src, words, 256));
        assert!(t.find(high, words).is_none());
        assert_eq!(t.find(src, words), Some((src, words, 256)));
    }

    #[test]
    fn streaming_pauses_only_the_overflow_table_and_can_resume() {
        let words = [65, 16, 8, 0];
        let a = 0x1000;
        let b = a | (1 << 32);
        let mut x = Mode::Adaptive.cache(256, 8192, false).unwrap();
        x.keep((a, words, 256));
        x.keep((b, words, 1280));
        for _ in 0..MISS_LIMIT {
            assert!(x.find(0x2010, words, 2304).is_none());
        }
        for _ in 0..PAUSE {
            assert!(x.find(a, words, 2304).is_none());
        }
        assert_eq!(x.find(a, words, 2304), Some(256));
        for _ in 0..MISS_LIMIT {
            assert!(x.find(0x2010, words, 2304).is_none());
        }
        assert_eq!(x.find(b, words, 2304), Some(1280));
        assert_eq!(x.find(a, words, 2304), Some(256));
        let mut fallback = Table::new(false);
        fallback.failed = true;
        fallback.keep((a, words, 256));
        assert!(fallback.entries.is_empty());
        assert!(fallback.find(a, words).is_none());
    }
}
