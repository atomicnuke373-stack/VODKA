//! Explicit PSO data for ordinary Full preparation, isolated from the game's
//! pipelines. Only a qualified descriptor check inside the crash journal may
//! use it. Sampling, forced and evidence checks still enter the driver cold.
//! The live pipeline list and title cache are never touched by this path.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, atomic::{AtomicU64, Ordering::Relaxed}};

static SUBMITTED: AtomicU64 = AtomicU64::new(0);
static LOADED: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
static MESH_REFUSED: AtomicU64 = AtomicU64::new(0);
static CREATED: AtomicU64 = AtomicU64::new(0);
const MAX_TOTAL: u64 = 1 << 30;
const MAX_ENTRY: u64 = 8 << 20;
const MAX_CALLS: u64 = 24576;

fn disk_room(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    #[link(name="kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(path: *const u16, available: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let text: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut available = 0;
    // SAFETY: path is terminated and remains live, two optional results are null.
    let ok = unsafe {
        GetDiskFreeSpaceExW(text.as_ptr(), &mut available, std::ptr::null_mut(), std::ptr::null_mut())
    };
    ok != 0 && available >= 4 * MAX_TOTAL
}


// The lock serializes ordinary runs using this private cache only.
// A marker created before any driver load persists on process failure.
// Advance the *entire* key namespace in that case, including sibling
// containers sharing a descriptor. Never delete a retired entry on recovery.
struct Generation {
    _lock: std::fs::File,
    marker: PathBuf,
    number: u8,
    mesh_revision: Option<u8>,
    initial: u64,
    remaining: u64,
}
static GENERATION: OnceLock<Generation> = OnceLock::new();
static ISSUED: AtomicU64 = AtomicU64::new(0);

fn directory(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && m.file_attributes() & 0x400 == 0)
}

fn inspect(path: &Path, depth: usize, bytes: &mut u64, items: &mut u64) -> Option<()> {
    use std::os::windows::fs::MetadataExt;
    if depth > 2 || !directory(path) { return None; }
    for entry in std::fs::read_dir(path).ok()? {
        let entry = entry.ok()?;
        let meta = entry.metadata().ok()?;
        *items += 1;
        if *items > MAX_CALLS + 1024 || meta.file_attributes() & 0x400 != 0 { return None; }
        if meta.is_dir() {
            inspect(&entry.path(), depth + 1, bytes, items)?;
        } else if meta.is_file() {
            *bytes = bytes.checked_add(meta.len()).filter(|&n| n <= MAX_TOTAL)?;
        } else {
            return None;
        }
    }
    Some(())
}

// A failed driver load can return a usable fresh PSO. Do not give the
// rejected mesh blob to the driver again. On a *clean* end with refusals
// confined to mesh, advance just its names. A crash or any uncertainty
// still leaves the original marker in place for the entire generation.
fn mesh_marker(path: &Path, generation: u8, revision: u8) -> PathBuf {
    path.join(format!("retired-mesh-v1-{generation}-{revision}"))
}

fn available_mesh(path: &Path, generation: u8) -> Option<u8> {
    for revision in 0..8 {
        match std::fs::symlink_metadata(mesh_marker(path, generation, revision)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(revision),
            Ok(_) => (),
            Err(_) => return None,
        }
    }
    None
}

fn finish_refusals(store: &Generation, refused: u64, mesh: u64) -> bool {
    if refused != mesh { return false; }
    if refused == 0 { return true; }
    let (Some(parent), Some(rev)) = (store.marker.parent(), store.mesh_revision) else { return false; };
    let file = mesh_marker(parent, store.number, rev);
    use std::io::Write;
    std::fs::OpenOptions::new().write(true).create_new(true).open(file)
        .and_then(|mut f| { f.write_all(b"retired")?; f.sync_all() }).is_ok()
}

