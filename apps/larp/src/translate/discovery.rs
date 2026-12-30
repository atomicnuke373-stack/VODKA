//! Locate possible shader containers before reading their bodies. An archive can
//! carry its SGD5 signature after the records, and packed shaders precede raw
//! ones in the preparation order regardless of their offsets.

use std::borrow::Cow;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

use larp_game::sgd5;
use larp_shader::Container;
use memchr::memmem;

use super::MAX_FILE;

const BLOCK: usize = 1 << 20;
// Match larp-shader/src/dxbc.rs. Reject impossible tables before a large
// body can coalesce every other valid candidate into a single read.
const MAX_DXBC_PARTS: usize = 256;

fn reserve(buf: &mut Vec<u8>, size: usize) -> io::Result<()> {
    buf.try_reserve_exact(size)
        .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))
}

// Cover a marker at the last byte of a block, including the preceding
// kind and size in an SGD5 record or the rest of a raw DXBC header.
const BEFORE: usize = 6;
const AFTER: usize = 31;

// Most large files have no shader markers at all. Skip only proven empty
// prefixes. A hit still goes through all the ordinary header and body checks.
#[cfg(all(feature = "local-performance", not(feature = "continuation"), target_arch = "x86_64"))]
mod markers {
    use super::{sgd5, BEFORE};
    use std::arch::x86_64::*;

    const RAW: [u8; 4] = *b"DXBC";
    // The record marker documented by larp_game::sgd5. It can precede MAGIC.
    const PACKED: [u8; 4] = 0x000D_DCE7_u32.to_le_bytes();

    // None means no marker. Retain the six bytes preceding the first
    // unchecked group and never advance into next window's lookahead.
    pub(super) fn skip(data: &[u8], end: usize) -> Option<usize> {
        if data.len() < 4096 || !std::is_x86_feature_detected!("avx2") {
            return Some(0);
        }
        // SAFETY: AVX2 was checked above. No other CPU feature is required.
        let first = unsafe { first_group(data) }?;
        Some(first.saturating_sub(BEFORE).min(end))
    }

    fn exact(data: &[u8]) -> bool {
        data.windows(4).any(|w| w == RAW || w == PACKED || w == sgd5::MAGIC)
    }

    #[target_feature(enable = "avx2")]
    unsafe fn first_group(mut data: &[u8]) -> Option<usize> {
        let len = data.len();
        let prefix = |m: &[u8; 4]| i16::from_le_bytes([m[0], m[1]]);
        let raw = _mm256_set1_epi16(prefix(&RAW));
        let packed = _mm256_set1_epi16(prefix(&PACKED));
        let magic = _mm256_set1_epi16(prefix(sgd5::MAGIC));
        let mut checks = 0;
        // Two overlapping vector loads test all 32 starting positions,
        // including odd ones. Keep the last three bytes for the full match.
        while let Some(block) = data.first_chunk::<35>() {
            // SAFETY: both unaligned 32-byte loads lie inside this 35-byte slice.
            let (a, b) = unsafe {
                (
                    _mm256_loadu_si256(block.as_ptr().cast()),
                    _mm256_loadu_si256(block.as_ptr().add(1).cast()),
                )
            };
            let x = _mm256_or_si256(_mm256_cmpeq_epi16(a, raw), _mm256_cmpeq_epi16(b, raw));
            let y = _mm256_or_si256(_mm256_cmpeq_epi16(a, packed), _mm256_cmpeq_epi16(b, packed));
            let z = _mm256_or_si256(_mm256_cmpeq_epi16(a, magic), _mm256_cmpeq_epi16(b, magic));
            let any = _mm256_or_si256(x, _mm256_or_si256(y, z));
            if _mm256_movemask_epi8(any) != 0 {
                // Bound the extra scalar work even on repeated false prefixes.
                checks += 1;
                if checks == 128 || exact(block) {
                    return Some(len - data.len());
                }
            }
            data = &data[32..];
        }
        exact(data).then_some(len - data.len())
    }
}

// Nearby candidates share a read. Never split an overlapping pair:
// a nested marker must be visited only once, in its original order.
fn cover(spans: &mut Vec<Range<usize>>, bytes: Range<usize>) {
    if let Some(last) = spans.last_mut()
        && (bytes.start < last.end || bytes.end - last.start <= BLOCK)
    {
        last.end = last.end.max(bytes.end);
    } else {
        spans.push(bytes);
    }
}

