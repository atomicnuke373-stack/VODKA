//! A download is an inert preview until a separate, matching install.
//! The webview never supplies an archive path, destination or download URL.
use super::{
    adapters, featured,
    fetch::Http,
    read_mod,
    types::{Delivery, Format, ModFile, ModKey, SourceConfig, StoredMod, hex},
};
use crate::{
    Launcher, Reply, change_mod,
    config::Config,
    mods::{
        market_install::{self, Area, Package, Payload, Plan},
        market_layout,
    },
    reply,
};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, State, async_runtime};
use tempfile::TempDir;

const MAX_DOWNLOAD: u64 = 256 << 20;
const REVIEW_TIME: Duration = Duration::from_secs(10 * 60);
const STALE: &str = "This preview has expired. Review the mod again.";
const CHANGED: &str = "The mod or the active folders changed. Review the mod again.";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    token: String,
    package: Package,
    sha256: String,
    verified: bool,
    bytes: u64,
    host: String,
    file_name: String,
    source_name: String,
    requirements: Vec<String>,
    files: Vec<PathBuf>,
    replacing: bool,
}

struct Staged {
    _scratch: TempDir,
    payload: Vec<Payload>,
    plan: Plan,
    preview: Preview,
    key: ModKey,
    origin: SourceConfig,
    asset: ModFile,
    paths: crate::config::Paths,
    ready: Instant,
}

#[derive(Default)]
pub(crate) struct Jobs(Mutex<Queue>);

#[derive(Default)]
struct Queue {
    active: Option<(ModKey, Arc<AtomicBool>)>,
    pending: Option<Staged>,
}

struct Job<'a> {
    queue: &'a Jobs,
    cancel: Arc<AtomicBool>,
}

impl Drop for Job<'_> {
    fn drop(&mut self) {
        self.queue.lock().active = None;
    }
}

impl Jobs {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.0.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn start(&self, key: &ModKey) -> Result<Job<'_>> {
        let mut locked = self.lock();
        ensure!(
            locked.active.is_none(),
            "Another mod is downloading. Wait or cancel it first."
        );
        let cancel = Arc::new(AtomicBool::new(false));
        locked.active = Some((key.clone(), cancel.clone()));
        let old = locked.pending.take();
        drop(locked);
        drop(old);
        Ok(Job {
            queue: self,
            cancel,
        })
    }

    fn cancel(&self, key: &ModKey) {
        let mut q = self.lock();
        if let Some((id, stop)) = &q.active
            && id == key
        {
            stop.store(true, Ordering::Release);
        }
        if q.pending.as_ref().is_some_and(|p| p.key == *key) {
            let old = q.pending.take();
            drop(q);
            drop(old);
        }
    }

    fn take(&self, token: &str) -> Result<Staged> {
        let mut q = self.lock();
        ensure!(
            q.pending.as_ref().is_some_and(|p| p.preview.token == token),
            STALE
        );
        let staged = q.pending.take().context(STALE)?;
        drop(q);
        ensure!(staged.ready.elapsed() <= REVIEW_TIME, STALE);
        Ok(staged)
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Acquire), "Download cancelled.");
    Ok(())
}

fn allowed_file(file: &ModFile) -> Result<(&str, String)> {
    let Delivery::Direct { url } = &file.delivery else {
        anyhow::bail!(
            "This author requires a manual download. Open the publisher page for instructions."
        );
    };
    let loc = reqwest::Url::parse(url)?;
    ensure!(
        loc.scheme() == "https" && loc.username().is_empty() && loc.password().is_none(),
        "Choose a secure HTTPS download without credentials."
    );
    let host = loc.host_str().context("Missing download host")?;
    ensure!(
        Path::new(&file.name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|s| matches!(
                s.to_ascii_lowercase().as_str(),
                "dll" | "asi" | "zip" | "luau"
            )),
        "Choose a ZIP, ASI, DLL or Luau release file."
    );
    if let Some(size) = file.size_bytes {
        ensure!(
            (1..=MAX_DOWNLOAD).contains(&size),
            "This release file is empty or exceeds 256 MiB."
        );
    }
    if let Some(digest) = &file.sha256 {
        ensure!(
            digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid publisher checksum."
        );
    }
    Ok((url, host.to_owned()))
}