fn generation(path: &Path) -> Option<Generation> {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    if !directory(path) || !disk_room(path) { return None; }
    // Open existing or create. Never follow a junction or truncate data.
    let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .share_mode(0).custom_flags(0x0020_0000).open(path.join("exclusive-v1")).ok()?;
    let (mut bytes, mut items) = (0, 0);
    inspect(path, 0, &mut bytes, &mut items)?;
    for number in 0u8..8 {
        let marker = path.join(format!("pending-v1-{number}"));
        match OpenOptions::new().write(true).create_new(true).open(&marker) {
            Ok(mut f) => {
                use std::io::Write;
                f.write_all(b"pending").ok()?;
                f.sync_all().ok()?;
                return Some(Generation { _lock: lock, marker, number, mesh_revision: available_mesh(path, number),
                    initial: bytes.checked_add(14)?,
                    remaining: MAX_CALLS.saturating_sub(items) });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

pub fn open(path: PathBuf) -> bool {
    if !path.is_absolute() || path.file_name().and_then(|s| s.to_str()) != Some("preparation-094")
        || super::blobs::dir().is_some() { return false; }
    let Some(storage) = generation(&path) else { return false };
    super::blobs::use_pipeline_cache(path.clone());
    super::blobs::dir() == Some(&path) && GENERATION.set(storage).is_ok()
}

pub fn finish() {
    if let Some(store) = GENERATION.get() {
        super::blobs::finish_offline();
        summarize_worker_time();
        tracing::info!(revision = ?store.mesh_revision, refused = MESH_REFUSED.load(Relaxed),
            "offline mesh validation v1");
        let outcome = super::blobs::cache_summary();
        // A failed write cannot establish replacement of a refused entry.
        if outcome.pending_writes == 0 && outcome.write_failed == 0
            && finish_refusals(store, REFUSED.load(Relaxed), MESH_REFUSED.load(Relaxed))
            && std::fs::read(&store.marker).is_ok_and(|v| v == b"pending")
        {
            let _ = std::fs::remove_file(&store.marker);
        }
        tracing::info!(
            generation = store.number, initial_bytes = store.initial,
            created = CREATED.load(Relaxed), loaded = LOADED.load(Relaxed),
            rejected = REFUSED.load(Relaxed), queued_bytes = SUBMITTED.load(Relaxed),
            "offline driver blobs v1"
        );
    }
}

pub(super) fn limited_read(path: &Path, header: usize) -> Option<std::io::Result<Vec<u8>>> {
    use std::io::Read;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    GENERATION.get()?;
    let limit = MAX_ENTRY + header as u64;
    Some((|| {
        let file = std::fs::OpenOptions::new().read(true).custom_flags(0x0020_0000).open(path)?;
        let info = file.metadata()?;
        if !info.is_file() || info.file_attributes() & 0x400 != 0 || info.len() > limit {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        let mut bytes = Vec::with_capacity(info.len() as usize);
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != info.len() { return Err(std::io::ErrorKind::InvalidData.into()); }
        Ok(bytes)
    })())
}
thread_local! {
    static ASSISTED: Cell<bool> = const { Cell::new(false) };
    static KEY: Cell<Option<([u8; 32], bool)>> = const { Cell::new(None) };
}

fn scoped<T>(key: Option<([u8; 32], bool)>, make: impl FnOnce() -> T) -> T {
    struct Restore(Option<([u8; 32], bool)>);
    impl Drop for Restore {
        fn drop(&mut self) { KEY.set(self.0); }
    }
    let _restore = Restore(KEY.replace(key));
    make()
}

// The bucket owns adapter, driver, console, wave, sampler and partner identity.
// The stage digest also includes the complete ABI and compiled shader.
// Pin the validator's descriptor and stub builders, independently of build ID.
fn identity(bucket: &[u8; 32], stage: &[u8; 32]) -> [u8; 32] {
    static LAYOUT: OnceLock<blake3::Hash> = OnceLock::new();
    let layout = LAYOUT.get_or_init(|| {
        let mut h = blake3::Hasher::new();
        h.update(b"offline-check-layout-v1");
        h.update(include_bytes!("../../../larp-shader/src/emit/host.rs"));
        h.update(include_bytes!("../../../../apps/larp/src/translate.rs"));
        h.finalize()
    });
    let mut h = blake3::Hasher::new();
    *h.update(layout.as_bytes()).update(bucket).update(stage).finalize().as_bytes()
}

// The offline validator may see replacement DXIL as well as the triangle-only
// translator. Read the actual, borrowed bytecode before entering the FFI
// creator. Unknown or inconsistent pipeline-state validation data is ineligible.
fn triangle_info(psv: &[u8]) -> bool {
    let Some(size) = psv.get(..4) else { return false; };
    let size = u32::from_le_bytes(size.try_into().unwrap()) as usize;
    matches!(size, 48 | 52) && psv.len() >= size + 4 && psv[4 + 24] == 13 && psv[4 + 27] == 2
}

fn triangle_shader(dxil: &[u8]) -> bool {
    use larp_shader::{Container, DxilProgram, FourCC, ShaderKind};
    let Ok(c) = Container::parse(dxil) else { return false; };
    if c.size != dxil.len() { return false; }
    let single = |kind| {
        let mut matching = c.parts.iter().filter(|p| p.fourcc == kind);
        let part = matching.next()?;
        matching.next().is_none().then_some(part.data)
    };
    let (Some(program), Some(psv)) = (single(FourCC::DXIL), single(FourCC::PSV0)) else { return false; };
    triangle_info(psv) && DxilProgram::parse(program).is_ok_and(|p| {
        p.kind == ShaderKind::Mesh && p.prefix.is_empty() && p.trailer.is_empty()
            && program.len() == 24 + p.bitcode.len()
    })
}

pub fn validate<T>(
    bucket: &[u8; 32], stage: &[u8; 32], mesh_code: Option<&[u8]>, make: impl FnOnce() -> T,
) -> (T, bool) {
    if GENERATION.get().is_none() || !crate::vendor::uses_preparation_cache() || crate::pix::capturing() {
        return (make(), false);
    }
    struct Clear(bool);
    impl Drop for Clear {
        fn drop(&mut self) { ASSISTED.set(self.0); }
    }
    let _guard = Clear(ASSISTED.replace(false));
    let key = mesh_code.is_none_or(triangle_shader).then(|| (identity(bucket, stage), mesh_code.is_some()));
    (scoped(key, make), ASSISTED.get())
}

pub(super) fn name(kind: &str) -> Option<String> {
    let n = GENERATION.get().map_or(0, |s| s.number);
    let (id, mesh) = KEY.get()?;
    if mesh != (kind == "mesh") { return None; }
    if mesh {
        let revision = GENERATION.get()?.mesh_revision?;
        Some(super::blobs::name(kind, &id, &[&[n, revision]], "offline-mesh-triangle-v1"))
    } else {
        Some(super::blobs::name(kind, &id, &[&[n]], "offline-validation-v1"))
    }
}

// Driver calls execute in parallel. These totals measure worker time, never
// wall time or game performance. Count only ordinary eligible operations.
#[derive(Clone, Copy)]
pub(super) enum Descriptor {
    Graphics,
    Compute,
    Mesh,
}

struct Sample {
    count: AtomicU64,
    us: AtomicU64,
}

static WORK: [[Sample; 2]; 3] = [const {
    [const { Sample { count: AtomicU64::new(0), us: AtomicU64::new(0) } }; 2]
}; 3];

fn summarize_worker_time() {
    for (kind, [fresh, cached]) in ["graphics", "compute", "mesh"].into_iter().zip(WORK.iter()) {
        tracing::info!(
            kind, fresh = fresh.count.load(Relaxed), fresh_us = fresh.us.load(Relaxed),
            cached = cached.count.load(Relaxed), cached_us = cached.us.load(Relaxed),
            "offline validation workers v1"
        );
    }
}

pub(super) fn attempt(descriptor: Descriptor, cached: bool, success: bool, elapsed: std::time::Duration) {
    let bucket = &WORK[descriptor as usize][usize::from(cached)];
    bucket.count.fetch_add(1, Relaxed);
    bucket.us.fetch_add(elapsed.as_micros().min(u128::from(u64::MAX)) as u64, Relaxed);
    if cached && success { ASSISTED.set(true); }
    if cached && !success && matches!(descriptor, Descriptor::Mesh) {
        MESH_REFUSED.fetch_add(1, Relaxed);
    }
    let counter = if cached {
        if success { &LOADED } else { &REFUSED }
    } else if success {
        &CREATED
    } else {
        return;
    };
    counter.fetch_add(1, Relaxed);
}

fn reserve(counter: &AtomicU64, bytes: u64, initial: u64) -> bool {
    bytes > 0 && bytes <= MAX_ENTRY && counter.fetch_update(Relaxed, Relaxed, |old| {
        old.checked_add(bytes + 32).filter(|&n| n <= MAX_TOTAL.saturating_sub(initial))
    }).is_ok()
}

pub(super) fn may_store(bytes: u64) -> bool {
    let Some(store) = GENERATION.get() else { return true; };
    if bytes == 0 || bytes > MAX_ENTRY { return false; }
    let Ok(_) = ISSUED.fetch_update(Relaxed, Relaxed, |n| (n < store.remaining).then_some(n + 1)) else { return false; };
    reserve(&SUBMITTED, bytes, store.initial)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_key_scopes_do_not_leak_on_refusal_or_nested_checks() {
        assert!(name("graphics").is_none());
        let a = identity(&[1;32], &[2;32]);
        let b = identity(&[1;32], &[3;32]);
        assert_ne!(a, b);
        assert_ne!(a, identity(&[2;32], &[2;32]));
        scoped(Some((a, false)), || {
            assert!(name("mesh").is_none());
            scoped(Some((a, true)), || assert!(name("compute").is_none()));
            scoped(None, || assert!(name("graphics").is_none()));
            let first = name("compute").unwrap();
            assert_ne!(first, name("graphics").unwrap());
            scoped(Some((b, false)), || assert_ne!(first, name("compute").unwrap()));
            assert_eq!(name("compute").unwrap(), first);
            std::thread::spawn(|| assert!(name("compute").is_none())).join().unwrap();
        });
        assert!(name("compute").is_none());
    }

    #[test]
    fn offline_mesh_requires_both_mesh_stage_and_triangle_topology() {
        for size in [48u32, 52] {
            let mut p = vec![0u8; 4 + size as usize];
            p[..4].copy_from_slice(&size.to_le_bytes());
            p[28] = 13;
            p[31] = 2;
            assert!(triangle_info(&p));
            for i in 0..p.len() { assert!(!triangle_info(&p[..i])); }
            p[31] = 1;
            assert!(!triangle_info(&p));
            p[31] = 2;
            p[28] = 5;
            assert!(!triangle_info(&p));
            p[28] = 13;
            p[..4].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(!triangle_info(&p));
        }
        assert!(!triangle_shader(b"DXBC"));
    }

    #[test]
    fn offline_mesh_refusal_does_not_retire_valid_graphics_or_compute() {
        let dir = std::env::temp_dir().join(format!("mesh-generation-{}-{}",
            std::process::id(), std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
        std::fs::create_dir(&dir).unwrap();
        if !disk_room(&dir) { std::fs::remove_dir(dir).unwrap(); return; }
        for r in 0..8 {
            let store = generation(&dir).unwrap();
            assert_eq!(store.number, 0);
            assert_eq!(store.mesh_revision, Some(r));
            assert!(!finish_refusals(&store, 2, 1));
            assert!(finish_refusals(&store, 1, 1));
            assert!(!finish_refusals(&store, 1, 1));
            std::fs::remove_file(&store.marker).unwrap();
        }
        let last = generation(&dir).unwrap();
        assert_eq!((last.number, last.mesh_revision), (0, None));
        assert!(finish_refusals(&last, 0, 0));
        assert!(!finish_refusals(&last, 1, 1));
        drop(last);
        let next = generation(&dir).unwrap();
        assert_eq!((next.number, next.mesh_revision), (1, Some(0)));
        drop(next);
        for r in 0..8 { std::fs::remove_file(mesh_marker(&dir, 0, r)).unwrap(); }
        for file in ["pending-v1-0", "pending-v1-1", "exclusive-v1"] {
            std::fs::remove_file(dir.join(file)).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn offline_budget_bounds_never_affect_gameplay() {
        let n = AtomicU64::new(0);
        assert!(!reserve(&n, u64::MAX, 0));
        assert!(reserve(&n, 50, MAX_TOTAL - 82));
        assert!(!reserve(&n, 1, MAX_TOTAL - 82));
        assert_eq!(n.load(Relaxed), 82);
        assert!(may_store(u64::MAX));
    }

    #[test]
    fn offline_generation_excludes_stale_blobs_and_locks_parallel_open() {
        let dir = std::env::temp_dir().join(format!("offline-generation-{}-{}",
            std::process::id(), std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
        std::fs::create_dir(&dir).unwrap();
        if !disk_room(&dir) { std::fs::remove_dir(dir).unwrap(); return; }
        let old = generation(&dir).unwrap();
        assert_eq!(old.number, 0);
        assert!(generation(&dir).is_none());
        drop(old);
        let next = generation(&dir).unwrap();
        assert_eq!(next.number, 1);
        assert!(next.initial >= 14);
        drop(next);
        for file in ["pending-v1-0", "pending-v1-1", "exclusive-v1"] {
            std::fs::remove_file(dir.join(file)).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }

    // Launched as separate processes with a fresh TEMP for this case.
    // No reads or writes in the player's cache, and no artificial driver data.
    #[test]
    #[ignore = "requires the selected physical device and an isolated temporary folder"]
    fn native_offline_cache_external_roundtrip() {
        use larp_shader::emit::host::{stub_ps, stub_vs};
        let step = std::env::var("VODKA_TEST_PREPARATION_STEP").expect("controlled runner");
        assert!(matches!(step.as_str(), "create" | "load" | "repair" | "verify"));
        let base = std::env::temp_dir();
        assert!(base.is_absolute() && base.file_name().unwrap().to_string_lossy().starts_with("offline-blob-test-"));
        let root = base.join("preparation-094");
        if step == "create" {
            std::fs::create_dir(&root).unwrap();
        }
        assert!(open(root));
        let host = crate::shader_cache::pipeline_host().expect("hardware available");
        let pixel = stub_ps();
        let vertex = stub_vs(&pixel).unwrap();
        let key = *blake3::hash(&vertex.dxil).as_bytes();
        let bucket = *blake3::hash(&pixel.dxil).as_bytes();
        // This first request represents an ordinary sampling call.
        drop(host.pipeline(&vertex, &pixel).unwrap());
        assert_eq!(CREATED.load(Relaxed) + LOADED.load(Relaxed), 0);
        let ((), hit) = validate(&bucket, &key, None, || {
            assert!(name("graphics").is_some());
            drop(host.pipeline(&vertex, &pixel).unwrap());
        });
        assert_eq!(hit, matches!(step.as_str(), "load" | "verify"));
        finish();
        let summary = crate::pipeline::blobs::cache_summary();
        assert_eq!((summary.pending_writes, summary.write_failed, summary.no_blob_from_host), (0, 0, 0));
        if matches!(step.as_str(), "create" | "repair") {
            assert_eq!((CREATED.load(Relaxed), LOADED.load(Relaxed), summary.written), (1, 0, 1));
            assert_eq!(summary.damaged, u64::from(step == "repair"));
        } else {
            assert_eq!((CREATED.load(Relaxed), LOADED.load(Relaxed), summary.written), (0, 1, 0));
        }
        assert_eq!(REFUSED.load(Relaxed), 0);
        println!("offline acceptance {step} ok");
    }
    // The runner compiles a tiny standalone mesh program with the release
    // DXC. Use an isolated TEMP, an actual device, and a fresh process for
    // each step. The same path exercises the production host's stream layout.
    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    #[ignore = "requires a supported physical GPU, lab TEMP and a generated mesh shader"]
    fn native_offline_mesh_external_roundtrip() {
        use larp_shader::{HwStage, emit::host::stub_ps};
        use crate::pipeline::with_offline_shader;
        let step = std::env::var("VODKA_TEST_PREPARATION_STEP").unwrap();
        assert!(matches!(step.as_str(), "create" | "load" | "repair" | "verify"));
        let base = std::env::temp_dir();
        assert!(base.is_absolute() && base.file_name().unwrap().to_string_lossy().starts_with("offline-blob-test-"));
        let root = base.join("preparation-094");
        if step == "create" {
            std::fs::create_dir(&root).unwrap();
        }
        assert!(open(root));
        let host = crate::shader_cache::pipeline_host().expect("hardware available");
        let pixel = stub_ps();
        let mut mesh = stub_ps();
        mesh.stage = HwStage::Ms;
        mesh.dxil = std::fs::read(base.join("probe.ms.dxil")).unwrap();
        assert!(mesh.dxil.len() < 65536 && mesh.dxil.starts_with(b"DXBC"));
        assert!(triangle_shader(&mesh.dxil));
        let mut trailing = mesh.dxil.clone();
        trailing.push(0);
        assert!(!triangle_shader(&trailing));
        let parsed = larp_shader::Container::parse(&mesh.dxil).unwrap();
        for tag in [larp_shader::FourCC::DXIL, larp_shader::FourCC::PSV0] {
            let offset = parsed.part(tag).unwrap().offset;
            let mut duplicate = mesh.dxil.clone();
            let index = parsed.parts.iter().position(|v| v.fourcc != larp_shader::FourCC::DXIL
                && v.fourcc != larp_shader::FourCC::PSV0).unwrap();
            duplicate[32 + index * 4..36 + index * 4].copy_from_slice(&(offset as u32).to_le_bytes());
            assert!(!triangle_shader(&duplicate));
            let mut truncated = mesh.dxil.clone();
            truncated[offset + 4..offset + 8].copy_from_slice(&4u32.to_le_bytes());
            assert!(!triangle_shader(&truncated));
        }
        let key = blake3::hash(&mesh.dxil);
        let text = key.to_hex();
        let bucket = blake3::hash(&pixel.dxil);
        let check = || drop(host.mesh_pipeline(&mesh, &pixel).unwrap());
        // A driver probe and a non-mesh label must not use the extension.
        if step == "create" || step == "verify" {
            with_offline_shader(&text[..16], HwStage::Ms, check);
            let (_, bypass) = validate(bucket.as_bytes(), key.as_bytes(), Some(&mesh.dxil), || {
                with_offline_shader(&text[..16], HwStage::Vs, check);
            });
            assert!(!bypass);
            assert_eq!(CREATED.load(Relaxed) + LOADED.load(Relaxed) + REFUSED.load(Relaxed), 0);
        }
        let (_, hit) = validate(bucket.as_bytes(), key.as_bytes(), Some(&mesh.dxil), || {
            with_offline_shader(&text[..16], HwStage::Ms, check);
        });
        assert_eq!(hit, matches!(step.as_str(), "load" | "verify"));
        finish();
        let summary = crate::pipeline::blobs::cache_summary();
        assert_eq!((summary.pending_writes, summary.write_failed, summary.no_blob_from_host), (0, 0, 0));
        if matches!(step.as_str(), "create" | "repair") {
            assert_eq!((CREATED.load(Relaxed), LOADED.load(Relaxed), summary.written), (1, 0, 1));
            assert_eq!(summary.damaged, u64::from(step == "repair"));
        } else {
            assert_eq!((CREATED.load(Relaxed), LOADED.load(Relaxed), summary.written), (0, 1, 0));
        }
        assert_eq!(REFUSED.load(Relaxed), 0);
        println!("offline acceptance {step} ok");
    }

}