// A small file and a candidate window use the same streaming paths. Stop
// before parsing the next container if the queue closes.
fn visit_slice(data: &[u8], packed: bool, emit: &mut impl FnMut(Cow<'_, [u8]>) -> bool) -> bool {
    if packed {
        return sgd5::unpacked(data).all(|bytes| emit(Cow::Owned(bytes)));
    }
    for at in memmem::find_iter(data, b"DXBC") {
        if let Ok(shader) = Container::parse(&data[at..])
            && !emit(Cow::Borrowed(shader.raw))
        {
            return false;
        }
    }
    true
}

#[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
fn open_scan(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    // This is only a cache hint for a full archive scan. Preserve the
    // original open path if the filesystem does not accept the hint.
    const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
    File::options().read(true).custom_flags(FILE_FLAG_SEQUENTIAL_SCAN)
        .open(path).or_else(|_| File::open(path))
}

/// Stop reading candidates as soon as the downstream queue declines a record.
pub(super) fn visit(path: &Path, mut emit: impl FnMut(Cow<'_, [u8]>) -> bool) -> io::Result<()> {
    #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
    let mut file = open_scan(path)?;
    #[cfg(not(all(windows, feature = "local-performance", not(feature = "continuation"))))]
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if len > MAX_FILE {
        return Ok(());
    }
    let len = len as usize;
    if len <= BLOCK {
        let mut data = Vec::new();
        reserve(&mut data, len)?;
        file.take(len as u64).read_to_end(&mut data)?;
        if sgd5::is_sgd5(&data) && !visit_slice(&data, true, &mut emit) {
            return Ok(());
        }
        visit_slice(&data, false, &mut emit);
        return Ok(());
    }
    scan(&mut file, len, emit)
}

fn scan(
    input: &mut (impl Read + Seek),
    len: usize,
    emit: impl FnMut(Cow<'_, [u8]>) -> bool,
) -> io::Result<()> {
    let (ranges, buf) = locate(input, len, || false)?;
    read_candidates(input, ranges, buf, emit)
}

struct Ranges {
    len: usize,
    raw: Vec<Range<usize>>,
    packed: Vec<Range<usize>>,
    archive: bool,
}

// Only the main thread seeks, parses, decompresses or submits. Return the
// window separately so a synchronous caller can reuse its allocation.
fn locate(
    input: &mut impl Read,
    mut len: usize,
    cancelled: impl Fn() -> bool,
) -> io::Result<(Ranges, Vec<u8>)> {
    let mut raw = Vec::new();
    let mut packed = Vec::new();
    let mut archive = false;
    let mut buf = Vec::new();
    reserve(&mut buf, len.min(BLOCK + BEFORE + AFTER))?;
    let mut previous = 0;
    let mut start = 0usize;
    while start < len {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let left = start.saturating_sub(BEFORE);
        let right = (start + BLOCK + AFTER).min(len);
        buf.drain(..left - previous);
        previous = left;
        // A file can shrink between metadata and either read. Only inspect
        // the bytes we received, including any complete records before EOF.
        let need = right - left - buf.len();
        if input.by_ref().take(need as u64).read_to_end(&mut buf)? < need {
            len = left + buf.len();
        }
        let until = (start + BLOCK).min(len);
        let data = &buf[..];
        #[cfg(all(feature = "local-performance", not(feature = "continuation"), target_arch = "x86_64"))]
        let (left, data) = if archive {
            (left, data)
        } else {
            let Some(skip) = markers::skip(data, until - left) else {
                start = until;
                continue;
            };
            // Only rebase this pass. The next drain uses the original left
            // in previous, and until still owns the next block boundary.
            let base = left + skip;
            start = start.max(base);
            (base, &data[skip..])
        };
        archive = archive || sgd5::is_sgd5(data);
        let from = start - left;
        let markers = &data[from..(until - left + 3).min(data.len())];
        for pos in memmem::find_iter(markers, b"DXBC") {
            // Size is only a read hint. Container::parse still validates
            // the complete header, offsets and parts below.
            let at = start + pos;
            if len - at >= 32 {
                let word = from + pos + 24;
                let size = u32::from_le_bytes(data[word..word + 4].try_into().unwrap()) as usize;
                let parts =
                    u32::from_le_bytes(data[word + 4..word + 8].try_into().unwrap()) as usize;
                if (32..=len - at).contains(&size)
                    && parts <= MAX_DXBC_PARTS
                    && parts <= (size - 32) / 4
                {
                    cover(&mut raw, at..at + size);
                }
            }
        }
        for (offset, size) in sgd5::record_headers(data) {
            let at = left + offset;
            if (start..until).contains(&at) && size <= len - at {
                cover(&mut packed, at - BEFORE..at + size);
            }
        }
        start = until;
    }
    Ok((Ranges { len, raw, packed, archive }, buf))
}

fn read_candidates(
    input: &mut (impl Read + Seek),
    ranges: Ranges,
    mut buf: Vec<u8>,
    mut emit: impl FnMut(Cow<'_, [u8]>) -> bool,
) -> io::Result<()> {
    let Ranges { mut len, raw, packed, archive } = ranges;
    for (spans, is_packed) in [(&packed, true), (&raw, false)] {
        if is_packed && !archive {
            continue;
        }
        for range in spans {
            if range.start >= len {
                break;
            }
            input.seek(SeekFrom::Start(range.start as u64))?;
            let size = range.end.min(len) - range.start;
            buf.clear();
            reserve(&mut buf, size)?;
            if input.by_ref().take(size as u64).read_to_end(&mut buf)? < size {
                len = range.start + buf.len();
            }
            if !visit_slice(&buf, is_packed, &mut emit) {
                return Ok(());
            }
        }
    }
    Ok(())
}

#[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Stamp {
    id: [u64; 3],
    len: u64,
    created: i64,
    written: i64,
    changed: i64,
}

#[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
fn stamp(file: &File) -> Option<Stamp> {
    use std::os::windows::io::{AsRawHandle, RawHandle};

    // Same FILE_ID_INFO query as larp-gpu's dlss/nr/runtime.rs. Stable
    // std metadata alone doesn't expose the 128-bit ID or ChangeTime.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(file: RawHandle, class: i32, data: *mut u8, size: u32) -> i32;
    }
    #[repr(C)]
    #[derive(Default)]
    struct Basic {
        created: i64,
        _accessed: i64, // reads can change this
        written: i64,
        changed: i64,
        _attributes: u32,
    }
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    let mut id = [0u64; 3]; // volume serial followed by FILE_ID_128
    let mut basic = Basic::default();
    let handle = file.as_raw_handle();
    // SAFETY: the borrowed File outlives both synchronous queries. FileIdInfo
    // (18) and FileBasicInfo (0) have the matching aligned writable layouts.
    let ok = unsafe {
        GetFileInformationByHandleEx(handle, 18, id.as_mut_ptr().cast(), size_of_val(&id) as u32) != 0
            && GetFileInformationByHandleEx(handle, 0, (&raw mut basic).cast(), size_of_val(&basic) as u32) != 0
    };
    if !ok || id[0] == 0 || id[1..] == [0, 0] || basic.created <= 0 || basic.written <= 0 || basic.changed <= 0 {
        return None;
    }
    Some(Stamp {
        id, len: metadata.len(), created: basic.created, written: basic.written, changed: basic.changed,
    })
}

#[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
fn current_stamp(path: &Path) -> Option<Stamp> {
    use std::os::windows::fs::OpenOptionsExt;
    // LastWriteTime can lag until a writer closes. Check only while no
    // writer has the path open. Drop this probe before either read path.
    const SHARE_READ_DELETE: u32 = 1 | 4;
    let file = File::options().read(true).share_mode(SHARE_READ_DELETE).open(path).ok()?;
    stamp(&file)
}

#[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
struct Plan {
    file: File,
    stamp: Stamp,
    ranges: Ranges,
}

// A speculative error must never make a readable file disappear. Only
// foreground reads decide what to skip or report as an allocation error.
#[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
fn lookahead(path: &Path, minimum: u64, cancelled: impl Fn() -> bool) -> Option<Plan> {
    let mut file = open_scan(path).ok()?;
    let before = stamp(&file)?;
    if !(minimum..=MAX_FILE).contains(&before.len) {
        return None;
    }
    // cover coalesces nearby ranges. At most two new spans per block per
    // kind. Plans keep the original handle but no buffered shader bodies.
    let (ranges, _) = locate(&mut file, before.len as usize, cancelled).ok()?;
    if ranges.len as u64 != before.len || stamp(&file)? != before {
        return None;
    }
    Some(Plan { file, stamp: before, ranges })
}

pub(super) struct Input<'a> {
    pub(super) path: &'a Path,
    #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
    ready: Option<Plan>,
}

impl<'a> Input<'a> {
    fn plain(path: &'a Path) -> Self {
        Self {
            path,
            #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
            ready: None,
        }
    }

    pub(super) fn visit(self, emit: impl FnMut(Cow<'_, [u8]>) -> bool) -> io::Result<()> {
        #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
        if let Some(mut plan) = self.ready {
            // An earlier callback could have replaced the path or edited
            // this same file. Keep the old ID live until the fresh open.
            if current_stamp(self.path) == Some(plan.stamp) {
                return read_candidates(&mut plan.file, plan.ranges, Vec::new(), emit);
            }
        }
        visit(self.path, emit)
    }
}

// Never enumerate the rest of a tree up front. File numbers and all
// callbacks stay on the caller, including errors from speculative reads.
pub(super) fn ordered<P: AsRef<Path>, E>(
    paths: impl IntoIterator<Item = P>,
    process: impl FnMut(usize, Input<'_>) -> Result<(), E>,
) -> Result<(), E> {
    #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
    {
        rolling(paths, 32 * BLOCK as u64, process)
    }
    #[cfg(not(all(windows, feature = "local-performance", not(feature = "continuation"))))]
    {
        let mut process = process;
        for (i, path) in paths.into_iter().enumerate() {
            process(i + 1, Input::plain(path.as_ref()))?;
        }
        Ok(())
    }
}

#[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
fn rolling<P: AsRef<Path>, E>(
    paths: impl IntoIterator<Item = P>, minimum: u64,
    mut process: impl FnMut(usize, Input<'_>) -> Result<(), E>,
) -> Result<(), E> {
    use std::collections::VecDeque;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;

    // One reply per file, consumed in input order. An earlier submission
    // error takes precedence even over a panic scanning a later file.
    type Reply = mpsc::SyncSender<thread::Result<Option<Plan>>>;

    // An early queue error or unwind must not wait for an entire archive.
    struct Cancel<'a>(&'a AtomicBool);
    impl Drop for Cancel<'_> {
        fn drop(&mut self) {
            self.0.store(true, Relaxed);
        }
    }

    let large = |path: &Path| path.metadata().is_ok_and(|m| (minimum..=MAX_FILE).contains(&m.len()));
    let mut paths = paths.into_iter().enumerate().peekable();
    while let Some((i, path)) = paths.next() {
        let path = path.as_ref();
        // Never look beyond either primary before it has fed the translators.
        if i < 2 || !large(path) {
            process(i + 1, Input::plain(path))?;
            continue;
        }
        let Some(second) = paths.next_if(|(_, next)| large(next.as_ref())) else {
            process(i + 1, Input::plain(path))?;
            continue;
        };
        let third = paths.next_if(|(_, next)| large(next.as_ref()));
        let cancelled = AtomicBool::new(false);
        thread::scope(|scope| -> Result<(), E> {
            // At most the head and two successors, regardless of archive
            // count. The caller scans the first file while workers start.
            let (jobs, inbox) = mpsc::sync_channel::<(PathBuf, Reply)>(3);
            let inbox = Arc::new(Mutex::new(inbox));
            for _ in 0..1 + usize::from(third.is_some()) {
                let inbox = Arc::clone(&inbox);
                let stop = &cancelled;
                let _ = thread::Builder::new().spawn_scoped(scope, move || loop {
                    // Do not hold the receiver mutex during I/O.
                    let job = inbox.lock().unwrap_or_else(|e| e.into_inner()).recv();
                    let Ok((path, reply)) = job else { break };
                    if stop.load(Relaxed) {
                        break;
                    }
                    let result = std::panic::catch_unwind(|| lookahead(&path, minimum, || stop.load(Relaxed)));
                    if reply.send(result).is_err() {
                        break;
                    }
                });
            }
            // If both spawns failed, dropping the last receiver disconnects
            // all replies and the caller takes the ordinary visit path.
            drop(inbox);
            let queue = |(n, path): (usize, P)| {
                let (reply, receive) = mpsc::sync_channel(1);
                let _ = jobs.try_send((path.as_ref().to_owned(), reply));
                (n, path, receive)
            };
            let mut pending = VecDeque::with_capacity(2);
            let _stop = Cancel(&cancelled);
            pending.push_back(queue(second));
            if let Some(next) = third {
                pending.push_back(queue(next));
            }
            process(i + 1, Input::plain(path))?;
            while let Some((j, path, receive)) = pending.pop_front() {
                // Refill before waiting. A worker finishing a short archive
                // can start the next even while the head is still reading.
                if !pending.is_empty()
                    && let Some(next) = paths.next_if(|(_, next)| large(next.as_ref()))
                {
                    pending.push_back(queue(next));
                }
                let ready = match receive.recv() {
                    Ok(Ok(plan)) => plan,
                    Ok(Err(panic)) => std::panic::resume_unwind(panic),
                    Err(_) => None,
                };
                process(j + 1, Input { path: path.as_ref(), ready })?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::sources;
    use super::*;
    use std::io::Cursor;

    fn scan(
        input: &mut (impl Read + Seek),
        len: usize,
        mut emit: impl FnMut(Cow<'_, [u8]>),
    ) -> io::Result<()> {
        super::scan(input, len, |bytes| {
            emit(bytes);
            true
        })
    }

    // Raw deflate containing the same empty DXBC as the small-file scan fixture.
    const PACKED: &[u8] = b"\x00\x32\x17\0\0\0\xe7\xdc\x0d\0\x17\0\0\0\x20\0\0\0\x73\x89\x70\x72\x66\xc0\x02\x14\xa0\x34\x00";

    #[cfg(all(feature = "local-performance", not(feature = "continuation"), target_arch = "x86_64"))]
    #[test]
    fn discovery_marker_screen_keeps_every_start_position_and_tail() {
        let (at, size) = sgd5::record_headers(PACKED).next().unwrap();
        assert_eq!(at + size, PACKED.len());
        let mut buf = [0u8; 4096 + 31];
        if !std::is_x86_feature_detected!("avx2") {
            assert_eq!(markers::skip(&buf, buf.len()), Some(0));
            return;
        }
        assert_eq!(markers::skip(&buf, buf.len()), None);
        assert_eq!(markers::skip(&buf[..4095], 4095), Some(0));
        for marker in [b"DXBC".as_slice(), sgd5::MAGIC, &PACKED[at..at + 4]] {
            for shift in 0..32 {
                let data = &mut buf[..4096 + shift];
                for start in [shift, 63 + shift, data.len() - 4] {
                    data[start..start + 4].copy_from_slice(marker);
                    let group = start / 32 * 32;
                    assert_eq!(markers::skip(data, data.len()), Some(group.saturating_sub(BEFORE)),
                        "{marker:?} at {start}");
                    data[start..start + 4].fill(0);
                }
            }
        }
    }

    #[cfg(all(feature = "local-performance", not(feature = "continuation"), target_arch = "x86_64"))]
    #[test]
    fn discovery_marker_screen_matches_all_sources_after_empty_and_noisy_windows() {
        let mut data = vec![0; 5 * BLOCK + 2];
        // Repeated prefix collisions should fall back, never cost a scalar
        // search over a whole file or produce a phantom shader.
        for block in data[..BLOCK].chunks_exact_mut(32) {
            block[..6].copy_from_slice(b"DXSG\xe7\xdc");
        }
        assert!(markers::skip(&data[..BLOCK], BLOCK).is_some());
        let p = 2 * BLOCK - BEFORE - 1;
        data[p..p + PACKED.len()].copy_from_slice(PACKED);
        let r = 3 * BLOCK - 3;
        data[r..r + 32].copy_from_slice(&raw(7, 32));
        assert_eq!(compare(&data), [raw(7, 32)]);
        data[5 * BLOCK - 2..].copy_from_slice(sgd5::MAGIC);
        assert_eq!(compare(&data), [raw(0, 32), raw(7, 32)]);
    }

    #[cfg(all(feature = "local-performance", not(feature = "continuation"), target_arch = "x86_64"))]
    #[test]
    fn discovery_marker_screen_stops_before_the_last_false_prefix() {
        let mut data = vec![0; BLOCK + 128];
        let last = BLOCK - 32;
        for block in data[BLOCK - 128 * 32..last].chunks_exact_mut(32) {
            block[..6].copy_from_slice(b"DXSG\xe7\xdc");
        }
        let avx2 = std::is_x86_feature_detected!("avx2");
        if avx2 {
            assert_eq!(markers::skip(&data, BLOCK), None);
        }
        data[last..last + 2].copy_from_slice(b"DX");
        assert_eq!(markers::skip(&data, BLOCK), Some(if avx2 { last - BEFORE } else { 0 }));
        // The 128th group is unverified, including its last possible start.
        let p = BLOCK - 1 - BEFORE;
        data[p..p + PACKED.len()].copy_from_slice(PACKED);
        data[BLOCK + 32..BLOCK + 64].copy_from_slice(&raw(3, 32));
        data[BLOCK + 124..].copy_from_slice(sgd5::MAGIC);
        assert_eq!(compare(&data), [raw(0, 32), raw(3, 32)]);
    }

    #[cfg(all(feature = "local-performance", not(feature = "continuation"), target_arch = "x86_64"))]
    #[test]
    fn discovery_marker_screen_rebases_only_the_current_window() {
        let mut data = vec![0; 4 * BLOCK + 2];
        // An aligned late marker needs all six preceding bytes. The second
        // marker starts a block and needs metadata from the previous one.
        for at in [BLOCK - 32, 3 * BLOCK] {
            let p = at - BEFORE;
            data[p..p + PACKED.len()].copy_from_slice(PACKED);
        }
        // The second window sees this raw marker only in lookahead. Its
        // body must be visited once at the absolute offset in window three.
        let r = 2 * BLOCK + AFTER - 4;
        data[r..r + 32].copy_from_slice(&raw(9, 32));
        if std::is_x86_feature_detected!("avx2") {
            let window = &data[BLOCK - BEFORE..2 * BLOCK + AFTER];
            assert_eq!(markers::skip(window, BLOCK + BEFORE), Some(BLOCK + BEFORE));
        }
        assert_eq!(compare(&data), [raw(9, 32)]);
        data[4 * BLOCK - 2..].copy_from_slice(sgd5::MAGIC);
        assert_eq!(compare(&data), [raw(0, 32), raw(0, 32), raw(9, 32)]);
    }

    #[cfg(all(feature = "local-performance", not(feature = "continuation"), target_arch = "x86_64"))]
    #[test]
    #[ignore = "manual optimized-build comparison of first-pass marker searches only"]
    fn discovery_marker_screen_cost() {
        fn probes(data: &[u8], screen: bool) -> (bool, usize, usize) {
            let end = BEFORE + BLOCK;
            let skip = if screen {
                let Some(skip) = markers::skip(data, end) else { return (false, 0, 0) };
                skip
            } else {
                0
            };
            let suffix = &data[skip..];
            let raw = &data[BEFORE.max(skip)..end + 3];
            (sgd5::is_sgd5(suffix), memmem::find_iter(raw, b"DXBC").count(),
                sgd5::record_headers(suffix).count())
        }
        fn measure(label: &str, data: &[u8]) {
            let expected = probes(data, false);
            assert_eq!(probes(data, true), expected);
            for screen in [false, true, true, false] {
                let start = std::time::Instant::now();
                for _ in 0..128 {
                    assert_eq!(probes(std::hint::black_box(data), screen), expected);
                }
                let ns = start.elapsed().as_nanos() / 128;
                eprintln!("{label} screen={screen} ns/window={ns} hits={expected:?}");
            }
        }
        assert!(std::is_x86_feature_detected!("avx2"), "requires AVX2 to compare both paths");
        let mut data = vec![0; BLOCK + BEFORE + AFTER];
        measure("zero", &data);
        let mut x = 0x9e37_79b9u32;
        for b in &mut data {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            *b = x as u8;
        }
        measure("noise", &data);
        data[BLOCK - 4..BLOCK].copy_from_slice(b"DXBC");
        measure("late", &data);
        for part in data.chunks_exact_mut(4096) {
            part[..PACKED.len()].copy_from_slice(PACKED);
            part[128..132].copy_from_slice(b"DXBC");
        }
        measure("dense", &data);
    }

    fn raw(id: u8, size: usize) -> Vec<u8> {
        let mut data = vec![0; size];
        data[..4].copy_from_slice(b"DXBC");
        data[4] = id;
        data[24..28].copy_from_slice(&(size as u32).to_le_bytes());
        data
    }

    fn compare(data: &[u8]) -> Vec<Vec<u8>> {
        let expected: Vec<_> = sources(data)
            .into_iter()
            .filter_map(|source| source.bytes().map(Cow::into_owned))
            .collect();
        let mut got = Vec::new();
        scan(&mut Cursor::new(data), data.len(), |s| {
            got.push(s.into_owned())
        })
        .unwrap();
        assert_eq!(got, expected);
        got
    }

    #[test]
    fn discovery_lookahead_stops_between_windows_and_defers_all_body_reads() {
        let mut data = vec![0; 3 * BLOCK];
        data[BLOCK..BLOCK + 32].copy_from_slice(&raw(1, 32));
        data[BLOCK + 32..BLOCK + 64].copy_from_slice(&raw(2, 32));
        let len = data.len();
        let mut input = Cursor::new(data);
        let stop = std::cell::Cell::new(false);
        let err = locate(&mut input, len, || stop.replace(true)).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert_eq!(input.position(), (BLOCK + AFTER) as u64);

        input.set_position(0);
        let (ranges, _) = locate(&mut input, len + BLOCK, || false).unwrap();
        assert_eq!(ranges.len, len);
        assert_eq!(input.position(), len as u64);
        // Only the candidate pass sees this later body and shorter EOF.
        input.get_mut()[BLOCK + 4] = 7;
        input.get_mut().truncate(BLOCK + 63);
        let mut ids = Vec::new();
        read_candidates(&mut input, ranges, Vec::new(), |s| {
            ids.push(s[4]);
            true
        }).unwrap();
        assert_eq!(ids, [7]);
    }

    #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
    #[test]
    fn discovery_lookahead_rechecks_the_path_after_locate_before_delivery() -> io::Result<()> {
        fn pending(path: &Path) -> Input<'_> {
            let ready = lookahead(path, (BLOCK + 1) as u64, || false);
            assert!(ready.is_some(), "expected a complete speculative scan");
            Input { path, ready }
        }
        fn ids(input: Input<'_>) -> io::Result<Vec<u8>> {
            let mut ids = Vec::new();
            input.visit(|s| {
                ids.push(s[4]);
                true
            })?;
            Ok(ids)
        }

        let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("vodka-mutable-{}-{nonce}", std::process::id()));
        let old = path.with_extension("old");
        let mut data = vec![0; BLOCK + 128];
        data[..32].copy_from_slice(&raw(1, 32));

        // The worker's failed open is speculative. The foreground can
        // still find a readable file by the time it reaches this path.
        let missing = lookahead(&path, (BLOCK + 1) as u64, || false);
        assert!(missing.is_none());
        std::fs::write(&path, &data)?;
        assert_eq!(ids(Input { path: &path, ready: missing })?, [1]);

        // No timing or sleeps: every edit below happens after the completed
        // first pass, before the callback starts reading candidate bodies.
        let indexed = pending(&path);
        let modified = path.metadata()?.modified()?;
        std::fs::rename(&path, &old)?;
        data[..32].fill(0);
        data[BLOCK..BLOCK + 32].copy_from_slice(&raw(2, 32));
        std::fs::write(&path, &data)?;
        File::options().write(true).open(&path)?.set_modified(modified)?;
        assert_eq!(ids(indexed)?, [2]); // same length and last-write, different file
        std::fs::remove_file(&old)?;

        let indexed = pending(&path);
        data[BLOCK..BLOCK + 32].fill(0);
        data[..32].copy_from_slice(&raw(3, 32));
        std::fs::write(&path, &data)?;
        File::options().write(true).open(&path)?.set_modified(std::time::UNIX_EPOCH)?;
        assert_eq!(ids(indexed)?, [3]); // moved marker in the same file

        let indexed = pending(&path);
        let mut writer = File::options().write(true).open(&path)?;
        writer.seek(SeekFrom::Start(BLOCK as u64))?;
        std::io::Write::write_all(&mut writer, &raw(7, 32))?;
        assert!(current_stamp(&path).is_none());
        assert_eq!(ids(indexed)?, [3, 7]); // active writer, use normal sharing
        drop(writer);
        std::fs::write(&path, &data)?;

        let indexed = pending(&path);
        data.extend(raw(4, 32));
        std::fs::write(&path, &data)?;
        assert_eq!(ids(indexed)?, [3, 4]);
        let indexed = pending(&path);
        std::fs::write(&path, [raw(5, 32), raw(6, 32)].concat())?;
        assert_eq!(ids(indexed)?, [5, 6]); // now the small-file path

        // A same-size mutation during the pass also invalidates the plan.
        // The cancellation probe runs just after the initial stamp.
        std::fs::write(&path, &data)?;
        File::options().write(true).open(&path)?.set_modified(std::time::UNIX_EPOCH)?;
        let changed = lookahead(&path, (BLOCK + 1) as u64, || {
            let later = std::time::UNIX_EPOCH + std::time::Duration::from_secs(60);
            File::options().write(true).open(&path).unwrap().set_modified(later).unwrap();
            false
        });
        assert!(changed.is_none());
        // A short pass cannot supply a plan even if it found a complete prefix.
        let short = lookahead(&path, (BLOCK + 1) as u64, || {
            File::options().write(true).open(&path).unwrap().set_len(32).unwrap();
            false
        });
        assert!(short.is_none());
        assert_eq!(ids(Input { path: &path, ready: short })?, [3]);

        std::fs::write(&path, &data)?;
        let indexed = pending(&path);
        std::fs::rename(&path, &old)?;
        assert_eq!(ids(indexed).unwrap_err().kind(), io::ErrorKind::NotFound);
        std::fs::remove_file(old)
    }

    #[cfg(all(windows, feature = "local-performance", not(feature = "continuation")))]
    #[test]
    fn discovery_pairs_keep_order_across_small_files_and_stop_on_the_first_submit_error() -> io::Result<()> {
        let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("vodka-paired-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&root)?;
        let small = root.join("small");
        let a = root.join("a");
        let b = root.join("b");
        std::fs::write(&small, raw(9, 32))?;
        let mut data = vec![0; 2 * BLOCK + 4];
        data[..32].copy_from_slice(&raw(1, 32));
        data[BLOCK - 1..BLOCK + 31].copy_from_slice(&raw(2, 32));
        std::fs::write(&a, &data)?;
        data[4] = 3;
        data[BLOCK - 1 - BEFORE..BLOCK - 1 - BEFORE + PACKED.len()].copy_from_slice(PACKED);
        data[2 * BLOCK..].copy_from_slice(b"SGD5");
        std::fs::write(&b, &data)?;
        // A pair, a singleton, then an uneven run longer than the window.
        let c = root.join("c");
        data.resize(5 * BLOCK + 16, 0);
        data[5 * BLOCK - 32..5 * BLOCK].copy_from_slice(&raw(4, 32));
        std::fs::write(&c, &data)?;
        let paths = [&a, &b, &a, &b, &small, &b, &small, &b, &c, &a, &b, &c, &a, &b];
        let caller = std::thread::current().id();
        let mut serial = Vec::new();
        for (i, path) in paths.iter().enumerate() {
            visit(path, |s| {
                serial.push((i + 1, s.into_owned()));
                true
            })?;
        }
        let walked = std::cell::Cell::new(0);
        let mut actual = Vec::new();
        let mut reports = Vec::new();
        let iter = paths.into_iter().inspect(|_| walked.set(walked.get() + 1));
        let minimum = (BLOCK + 1) as u64;
        rolling(iter, minimum, |files, input| -> io::Result<()> {
            assert_eq!(std::thread::current().id(), caller);
            assert_eq!(input.path, paths[files - 1].as_path());
            assert_eq!(input.ready.is_some(), files == 4 || files >= 9);
            assert!(walked.get() <= files + if files > 2 { 2 } else { 0 });
            if files >= 8 {
                assert_eq!(walked.get(), (files + 2).min(paths.len()));
            }
            input.visit(|s| {
                assert_eq!(std::thread::current().id(), caller);
                actual.push((files, s.into_owned()));
                true
            })?;
            reports.push(files);
            Ok(())
        })?;
        assert_eq!(actual, serial);
        assert_eq!(reports, (1..=paths.len()).collect::<Vec<_>>());
        assert_eq!(actual.iter().filter(|(n, _)| *n == 4).map(|(_, s)| s[4]).collect::<Vec<_>>(), [0, 3]);

        for stop in [1, 2, 3, 4, 8, 9, 10, 11, 13, 14] {
            walked.set(0);
            let iter = paths.into_iter().inspect(|_| walked.set(walked.get() + 1));
            let mut ids = Vec::new();
            let error = rolling(iter, minimum, |files, input| -> io::Result<()> {
                if files < stop {
                    return Ok(());
                }
                assert_eq!(files, stop);
                input.visit(|s| {
                    ids.push(s[4]);
                    false
                })?;
                Err(io::Error::other("queue closed"))
            }).unwrap_err();
            assert_eq!(error.to_string(), "queue closed");
            assert_eq!(ids, [serial.iter().find(|(n, _)| *n == stop).unwrap().1[4]]);
            assert_eq!(walked.get(), match stop {
                1 | 2 => stop,
                3 | 4 => 5, // peeked the first small file, no further
                _ => (stop + 2).min(paths.len()),
            });
        }

        // An unwind while two later reads can still be in flight must
        // preserve the caller's panic and relinquish all worker handles.
        let panic = std::panic::catch_unwind(|| {
            rolling(paths, minimum, |files, _| -> io::Result<()> {
                if files == 9 {
                    panic!("stopped in callback");
                }
                Ok(())
            })
        }).unwrap_err();
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"stopped in callback"));

        // The same path appears twice. After its first plan has arrived,
        // replace the archive with a small file before visiting it. Its
        // second occurrence has not even been enumerated yet.
        let mut changed = Vec::new();
        rolling(paths, minimum, |files, input| -> io::Result<()> {
            if files == 9 {
                assert!(input.ready.is_some());
                std::fs::write(&c, raw(8, 32))?;
            }
            if files == 12 {
                assert!(input.ready.is_none());
            }
            input.visit(|s| {
                if matches!(files, 9 | 12) {
                    changed.push((files, s[4]));
                }
                true
            })
        })?;
        assert_eq!(changed, [(9, 8), (12, 8)]);
        std::fs::remove_file(a)?;
        std::fs::remove_file(b)?;
        std::fs::remove_file(c)?;
        std::fs::remove_file(small)?;
        std::fs::remove_dir(root)
    }

    #[test]
    fn packed_records_precede_raw_and_can_stop_both_scan_paths() -> io::Result<()> {
        let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("vodka-mixed-{}-{nonce}", std::process::id()));
        for padding in [0, BLOCK] {
            let mut data = raw(1, 32);
            data.extend_from_slice(PACKED);
            data.extend_from_slice(PACKED);
            data.resize(data.len() + padding, 0);
            data.extend_from_slice(b"SGD5");
            std::fs::write(&path, data)?;
            let mut ids = Vec::new();
            visit(&path, |bytes| {
                ids.push(bytes[4]);
                false
            })?;
            assert_eq!(ids, [0]);
            ids.clear();
            visit(&path, |bytes| {
                ids.push(bytes[4]);
                true
            })?;
            std::fs::remove_file(&path)?;
            assert_eq!(ids, [0, 0, 1]);
        }
        Ok(())
    }

    #[test]
    fn split_headers_and_late_archive_magic_keep_packed_then_raw_order() {
        for offset in [
            BLOCK - 31,
            BLOCK - 3,
            BLOCK - 1,
            BLOCK,
            BLOCK + 1,
            BLOCK + 5,
        ] {
            let mut data = vec![0; 3 * BLOCK + 2];
            data[..32].copy_from_slice(&raw(1, 32));
            data[offset..offset + 32].copy_from_slice(&raw(2, 32));
            let start = BLOCK + offset - BEFORE;
            data[start..start + PACKED.len()].copy_from_slice(PACKED);
            data[3 * BLOCK - 2..].copy_from_slice(b"SGD5");
            let got = compare(&data);
            assert_eq!(got, [raw(0, 32), raw(1, 32), raw(2, 32)]);
            data[3 * BLOCK - 2] = 0;
            assert_eq!(compare(&data).len(), 2);
        }
    }

    #[test]
    fn nested_and_repeated_raw_containers_are_emitted_once_per_offset() {
        let mut data = raw(1, 2 * BLOCK + 32);
        for at in [BLOCK - 1, BLOCK + 31, 2 * BLOCK] {
            data[at..at + 32].copy_from_slice(&raw(2, 32));
        }
        assert_eq!(compare(&data).len(), 4);
    }

    #[test]
    fn invalid_lengths_corrupt_bodies_and_incomplete_tails_do_not_hide_valid_records() {
        let mut data = vec![0; BLOCK + 512];
        data[..4].copy_from_slice(b"SGD5");
        data[16..48].copy_from_slice(&raw(1, 32));
        data[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        data[64..96].copy_from_slice(&raw(2, 32));
        data[92..96].copy_from_slice(&1u32.to_le_bytes());
        data[128..128 + PACKED.len()].copy_from_slice(PACKED);
        data[146] = 0xff;
        data[BLOCK..BLOCK + 32].copy_from_slice(&raw(3, 32));
        data.extend_from_slice(&PACKED[..PACKED.len() - 1]);
        assert_eq!(compare(&data), [raw(3, 32)]);
        data.extend_from_slice(b"DXBC");
        compare(&data);
    }

    #[test]
    fn dense_input_handles_short_reads_without_requesting_the_whole_file() {
        struct ShortReads(Cursor<Vec<u8>>);
        impl Read for ShortReads {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                assert!(buf.len() <= BLOCK + BEFORE + AFTER);
                let len = buf.len().min(8191);
                self.0.read(&mut buf[..len])
            }
        }
        impl Seek for ShortReads {
            fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
                self.0.seek(pos)
            }
        }

        let data = raw(7, 16384).repeat(192);
        let len = data.len();
        let mut input = ShortReads(Cursor::new(data));
        let mut count = 0;
        scan(&mut input, len, |s| {
            assert_eq!(s.len(), 16384);
            count += 1;
        })
        .unwrap();
        assert_eq!(count, 192);
    }

    #[test]
    fn invalid_part_count_does_not_force_a_whole_file_reread() {
        let mut data = vec![0; 3 * BLOCK];
        data[..4].copy_from_slice(b"DXBC");
        data[24..28].copy_from_slice(&(3 * BLOCK as u32).to_le_bytes());
        data[BLOCK..BLOCK + 32].copy_from_slice(&raw(1, 32));
        data[2 * BLOCK..2 * BLOCK + 32].copy_from_slice(&raw(2, 32));
        // 257 offsets fit in the declared body but exceed the parser's limit.
        for count in [257u32, u32::MAX] {
            data[28..32].copy_from_slice(&count.to_le_bytes());
            assert!(Container::parse(&data).is_err());
            let mut input = Cursor::new(&data);
            let mut ids = Vec::new();
            scan(&mut input, data.len(), |bytes| ids.push(bytes[4])).unwrap();
            assert_eq!(ids, [1, 2]);
            assert_eq!(input.position(), (2 * BLOCK + 32) as u64);
        }
    }

    #[test]
    fn failed_buffer_growth_is_reported_as_out_of_memory() {
        let err = reserve(&mut Vec::new(), usize::MAX).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::OutOfMemory);
    }

    #[test]
    fn truncation_on_either_pass_preserves_complete_records() {
        struct Shrinking(Cursor<Vec<u8>>);
        impl Read for Shrinking {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.0.read(buf)
            }
        }
        impl Seek for Shrinking {
            fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
                self.0.get_mut().truncate(BLOCK + 63);
                self.0.seek(pos)
            }
        }

        let mut data = vec![0; BLOCK];
        data.extend(raw(1, 32));
        data.extend(raw(2, 32));
        let mut prefix = Cursor::new(&data[..data.len() - 1]);
        let mut first = Vec::new();
        scan(&mut prefix, data.len(), |s| first.push(s.into_owned())).unwrap();
        assert_eq!(first, [raw(1, 32)]);
        let len = data.len();
        let mut second = Vec::new();
        scan(&mut Shrinking(Cursor::new(data)), len, |s| {
            second.push(s.into_owned())
        })
        .unwrap();
        assert_eq!(second, first);
    }
}