fn receive(
    mut reader: impl Read,
    mut sink: impl Write,
    file: &ModFile,
    reported: Option<u64>,
    stop: &AtomicBool,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<(u64, String)> {
    let _ = allowed_file(file)?;
    let expected = file.size_bytes.or(reported);
    ensure!(
        reported.is_none_or(|n| n <= MAX_DOWNLOAD && Some(n) == expected),
        "The download size does not match the release."
    );
    let mut digest = Sha256::new();
    let mut bytes = 0;
    let mut buf = [0u8; 64 * 1024];
    let mut last = Instant::now();
    on_progress(0, expected);
    loop {
        check_cancel(stop)?;
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        ensure!(
            bytes <= expected.unwrap_or(MAX_DOWNLOAD),
            "The download exceeded its expected size."
        );
        digest.update(&buf[..n]);
        sink.write_all(&buf[..n])?;
        if last.elapsed() >= Duration::from_millis(120) {
            on_progress(bytes, expected);
            last = Instant::now();
        }
    }
    check_cancel(stop)?;
    ensure!(
        bytes > 0 && expected.is_none_or(|n| n == bytes),
        "The download was incomplete."
    );
    let sha = hex(&digest.finalize());
    if let Some(expected) = &file.sha256 {
        ensure!(
            sha.eq_ignore_ascii_case(expected),
            "The release checksum did not match. No mod files were changed."
        );
    }
    sink.flush()?;
    on_progress(bytes, expected);
    Ok((bytes, sha))
}

fn current(base: &Path, config: &Config) -> Result<()> {
    let actual = Config::read_saved(base)?.context("Save your launcher folders first.")?;
    ensure!(actual.paths == config.paths, CHANGED);
    Ok(())
}

pub(crate) fn recover(base: &Path, config: &Config) -> Result<()> {
    if market_install::has_pending(base)? {
        ensure!(
            !crate::mods::profiles::summary(base)?.pending,
            "Restore the interrupted mod profile first."
        );
        market_install::recover(base, config)?;
    }
    Ok(())
}

fn offer(
    catalog: &super::Sources,
    key: &ModKey,
    file_id: &str,
) -> Result<(SourceConfig, StoredMod, ModFile, Http)> {
    let src = catalog.get(&key.source)?;
    ensure!(src.enabled, "The source has been disabled.");
    let http = Http::for_source(&src.url)?;
    let own = read_mod(catalog, &http, key, false)?;
    ensure!(
        !own.item.adult && own.item.key == *key,
        "This listing is unavailable."
    );
    let mut files = own.files.iter().filter(|item| item.id == file_id);
    let file = files.next().context(CHANGED)?.clone();
    ensure!(
        files.next().is_none(),
        "Choose an unambiguous release file."
    );
    allowed_file(&file)?;
    if src.format == Format::Github {
        ensure!(
            file.sha256.is_some(),
            "GitHub has no digest for this asset. Choose a newer release."
        );
    }
    Ok((src, own, file, http))
}

fn package(
    src: &SourceConfig,
    own: &StoredMod,
    file: &ModFile,
    http: &Http,
) -> Result<(Package, Option<Area>)> {
    let key = &own.item.key;
    let mut hint = None;
    let repo = if let Some(entry) = featured::find(key) {
        hint = Some(match entry.area.as_str() {
            "native" => Area::Native,
            "plugin" => Area::Plugin,
            "script" => Area::Script,
            "vise" => Area::Vise,
            _ => anyhow::bail!("Unknown destination"),
        });
        Some(entry.repo.clone())
    } else if src.format == Format::Github {
        let endpoint =
            adapters::github::endpoint(http, &src.url).context("Invalid GitHub release source")?;
        Some(
            endpoint
                .strip_prefix("https://api.github.com/repos/")
                .context(CHANGED)?
                .to_owned(),
        )
    } else {
        None
    };
    if let Some(repo) = &repo {
        let (url, _) = allowed_file(file)?;
        let prefix = format!("https://api.github.com/repos/{repo}/releases/assets/");
        let id = url.to_ascii_lowercase();
        let id = id
            .strip_prefix(&prefix.to_ascii_lowercase())
            .context("This asset is from a different repository.")?;
        ensure!(
            !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()),
            "Invalid release asset ID."
        );
    }
    let version = file
        .version
        .clone()
        .or_else(|| own.item.version.clone())
        .or_else(|| file.date.clone())
        .unwrap_or_else(|| file.id.clone());
    Ok((
        Package {
            key: key.to_string(),
            title: own.item.title.clone(),
            version,
            repo,
        },
        hint,
    ))
}

