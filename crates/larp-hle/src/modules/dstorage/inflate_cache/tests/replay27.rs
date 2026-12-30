//! Force the two publication windows without scheduling sleeps, a GPU or a real archive.
//! The consumer always runs execute(). The nested producer has its own held mip.
use super::super::{Entry, Key, Lookup, MIB, Source, lookup, shard};
use super::{LIMIT, NOTIFIED, alone_with_env};
use crate::modules::dstorage::{
    END_OF_FILE, FILE_VTABLE, File, HRESULT, Instance, Object, READER_SLOT, Request, Served,
    SourceBytes, ZLIB, execute, write_decoded,
};
use larp_gpu::mips::{self, Destination};
use std::cell::Cell;
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Arc;

const SIZE: usize = 8192;
const OFFSET: usize = 17;
const SENTINEL: u8 = 0xa5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Window {
    BeforeRead,
    BeforeDecode,
    LateControl,
    AfterReserve,
    FailureControl,
    Recovery,
    ShortRead,
    PastEof,
}

thread_local! {
    static WINDOW: Cell<Option<Window>> = const { Cell::new(None) };
    static STARTED: Cell<bool> = const { Cell::new(false) };
    static READS: Cell<usize> = const { Cell::new(0) };
    static INFLATES: Cell<usize> = const { Cell::new(0) };
}

pub(in crate::modules::dstorage) fn armed() -> bool {
    WINDOW.get().is_some()
}

pub(in crate::modules::dstorage) fn late_policy() -> Option<bool> {
    WINDOW.get().map(|window| matches!(window, Window::AfterReserve | Window::ShortRead | Window::PastEof | Window::FailureControl | Window::Recovery))
}

pub(in crate::modules::dstorage) fn recovery_policy() -> bool {
    WINDOW.get() == Some(Window::Recovery)
}

pub(in crate::modules::dstorage) fn fail_reservation(request: &Request) -> bool {
    if matches!(WINDOW.get(), Some(Window::FailureControl | Window::Recovery)) && !STARTED.get() {
        complete_peer(request);
        return true;
    }
    false
}

pub(in crate::modules::dstorage) fn after_reserve(request: &Request) {
    if matches!(WINDOW.get(), Some(Window::LateControl | Window::AfterReserve)) && !STARTED.get() {
        complete_peer(request);
    }
}

pub(in crate::modules::dstorage) fn count_inflate() {
    if armed() {
        INFLATES.set(INFLATES.get() + 1);
    }
}

pub(in crate::modules::dstorage) fn after_miss(request: &Request) {
    if matches!(WINDOW.get(), Some(Window::BeforeRead | Window::PastEof)) && !STARTED.get() {
        complete_peer(request);
    }
}

pub(in crate::modules::dstorage) fn after_archive_read(
    request: &Request,
    result: &Result<(), (usize, HRESULT)>,
) {
    let Some(window) = WINDOW.get() else { return };
    READS.set(READS.get() + 1);
    if STARTED.get() {
        return;
    }
    match window {
        Window::BeforeDecode => assert_eq!(*result, Ok(())),
        Window::LateControl | Window::AfterReserve | Window::FailureControl | Window::Recovery => {
            assert_eq!(*result, Ok(()));
            return;
        }
        Window::ShortRead => assert_eq!(
            *result,
            Err((request.source_size as usize - 1, END_OF_FILE))
        ),
        _ => panic!("consumer issued I/O before the early peer completed"),
    }
    // The worker has received a read result, but execute has yet to handle it.
    // This deliberately publishes even when the result is an error.
    complete_peer(request);
}

fn payload() -> Vec<u8> {
    (0..4133).map(|i| (i * 13 + i / 7) as u8).collect()
}

fn compressed() -> Vec<u8> {
    let data = payload();
    let mut packed = vec![0; zlib_rs::compress_bound(data.len())];
    let (stream, code) = zlib_rs::compress_slice(&mut packed, &data, Default::default());
    assert_eq!(code, zlib_rs::ReturnCode::Ok);
    stream.to_vec()
}

