//! Local read-only subset of the private 1c144f1d mesh experiment.
//! The ordinary blob name, compiler guard and retry policy remain authoritative.
use std::ffi::c_void;
use std::fs::File;
use std::io::Read;
use std::marker::PhantomData;
use std::mem::{align_of, offset_of, size_of};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::NonNull;
use std::sync::{Mutex, Once, OnceLock};

use windows::Win32::Foundation::{E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL};
use windows::Win32::Graphics::Direct3D12::{D3D12_PIPELINE_STATE_STREAM_DESC, ID3D12Device};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ADAPTER_DESC1, DXGI_ERROR_UNSUPPORTED, IDXGIAdapter1, IDXGIDevice,
};
use windows::core::Interface;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

const KEY_COUNT: usize = 358;
const SELECTION_LEN: usize = KEY_COUNT * 33;
const DATABASE_LEN: u64 = 27_185_152;
const SELECTION_HASH: &str = "960486be3c47562e76a6e848cd1c2b17afbf4af399e44f57803678dc8cbd6540";
const DATABASE_HASH: &str = "b8974192bf6fa7791e87f1625166288eb305191eeb50f1b14aec012ce946b1d5";

unsafe extern "C" {
    fn vodka_asd_local_file(file: *mut c_void, path: *const u16) -> i32;
    fn vodka_asd_identity() -> i32;
    fn vodka_asd_open(device: *mut c_void, path: *const u16, session: *mut *mut c_void) -> i32;
    fn vodka_asd_close(session: *mut c_void);
}

struct Keys(Vec<[u8; 32]>);

impl Keys {
    fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != SELECTION_LEN {
            return None;
        }
        let mut keys = Vec::with_capacity(KEY_COUNT);
        for row in bytes.chunks_exact(33) {
            let key: [u8; 32] = row[..32].try_into().ok()?;
            if row[32] != b'\n'
                || !key
                    .iter()
                    .all(|&b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
                || keys.last().is_some_and(|last| last >= &key)
            {
                return None;
            }
            keys.push(key);
        }
        Some(Self(keys))
    }

    fn contains(&self, name: &str) -> bool {
        self.0
            .binary_search_by(|key| key.as_slice().cmp(name.as_bytes()))
            .is_ok()
    }
}

fn requested(
    mode: Option<&str>,
    local: Option<&str>,
    no_mods: Option<&str>,
    rt: Option<&str>,
) -> bool {
    (mode, local, no_mods, rt) == (Some("read"), Some("1"), Some("1"), Some("hardware"))
}