#[derive(Clone, Serialize)]
struct Progress {
    key: String,
    bytes: u64,
    total: Option<u64>,
}

fn fetch_payload(
    client: &Http,
    file: &ModFile,
    stop: &AtomicBool,
    temp: &TempDir,
    hint: Option<Area>,
    package: &Package,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<(Vec<Payload>, u64, String, String)> {
    check_cancel(stop)?;
    let (url, _) = allowed_file(file)?;
    let path = temp.path().join("download.part");
    let mut output = File::create_new(&path)?;
    let stream = client.open(url, 0)?;
    ensure!(!stream.resumed, "Unexpected partial download.");
    let host = stream
        .reader
        .url()
        .host_str()
        .context("Missing download host")?
        .to_owned();
    let (bytes, hash) = receive(
        stream.reader,
        &mut output,
        file,
        stream.total,
        stop,
        progress,
    )?;
    drop(output);
    check_cancel(stop)?;
    let scratch = temp.path().join("staging");
    fs::create_dir(&scratch)?;
    let payload = match market_install::stage_component(package, &path, &scratch)? {
        Some(component) => component,
        None => market_layout::unpack(&path, &file.name, &scratch, hint)?,
    };
    fs::remove_file(path)?;
    check_cancel(stop)?;
    Ok((payload, bytes, hash, host))
}

fn preview(
    app: &AppHandle,
    state: &Launcher,
    config: &Config,
    key: ModKey,
    file_id: &str,
) -> Reply<Preview> {
    let job = reply(state.mod_jobs.start(&key))?;
    let catalog = state.market_sources();
    let (origin, item, asset, http) = reply(offer(&catalog, &key, file_id))?;
    let (package, hint) = reply(package(&origin, &item, &asset, &http))?;
    // Release the operation guard before doing any network work.
    change_mod(state, || {
        current(&state.base, config)?;
        recover(&state.base, config)?;
        if matches!(hint, Some(Area::Plugin | Area::Script)) {
            ensure!(
                crate::mods::list(config).vise.is_some(),
                "This mod needs VISE. Set up VISE before installing it."
            );
        }
        Ok(())
    })?;
    let temp = reply(
        tempfile::Builder::new()
            .prefix("vodka-mod-")
            .tempdir()
            .context("Preparing a private download folder"),
    )?;
    let (payload, bytes, sha256, host) = reply(fetch_payload(
        &http,
        &asset,
        &job.cancel,
        &temp,
        hint,
        &package,
        |bytes, total| {
            let _ = app.emit(
                "marketplace:progress",
                Progress {
                    key: key.to_string(),
                    bytes,
                    total,
                },
            );
        },
    ))?;
    let plan = change_mod(state, || {
        check_cancel(&job.cancel)?;
        current(&state.base, config)?;
        market_install::preview(&state.base, config, &package, &payload)
    })?;
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let preview = Preview {
        token: NEXT.fetch_add(1, Ordering::Relaxed).to_string(),
        package,
        sha256,
        bytes,
        host,
        verified: asset.sha256.is_some(),
        file_name: asset.name.clone(),
        source_name: origin.name.clone(),
        requirements: item.requirements,
        files: plan.files.clone(),
        replacing: plan.replacing,
    };
    let mut q = state.mod_jobs.lock();
    reply(check_cancel(&job.cancel))?;
    q.pending = Some(Staged {
        _scratch: temp,
        payload,
        plan,
        preview: preview.clone(),
        key,
        origin,
        asset,
        paths: config.paths.clone(),
        ready: Instant::now(),
    });
    drop(q);
    Ok(preview)
}

fn apply(state: &Launcher, config: &Config, token: &str, trust_unverified: bool) -> Reply<()> {
    change_mod(state, || {
        current(&state.base, config)?;
        let staged = state.mod_jobs.take(token)?;
        ensure!(staged.paths == config.paths, CHANGED);
        ensure!(
            staged.preview.verified || trust_unverified,
            "Acknowledge that the publisher did not provide a checksum."
        );
        // No network after confirmation. Match the exact offer and origin
        // as well as the freshly resolved files and active profile.
        let catalog = state.market_sources();
        ensure!(catalog.get(&staged.key.source)? == staged.origin, CHANGED);
        let index = catalog.cache.index(&staged.key.source);
        let item = super::find(&index, &staged.key.id).context(CHANGED)?;
        ensure!(
            item.item.key == staged.key
                && !item.item.adult
                && item.files.contains(&staged.asset)
                && item.requirements == staged.preview.requirements,
            CHANGED
        );
        market_install::install(
            &state.base,
            config,
            &staged.preview.package,
            &staged.payload,
            &staged.plan,
        )
    })
}

#[tauri::command]
pub async fn marketplace_stage(
    app: AppHandle,
    state: State<'_, Launcher>,
    config: Config,
    key: ModKey,
    file_id: String,
) -> Reply<Preview> {
    let owner = state.inner().clone();
    async_runtime::spawn_blocking(move || preview(&app, &owner, &config, key, &file_id))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn marketplace_cancel(state: State<'_, Launcher>, key: ModKey) {
    state.mod_jobs.cancel(&key);
}

#[tauri::command]
pub async fn marketplace_install(
    state: State<'_, Launcher>,
    config: Config,
    token: String,
    trust_unverified: bool,
) -> Reply<()> {
    let owner = state.inner().clone();
    async_runtime::spawn_blocking(move || apply(&owner, &config, &token, trust_unverified))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn marketplace_installed(
    state: State<'_, Launcher>,
    config: Config,
) -> Reply<Vec<Package>> {
    let owner = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        if reply(market_install::has_pending(&owner.base))? {
            change_mod(&owner, || {
                current(&owner.base, &config)?;
                recover(&owner.base, &config)
            })?;
        }
        reply(market_install::installed(&owner.base, &config))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn marketplace_remove(
    state: State<'_, Launcher>,
    config: Config,
    key: ModKey,
    version: String,
) -> Reply<()> {
    let owner = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        change_mod(&owner, || {
            current(&owner.base, &config)?;
            recover(&owner.base, &config)?;
            let installed = market_install::installed(&owner.base, &config)?;
            ensure!(
                installed
                    .iter()
                    .any(|p| p.key == key.to_string() && p.version == version),
                CHANGED
            );
            market_install::remove(&owner.base, &config, &key.to_string())
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn marketplace_open_page(state: State<'_, Launcher>, key: ModKey) -> Reply<()> {
    let sources = state.market_sources();
    super::off_thread(move || {
        let origin = sources.get(&key.source)?;
        ensure!(origin.enabled, "This source is turned off.");
        let index = sources.cache.index(&key.source);
        let item = super::find(&index, &key.id).context(CHANGED)?;
        ensure!(!item.item.adult && item.item.key == key, CHANGED);
        let page = item
            .item
            .page_url
            .as_deref()
            .context("This listing has no publisher page.")?;
        let address = super::source_url(page)?;
        ensure!(
            address.scheme() == "https",
            "Only HTTPS publisher pages can open."
        );
        crate::platform::open(address.as_str().as_ref())
    })
    .await
}

#[cfg(test)]
mod tests;
