// Manual GitHub check. Hold a verified archive for the launcher's standard
// Update & Restart action. The webview cannot choose a URL or executable.
use super::{
    ASSET_NAME, CURRENT_VERSION, MAX_RELEASE_ZIP, Prepared, UpdateInfo, compare_versions, history,
    install, shader_inventory,
};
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
    fs::File,
    io::{Read, Seek, Write},
    sync::Mutex,
    time::Duration,
};

const REPO: &str = "atomicnuke373-stack/VODKA";
const REPO_ID: u64 = 1_514_073_119;
const FIRST_RELEASE: &str = "0.9.3";
const MAX_LIST: u64 = 4 * 1024 * 1024;
const ACCESS_ERROR: &str = "The public VODKA release channel is unavailable or has changed.";
const FAILED: &str = "GitHub could not deliver the requested VODKA update.";
const INVALID: &str = "The GitHub update could not be verified.";
const MISSING: &str = "No compatible update file was found for this VODKA version.";
static READY: Mutex<Option<Staged>> = Mutex::new(None);

struct Staged {
    info: UpdateInfo,
    file: File,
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

fn repository_matches(repo: &Repository, expected_id: u64) -> bool {
    expected_id != 0
        && repo.id == expected_id
        && !repo.private
        && repo.full_name.eq_ignore_ascii_case(REPO)
}

fn api(client: &Client, path: &str, binary: bool) -> Result<Response> {
    crate::github_limits::before().map_err(anyhow::Error::msg)?;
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
    crate::github_limits::observe(&reply).map_err(anyhow::Error::msg)?;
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

type Candidate<'a> = (&'a Release, &'a Asset, &'a str);

fn archive(release: &Release) -> Result<Option<Candidate<'_>>> {
    let mut candidates = release.assets.iter().filter(|a| a.name == ASSET_NAME);
    let Some(asset) = candidates.next() else {
        return Ok(None);
    };
    ensure!(
        candidates.next().is_none()
            && asset.id > 0
            && asset.state == "uploaded"
            && (1024..=MAX_RELEASE_ZIP).contains(&asset.size),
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
    Ok(Some((release, asset, digest)))
}

fn stable(r: &Release) -> Option<&str> {
    if r.draft || r.prerelease {
        return None;
    }
    let v = version(&r.tag_name)?;
    (compare_versions(v, FIRST_RELEASE)? != Ordering::Less).then_some(v)
}

fn choose<'a>(releases: &'a [Release], current: &str) -> Result<Option<Candidate<'a>>> {
    let mut newer = std::collections::BTreeMap::new();
    for release in releases {
        let Some(next) = stable(release) else {
            continue;
        };
        if compare_versions(current, next) != Some(Ordering::Less) {
            continue;
        }
        let key = history::stable(&release.tag_name).context(INVALID)?;
        ensure!(newer.insert(key, release).is_none(), INVALID);
    }
    if newer.is_empty() {
        return Ok(None);
    }
    // Validate the highest applicable archive, independently of older
    // incomplete uploads. A bad digest on that archive must fail closed.
    for release in newer.into_values().rev() {
        if let Some(candidate) = archive(release)? {
            return Ok(Some(candidate));
        }
    }
    bail!(MISSING)
}

fn transfer(
    mut reader: impl Read,
    dest: &mut impl Write,
    size: u64,
    digest: &str,
    mut progress: impl FnMut(u64, u64),
) -> Result<()> {
    ensure!((1024..=MAX_RELEASE_ZIP).contains(&size), INVALID);
    let mut buf = [0u8; 32768];
    let (mut total, mut reported) = (0, 0);
    let mut hasher = Sha256::new();
    progress(0, size);
    loop {
        let n = reader.read(&mut buf).ok().context(FAILED)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ensure!(total <= size, INVALID);
        hasher.update(&buf[..n]);
        dest.write_all(&buf[..n])?;
        if total - reported >= 256 * 1024 && total < size {
            reported = total;
            progress(total, size);
        }
    }
    ensure!(
        total == size && format!("{:x}", hasher.finalize()).eq_ignore_ascii_case(digest),
        INVALID
    );
    progress(size, size);
    Ok(())
}