fn local_root(path: &Path) -> bool {
    let mut parts = path.components();
    matches!(parts.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && parts.next() == Some(Component::RootDir)
        && parts.all(|p| matches!(p, Component::Normal(_)))
}

// Pin both directories against rename while D3D12 opens the checked path.
// The database handle also denies writes and replacement until session release.
fn directory(path: &Path) -> Option<File> {
    let f = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let m = f.metadata().ok()?;
    (m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0).then_some(f)
}

fn input(path: &Path, len: u64) -> Option<File> {
    let f = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let m = f.metadata().ok()?;
    (m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 && m.len() == len)
        .then_some(f)
}

struct Request {
    luid: (i32, u32),
    keys: Keys,
    path: Vec<u16>,
    database: File,
    _directories: [File; 2],
}

impl Request {
    fn checked(adapter: &IDXGIAdapter1) -> Option<Self> {
        #[cfg(feature = "windows-performance")]
        if !crate::local_performance::combined::pending() {
            return None;
        }
        if !requested(
            std::env::var("LARP_LOCAL_MESH_DELIVERY").ok().as_deref(),
            std::env::var("LARP_LOCAL_PERFORMANCE").ok().as_deref(),
            std::env::var("LARP_NO_MODS").ok().as_deref(),
            std::env::var("LARP_RT").ok().as_deref(),
        ) || crate::vendor::runs_under_wine()
            || larp_tracy::ON
            || !crate::continuation::valid_environment()
            || !std::env::current_exe()
                .ok()?
                .file_name()?
                .to_str()?
                .eq_ignore_ascii_case("vodka.exe")
        {
            return None;
        }
        // SAFETY: both calls borrow the candidate adapter before device creation.
        let (desc, version) = unsafe {
            (
                adapter.GetDesc1().ok()?,
                adapter.CheckInterfaceSupport(&IDXGIDevice::IID).ok()?,
            )
        };
        if !crate::vendor::matches_mesh_db(desc.VendorId, desc.DeviceId, Some(version as u64)) {
            return None;
        }

        let root = PathBuf::from(std::env::var_os("LARP_CACHE_DIR")?);
        if !local_root(&root) {
            return None;
        }
        let dir = root.join("local-mesh-094");
        let directories = [directory(&root)?, directory(&dir)?];
        let mut selection = [0u8; SELECTION_LEN];
        input(&dir.join("selection.txt"), SELECTION_LEN as u64)?
            .read_exact(&mut selection)
            .ok()?;
        if blake3::hash(&selection).to_hex().as_str() != SELECTION_HASH {
            return None;
        }
        let keys = Keys::parse(&selection)?;
        let path = dir.join("mesh.psdb");
        let mut database = input(&path, DATABASE_LEN)?;
        let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: both the handle and NUL-terminated path belong to this request.
        if unsafe { vodka_asd_local_file(database.as_raw_handle(), path.as_ptr()) } == 0 {
            return None;
        }
        let mut digest = blake3::Hasher::new();
        if std::io::copy(&mut database, &mut digest).ok()? != DATABASE_LEN
            || digest.finalize().to_hex().as_str() != DATABASE_HASH
        {
            return None;
        }
        Some(Self {
            luid: (desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart),
            keys,
            path,
            database,
            _directories: directories,
        })
    }
}

// Identity is process-local and must precede the first D3D12 device. Never
// retry on another adapter or change identity after startup.
static REQUEST: OnceLock<Mutex<Option<Request>>> = OnceLock::new();

pub(super) fn before_device(adapter: &IDXGIAdapter1) {
    REQUEST.get_or_init(|| {
        if std::env::var_os("LARP_LOCAL_MESH_DELIVERY").is_none() {
            return Mutex::new(None);
        }
        let Some(request) = Request::checked(adapter) else {
            tracing::warn!(
                "mesh delivery: launch, adapter or database ineligible, using ordinary pipelines"
            );
            return Mutex::new(None);
        };
        // SAFETY: the bridge uses only its fixed process-local application description.
        let hr = unsafe { vodka_asd_identity() };
        if hr < 0 {
            tracing::warn!(
                hr,
                "mesh delivery: identity unavailable, using ordinary pipelines"
            );
            return Mutex::new(None);
        }
        Mutex::new(Some(request))
    });
}

pub(crate) struct Session {
    handle: NonNull<c_void>,
    keys: Keys,
    _database: File,
}

// SAFETY: the one D3D12 session is free-threaded and read-only. All stream
// attempts borrow it synchronously and the last release follows those borrows.
unsafe impl Send for Session {}
unsafe impl Sync for Session {}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: release the one reference transferred by vodka_asd_open.
        unsafe { vodka_asd_close(self.handle.as_ptr()) };
    }
}

impl Session {
    pub(super) fn open(
        device: &ID3D12Device,
        desc: &DXGI_ADAPTER_DESC1,
        driver: Option<u64>,
    ) -> Option<Self> {
        let request = REQUEST.get()?.lock().ok()?.take()?;
        if request.luid != (desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart)
            || !crate::vendor::matches_mesh_db(desc.VendorId, desc.DeviceId, driver)
            || (cfg!(feature = "windows-performance") && !crate::local_performance::combined::approved())
            || crate::joint::active()
        {
            tracing::warn!(
                "mesh delivery: selected device or profile changed, using ordinary pipelines"
            );
            return None;
        }
        let mut raw = std::ptr::null_mut();
        // SAFETY: the selected device, pinned path and writable result remain live through the call.
        let hr = unsafe { vodka_asd_open(device.as_raw(), request.path.as_ptr(), &mut raw) };
        let Some(handle) = NonNull::new(raw).filter(|_| hr >= 0) else {
            tracing::warn!(
                hr,
                "mesh delivery: read-only session unavailable, using ordinary pipelines"
            );
            return None;
        };
        tracing::info!(
            keys = KEY_COUNT,
            "mesh delivery: verified read-only session opened"
        );
        Some(Self {
            handle,
            keys: request.keys,
            _database: request.database,
        })
    }

    pub(crate) fn selects(&self, name: &str) -> bool {
        self.keys.contains(name)
    }

    pub(crate) fn create<S, T>(
        &self,
        stream: S,
        invoke: impl FnMut(&D3D12_PIPELINE_STATE_STREAM_DESC) -> windows::core::Result<T>,
    ) -> windows::core::Result<T> {
        with_lookup(stream, self.lookup(), invoke)
    }

