// Public release channel. No sign-in and no network requests during startup.
// A manual check may fetch the patch. Only the separate review action opens it.
use super::{CURRENT_VERSION, UpdateInfo, UpdateTarget, begin_file_transaction, compare_versions};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{
    StatusCode, Url,
    blocking::{Client, Response},
    header::{ACCEPT, LOCATION},
    redirect::Policy,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    cmp::Ordering,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};
use tempfile::NamedTempFile;
use windows::Win32::{
    Foundation::CloseHandle,
    System::Com::CoTaskMemFree,
    UI::{Shell::*, WindowsAndMessaging::SW_SHOWNORMAL},
};
use windows::core::{GUID, HSTRING, PCWSTR, w};

const REPO: &str = "atomicnuke373-stack/VODKA";
const REPO_ID: u64 = 1_514_073_119;
const MAX_PATCH: u64 = 128 * 1024 * 1024;
const MAX_LIST: u64 = 4 * 1024 * 1024;
const ACCESS_ERROR: &str = "The public VODKA release channel is unavailable or has changed.";
const FAILED: &str = "GitHub could not deliver the requested VODKA update.";
const INVALID: &str = "The GitHub update could not be verified.";
const MISSING: &str = "No compatible update file was found for this VODKA version.";
static READY: Mutex<Option<Staged>> = Mutex::new(None);

struct Staged {
    info: UpdateInfo,
    file: PathBuf,
    sha256: String,
    size: u64,
}

#[derive(Deserialize)]
struct Repository {
    id: u64,
    full_name: String,
    private: bool,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    name: Option<String>,
    body: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    id: u64,
    state: String,
    size: u64,
    digest: Option<String>,
}

fn known(folder: &GUID) -> Result<PathBuf> {
    // SAFETY: a valid known-folder identifier. Free the shell buffer on both paths.
    let ptr = unsafe { SHGetKnownFolderPath(folder, KF_FLAG_DEFAULT, None)? };
    let result = unsafe { ptr.to_string() };
    unsafe { CoTaskMemFree(Some(ptr.0.cast())) };
    let path = PathBuf::from(result?);
    ensure!(
        path.is_absolute() && path.is_dir(),
        "Windows folder unavailable."
    );
    Ok(path)
}

fn repository_matches(repo: &Repository, expected_id: u64) -> bool {
    expected_id != 0
        && repo.id == expected_id
        && !repo.private
        && repo.full_name.eq_ignore_ascii_case(REPO)
}

fn api(client: &Client, path: &str, binary: bool) -> Result<Response> {
    let accept = if binary {
        "application/octet-stream"
    } else {
        "application/vnd.github+json"
    };
    let reply = client
        .get(format!("https://api.github.com/repos/{REPO}{path}"))
        .header(ACCEPT, accept)
        .header("X-GitHub-Api-Version", "2026-03-10")
        .send()
        .ok()
        .context(FAILED)?;
    match reply.status() {
        StatusCode::TOO_MANY_REQUESTS | StatusCode::FORBIDDEN => {
            bail!("GitHub has limited update requests. Try again later.")
        }
        StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND => {
            bail!(ACCESS_ERROR)
        }
        StatusCode::OK => Ok(reply),
        StatusCode::FOUND if binary => Ok(reply),
        _ => bail!(FAILED),
    }
}

fn metadata<T: serde::de::DeserializeOwned>(reply: Response) -> Result<T> {
    let mut bytes = Vec::new();
    reply
        .take(MAX_LIST + 1)
        .read_to_end(&mut bytes)
        .ok()
        .context(FAILED)?;
    ensure!(bytes.len() as u64 <= MAX_LIST, INVALID);
    serde_json::from_slice(&bytes).ok().context(INVALID)
}

fn delivery(location: &str) -> Result<Url> {
    let url = Url::parse(location).ok().context(INVALID)?;
    ensure!(
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.fragment().is_none()
            && matches!(
                url.host_str(),
                Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
            )
            && url.path().starts_with("/github-production-release-asset/"),
        INVALID
    );
    Ok(url)
}