fn metadata_for(current: &str, candidate: Option<Candidate<'_>>) -> Result<UpdateInfo> {
    let mut info = UpdateInfo {
        current_version: current.into(),
        latest_version: current.into(),
        update_available: false,
        release_name: String::new(),
        notes: String::new(),
        release_url: format!("https://github.com/{REPO}/releases"),
        asset_url: None,
        asset_size: None,
        checksums_url: None,
        source: "GitHub".into(),
    };
    if let Some((release, asset, _)) = candidate {
        let v = stable(release).context(INVALID)?;
        info.update_available = compare_versions(current, v) == Some(Ordering::Less);
        info.latest_version = v.into();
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
    }
    Ok(info)
}

fn stage(
    current: &str,
    candidate: Candidate<'_>,
    reader: impl Read,
    progress: impl FnMut(u64, u64),
) -> Result<Staged> {
    let info = metadata_for(current, Some(candidate))?;
    let (_, asset, digest) = candidate;
    // No named download and no later path lookup. Closing the launcher releases it.
    let mut file = tempfile::tempfile()?;
    transfer(reader, &mut file, asset.size, digest, progress)?;
    file.flush()?;
    file.rewind()?;
    let mut magic = [0; 4];
    file.read_exact(&mut magic)?;
    ensure!(magic == *b"PK\x03\x04", INVALID);
    Ok(Staged {
        info,
        file,
        sha256: digest.to_owned(),
        size: asset.size,
    })
}

impl Staged {
    fn prepare(&mut self, selected: &str, rollback: bool) -> Result<Prepared> {
        ensure!(
            selected == self.info.latest_version
                && compare_versions(&self.info.current_version, selected)
                    == Some(if rollback {
                        Ordering::Greater
                    } else {
                        Ordering::Less
                    }),
            "The downloaded version changed. Check for updates again."
        );
        // Keep READY locked across verification and both reads. Duplicate file
        // handles share a seek offset on Windows, so rewind between consumers.
        self.file.rewind()?;
        transfer(
            &mut self.file,
            &mut std::io::sink(),
            self.size,
            &self.sha256,
            |_, _| {},
        )?;
        self.file.rewind()?;
        let shaders = shader_inventory(self.file.try_clone()?)?;
        self.file.rewind()?;
        let tag = format!("v{selected}");
        let package = if rollback {
            install::unpack(self.file.try_clone()?, Some(&tag))?
        } else {
            install::unpack_update(self.file.try_clone()?, &tag)?
        };
        Ok(Prepared {
            info: self.info.clone(),
            shaders,
            package,
        })
    }
}

fn channel() -> Result<Client> {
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
    Ok(client)
}

fn releases(client: &Client) -> Result<Vec<Release>> {
    metadata(api(client, "/releases?per_page=100", false)?)
}

fn download(app: &tauri::AppHandle, client: &Client, candidate: Candidate<'_>) -> Result<Staged> {
    let message = format!("Downloading VODKA {}…", candidate.0.tag_name);
    stage(
        CURRENT_VERSION,
        candidate,
        asset_bytes(client, candidate.1.id)?,
        |bytes, size| {
            super::emit_progress(app, "downloading", message.clone(), bytes, Some(size));
        },
    )
}

pub(super) fn check(app: &tauri::AppHandle) -> Result<UpdateInfo> {
    let mut slot = READY
        .try_lock()
        .map_err(|_| anyhow::anyhow!("Update check already in progress."))?;
    *slot = None;
    let client = channel()?;
    let list = releases(&client)?;
    let Some(candidate) = choose(&list, CURRENT_VERSION)? else {
        return metadata_for(CURRENT_VERSION, None);
    };
    let staged = download(app, &client, candidate)?;
    let info = staged.info.clone();
    *slot = Some(staged);
    Ok(info)
}

fn older(list: &[Release], current: &str) -> Result<Vec<UpdateInfo>> {
    let mut versions = std::collections::BTreeMap::new();
    for r in list {
        if let Some(v) = stable(r)
            && compare_versions(v, current) == Some(Ordering::Less)
            && let Ok(Some(candidate)) = archive(r)
        {
            let key = history::stable(&r.tag_name).context(INVALID)?;
            ensure!(
                versions
                    .insert(key, metadata_for(current, Some(candidate))?)
                    .is_none(),
                INVALID
            );
        }
    }
    Ok(versions.into_values().rev().collect())
}

