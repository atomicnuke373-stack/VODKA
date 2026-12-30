//! Reuse empty allocations, never previous pipeline bytes. The only live
//! file contents belong to the caller until the synchronous attempt ends.
//! No slot lock crosses a read, validation, allocation or driver call.

use super::{BlobSource, Found, HEADER, Storage, from_file};
use std::io::{self, Read};
use std::sync::{Mutex, OnceLock};

const FIRST: usize = 4096;
const LEVELS: usize = 7;
const SLOTS: usize = 4;
const LIMIT: usize = FIRST << (LEVELS - 1);
const IDLE_BYTES: usize = SLOTS * (2 * LIMIT - FIRST);
const _: () = assert!(IDLE_BYTES == 2_080_768);

type Bin = Mutex<[Vec<u8>; SLOTS]>;
struct Spares([Bin; LEVELS]);

impl Spares {
    const fn new() -> Self {
        Self([const { Mutex::new([const { Vec::new() }; SLOTS]) }; LEVELS])
    }

    fn bin(&self, need: usize) -> Option<&Bin> {
        if !(HEADER + 2..=LIMIT).contains(&need) {
            return None;
        }
        let level = need.max(FIRST).next_power_of_two().ilog2() - FIRST.ilog2();
        self.0.get(level as usize)
    }

    fn take(&self, need: usize) -> Option<Vec<u8>> {
        let mut slots = self.bin(need)?.try_lock().ok()?;
        let selected = slots.iter_mut()
            .filter(|b| b.capacity() >= need)
            .min_by_key(|b| b.capacity())?;
        Some(std::mem::take(selected))
    }

    fn put(&self, mut bytes: Vec<u8>) {
        let Some(bin) = self.bin(bytes.capacity()) else { return };
        bytes.clear();
        if let Ok(mut slots) = bin.try_lock()
            && let Some(smallest) = slots.iter_mut().min_by_key(|b| b.capacity())
            && smallest.capacity() < bytes.capacity()
        {
            std::mem::swap(smallest, &mut bytes);
        }
        // Free a displaced or unwanted allocation after unlocking.
    }
}

static SPARES: Spares = Spares::new();

pub(super) struct Held {
    bytes: Vec<u8>,
    spares: &'static Spares,
}

impl Held {
    pub(super) fn payload(&self) -> &[u8] {
        &self.bytes[HEADER..]
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.spares.put(std::mem::take(&mut self.bytes));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Off,
    Reuse,
    Striped,
    Combined,
}

fn choose(value: Option<&str>, allowed: impl FnOnce() -> bool) -> Mode {
    let mode = match value {
        Some("reuse") => Mode::Reuse,
        Some("striped") => Mode::Striped,
        Some("combined") => Mode::Combined,
        _ => return Mode::Off,
    };
    if allowed() { mode } else { Mode::Off }
}

pub(super) fn enabled() -> bool {
    matches!(selected(), Mode::Reuse | Mode::Combined)
}

pub(super) fn striped() -> bool {
    matches!(selected(), Mode::Striped | Mode::Combined)
}

// All producers, consumers and completion callbacks must agree for
// the lifetime of the writer threads, including during shutdown.
fn selected() -> Mode {
    static SELECTED: OnceLock<Mode> = OnceLock::new();
    *SELECTED.get_or_init(|| choose(crate::trial_env::var("LARP_PIPELINE_BLOB_READ").ok().as_deref(), || {
        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine()
            && std::env::var("LARP_NO_MODS").as_deref() == Ok("1")
            && std::env::var("LARP_RT").as_deref() == Ok("hardware")
            && std::env::var_os("VODKA_TEST_JOINT").is_none()
            && !crate::joint::active()
    }))
}

#[cfg(feature = "diagnostics")]
mod counts {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    pub(super) static REUSED: AtomicU64 = AtomicU64::new(0);
    pub(super) static REUSED_BYTES: AtomicU64 = AtomicU64::new(0);
    pub(super) static FRESH: AtomicU64 = AtomicU64::new(0);
    pub(super) static BYPASS: AtomicU64 = AtomicU64::new(0);