fn asset_bytes(client: &Client, id: u64) -> Result<Response> {
    let reply = api(client, &format!("/releases/assets/{id}"), true)?;
    // The signed download location is temporary. No GitHub authorization reaches the CDN.
    if reply.status() == StatusCode::OK {
        return Ok(reply);
    }
    let url = delivery(
        reply
            .headers()
            .get(LOCATION)
            .and_then(|v| v.to_str().ok())
            .context(INVALID)?,
    )?;
    let stream = client.get(url).send().ok().context(FAILED)?;
    ensure!(stream.status() == StatusCode::OK, FAILED);
    Ok(stream)
}

fn version(tag: &str) -> Option<&str> {
    let value = tag.strip_prefix('v')?;
    let mut fields = value.split('.');
    for _ in 0..3 {
        let field = fields.next()?;
        if field.len() > 6 || field.parse::<u32>().ok()?.to_string() != field {
            return None;
        }
    }
    fields.next().is_none().then_some(value)
}

fn choose<'a>(
    releases: &'a [Release],
    current: &str,
) -> Result<Option<(&'a Release, &'a Asset, &'a str)>> {
    let mut newer = false;
    let mut best: Option<(&Release, &Asset, &str)> = None;
    let mut seen = std::collections::BTreeSet::new();
    for release in releases {
        if release.draft || release.prerelease {
            continue;
        }
        let Some(next) = version(&release.tag_name) else {
            continue;
        };
        if compare_versions(current, next) != Some(Ordering::Less) {
            continue;
        }
        ensure!(seen.insert(next), INVALID);
        newer = true;
        let filename = format!("VODKA-{current}-to-{next}.exe");
        let mut candidates = release.assets.iter().filter(|a| a.name == filename);
        let Some(asset) = candidates.next() else {
            continue;
        };
        ensure!(
            candidates.next().is_none()
                && asset.id > 0
                && asset.state == "uploaded"
                && (1024..=MAX_PATCH).contains(&asset.size),
            INVALID
        );
        let digest = asset
            .digest
            .as_deref()
            .and_then(|s| s.strip_prefix("sha256:"))
            .context(INVALID)?;
        ensure!(
            digest.len() == 64 && digest.bytes().all(|c| c.is_ascii_hexdigit()),
            INVALID
        );
        if best.is_none_or(|(r, _, _)| {
            compare_versions(version(&r.tag_name).unwrap(), next) == Some(Ordering::Less)
        }) {
            best = Some((release, asset, digest));
        }
    }
    ensure!(!newer || best.is_some(), MISSING);
    Ok(best)
}

fn transfer(mut reader: impl Read, dest: &mut impl Write, size: u64, digest: &str) -> Result<()> {
    ensure!((1024..=MAX_PATCH).contains(&size), INVALID);
    let mut buf = [0u8; 32768];
    let mut total = 0;
    let mut hasher = Sha256::new();
    loop {
        let n = reader.read(&mut buf).ok().context(FAILED)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ensure!(total <= size, INVALID);
        hasher.update(&buf[..n]);
        dest.write_all(&buf[..n])?;
    }
    ensure!(
        total == size && format!("{:x}", hasher.finalize()).eq_ignore_ascii_case(digest),
        INVALID
    );
    Ok(())
}

fn inspect_patch(path: &Path, size: u64, digest: &str) -> Result<File> {
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let m = file.metadata()?;
    ensure!(
        m.is_file() && m.len() == size && !m.file_type().is_symlink(),
        INVALID
    );
    transfer(&mut file, &mut std::io::sink(), size, digest)?;
    file.rewind()?;
    let mut header = [0; 64];
    file.read_exact(&mut header)?;
    ensure!(header.starts_with(b"MZ"), INVALID);
    let nt = u32::from_le_bytes(header[60..].try_into().unwrap()) as u64;
    ensure!(nt >= 64 && nt + 6 <= size, INVALID);
    file.seek(SeekFrom::Start(nt))?;
    file.read_exact(&mut header[..6])?;
    ensure!(header.starts_with(b"PE\0\0\x64\x86"), INVALID);
    Ok(file)
}