fn complete_peer(request: &Request) {
    assert!(!STARTED.replace(true), "one peer per forced overlap");
    if WINDOW.get() == Some(Window::PastEof) {
        // The on-disk fixture is truncated. Model the peer that obtained the full
        // compressed block earlier. Its real Miss::serve must decode, admit and
        // publish the block. Never supply bytes or a synthetic success to the reader.
        let Lookup::Miss(miss) = lookup(request) else {
            panic!("peer must also miss")
        };
        assert!(miss.admitted());
        let stream = compressed();
        assert_eq!(stream.len(), request.source_size as usize);
        let entry = miss.serve(request, SourceBytes::Memory(&stream)).unwrap();
        assert!(matches!(entry, Entry::Decoded(bytes) if bytes.as_slice() == payload().as_slice()));
    } else {
        // A deterministic interleaving. The outer request remains held and owns its
        // own read scratch. The second request runs all the way through execute.
        let original = READER_SLOT.replace((1, 2));
        let (result, bytes) = held(*request, |req, into| execute(req, Some(into)));
        READER_SLOT.set(original);
        assert!(matches!(result, Ok(Served::Decoded)));
        assert_eq!(bytes, successful_image(&payload()));
    }
}

// Independent oracle. Construct from a fresh zero image, never from the pooled
// input, the decoder or the production fill and zero_rest implementations.
fn successful_image(prefix: &[u8]) -> Vec<u8> {
    let mut image = vec![0; SIZE];
    image[..prefix.len()].copy_from_slice(prefix);
    image
}

fn held(
    mut request: Request,
    write: impl FnOnce(&Request, &Destination) -> Result<Served, HRESULT>,
) -> (Result<Served, HRESULT>, Vec<u8>) {
    let at = mips::read_into(mips::HANDLE, 0, SIZE as u64);
    let into = mips::destination(at as usize, SIZE);
    assert!(matches!(into, Destination::Buffer(_)));
    // SAFETY: this detached, held mip has no other reader or writer.
    unsafe { at.write_bytes(SENTINEL, SIZE) };
    request.destination = at.cast();
    let result = write(&request, &into);
    // SAFETY: the synchronous write finished and our original hold is still live.
    // Even a failed request leaves initialized bytes due to the sentinel fill.
    let bytes = unsafe { std::slice::from_raw_parts(at, SIZE) }.to_vec();
    mips::landed(into, result.is_ok());
    (result, bytes)
}

fn request() -> Request {
    Request {
        options: ZLIB,
        source: std::ptr::null(),
        source_size: 0,
        offset: OFFSET as u64,
        destination: std::ptr::null_mut(),
        destination_size: SIZE as u32,
        _page_offset: 0,
        intermediate_size: 0,
        tag: 0,
        name: std::ptr::null(),
    }
}

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn fixture(window: Window, kind: &str, stream: &[u8]) -> (Fixture, std::fs::File) {
    let path = std::env::temp_dir().join(format!(
        "larp-m20-{}-{window:?}-{kind}.bin",
        std::process::id()
    ));
    let mut writer = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    let owner = Fixture(path);
    writer.write_all(&[0xcc; OFFSET]).unwrap();
    writer.write_all(stream).unwrap();
    drop(writer);
    let reader = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&owner.0)
        .unwrap();
    (owner, reader)
}