    pub(super) fn report(checkpoint: &'static str) {
        tracing::info!(
            checkpoint,
            reused = REUSED.load(Relaxed),
            reused_bytes = REUSED_BYTES.load(Relaxed),
            fresh = FRESH.load(Relaxed),
            bypassed = BYPASS.load(Relaxed),
            idle_limit = super::IDLE_BYTES,
            "pipeline blobs: read allocation trial"
        );
    }
}

#[cfg(feature = "diagnostics")]
pub(super) fn report(checkpoint: &'static str) {
    if enabled() {
        counts::report(checkpoint);
    }
    if striped() {
        super::pending::report(checkpoint);
    }
}

pub(super) fn read(path: &std::path::Path) -> io::Result<Found> {
    let file = std::fs::File::open(path)?;
    let len = file.metadata().ok().and_then(|m| usize::try_from(m.len()).ok());
    read_from(file, len, &SPARES, |bytes, need| bytes.try_reserve_exact(need).is_ok())
}

fn read_from(
    mut reader: impl Read, len: Option<usize>, spares: &'static Spares,
    reserve: impl FnOnce(&mut Vec<u8>, usize) -> bool,
) -> io::Result<Found> {
    // One byte beyond the stated size lets Read observe EOF without
    // growing a full Vec. Only the header and the actual file bytes are
    // authoritative. Damaged entries never enter the pool or driver.
    let need = len.and_then(|n| n.checked_add(1)).filter(|&n| spares.bin(n).is_some());
    if let Some(need) = need {
        let spare = spares.take(need);
        #[cfg(feature = "diagnostics")]
        let old = spare.as_ref().map(Vec::as_ptr);
        let mut bytes = spare.unwrap_or_default();
        if bytes.capacity() >= need || reserve(&mut bytes, need) {
            reader.take(need as u64).read_to_end(&mut bytes)?;
            if bytes.len() != need - 1 {
                return Ok(Found::Damaged);
            }
            return Ok(match from_file(bytes, true) {
                Found::Blob(Storage::File(bytes), BlobSource::Disk) => {
                    #[cfg(feature = "diagnostics")]
                    {
                        use std::sync::atomic::Ordering::Relaxed;
                        if old == Some(bytes.as_ptr()) {
                            counts::REUSED.fetch_add(1, Relaxed);
                            crate::trial_counts::BLOB_RECYCLED.add(1);
                            counts::REUSED_BYTES.fetch_add(bytes.len() as u64, Relaxed);
                            crate::trial_counts::BLOB_REUSED_BYTES.add(bytes.len() as u64);
                        } else {
                            counts::FRESH.fetch_add(1, Relaxed);
                            crate::trial_counts::BLOB_FRESH.add(1);
                        }
                    }
                    Found::Blob(Storage::Pooled(Held { bytes, spares }), BlobSource::Disk)
                }
                other => other,
            });
        }
    }
    // Oversize, missing length or a refused reservation. The stream has
    // not been consumed, so retain the existing whole-file validation.
    #[cfg(feature = "diagnostics")]
    counts::BYPASS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    #[cfg(feature = "diagnostics")]
    crate::trial_counts::BLOB_BYPASS.add(1);
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    Ok(from_file(bytes, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(bytes: &[u8]) -> Vec<u8> {
        [super::super::header(bytes).as_slice(), bytes].concat()
    }

    fn load(bytes: &[u8], spares: &'static Spares) -> Found {
        read_from(bytes, Some(bytes.len()), spares, |b, n| b.try_reserve_exact(n).is_ok()).unwrap()
    }

    fn owner(found: Found) -> Storage {
        let Found::Blob(storage, BlobSource::Disk) = found else { panic!("expected a disk hit") };
        storage
    }

    #[test]
    fn reuse_requires_an_explicit_supported_run() {
        for input in [
            None, Some(""), Some("borrow"), Some("REUSE"), Some("reuse "), Some("striped "), Some("Combined"),
        ] {
            assert_eq!(choose(input, || panic!("checked eligibility for a control")), Mode::Off);
        }
        for (input, mode) in [("reuse", Mode::Reuse), ("striped", Mode::Striped), ("combined", Mode::Combined)] {
            assert_eq!(choose(Some(input), || false), Mode::Off);
            assert_eq!(choose(Some(input), || true), mode);
        }
    }

    #[test]
    fn bins_bound_retained_capacity_and_take_the_smallest_fit() {
        let spares = Spares::new();
        assert_eq!(IDLE_BYTES, 2_080_768);
        for n in [0, HEADER, HEADER + 1, LIMIT + 1, usize::MAX] {
            assert!(spares.bin(n).is_none());
        }
        for (i, bin) in spares.0.iter().enumerate() {
            let top = FIRST << i;
            for n in [if i == 0 { HEADER + 2 } else { top / 2 + 1 }, top] {
                assert!(std::ptr::eq(spares.bin(n).unwrap(), bin));
            }
        }
        for n in [128, 192, 256, 384, 96, 320] {
            spares.put(vec![1; n]);
        }
        assert!(spares.take(385).is_none());
        for (need, expected) in [(205, 256), (64, 192), (330, 384), (310, 320)] {
            let spare = spares.take(need).unwrap();
            assert!(spare.is_empty());
            assert_eq!(spare.capacity(), expected);
        }
        assert!(spares.take(64).is_none());
    }

    #[test]
    fn a_reused_spare_never_extends_a_shorter_payload() {
        static POOL: Spares = Spares::new();
        let spare = vec![0x7b; 3072];
        let at = spare[HEADER..].as_ptr();
        let aligned = at.align_offset(align_of::<usize>()) == 0;
        POOL.put(spare);
        let data = [0xb2; 341];
        let input = file(&data);
        let result = read_from(&input[..], Some(input.len()), &POOL, |_, _| panic!("spare lost")).unwrap();
        let held = owner(result);
        assert_eq!(held.payload(), &data);
        if aligned {
            assert!(matches!(&held, Storage::Pooled(_)));
            assert_eq!(held.payload().as_ptr(), at);
        } else {
            assert!(matches!(&held, Storage::Shared(_)));
        }
        assert!(POOL.take(input.len() + 1).is_none());
        drop(held);
        assert_eq!(POOL.take(input.len() + 1).is_some(), aligned);
    }

    #[test]
    fn live_owners_survive_overlapping_reads() {
        static POOL: Spares = Spares::new();
        let a = owner(load(&file(&[1; 1024]), &POOL));
        let addr = a.payload().as_ptr();
        let task = std::thread::spawn(|| owner(load(&file(&[2; 512]), &POOL)));
        let b = task.join().unwrap();
        assert_ne!(addr, b.payload().as_ptr());
        assert_eq!(a.payload(), &[1; 1024]);
        assert_eq!(b.payload(), &[2; 512]);
        drop(b);
        let c = owner(load(&file(&[3; 241]), &POOL));
        assert_eq!(c.payload(), &[3; 241]);
        assert_eq!(a.payload(), &[1; 1024]);
    }

    #[test]
    fn busy_slots_neither_wait_nor_receive_a_return() {
        static POOL: Spares = Spares::new();
        let input = file(b"busy");
        let guard = POOL.bin(input.len() + 1).unwrap().lock().unwrap();
        let mut reserved = false;
        let result = read_from(&input[..], Some(input.len()), &POOL, |b, n| {
            reserved = true;
            b.try_reserve_exact(n).is_ok()
        }).unwrap();
        assert!(reserved);
        let held = owner(result);
        assert_eq!(held.payload(), b"busy");
        drop(held);
        assert!(guard.iter().all(|v| v.capacity() == 0));
    }

    #[test]
    fn malformed_entries_never_recycle_or_reach_the_caller() {
        static POOL: Spares = Spares::new();
        let input = file(&[0xf1; 137]);
        let reject = |bad: &[u8]| {
            POOL.put(vec![0x55; 4096]);
            let result = read_from(bad, Some(input.len()), &POOL, |_, _| panic!("expected a spare")).unwrap();
            assert!(matches!(result, Found::Damaged));
            assert!(POOL.take(input.len() + 1).is_none());
        };
        for n in 0..input.len() {
            reject(&input[..n]);
            let mut bad = input.clone();
            bad[n] ^= 1;
            reject(&bad);
        }
        reject(&[&input[..], &[1, 2, 3]].concat());
        assert!(matches!(load(&file(&[]), &POOL), Found::Damaged));
    }

    #[test]
    fn unavailable_sizes_and_refused_reservations_preserve_the_stream() {
        static POOL: Spares = Spares::new();
        let input = file(b"complete data");
        for len in [None, Some(0), Some(HEADER), Some(LIMIT), Some(usize::MAX), Some(input.len())] {
            let mut calls = 0;
            let result = read_from(&input[..], len, &POOL, |b, n| {
                assert!(b.is_empty());
                assert_eq!(n, input.len() + 1);
                calls += 1;
                false
            }).unwrap();
            let held = owner(result);
            assert_eq!(calls, usize::from(len == Some(input.len())));
            assert!(!matches!(&held, Storage::Pooled(_)));
            assert_eq!(held.payload(), b"complete data");
        }
        let large = vec![0x3e; LIMIT];
        let held = owner(load(&file(&large), &POOL));
        assert!(!matches!(&held, Storage::Pooled(_)));
        assert_eq!(held.payload(), &large[..]);
    }

    #[test]
    fn interrupted_chunks_resume_but_partial_errors_discard_the_spare() {
        static POOL: Spares = Spares::new();
        struct Parts<'a> {
            input: &'a [u8],
            step: usize,
            fail: bool,
        }
        impl Read for Parts<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if buf.is_empty() {
                    return Ok(0);
                }
                self.step += 1;
                match self.step {
                    2 => return Err(io::ErrorKind::Interrupted.into()),
                    5 if self.fail => return Err(io::Error::other("partial read")),
                    _ => {}
                }
                let n = buf.len().min(7);
                self.input.read(&mut buf[..n])
            }
        }
        let input = file(&[0x2b; 412]);
        for fail in [true, false] {
            POOL.put(vec![0x99; 3072]);
            let result = read_from(Parts { input: &input, step: 0, fail }, Some(input.len()), &POOL,
                |_, _| panic!("unexpected allocation"));
            if fail {
                assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::Other));
                assert!(POOL.take(input.len() + 1).is_none());
            } else {
                assert_eq!(owner(result.unwrap()).payload(), &[0x2b; 412]);
            }
        }
    }
}
