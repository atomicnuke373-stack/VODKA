//! A zero shift was common in one unscored run. It is never a dispatch proof.
//! Only the current, successfully bound direct command can supply that proof.
use super::selection::Digests;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

struct Pin {
    key: u64,
    sites: u32,
    word: u32,
    dwords: u32,
    stock: &'static str,
    next: &'static str,
    views: &'static [(u8, u32)],
}

include!("align_pins.rs");

fn position(key: u64) -> Option<usize> {
    PINS.binary_search_by_key(&key, |p| p.key).ok()
}

pub(super) fn allowed(device: u32, driver: u64, key: u64, sites: u32, exact: &Digests) -> bool {
    let Some(i) = position(key) else { return false };
    let p = &PINS[i];
    let [a, b, ..] = *exact;
    device == 0x2c05
        && driver == 0x0020_0000_0010_0863
        && p.sites == sites
        && a != b
        && *exact == [a, b, b, b, a, a]
        && blake3::Hash::from_bytes(a).to_hex().as_str() == p.stock
        && blake3::Hash::from_bytes(b).to_hex().as_str() == p.next
}

// Additional to stage_layout's checks on root parameters, source slots, table
// aliases and destination bindings. A different register or span fails closed.
pub(super) fn layout(
    key: u64,
    word: u32,
    sites: u32,
    root: Option<(u32, u32)>,
    views: &[(u8, u8, u32, u32)],
) -> bool {
    let Some(i) = position(key) else { return false };
    let p = &PINS[i];
    p.word == word
        && p.sites == sites
        && root.is_some_and(|(_, width)| width == p.dwords)
        && views
            .iter()
            .map(|&(reg, _, _, span)| (reg, span))
            .eq(p.views.iter().copied())
}

// Count only successfully bound direct commands. No claims about indirect
// commands, calls dropped before binding, execution or final queue submission.
struct Counts {
    fallback: AtomicU64,
    ordinary: AtomicU64,
    candidate: AtomicU64,
    groups: AtomicU64,
}

static COUNTS: [Counts; PINS.len()] = [const {
    Counts {
        fallback: AtomicU64::new(0),
        ordinary: AtomicU64::new(0),
        candidate: AtomicU64::new(0),
        groups: AtomicU64::new(0),
    }
}; PINS.len()];

pub(super) fn record(key: u64, choice: Option<(bool, u32)>) {
    if !crate::joint::auditing() && !super::plan::measuring() {
        return;
    }
    let Some(i) = position(key) else { return };
    let c = &COUNTS[i];
    if let Some((candidate, groups)) = choice {
        let count = if candidate { &c.candidate } else { &c.ordinary };
        count.fetch_add(1, Relaxed);
        c.groups.fetch_add(u64::from(groups), Relaxed);
    } else {
        c.fallback.fetch_add(1, Relaxed);
    }
}

pub(crate) fn report() {
    if !crate::joint::auditing() && !super::plan::measuring() {
        return;
    }
    for (pin, c) in PINS.iter().zip(COUNTS.iter()) {
        let fallback = c.fallback.load(Relaxed);
        let ordinary = c.ordinary.load(Relaxed);
        let candidate = c.candidate.load(Relaxed);
        if fallback | ordinary | candidate != 0 {
            tracing::info!(
                program = pin.key,
                fallback,
                ordinary,
                candidate,
                groups = c.groups.load(Relaxed),
                "joint aligned: cumulative direct recorded"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observed_intersection_requires_both_fingerprints_and_exact_layout() {
        assert_eq!(PINS.len(), 20);
        assert!(PINS.windows(2).all(|w| w[0].key < w[1].key));
        let device = 0x2c05;
        let driver = 0x0020_0000_0010_0863;
        for p in PINS {
            let a = *blake3::Hash::from_hex(p.stock).unwrap().as_bytes();
            let b = *blake3::Hash::from_hex(p.next).unwrap().as_bytes();
            let mut digests = [a, b, b, b, a, a];
            let k = p.key;
            let n = p.sites;
            assert!(allowed(device, driver, k, n, &digests));
            assert!(!allowed(device ^ 1, driver, k, n, &digests));
            assert!(!allowed(device, driver ^ 1, k, n, &digests));
            assert!(!allowed(device, driver, k, n + 1, &digests));
            assert!(!allowed(device, driver, 0, n, &digests));
            assert!(!allowed(device, driver, k, n, &[b, a, a, a, b, b]));
            for slot in 0..6 {
                digests[slot][11] ^= 1;
                assert!(!allowed(device, driver, k, n, &digests));
                digests[slot][11] ^= 1;
            }
            let mut views: Vec<_> = p.views.iter().map(|&(r, w)| (r, 0, 0, w)).collect();
            let root = Some((2, p.dwords));
            assert!(layout(k, p.word, n, root, &views));
            assert!(!layout(k, p.word, n, None, &views));
            assert!(!layout(k, p.word, n, Some((2, p.dwords + 4)), &views));
            assert!(!layout(k, p.word + 1, n, root, &views));
            assert!(!layout(k, p.word, n + 1, root, &views));
            assert!(!layout(k, p.word, n, root, &views[1..]));
            views[0].3 += 4;
            assert!(!layout(k, p.word, n, root, &views));
            views[0].3 -= 4;
            views[0].0 ^= 1;
            assert!(!layout(k, p.word, n, root, &views));
        }
    }
}