fn cache() -> Result<PathBuf> {
    use std::os::windows::fs::MetadataExt;
    let root = known(&FOLDERID_LocalAppData)?.canonicalize()?;
    let path = root.join("VODKA-Updates");
    if !path.try_exists()? {
        fs::create_dir(&path)?;
    }
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.file_attributes() & 0x400 == 0 && path.canonicalize()? == path,
        INVALID
    );
    Ok(path)
}

fn origin(path: &Path) -> PathBuf {
    let mut file = path.as_os_str().to_owned();
    file.push(":Zone.Identifier");
    PathBuf::from(file)
}

fn stage(
    directory: &Path,
    asset: &Asset,
    digest: &str,
    fetch: impl FnOnce() -> Result<Box<dyn Read>>,
) -> Result<PathBuf> {
    ensure!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        INVALID
    );
    let name = asset.name.strip_suffix(".exe").context(INVALID)?;
    ensure!(
        Path::new(&asset.name).file_name() == Some(asset.name.as_ref())
            && asset
                .name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.')),
        INVALID
    );
    let default_path = directory.join(format!("{name}-{}.exe", &digest[..16]));
    // Never overwrite a file that failed inspection. A retry can use a clean file.
    let mut free = None;
    for n in 0..16 {
        let candidate = if n == 0 {
            default_path.clone()
        } else {
            directory.join(format!("{name}-{}-{n}.exe", &digest[..16]))
        };
        if !candidate.try_exists()? {
            free.get_or_insert(candidate);
            continue;
        }
        if let Ok(_verified) = inspect_patch(&candidate, asset.size, digest) {
            if fs::read_to_string(origin(&candidate))
                .is_ok_and(|z| z.lines().any(|s| s == "ZoneId=3"))
            {
                return Ok(candidate);
            }
        }
    }
    let path = free.context("Remove damaged files from the VODKA-Updates folder and retry.")?;
    let mut tmp = NamedTempFile::new_in(directory)?;
    transfer(fetch()?, tmp.as_file_mut(), asset.size, digest)?;
    tmp.as_file_mut().sync_all()?;
    let temp = tmp.into_temp_path();
    let _file = inspect_patch(&temp, asset.size, digest)?;
    drop(_file);
    // Mark the Internet zone before publication and keep Windows' normal security prompts.
    fs::write(origin(&temp), b"[ZoneTransfer]\r\nZoneId=3\r\n")?;
    temp.persist_noclobber(&path)
        .map_err(|_| anyhow::anyhow!(FAILED))?;
    let _verified = inspect_patch(&path, asset.size, digest)?;
    Ok(path)
}

pub(super) fn check() -> Result<UpdateInfo> {
    let mut slot = READY
        .try_lock()
        .map_err(|_| anyhow::anyhow!("Update check already in progress."))?;
    *slot = None;
    let client = Client::builder()
        .https_only(true)
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(180))
        .user_agent(format!("VODKA-Launcher/{CURRENT_VERSION}"))
        .build()
        .ok()
        .context(FAILED)?;
    let repo: Repository = metadata(api(&client, "", false)?)?;
    ensure!(repository_matches(&repo, REPO_ID), ACCESS_ERROR);
    let releases: Vec<Release> = metadata(api(&client, "/releases?per_page=100", false)?)?;
    let mut info = UpdateInfo {
        current_version: CURRENT_VERSION.into(),
        latest_version: CURRENT_VERSION.into(),
        update_available: false,
        release_name: String::new(),
        notes: String::new(),
        release_url: format!("https://github.com/{REPO}/releases"),
        asset_url: None,
        asset_size: None,
        checksums_url: None,
        source: "GitHub".into(),
    };
    let Some((release, asset, digest)) = choose(&releases, CURRENT_VERSION)? else {
        return Ok(info);
    };
    let path = stage(&cache()?, asset, digest, || {
        Ok(Box::new(asset_bytes(&client, asset.id)?))
    })?;
    info.update_available = true;
    info.latest_version = version(&release.tag_name).context(INVALID)?.into();
    info.release_name = release
        .name
        .clone()
        .unwrap_or_else(|| release.tag_name.clone());
    info.release_url
        .push_str(&format!("/tag/{}", release.tag_name));
    info.notes = release
        .body
        .as_deref()
        .unwrap_or_default()
        .chars()
        .take(6000)
        .collect();
    info.asset_size = Some(asset.size);
    *slot = Some(Staged {
        info: info.clone(),
        file: path,
        sha256: digest.to_owned(),
        size: asset.size,
    });
    Ok(info)
}