pub(super) fn previous_releases() -> Result<Vec<UpdateInfo>> {
    older(&releases(&channel()?)?, CURRENT_VERSION)
}

pub(super) fn prepare(app: &tauri::AppHandle, version: Option<&str>) -> Result<Prepared> {
    let selected = version.context("Choose an update in the launcher.")?;
    if let Some(v) = selected.strip_prefix('v') {
        history::rollback_version(selected)?;
        let client = channel()?;
        // A picker selection is a canonical tag, never a URL or arbitrary API path.
        let release: Release =
            metadata(api(&client, &format!("/releases/tags/{selected}"), false)?)?;
        ensure!(stable(&release) == Some(v), INVALID);
        return download(app, &client, archive(&release)?.context(MISSING)?)?.prepare(v, true);
    }
    let mut slot = READY
        .try_lock()
        .map_err(|_| anyhow::anyhow!("Update check already in progress."))?;
    slot.as_mut()
        .context("Check for updates again before installing.")?
        .prepare(selected, false)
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
    const NAME: &str = ASSET_NAME;
    #[test]
    fn installed_preview_requires_a_stable_windows_zip_even_with_a_wizard() {
        let mut feed = [
            release("v0.9.3", NAME),
            release("v0.9.4", "VODKA-0.9.3-to-0.9.4.exe"),
        ];
        feed[0].prerelease = true;
        feed[1].prerelease = true;
        assert!(choose(&feed, "0.9.3").unwrap().is_none());
        feed[1].prerelease = false;
        assert!(choose(&feed, "0.9.3").is_err());
        feed[1].assets.push(asset(NAME, &[1; 4096]));
        feed[1].prerelease = true;
        assert!(choose(&feed, "0.9.3").unwrap().is_none());
        feed[1].prerelease = false;
        let selected = choose(&feed, "0.9.3").unwrap().unwrap();
        assert_eq!(selected.1.name, NAME);
        let info = metadata_for("0.9.3", Some(selected)).unwrap();
        assert!(info.update_available);
        assert_eq!(info.latest_version, "0.9.4");
        assert!(choose(&feed, "0.9.4").unwrap().is_none());
    }

    #[test]
    fn select_highest_real_upgrade_for_current_version_only() {
        let mut set = vec![
            release("v0.9.7", "VODKA-0.9.6-to-0.9.7.exe"),
            release("v0.9.4", NAME),
            release("v0.9.3", NAME),
            release("v0.9.10", NAME),
            release("v0.10.1", NAME),
            release("v0.10.2", NAME),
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
                3 => r.assets[0].size = MAX_RELEASE_ZIP + 1,
                4 => r.assets[0].state = "starter".into(),
                _ => r.assets[0].id = 0,
            };
            assert!(choose(&[r], "0.9.3").is_err());
        }
    }
    #[test]
    fn older_incomplete_upload_never_blocks_a_valid_newer_archive() {
        let mut set = vec![release("v0.9.4", NAME), release("v0.9.5", NAME)];
        set[0].assets[0].state = "starter".into();
        for _ in 0..2 {
            assert_eq!(choose(&set, "0.9.3").unwrap().unwrap().0.tag_name, "v0.9.5");
            let options = older(&set, "0.9.6").unwrap();
            assert_eq!(options.len(), 1);
            assert_eq!(options[0].latest_version, "0.9.5");
            set.reverse();
        }
        set[0].assets[0].state = "uploaded".into();
        set[1].assets[0].digest = None;
        assert!(choose(&set, "0.9.3").is_err());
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
    fn verified_download_rejects_an_executable_and_corruption_and_reports_bytes() {
        let mut r = release("v0.9.4", NAME);
        let mut bytes = vec![0; 640 * 1024];
        bytes[..4].copy_from_slice(b"PK\x03\x04");
        r.assets[0] = asset(NAME, &bytes);
        let candidate = archive(&r).unwrap().unwrap();
        let mut progress = vec![];
        let mut staged = stage("0.9.3", candidate, &bytes[..], |n, size| {
            progress.push((n, size))
        })
        .unwrap();
        let size = bytes.len() as u64;
        assert_eq!(progress.first(), Some(&(0, size)));
        assert_eq!(progress.last(), Some(&(size, size)));
        assert!(progress.len() > 2 && progress.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(staged.prepare("0.9.5", false).is_err());
        assert!(staged.prepare("0.9.4", true).is_err());
        assert!(staged.prepare("0.9.4", false).is_err()); // only a header
        for data in [
            bytes[..100].to_vec(),
            vec![0; bytes.len()],
            vec![0; bytes.len() + 1],
        ] {
            assert!(stage("0.9.3", candidate, &data[..], |_, _| {}).is_err());
        }
        bytes[..2].copy_from_slice(b"MZ");
        r.assets[0] = asset(NAME, &bytes);
        assert!(
            stage(
                "0.9.3",
                archive(&r).unwrap().unwrap(),
                &bytes[..],
                |_, _| {}
            )
            .is_err()
        );
    }

    #[test]
    fn picker_only_offers_stable_paired_versions_from_this_channel() {
        let mut list = vec![
            release("v0.9.2", NAME),
            release("v0.9.3", NAME),
            release("v0.9.4", NAME),
            release("v0.9.10", NAME),
            release("v0.10.0", NAME),
            release("v0.9.9", NAME),
            release("v0.9.8", "VODKA-0.9.7-to-0.9.8.exe"),
        ];
        list[1].prerelease = true;
        list[5].draft = true;
        let options = older(&list, "0.10.0").unwrap();
        assert_eq!(
            options
                .iter()
                .map(|v| v.latest_version.as_str())
                .collect::<Vec<_>>(),
            ["0.9.10", "0.9.4"]
        );
        assert!(options.iter().all(|v| {
            !v.update_available
                && v.source == "GitHub"
                && v.release_url
                    .starts_with("https://github.com/atomicnuke373-stack/VODKA/releases/tag/v")
                && v.asset_url.is_none()
        }));
        list.push(release("v0.9.10", NAME));
        assert!(older(&list, "0.10.0").is_err());
        assert!(choose(&list, "0.9.3").is_err());
    }

    #[test]
    #[ignore = "Provide a built release ZIP via VODKA_TEST_UPDATE_ZIP. Never launches the downloaded programs."]
    fn verified_forward_fixture_can_restart_or_roll_back() {
        use std::fs;
        let file = std::env::var_os("VODKA_TEST_UPDATE_ZIP").unwrap();
        let bytes = fs::read(file).unwrap();
        let tag = format!("v{CURRENT_VERSION}");
        let mut r = release(&tag, NAME);
        r.assets[0] = asset(NAME, &bytes);
        let mut staged = stage(
            FIRST_RELEASE,
            archive(&r).unwrap().unwrap(),
            &bytes[..],
            |_, _| {},
        )
        .unwrap();
        assert!(staged.info.update_available);
        assert_eq!(staged.info.current_version, FIRST_RELEASE);
        assert_eq!(staged.info.latest_version, CURRENT_VERSION);
        assert!(staged.prepare(FIRST_RELEASE, false).is_err());
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let launcher = root.join("vodka-launcher.exe");
        let engine = root.join("vodka.exe");
        let config = root.join("launcher-config.json");
        // A hosted build passes both pairs staged by the pinned wizard builder.
        // These are data only. Never start either program in this test.
        let staged_pairs = std::env::var_os("VODKA_TEST_UPDATE_PAIRS").map(std::path::PathBuf::from);
        let read_pair = |folder: &std::path::Path| {
            (
                fs::read(folder.join("vodka.exe")).unwrap(),
                fs::read(folder.join("vodka-launcher.exe")).unwrap(),
            )
        };
        let (old_engine, old_launcher) = if let Some(pairs) = &staged_pairs {
            let old = read_pair(&pairs.join(format!("source-{FIRST_RELEASE}")));
            history::verify_release_pair(&format!("v{FIRST_RELEASE}"), &old.0, &old.1).unwrap();
            old
        } else {
            (b"old engine".to_vec(), b"old launcher".to_vec())
        };
        fs::write(&launcher, &old_launcher).unwrap();
        fs::write(&engine, &old_engine).unwrap();
        fs::write(&config, b"keep").unwrap();
        let backup = root.join("VODKA rollback 0.9.2");
        fs::create_dir(&backup).unwrap();
        let preserved = backup.join("vodka.exe.original");
        fs::write(&preserved, b"preserve earlier backup").unwrap();
        staged.file.rewind().unwrap();
        assert!(install::unpack_update(staged.file.try_clone().unwrap(), "v99.99.99").is_err());
        let target = super::super::UpdateTarget {
            base: root,
            current: &launcher,
            selected: &engine,
            rollback: false,
        };
        let dest = target.root().unwrap();
        let first = staged.prepare(CURRENT_VERSION, false).unwrap();
        assert!(!first.shaders.is_empty());
        let mut attempts = 0;
        let failed = target.apply(&dest, first.package, |exe| {
            attempts += 1;
            ensure!(exe == launcher, "Wrong executable");
            bail!("Simulated failure to restart")
        });
        assert!(failed.is_err());
        assert_eq!(attempts, 1);
        assert!(fs::read(&launcher).unwrap() == old_launcher, "Launcher rollback changed bytes");
        assert!(fs::read(&engine).unwrap() == old_engine, "Engine rollback changed bytes");
        assert_eq!(fs::read(&preserved).unwrap(), b"preserve earlier backup");
        assert_eq!(fs::read(&config).unwrap(), b"keep");
        let retry = staged.prepare(CURRENT_VERSION, false).unwrap();
        target
            .apply(&dest, retry.package, |exe| {
                ensure!(exe == launcher, "Wrong executable");
                super::super::restart_with_clean_pack(&dest, &retry.shaders, || {
                    history::verify_release_pair(&tag, &fs::read(&engine)?, &fs::read(exe)?)
                })
            })
            .unwrap();
        assert_eq!(fs::read(&config).unwrap(), b"keep");
        assert_eq!(fs::read(&preserved).unwrap(), b"preserve earlier backup");
        if let Some(pairs) = staged_pairs {
            let expected = read_pair(&pairs.join(format!("target-{CURRENT_VERSION}")));
            let actual = read_pair(root);
            // Do not dump executable bytes into a public CI log on failure.
            assert!(actual == expected, "Launcher and wizard produced different files");
            println!("Verified original, rollback and final executable pairs.");
        }
        staged.file.rewind().unwrap();
        staged.file.write_all(b"no").unwrap();
        assert!(staged.prepare(CURRENT_VERSION, false).is_err());
    }

    #[test]
    #[ignore = "Network check of the public GitHub release feed. No installation."]
    fn public_channel_is_reachable() {
        let list = releases(&channel().unwrap()).unwrap();
        let info = metadata_for(CURRENT_VERSION, choose(&list, CURRENT_VERSION).unwrap()).unwrap();
        assert_eq!(info.source, "GitHub");
        assert!(
            info.release_url
                .starts_with(&format!("https://github.com/{REPO}/releases"))
        );
    }

    #[test]
    #[ignore = "Network check of the exact published archive against the local release ZIP. No installation."]
    fn verify_published_channel_fixture() {
        let client = channel().unwrap();
        let tag = format!("v{CURRENT_VERSION}");
        let mut release: Release =
            metadata(api(&client, &format!("/releases/tags/{tag}"), false).unwrap()).unwrap();
        assert!(!release.draft);
        assert_eq!(release.tag_name, tag);
        // Test the shipped file explicitly, including a preview. Production
        // choose() and older() deliberately exclude all prereleases.
        release.prerelease = false;
        let candidate = archive(&release).unwrap().unwrap();
        let local = std::fs::read(std::env::var_os("VODKA_TEST_UPDATE_ZIP").unwrap()).unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(&local)), candidate.2);
        let response = asset_bytes(&client, candidate.1.id).unwrap();
        let mut staged = stage(FIRST_RELEASE, candidate, response, |_, _| {}).unwrap();
        let checked = staged.prepare(CURRENT_VERSION, false).unwrap();
        assert_eq!(checked.info.latest_version, CURRENT_VERSION);
        assert!(!checked.shaders.is_empty());
    }
}