    fn lookup(&self) -> Lookup<'_> {
        Lookup {
            kind: 30,
            session: self.handle.as_ptr(),
            flags: 0,
            borrow: PhantomData,
        }
    }
}

// 1.620.2 PSDB subobject with FLAG_NONE. The matching SDK layout is checked
// in asd.cpp. A typed suffix keeps Rust padding and COM references opaque.
#[repr(C)]
struct Lookup<'a> {
    kind: u32,
    session: *mut c_void,
    flags: u32,
    borrow: PhantomData<&'a Session>,
}

const _: () = {
    assert!(size_of::<Lookup<'_>>() == 24);
    assert!(offset_of!(Lookup<'_>, session) == 8 && offset_of!(Lookup<'_>, flags) == 16);
};

#[repr(C)]
struct Extended<'a, S> {
    ordinary: S,
    lookup: Lookup<'a>,
}

fn with_lookup<S, T>(
    stream: S,
    lookup: Lookup<'_>,
    mut invoke: impl FnMut(&D3D12_PIPELINE_STATE_STREAM_DESC) -> windows::core::Result<T>,
) -> windows::core::Result<T> {
    let mut extended = Extended {
        ordinary: stream,
        lookup,
    };
    let ordinary = D3D12_PIPELINE_STATE_STREAM_DESC {
        SizeInBytes: size_of::<S>(),
        pPipelineStateSubobjectStream: std::ptr::from_mut(&mut extended).cast(),
    };
    if align_of::<S>() != 8
        || !(8..=2048).contains(&size_of::<S>())
        || offset_of!(Extended<'_, S>, lookup) != size_of::<S>()
    {
        return invoke(&ordinary);
    }
    let desc = D3D12_PIPELINE_STATE_STREAM_DESC {
        SizeInBytes: size_of::<Extended<'_, S>>(),
        ..ordinary
    };
    let result = invoke(&desc);
    match &result {
        Ok(_) => {
            static ACCEPTED: Once = Once::new();
            ACCEPTED.call_once(|| tracing::info!("mesh delivery: first selected stream accepted"));
        }
        Err(error)
            if matches!(
                error.code(),
                E_INVALIDARG | E_NOTIMPL | E_NOINTERFACE | DXGI_ERROR_UNSUPPORTED
            ) =>
        {
            static DECLINED: Once = Once::new();
            DECLINED.call_once(|| {
                tracing::warn!(
                    hr = error.code().0,
                    "mesh delivery: retrying ordinary stream"
                )
            });
            // Reuse the entire prefix, including the application blob if
            // supplied. The outer blob layer still owns any fresh attempt.
            return invoke(&ordinary);
        }
        // Leave driver faults, device removal and resource errors to the guard.
        Err(_) => {}
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use windows::Win32::Foundation::{E_FAIL, E_OUTOFMEMORY};
    use windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED;
    use windows::core::Error;

    #[test]
    fn mesh_db_must_reopen_the_same_local_object() {
        let path = std::env::current_exe().unwrap();
        let file = File::open(&path).unwrap();
        for (name, expected) in [(path.clone(), true), (path.with_extension("unrelated"), false)] {
            let wide: Vec<u16> = name.as_os_str().encode_wide().chain(Some(0)).collect();
            // SAFETY: the path and handle are valid through the synchronous comparison.
            let matched = unsafe { vodka_asd_local_file(file.as_raw_handle(), wide.as_ptr()) };
            assert_eq!(matched != 0, expected);
        }
    }

    #[test]
    fn mesh_db_requires_an_explicit_unmodded_hardware_launch_and_local_path() {
        for mode in [
            None,
            Some("read"),
            Some("READ"),
            Some("collect"),
            Some("read,extra"),
        ] {
            for local in [None, Some("0"), Some("1")] {
                for no_mods in [None, Some("0"), Some("1")] {
                    for rt in [None, Some("hardware"), Some("off")] {
                        let expected = mode == Some("read")
                            && local == Some("1")
                            && no_mods == Some("1")
                            && rt == Some("hardware");
                        assert_eq!(requested(mode, local, no_mods, rt), expected);
                    }
                }
            }
        }
        for path in [r"C:\cache", r"\\?\D:\cache\title"] {
            assert!(local_root(Path::new(path)));
        }
        for path in [
            r"cache",
            r"C:cache",
            r"\cache",
            r"C:\cache\..\elsewhere",
            r"\\server\share\cache",
        ] {
            assert!(!local_root(Path::new(path)));
        }
    }

    fn selection() -> Vec<u8> {
        let mut bytes = Vec::with_capacity(SELECTION_LEN);
        for key in 0..KEY_COUNT {
            writeln!(bytes, "{key:032x}").unwrap();
        }
        bytes
    }

    #[test]
    fn mesh_db_only_selects_exact_full_keys() {
        let bytes = selection();
        assert_eq!(bytes.len(), 11_814);
        let keys = Keys::parse(&bytes).unwrap();
        for i in [0, 10, KEY_COUNT / 2, KEY_COUNT - 1] {
            assert!(keys.contains(&format!("{i:032x}")));
        }
        let key = format!("{:032x}", 10);
        for miss in [
            &key[1..],
            &key[..31],
            &key.to_uppercase(),
            &format!("{key}0"),
            &format!("{KEY_COUNT:032x}"),
        ] {
            assert!(!keys.contains(miss));
        }
    }

    #[test]
    fn mesh_db_rejects_invalid_order_duplicates_truncation_and_noncanonical_rows() {
        let mut bytes = selection();
        assert!(Keys::parse(&bytes[..SELECTION_LEN - 1]).is_none());
        bytes.push(b'\n');
        assert!(Keys::parse(&bytes).is_none());
        for (at, value) in [
            (0, b'F'),
            (0, 0xff),
            (1, b'g'),
            (32, b'\r'),
            (SELECTION_LEN - 1, 0),
            (31, b'1'),
            (31, b'2'),
        ] {
            let mut bytes = selection();
            bytes[at] = value;
            assert!(Keys::parse(&bytes).is_none());
        }
    }

    // Opaque sentinel only. No session is opened and no COM method is called.
    fn lookup() -> Lookup<'static> {
        Lookup {
            kind: 30,
            session: NonNull::<u64>::dangling().as_ptr().cast(),
            flags: 0,
            borrow: PhantomData,
        }
    }

    #[test]
    fn mesh_db_appends_one_read_lookup_and_preserves_the_whole_blob_prefix_on_retry() {
        let prefix = [0x1234u64, 0x5678, 0x9abc, 0xdef0];
        for code in [
            E_INVALIDARG,
            E_NOTIMPL,
            E_NOINTERFACE,
            DXGI_ERROR_UNSUPPORTED,
        ] {
            let mut calls = Vec::new();
            let made = with_lookup(prefix, lookup(), |desc| {
                calls.push((desc.SizeInBytes, desc.pPipelineStateSubobjectStream));
                // SAFETY: the test supplied a four-word stream. The callback
                // borrows the typed extended value until it returns.
                let item = unsafe {
                    &*desc
                        .pPipelineStateSubobjectStream
                        .cast::<Extended<'_, [u64; 4]>>()
                };
                assert_eq!(item.ordinary, prefix);
                if calls.len() == 1 {
                    assert_eq!(item.lookup.kind, 30);
                    assert_eq!(item.lookup.flags, 0);
                    assert_eq!(item.lookup.session, lookup().session);
                    Err(Error::from(code))
                } else {
                    Ok(42)
                }
            })
            .unwrap();
            assert_eq!(made, 42);
            assert_eq!(calls.len(), 2);
            assert_eq!((calls[0].0, calls[1].0), (32 + 24, 32));
            assert_eq!(calls[0].1, calls[1].1);
        }
    }

    #[test]
    fn mesh_db_never_retries_fatal_errors_or_accepted_streams() {
        for error in [
            None,
            Some(E_FAIL),
            Some(E_OUTOFMEMORY),
            Some(DXGI_ERROR_DEVICE_REMOVED),
        ] {
            let mut calls = 0;
            let result = with_lookup([0u64; 2], lookup(), |desc| {
                calls += 1;
                assert_eq!(desc.SizeInBytes, 16 + 24);
                error.map_or(Ok(()), |hr| Err(Error::from(hr)))
            });
            assert_eq!(calls, 1);
            assert_eq!(result.err().map(|e| e.code()), error);
        }
    }

    #[test]
    fn mesh_db_unsupported_stream_layout_uses_ordinary_size_once() {
        fn check<S>(value: S) {
            let mut calls = 0;
            with_lookup(value, lookup(), |desc| {
                calls += 1;
                assert_eq!(desc.SizeInBytes, size_of::<S>());
                Ok(())
            })
            .unwrap();
            assert_eq!(calls, 1);
        }
        check(());
        check([0u8; 8]);
        check([0u64; 257]);
    }
}