pub(super) fn review(
    app: &tauri::AppHandle,
    base: &Path,
    selected: &Path,
    version: Option<&str>,
) -> Result<UpdateInfo> {
    let mut ready = READY
        .try_lock()
        .map_err(|_| anyhow::anyhow!("Update check already in progress."))?;
    let staged = ready
        .as_ref()
        .context("Check for updates again before installing.")?;
    ensure!(
        version == Some(staged.info.latest_version.as_str())
            && staged.file.parent() == Some(&cache()?),
        "The downloaded update changed. Check for updates again."
    );
    let installed = std::env::current_exe()?.canonicalize()?;
    let target = UpdateTarget {
        base,
        current: &installed,
        selected,
        rollback: false,
    };
    let root = target.root()?;
    ensure!(
        installed.parent() == Some(&root)
            && installed
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("vodka-launcher.exe"))
            && root.join("vodka.exe").is_file()
            && (selected.as_os_str().is_empty()
                || selected.canonicalize()? == root.join("vodka.exe")),
        "Choose the installed VODKA launcher and engine in the same folder."
    );
    let gate = begin_file_transaction()?;
    let _installation = crate::instance::lock_install_pair(&root, &installed)?;
    // Hold the verified file open without write/delete sharing through ShellExecute.
    let _file = inspect_patch(&staged.file, staged.size, &staged.sha256)?;
    ensure!(
        fs::read_to_string(origin(&staged.file))?
            .lines()
            .any(|s| s == "ZoneId=3"),
        INVALID
    );
    let file = HSTRING::from(staged.file.as_os_str());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("open"),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: Windows borrows the live path and sized structure for the duration of the call.
    unsafe { ShellExecuteExW(&mut info) }
        .ok()
        .context("Windows did not open the VODKA update.")?;
    ensure!(
        !info.hProcess.is_invalid(),
        "The VODKA updater did not start."
    );
    // SAFETY: close only the handle returned by the successful launch.
    let _ = unsafe { CloseHandle(info.hProcess) };
    let result = ready.take().context(INVALID)?.info;
    drop(gate);
    app.exit(0);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str, body: &[u8]) -> Asset {
        Asset {
            name: name.into(),
            id: 9,
            size: body.len() as u64,
            state: "uploaded".into(),
            digest: Some(format!("sha256:{:x}", Sha256::digest(body))),
        }
    }
    fn release(tag: &str, file: &str) -> Release {
        Release {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            name: None,
            body: None,
            assets: vec![asset(file, &[0; 4096])],
        }
    }
    const NAME: &str = "VODKA-0.9.3-to-0.9.4.exe";
    #[test]
    fn select_highest_real_upgrade_for_current_version_only() {
        let mut set = vec![
            release("v0.9.7", "VODKA-0.9.6-to-0.9.7.exe"),
            release("v0.9.4", NAME),
            release("v0.9.3", NAME),
            release("v0.9.10", "VODKA-0.9.3-to-0.9.10.exe"),
            release("v0.10.1", "VODKA-0.9.3-to-0.10.1.exe"),
            release("v0.10.2", "VODKA-0.9.3-to-0.10.2.exe"),
        ];
        set[4].draft = true;
        set[5].prerelease = true;
        assert_eq!(
            choose(&set, "0.9.3").unwrap().unwrap().0.tag_name,
            "v0.9.10"
        );
        assert!(choose(&set, "1.0.0").unwrap().is_none());
        assert!(choose(&set[..1], "0.9.3").is_err());
        assert!(choose(&[], "0.9.3").unwrap().is_none());
        for s in [
            "v1.0.2-beta",
            "1.2.3",
            "v1.2.03",
            "v1.2.3.4",
            "v1.+1.2",
            "v0.9.9/../x",
            "v-1.0.1",
        ] {
            assert!(version(s).is_none());
        }
    }
    #[test]
    fn require_one_complete_hashed_asset() {
        for n in 0..6 {
            let mut r = release("v0.9.4", NAME);
            match n {
                0 => r.assets[0].digest = None,
                1 => r.assets[0].digest = Some("sha256:x".into()),
                2 => r.assets.push(asset(NAME, &[0; 4096])),
                3 => r.assets[0].size = MAX_PATCH + 1,
                4 => r.assets[0].state = "starter".into(),
                _ => r.assets[0].id = 0,
            };
            assert!(choose(&[r], "0.9.3").is_err());
        }
    }
    #[test]
    fn redirects_are_only_for_github_release_storage() {
        let origin =
            "https://release-assets.githubusercontent.com/github-production-release-asset/r/file";
        assert!(delivery(origin).is_ok());
        for bad in [
            "http://",
            "https://example.com/",
            "https://foo@",
            "https://example.com:33/",
        ] {
            assert!(delivery(&origin.replace("https://", bad)).is_err());
        }
        for bad in [
            "example.com",
            "release-assets.githubusercontent.com.bad.test",
            "api.github.com",
            "objects.githubusercontent.com:3333",
        ] {
            assert!(
                delivery(&origin.replace("release-assets.githubusercontent.com", bad)).is_err()
            );
        }
        assert!(delivery(&origin.replace("github-production-release-asset", "uploads")).is_err());
    }
    #[test]
    fn public_repo_must_match_numeric_identity_and_full_name() {
        let mut repo = Repository {
            id: 36,
            full_name: REPO.to_ascii_lowercase(),
            private: false,
        };
        assert!(repository_matches(&repo, 36));
        assert!(!repository_matches(&repo, 37));
        repo.private = true;
        assert!(!repository_matches(&repo, 36));
        repo.private = false;
        repo.full_name.push('2');
        assert!(!repository_matches(&repo, 36));
        repo.full_name = REPO.into();
        repo.id = 0;
        assert!(!repository_matches(&repo, 0));
    }
    #[test]
    fn automatic_download_checks_size_and_digest_before_publication() {
        let folder = tempfile::tempdir().unwrap();
        let mut bytes = vec![0; 2048];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60] = 80;
        bytes[80..86].copy_from_slice(b"PE\0\0\x64\x86");
        let a = asset(NAME, &bytes);
        let digest = a.digest.as_ref().unwrap().trim_start_matches("sha256:");
        for data in [bytes[..100].to_vec(), vec![0; 2048], vec![0; 2049]] {
            assert!(
                stage(folder.path(), &a, digest, || Ok(Box::new(
                    std::io::Cursor::new(data)
                )))
                .is_err()
            );
            assert_eq!(folder.path().read_dir().unwrap().count(), 0);
        }
        let p = stage(folder.path(), &a, digest, || {
            Ok(Box::new(std::io::Cursor::new(bytes.clone())))
        })
        .unwrap();
        assert_eq!(
            stage(folder.path(), &a, digest, || panic!("cache missed")).unwrap(),
            p
        );
        assert!(fs::read_to_string(origin(&p)).unwrap().contains("ZoneId=3"));
        fs::write(&p, [0; 2048]).unwrap();
        let fresh = stage(folder.path(), &a, digest, || {
            Ok(Box::new(std::io::Cursor::new(bytes.clone())))
        })
        .unwrap();
        assert_ne!(p, fresh);
        assert_eq!(fs::read(&p).unwrap(), vec![0; 2048]);
        assert_eq!(
            stage(folder.path(), &a, digest, || panic!("fresh hit")).unwrap(),
            fresh
        );
        assert!(inspect_patch(&p, a.size, digest).is_err());
    }
}