fn check(window: Window) {
    let stream = compressed();
    let fails = matches!(window, Window::ShortRead | Window::PastEof);
    let end = stream.len() - usize::from(window == Window::PastEof);
    let (_archive, reader) = fixture(window, "archive", &stream[..end]);
    let _short;
    let state = File::new(reader, None);
    if window == Window::ShortRead {
        // The consumer uses the existing first-reader test override. Its range check
        // sees the intact archive length, then read_exact_at gets a real short read.
        // The peer opens its own reader slot on the intact, immutable file.
        let (path, truncated) = fixture(window, "short", &stream[..stream.len() - 1]);
        _short = path;
        state.readers.lock().unwrap().push(truncated);
    }
    let key = Key {
        source: Source::File {
            generation: state.generation,
            offset: OFFSET as u64,
            bytes: stream.len() as u32,
        },
        size: SIZE as u32,
    };
    let file = Instance {
        base: Object::new("dstorage file", &FILE_VTABLE),
        refs: std::sync::atomic::AtomicU32::new(1),
        state,
    };
    let request = Request {
        source: std::ptr::from_ref(&file).cast(),
        source_size: stream.len() as u32,
        ..request()
    };
    assert!(!shard(&key).lock().unwrap().data.contains_key(&key));
    READS.set(0);
    INFLATES.set(0);
    STARTED.set(false);
    NOTIFIED.set(None);
    let old = LIMIT.replace(Some(MIB));
    let slot = READER_SLOT.replace((0, 2));
    assert_eq!(WINDOW.replace(Some(window)), None);
    let (result, bytes) = held(request, |req, into| execute(req, Some(into)));
    WINDOW.set(None);
    READER_SLOT.set(slot);
    LIMIT.set(old);
    assert!(STARTED.get(), "overlap failed to fire for {window:?}");
    assert_eq!(NOTIFIED.take(), None);
    // Count both requests. Except for LateControl only the producer inflates, even when the
    // consumer's read fails. A silent fallback produces the same successful
    // bytes but incurs an extra read or inflate and must fail these assertions.
    let reads = match window {
        Window::BeforeRead => 1,
        Window::BeforeDecode | Window::ShortRead | Window::AfterReserve | Window::LateControl
            | Window::FailureControl | Window::Recovery => 2,
        Window::PastEof => 0,
    };
    let control = matches!(window, Window::LateControl | Window::FailureControl);
    let inflates = if control { 2 } else { 1 };
    assert_eq!((READS.get(), INFLATES.get()), (reads, inflates), "{window:?}");
    if matches!(window, Window::FailureControl | Window::Recovery) {
        // Both requests predate the sweep. Recovery keeps the peer's
        // bytes and the control decodes again, but neither may refill it.
        assert!(!shard(&key).lock().unwrap().data.contains_key(&key));
        assert!(matches!(result, Ok(Served::Decoded)));
        assert_eq!(bytes, successful_image(&payload()));
        return;
    }
    let (data, touched) = shard(&key).lock().unwrap().data[&key].clone();
    assert_eq!(data.as_slice(), payload().as_slice());
    if fails {
        assert_eq!(result.map(drop), Err(END_OF_FILE));
        assert_eq!(bytes, vec![SENTINEL; SIZE]);
        if window == Window::ShortRead {
            assert!(!touched, "a failed physical read must never probe again");
        }
    } else {
        assert_eq!(touched, !control, "unexpected cache reuse for {window:?}");
        assert!(matches!(result, Ok(Served::Decoded)));
        assert_eq!(bytes, successful_image(&payload()));
    }
}

#[test]
fn prefetch27_forced_overlap_uses_the_peer_and_preserves_read_errors() {
    if !alone_with_env(
        "LARP_TEST_PREFETCH27_OVERLAP",
        &[("LARP_DSTORAGE_CACHE_CHECK", "0")],
    ) {
        return;
    }
    for window in [
        Window::BeforeRead,
        Window::BeforeDecode,
        Window::ShortRead,
        Window::PastEof,
    ] {
        check(window);
    }
}

#[test]
fn a_peer_published_after_reservation_avoids_only_the_second_decode() {
    if !alone_with_env(
        "LARP_TEST_RESERVED_PEER",
        &[("LARP_DSTORAGE_CACHE_CHECK", "0")],
    ) {
        return;
    }
    // The same physical read, publication and destination in both
    // cases. Only the extra post-reservation probe differs.
    check(Window::LateControl);
    check(Window::AfterReserve);
    check(Window::ShortRead);
    check(Window::PastEof);
}

#[test]
fn a_failed_reservation_releases_once_and_can_keep_the_finished_peer() {
    if !alone_with_env("LARP_TEST_PEER_RECOVERY", &[("LARP_DSTORAGE_CACHE_CHECK", "0")]) {
        return;
    }
    use super::super::{RELEASES, release_decoded};
    use std::sync::atomic::Ordering::Relaxed;
    for window in [Window::FailureControl, Window::Recovery] {
        release_decoded();
        let initial = RELEASES.load(Relaxed);
        check(window);
        assert_eq!(RELEASES.load(Relaxed), initial + 1);
    }
}

#[test]
fn prefetch27_successful_short_writes_clear_every_remaining_held_byte() {
    for n in [0, 1, 23, 4095, 4096, 4133, SIZE - 1, SIZE] {
        let mut prefix = vec![0x36; n];
        if n > 1 {
            prefix[n - 1] = 0;
        }
        let expected = successful_image(&prefix);
        let entry = Entry::Decoded(Arc::new(prefix));
        let (result, bytes) = held(request(), |req, into| {
            write_decoded(req, Some(into), None, |out| {
                let written = entry.fill(req, out)?;
                assert_eq!(written, n);
                Ok(written)
            })
        });
        assert!(matches!(result, Ok(Served::Decoded)));
        assert_eq!(bytes, expected, "prefix length {n}");
    }
}
