//! Run the published VIrage package and keep its results in the launcher folder.

use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::{
    config::{self, Config, GAME_EXE},
    settings::{self, DEFAULT, SETTINGS, Values},
};

// Pin the CLI distribution. The separate headless installer is not a recorder.
const VERSION: &str = "1.0.0";
const PACKAGE: &str = "virage-v1.0.0-win-x64";
const RELEASES: &str = "https://api.github.com/repos/VIrage-bench/VIrage/releases";
const ASSET_ID: u64 = 939_977_290;
const ARCHIVE_SIZE: u64 = 9_985_690;
const SHA256: &str = "c1528d92e49456b59666bdcc07e840b0df37a76dd3feefb3b68e2f5c16348767";
const MANIFEST_SHA256: &str = "400ff90ee846305cee01ca1dc3ad0c041ba74ffcfcff2a2eb17155eeb152f16e";
const DISTURBED: &str = "Benchmark was disturbed by background load or window focus loss.";
pub const TRACKS: &[&str] = &[
    "virage-reference",
    "atlantic",
    "atlantic-day-night",
    "abismo-key-road",
    "vice-city-downtown-1",
    "atlantic-coast",
    "port-gellhorn-road",
    "jason-house",
    "fast-drive",
    "emerald-spring",
];
/// Settings shown with each run, read from the run's settings and environment.
const SNAPSHOT: &[&str] = &[
    "resolution",
    "upscaler",
    "upscaler_mode",
    "texture_detail",
    "frame_generation",
    "frame_rate",
    "frame_pacing",
    "reflex",
    "frame_generator",
    "ray_reconstruction",
    "hdr",
];

#[derive(Default)]
pub struct Control {
    pub active: AtomicBool,
    cancel: Mutex<CancellationToken>,
}

impl Control {
    pub fn reset(&self) -> CancellationToken {
        let token = CancellationToken::new();
        *self.cancel.lock().unwrap_or_else(|e| e.into_inner()) = token.clone();
        token
    }

    pub fn stop(&self) {
        self.cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel();
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    track: String,
    repeats: u8,
    warmup: bool,
    uncapped: bool,
    variants: Vec<Variant>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Variant {
    resolution: String,
    profile: String,
    upscaler: String,
    upscaler_mode: String,
    texture_detail: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    batch: String,
    variant: usize,
    repeat: u8,
    warmup: bool,
    warmed: bool,
    started: u64,
    duration: Option<u64>,
    track: String,
    status: String,
    message: Option<String>,
    settings: Values,
    vodka: String,
    virage: String,
    adapter: Option<String>,
    // VIrage 1.x has no whole-run percentiles. Persist the converted figures
    // once, so live history polling never reads per-frame data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    measured: Option<Report>,
}

#[derive(Deserialize, Serialize)]
struct Summary {
    fps_mean: f64,
    frametime_p95_ms: f64,
    frametime_p99_ms: f64,
}

#[derive(Deserialize, Serialize)]
struct Pass {
    name: String,
    summary: Option<Summary>,
}

#[derive(Deserialize, Serialize)]
struct Track {
    sha256: String,
}

#[derive(Deserialize)]
struct Outcome {
    status: String,
    reason: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Report {
    track: Option<Track>,
    summary: Option<Summary>,
    #[serde(default)]
    passes: Vec<Pass>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    id: String,
    #[serde(flatten)]
    meta: Metadata,
    track_hash: Option<String>,
    summary: Option<Summary>,
    passes: Vec<Pass>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    active: bool,
    cache_ready: bool,
    virage_installed: bool,
    downloading: bool,
    virage_version: &'static str,
    runs: Vec<Entry>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn directories(path: &Path) -> Vec<PathBuf> {
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|ty| ty.is_dir()))
        .map(|entry| entry.path())
        .collect()
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn write_metadata(dir: &Path, meta: &Metadata) -> Result<()> {
    let mut json = serde_json::to_vec_pretty(meta)?;
    json.push(b'\n');
    settings::atomic_write(&dir.join("vodka.json"), &json)
}

fn report<T: serde::de::DeserializeOwned>(dir: &Path) -> Option<T> {
    directories(dir)
        .into_iter()
        .find_map(|path| read_json(&path.join("run.json")))
}

#[derive(Deserialize)]
struct RecordedPass {
    index: usize,
    name: String,
    part: Option<String>,
    status: String,
    document: String,
    summary: RecordedStats,
}

#[derive(Deserialize)]
struct RecordedStats {
    frames: usize,
    avg_fps: f64,
    p95_ms: f64,
    p99_ms: f64,
}

// virage/record.py copies the DLL's pass statistics into run.json. Its
// top-level fps_mean is frames / total seconds. Pool frames (never average
// pass percentiles) with VIrage 1.0.0's nearest-index rule for p95 and p99.
fn record_frames(
    root: &Path,
    pass: &RecordedPass,
    count: usize,
    times: &mut Vec<f64>,
) -> Result<()> {
    #[derive(Deserialize)]
    struct Document {
        valid: bool,
        is_warmup_run: bool,
        frames: usize,
        integrity: Integrity,
    }
    #[derive(Deserialize)]
    struct Integrity {
        csv_sha256: String,
    }
    let parts: Vec<_> = pass.document.split('/').collect();
    let series = root.join("virage");
    let dir = match parts.as_slice() {
        ["virage", "run_01.json"] if count == 1 => series,
        ["virage", folder, "run_01.json"]
            if count > 1
                && folder.starts_with(&format!("pass_{:02}_", pass.index))
                && folder
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')) =>
        {
            series.join(folder)
        }
        _ => anyhow::bail!("Invalid VIrage pass document path"),
    };
    ensure!(crate::mods::check_dir(&dir)?, "Missing VIrage pass folder");
    let doc: Document =
        serde_json::from_slice(&bounded_file(&dir.join("run_01.json"), 4 * 1024 * 1024)?)?;
    ensure!(
        doc.valid
            && !doc.is_warmup_run
            && doc.frames == pass.summary.frames
            && doc.frames > 0
            && doc.frames <= 2_000_000 - times.len(),
        "Invalid VIrage frame count"
    );
    let csv = bounded_file(&dir.join("run_01.csv"), 64 * 1024 * 1024)?;
    ensure!(
        format!("{:x}", Sha256::digest(&csv)) == doc.integrity.csv_sha256,
        "VIrage CSV digest mismatch"
    );
    let mut rows = std::str::from_utf8(&csv)?
        .lines()
        .skip_while(|line| line.starts_with('#'));
    ensure!(
        rows.next() == Some("frame_idx,elapsed_ms,dt_ms,inst_fps,pos_x,pos_y,pos_z,sys_pause,live"),
        "Unexpected VIrage CSV header"
    );
    let start = times.len();
    for (index, row) in rows.enumerate() {
        let mut cells = row.split(',');
        ensure!(
            index < doc.frames && cells.next().and_then(|s| s.parse::<usize>().ok()) == Some(index),
            "Invalid VIrage frame index"
        );
        let dt = cells
            .nth(1)
            .context("Missing VIrage frame time")?
            .parse::<f64>()?;
        ensure!(
            dt.is_finite() && dt >= 0.0 && cells.count() == 6,
            "Invalid VIrage frame"
        );
        times.push(dt);
    }
    ensure!(
        times.len() - start == doc.frames,
        "Incomplete VIrage frame data"
    );
    Ok(())
}

fn recorded_report(dir: &Path, track: &str, status: &str) -> Result<Report> {
    #[derive(Deserialize)]
    struct Recording {
        schema: u32,
        status: String,
        track: Route,
        summary: Totals,
        passes: Vec<RecordedPass>,
    }
    #[derive(Deserialize)]
    struct Route {
        name: String,
        sha256: String,
    }
    #[derive(Deserialize)]
    struct Totals {
        frames: usize,
        fps_mean: f64,
    }
    let mut roots = directories(dir)
        .into_iter()
        .filter(|path| path.join("run.json").is_file());
    let root = roots.next().context("Missing VIrage results")?;
    ensure!(
        roots.next().is_none() && crate::mods::check_dir(&root)?,
        "Ambiguous VIrage results"
    );
    let session: Recording =
        serde_json::from_slice(&bounded_file(&root.join("run.json"), 2 * 1024 * 1024)?)?;
    ensure!(
        session.schema == 3
            && session.status == status
            && session.track.name == track
            && session.track.sha256.len() == 64
            && session.track.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            && session.summary.fps_mean > 0.0
            && (1..=16).contains(&session.passes.len()),
        "Unexpected VIrage recording"
    );
    let count = session.passes.len();
    let mut passes = Vec::with_capacity(count);
    let mut times = Vec::new();
    for (i, pass) in session.passes.into_iter().enumerate() {
        ensure!(
            pass.index == i + 1
                && (pass.status == "complete"
                    || (status == "contaminated" && pass.status == status)),
            "Invalid VIrage pass status"
        );
        record_frames(&root, &pass, count, &mut times)?;
        let stats = pass.summary;
        ensure!(
            stats.avg_fps > 0.0 && stats.p95_ms >= 0.0 && stats.p99_ms >= stats.p95_ms,
            "Invalid VIrage pass statistics"
        );
        passes.push(Pass {
            name: match pass.part {
                Some(part) => format!("{part} / {}", pass.name),
                None => pass.name,
            },
            summary: Some(Summary {
                fps_mean: stats.avg_fps,
                frametime_p95_ms: stats.p95_ms,
                frametime_p99_ms: stats.p99_ms,
            }),
        });
    }
    ensure!(
        times.len() == session.summary.frames,
        "Incomplete VIrage recording"
    );
    times.sort_unstable_by(f64::total_cmp);
    let percentile = |p: f64| times[((times.len() - 1) as f64 * p).round() as usize];
    Ok(Report {
        track: Some(Track {
            sha256: session.track.sha256,
        }),
        summary: Some(Summary {
            fps_mean: session.summary.fps_mean,
            frametime_p95_ms: percentile(0.95),
            frametime_p99_ms: percentile(0.99),
        }),
        passes,
    })
}

// Translation keys and driver blob names use a two-digit hex shard.
// This only detects existing work, not coverage for any particular settings.
fn cache_ready(root: &Path) -> bool {
    fn hex(name: &OsStr, len: usize) -> bool {
        name.to_str()
            .is_some_and(|s| s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit()))
    }

    if !root.is_absolute() {
        return false;
    }
    for (folder, len) in [("shaders", 64), ("pipelines/blobs", 32)] {
        for shard in directories(&root.join(folder)) {
            if !shard.file_name().is_some_and(|name| hex(name, 2)) {
                continue;
            }
            let Ok(files) = fs::read_dir(shard) else {
                continue;
            };
            if files.flatten().any(|entry| {
                hex(&entry.file_name(), len - 2)
                    && entry.metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
            }) {
                return true;
            }
        }
    }
    false
}

pub fn overview(base: &Path, control: &Control, cache_dir: &Path) -> Overview {
    let active = control.active.load(Ordering::Acquire);
    let mut runs: Vec<_> = directories(&base.join("benchmarks"))
        .into_iter()
        .filter_map(|path| {
            let mut meta: Metadata = read_json(&path.join("vodka.json"))?;
            let saved = meta.measured.take().or_else(|| report::<Report>(&path));
            if !active && meta.status == "running" {
                meta.status = "interrupted".to_owned();
            }
            let id = path.file_name()?.to_str()?.to_owned();
            let (track_hash, summary, passes) = saved.map_or((None, None, Vec::new()), |report| {
                (
                    report.track.map(|track| track.sha256),
                    report.summary,
                    report.passes,
                )
            });
            Some(Entry {
                id,
                meta,
                track_hash,
                summary,
                passes,
            })
        })
        .collect();
    runs.sort_by(|a, b| (&b.meta.started, &b.id).cmp(&(&a.meta.started, &a.id)));
    let virage_installed = complete(&base.join("benchmark-tools").join(PACKAGE));
    Overview {
        active,
        // Active runs poll history. Avoid scanning the cache during measurements.
        cache_ready: !active && cache_ready(cache_dir),
        virage_installed,
        downloading: active && !virage_installed,
        virage_version: VERSION,
        runs,
    }
}

pub fn run_directory(base: &Path, id: &str) -> Result<PathBuf> {
    let mut parts = Path::new(id).components();
    ensure!(
        matches!(parts.next(), Some(std::path::Component::Normal(name)) if name == id)
            && parts.next().is_none()
            && !id.contains(['/', '\\', ':'])
            && !id.ends_with([' ', '.']),
        "Invalid benchmark run ID"
    );
    let history = base.join("benchmarks");
    let dir = history.join(id);
    for path in [&history, &dir] {
        ensure!(
            crate::mods::metadata(path)?.is_some_and(|m| m.is_dir()),
            "Missing benchmark run"
        );
    }
    ensure!(
        crate::mods::metadata(&dir.join("vodka.json"))?.is_some_and(|m| m.is_file()),
        "Missing benchmark metadata"
    );
    Ok(dir)
}

pub fn delete_run(base: &Path, id: &str, control: &Control) -> Result<()> {
    ensure!(
        !control.active.load(Ordering::Acquire),
        "A benchmark is already running"
    );
    fs::remove_dir_all(run_directory(base, id)?)?;
    Ok(())
}

fn complete(dir: &Path) -> bool {
    // History is polled while measuring. Rehash the installation only at
    // series start. The CLI uses the bundled helper for check-idle --stream.
    [
        "virage.exe",
        "tools/virage.dll",
        "tools/VIrage-App.exe",
        "manifest.json",
    ]
    .iter()
    .all(|file| {
        dir.join(file)
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 0)
    })
}

fn bounded_file(path: &Path, limit: u64) -> Result<Vec<u8>> {
    ensure!(
        crate::mods::metadata(path)?.is_some_and(|m| m.is_file() && m.len() <= limit),
        "Missing or oversized VIrage file: {}",
        path.display()
    );
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "VIrage file exceeds size limit"
    );
    Ok(bytes)
}

fn verify_package(dir: &Path) -> Result<()> {
    #[derive(Deserialize)]
    struct Manifest {
        version: String,
        files: std::collections::BTreeMap<String, String>,
    }

    ensure!(crate::mods::check_dir(dir)?, "Missing VIrage package");
    let manifest = bounded_file(&dir.join("manifest.json"), 128 * 1024)?;
    ensure!(
        format!("{:x}", Sha256::digest(&manifest)) == MANIFEST_SHA256,
        "VIrage manifest mismatch"
    );
    let mut manifest: Manifest = serde_json::from_slice(&manifest)?;
    ensure!(manifest.version == VERSION, "Unexpected VIrage version");
    // Recheck the whole frozen CLI, including its DLL search directories and
    // every track it can include. No unlisted code or linked directories.
    let mut pending = vec![dir.to_owned()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder)? {
            let path = entry?.path();
            let name = path
                .strip_prefix(dir)?
                .to_str()
                .context("Invalid VIrage file name")?
                .replace('\\', "/");
            let info = crate::mods::metadata(&path)?.context("Missing VIrage file")?;
            if info.is_dir() {
                let prefix = format!("{name}/");
                ensure!(
                    manifest.files.keys().any(|file| file.starts_with(&prefix)),
                    "Unexpected VIrage folder: {name}"
                );
                pending.push(path);
            } else if name != "manifest.json" {
                let expected = manifest
                    .files
                    .remove(&name)
                    .context("Unexpected VIrage file")?;
                let bytes = bounded_file(&path, 32 * 1024 * 1024)?;
                ensure!(
                    format!("{:x}", Sha256::digest(bytes)) == expected,
                    "VIrage file mismatch: {name}"
                );
            }
        }
    }
    ensure!(
        manifest.files.is_empty() && complete(dir),
        "Incomplete VIrage package"
    );
    Ok(())
}

fn install(base: &Path, cancel: &CancellationToken) -> Result<Option<PathBuf>> {
    let tools = base.join("benchmark-tools");
    let installed = tools.join(PACKAGE);
    if cancel.is_cancelled() {
        return Ok(None);
    }
    crate::mods::check_dir(&tools)?;
    if crate::mods::metadata(&installed)?.is_some() {
        verify_package(&installed).with_context(|| {
            format!(
                "The VIrage installation could not be verified. Remove {} and try again.",
                installed.display()
            )
        })?;
        return Ok(Some(installed));
    }
    fs::create_dir_all(&tools)?;
    crate::github_limits::before().map_err(anyhow::Error::msg)?;
    let staging = tempfile::tempdir_in(&tools)?;
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(900))
        .user_agent(format!(
            "VODKA-Launcher/{}",
            crate::updater::CURRENT_VERSION
        ))
        .build()?;
    if cancel.is_cancelled() {
        return Ok(None);
    }
    let request = client
        .get(format!("{RELEASES}/tags/v{VERSION}"))
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2026-03-10");
    let Some(archive) = download(request, cancel, &tools)? else {
        return Ok(None);
    };
    zip::ZipArchive::new(archive)?.extract(staging.path())?;
    let unpacked = staging.path().join(PACKAGE);
    verify_package(&unpacked)?;
    if cancel.is_cancelled() {
        return Ok(None);
    }
    fs::rename(unpacked, &installed)?;
    Ok(Some(installed))
}

fn verify_release(bytes: &[u8]) -> Result<()> {
    #[derive(Deserialize)]
    struct Asset {
        id: u64,
        name: String,
        state: String,
        size: u64,
        digest: Option<String>,
    }
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
        draft: bool,
        prerelease: bool,
        assets: Vec<Asset>,
    }
    let release: Release = serde_json::from_slice(bytes)?;
    let name = format!("{PACKAGE}.zip");
    let mut candidates = release
        .assets
        .iter()
        .filter(|a| a.name == name || a.id == ASSET_ID);
    let asset = candidates.next().context("Missing VIrage CLI archive")?;
    ensure!(
        release.tag_name == format!("v{VERSION}")
            && !release.draft
            && !release.prerelease
            && candidates.next().is_none()
            && asset.id == ASSET_ID
            && asset.name == name
            && asset.size == ARCHIVE_SIZE
            && asset.state == "uploaded"
            && asset
                .digest
                .as_deref()
                .and_then(|s| s.strip_prefix("sha256:"))
                == Some(SHA256),
        "VIrage release metadata does not match {PACKAGE}.zip"
    );
    Ok(())
}

fn package_redirect(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.fragment().is_none()
        && matches!(
            url.host_str(),
            Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
        )
        && url.path().starts_with("/github-production-release-asset/")
}

fn download(
    request: reqwest::RequestBuilder,
    cancel: &CancellationToken,
    tools: &Path,
) -> Result<Option<File>> {
    // As in runtime installation, dropping the transfer interrupts both a
    // stalled send and a stalled body read, and discards the partial file.
    let transfer = async {
        use reqwest::{
            StatusCode,
            header::{ACCEPT, LOCATION},
        };
        let (client, request) = request.build_split();
        let mut release = client.execute(request?).await?.error_for_status()?;
        ensure!(
            release.status() == StatusCode::OK,
            "Unexpected VIrage release response"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = release.chunk().await? {
            ensure!(
                bytes.len() + chunk.len() <= 512 * 1024,
                "VIrage release metadata is too large"
            );
            bytes.extend_from_slice(&chunk);
        }
        verify_release(&bytes)?;
        let mut response = client
            .get(format!("{RELEASES}/assets/{ASSET_ID}"))
            .header(ACCEPT, "application/octet-stream")
            .header("X-GitHub-Api-Version", "2026-03-10")
            .send()
            .await?
            .error_for_status()?;
        // Allow one redirect, only for the binary. Do not log a signed CDN URL.
        if response.status() == StatusCode::FOUND {
            let url = response
                .headers()
                .get(LOCATION)
                .and_then(|loc| loc.to_str().ok())
                .and_then(|s| reqwest::Url::parse(s).ok())
                .filter(package_redirect)
                .context("Unexpected VIrage package redirect")?;
            response = client
                .get(url)
                .send()
                .await
                .map_err(reqwest::Error::without_url)?;
        }
        ensure!(
            response.status() == StatusCode::OK
                && response
                    .content_length()
                    .is_none_or(|size| size == ARCHIVE_SIZE),
            "Unexpected VIrage package response"
        );
        let mut archive = tempfile::tempfile_in(tools)?;
        let mut hash = Sha256::new();
        let mut bytes = 0u64;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            if cancel.is_cancelled() {
                return Ok(None);
            }
            bytes += chunk.len() as u64;
            ensure!(bytes <= ARCHIVE_SIZE, "The VIrage archive is too large");
            hash.update(&chunk);
            archive.write_all(&chunk)?;
        }
        ensure!(bytes == ARCHIVE_SIZE, "The VIrage archive is incomplete");
        let actual = format!("{:x}", hash.finalize());
        ensure!(
            actual.eq_ignore_ascii_case(SHA256),
            "SHA-256 mismatch for {PACKAGE}. Expected {SHA256}, received {actual}"
        );
        archive.seek(SeekFrom::Start(0))?;
        Ok::<_, anyhow::Error>(Some(archive))
    };
    let result = tauri::async_runtime::block_on(cancel.run_until_cancelled(transfer));
    if cancel.is_cancelled() {
        return Ok(None);
    }
    result.unwrap_or(Ok(None)).context("Downloading VIrage")
}

/// The run's configuration and the title settings it changes.
fn variant_config(
    base: &Config,
    variant: Option<&Variant>,
    uncapped: bool,
) -> Result<(Config, Values)> {
    let mut config = base.clone();
    // Measure rendered frames only: generated frames would inflate the result.
    let mut changes = Values::from([("frame_generation".to_owned(), "off".to_owned())]);
    if uncapped {
        config.launch.vsync = false;
        changes.insert("frame_pacing".into(), "off".into());
        changes.insert("frame_rate".into(), "unlimited".into());
    }
    if let Some(variant) = variant {
        if variant.resolution != "current" {
            config.launch.resolution = variant.resolution.clone();
        }
        match variant.profile.as_str() {
            "current" => (),
            "series-s" | "series-x" => config.launch.console = variant.profile.clone(),
            _ => anyhow::bail!("Unknown benchmark profile"),
        }
        for (key, value) in [
            ("upscaler", &variant.upscaler),
            ("upscaler_mode", &variant.upscaler_mode),
            ("texture_detail", &variant.texture_detail),
        ] {
            if value != "current" {
                changes.insert(key.to_owned(), value.clone());
            }
        }
    }
    config.validate()?;
    Ok((config, changes))
}

fn env_name(key: &str) -> Option<&'static str> {
    SETTINGS
        .iter()
        .find(|setting| setting.key == key)
        .and_then(|setting| setting.env)
}

/// What the core reads from a setting's launch variable.
fn launch_value(key: &str, value: &str) -> String {
    match key {
        // A numeric cap, 1 to 1000.
        "frame_rate" if value == "unlimited" => "1000".into(),
        // The render scale, not the mode's name.
        "upscaler_mode" => SETTINGS
            .iter()
            .find(|setting| setting.key == key)
            .and_then(|setting| setting.choices.iter().find(|choice| choice.text == value))
            .map_or_else(|| value.to_owned(), |choice| choice.value.to_string()),
        _ => value.to_owned(),
    }
}

fn env_value<'a>(command: &'a Command, name: &str) -> Option<&'a str> {
    command
        .get_envs()
        .find(|(var, _)| var.eq_ignore_ascii_case(name))
        .and_then(|(_, value)| value)
        .and_then(OsStr::to_str)
}

/// Copy Play's environment onto the runner, apply the run's settings through
/// their launch variables and return what the run measures.
fn settings_for_run(
    runner: &mut Command,
    play: &Command,
    config: &Config,
    values: &Values,
    overrides: &Values,
) -> Values {
    for (name, value) in play.get_envs() {
        if let Some(value) = value {
            runner.env(name, value);
        } else {
            runner.env_remove(name);
        }
    }
    // Play can request XeSS generation separately from the common multiplier.
    runner.env("LARP_XESS_FG", "0");
    let mut snapshot = Values::from([("profile".into(), config.launch.console.clone())]);
    snapshot.insert(
        "vsync".into(),
        if config.launch.vsync { "on" } else { "off" }.into(),
    );
    for &key in SNAPSHOT {
        let name = env_name(key);
        let mut effective = name
            .and_then(|name| env_value(play, name))
            .or_else(|| values.get(key).map(String::as_str))
            .unwrap_or(DEFAULT)
            .to_owned();
        if let Some(value) = overrides.get(key) {
            effective.clone_from(value);
            if let Some(name) = name {
                runner.env_remove(name);
                if value != DEFAULT {
                    runner.env(name, launch_value(key, value));
                }
            }
        }
        snapshot.insert(key.to_owned(), effective);
    }
    snapshot.insert("dlss_preset".into(), config.launch.dlss_preset.clone());
    snapshot.insert("rr_preset".into(), config.launch.rr_preset.clone());
    snapshot
}

/// Play's core arguments between `--execute` and the title's own arguments.
fn port_args(play: &Command) -> Vec<String> {
    play.get_args()
        .filter_map(OsStr::to_str)
        .skip_while(|arg| *arg != "--execute")
        .skip(1)
        .take_while(|arg| *arg != "--")
        .map(|arg| format!("--arg={arg}"))
        .collect()
}

#[cfg(windows)]
fn supervise(mut command: Command, cancel: &CancellationToken) -> Result<()> {
    use std::{
        mem::size_of_val,
        os::windows::{
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
            process::CommandExt,
        },
    };
    use windows::Win32::{
        Foundation::HANDLE,
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                Thread32Next,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject,
            },
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
            },
        },
    };
    // Keep the whole process tree together: the runner, the core and the game.
    let handle = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) }?;
    let job = unsafe { OwnedHandle::from_raw_handle(handle.0) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    unsafe {
        SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        )?;
    }
    // The packaged runner starts a second process: assign the first before it can.
    command.creation_flags(CREATE_NO_WINDOW.0 | CREATE_SUSPENDED.0);
    let mut child = command.spawn().context("Starting VIrage")?;
    if let Err(error) = unsafe { AssignProcessToJobObject(handle, HANDLE(child.as_raw_handle())) } {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error).context("Supervising the VIrage process tree");
    }
    let threads = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }?;
    let _threads = unsafe { OwnedHandle::from_raw_handle(threads.0) };
    let mut entry = THREADENTRY32 {
        dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    unsafe { Thread32First(threads, &mut entry) }?;
    while entry.th32OwnerProcessID != child.id() {
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        unsafe { Thread32Next(threads, &mut entry) }.context("Finding VIrage's initial thread")?;
    }
    let initial = unsafe { OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) }?;
    let _initial = unsafe { OwnedHandle::from_raw_handle(initial.0) };
    let resumed = unsafe { ResumeThread(initial) };
    ensure!(
        resumed != u32::MAX,
        "Resuming VIrage: {}",
        std::io::Error::last_os_error()
    );
    loop {
        if cancel.is_cancelled() {
            drop(job);
            child.wait()?;
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "VIrage failed ({status})");
            return Ok(());
        }
        thread::sleep(Duration::from_millis(150));
    }
}

#[cfg(windows)]
fn execute_run(
    runner: Command,
    cancel: &CancellationToken,
    dir: &Path,
    meta: &mut Metadata,
) -> Result<()> {
    write_metadata(dir, meta)?;
    let result = supervise(runner, cancel);
    // Preflight failures can have a reason without complete track or pass data.
    let saved = report::<Outcome>(dir);
    meta.duration = Some(now().saturating_sub(meta.started));
    if cancel.is_cancelled() {
        meta.status = "cancelled".into();
    } else if let Err(error) = &result {
        meta.status = match saved.as_ref().map(|r| r.status.as_str()) {
            Some("contaminated") => "contaminated",
            Some("cancelled") => "cancelled",
            _ => "failed",
        }
        .into();
        let reason = saved.as_ref().and_then(|r| r.reason.as_deref());
        meta.message = match reason.map(str::trim).filter(|s| !s.is_empty()) {
            Some(reason) => Some(format!("{reason} ({error:#})")),
            None if meta.status == "contaminated" => None,
            None if saved.is_none() => Some(format!(
                "{error:#}. Open the run folder to inspect runner-errors.log."
            )),
            None => Some(format!("{error:#}")),
        };
    } else if let Some(report) = saved {
        meta.status = match report.status.as_str() {
            "complete" | "contaminated" | "cancelled" => report.status,
            _ => "failed".into(),
        };
        meta.message = report.reason.filter(|s| !s.trim().is_empty());
    } else {
        meta.status = "failed".into();
        meta.message = Some(
            "VIrage produced no report. Open the run folder to inspect runner-errors.log.".into(),
        );
    }
    if meta.status == "contaminated" && meta.message.is_none() {
        meta.message = Some(DISTURBED.into());
    }
    if matches!(meta.status.as_str(), "complete" | "contaminated") {
        match recorded_report(dir, &meta.track, &meta.status) {
            Ok(report) => meta.measured = Some(report),
            Err(error) if meta.status == "complete" => {
                meta.status = "failed".into();
                meta.message = Some(format!("Could not read VIrage results: {error:#}"));
            }
            Err(_) => {} // Preserve the runner's reason for a disturbed measurement.
        }
    }
    write_metadata(dir, meta)?;
    if meta.status == "cancelled" {
        return Ok(());
    }
    if result.is_err() || meta.status != "complete" {
        anyhow::bail!("{}", meta.message.as_deref().unwrap_or("VIrage run failed"));
    }
    Ok(())
}

#[cfg(windows)]
pub fn run(
    base: &Path,
    config: &Config,
    request: &Request,
    cancel: &CancellationToken,
) -> Result<()> {
    ensure!(
        TRACKS.contains(&request.track.as_str()),
        "Unknown VIrage track"
    );
    ensure!(
        matches!(request.repeats, 1 | 3 | 5) && request.variants.len() <= 3,
        "Invalid benchmark series"
    );
    config.validate()?;
    let variants: Vec<_> = std::iter::once(None)
        .chain(request.variants.iter().map(Some))
        .map(|variant| variant_config(config, variant, request.uncapped))
        .collect::<Result<_>>()?;
    // The CLI changes working directory. Never resolve a relative path there.
    config::validate_path("larpExe", &config.paths.larp_exe)?;
    config::validate_path("gameDir", &config.paths.game_dir)?;
    config::validate_path("cacheDir", &config.paths.cache_dir)?;
    let data = config::data_dir(&config.paths.data_dir)?;
    let title_settings = settings::read_optional(&settings::path(&data))?;
    let Some(package) = install(base, cancel)? else {
        return Ok(());
    };
    let track = track_path(&package, &request.track);
    ensure!(
        track.is_file(),
        "VIrage track is missing: {}",
        track.display()
    );
    let adapter = crate::hardware::detect().gpu;
    let history = base.join("benchmarks");
    crate::mods::check_dir(&history)?;
    fs::create_dir_all(&history)?;
    let scratch = tempfile::tempdir_in(base)?;
    let batch = scratch
        .path()
        .file_name()
        .context("Invalid benchmark series directory")?
        .to_string_lossy()
        .into_owned();
    // The path is part of the warm pipeline manifest. Keep it fixed across
    // repeats without ever sharing a folder with installed or 0.7.x mods.
    let mods = base.join("benchmark-tools").join("virage-mods-v1");
    for (variant, (mut config, overrides)) in variants.into_iter().enumerate() {
        if cancel.is_cancelled() {
            break;
        }
        // The run's own copy of the title settings: the player's file is never changed.
        let isolated = scratch.path().join(variant.to_string());
        let ini = settings::path(&isolated);
        settings::atomic_write(&ini, title_settings.as_bytes())?;
        let values = settings::load(&isolated)?;
        config.paths.data_dir = isolated.clone();
        config.paths.bindings = isolated.join("bindings.ini");
        crate::bindings::create_defaults(&config.paths.bindings)?;
        let play = crate::process::benchmark_command(config.clone())?;
        let mut warmed = false;
        for repeat in u8::from(!request.warmup)..=request.repeats {
            if cancel.is_cancelled() {
                break;
            }
            let dir = tempfile::Builder::new()
                .prefix("run-")
                .tempdir_in(&history)?
                .keep();
            clear_leftover_mods(&mods, &dir.join("interrupted-mods"))?;
            fs::create_dir_all(&mods)?;
            let title = ini.parent().context("Missing settings directory")?;
            let mut runner = cli(&package, &config, &track, title, &dir, &mods, &play);
            let snapshot = settings_for_run(&mut runner, &play, &config, &values, &overrides);
            isolate_mods(&mut runner, &mods);
            runner
                .stdin(Stdio::null())
                .stdout(File::create(dir.join("runner.log"))?)
                .stderr(File::create(dir.join("runner-errors.log"))?);
            let mut meta = Metadata {
                batch: batch.clone(),
                variant,
                repeat,
                warmup: repeat == 0,
                warmed,
                started: now(),
                duration: None,
                track: request.track.clone(),
                status: "running".into(),
                message: None,
                settings: snapshot,
                vodka: crate::updater::CURRENT_VERSION.to_owned(),
                virage: VERSION.to_owned(),
                adapter: adapter.clone(),
                measured: None,
            };
            let result = execute_run(runner, cancel, &dir, &mut meta);
            let cleanup = clear_leftover_mods(&mods, &dir.join("leftover-mods"));
            result?;
            cleanup?;
            if meta.status == "cancelled" {
                return Ok(());
            }
            if meta.warmup {
                warmed = meta.status == "complete";
            }
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn run(_: &Path, _: &Config, _: &Request, _: &CancellationToken) -> Result<()> {
    anyhow::bail!("VIrage requires Windows");
}

fn track_path(package: &Path, name: &str) -> PathBuf {
    let folder = match name {
        "virage-reference" | "atlantic" | "atlantic-day-night" => "tracks",
        _ => "tracks/zones",
    };
    package.join(folder).join(format!("{name}.toml"))
}

fn cli(
    package: &Path,
    config: &Config,
    track: &Path,
    title: &Path,
    dir: &Path,
    mods: &Path,
    play: &Command,
) -> Command {
    // record.py creates a fresh data tree under --runs and sets LARP_DATA_DIR
    // via --env-prefix. Only the private title settings directory is copied.
    let mut runner = Command::new(package.join("virage.exe"));
    runner
        .current_dir(package)
        .arg("--track")
        .arg(track)
        .arg("--executable")
        .arg(&config.paths.larp_exe)
        .arg("--game")
        .arg(config.paths.game_dir.join(GAME_EXE))
        .arg("--title-settings")
        .arg(title)
        .arg("--runs")
        .arg(dir)
        .arg("--cache")
        .arg(&config.paths.cache_dir)
        .arg("--tools")
        .arg(package.join("tools"))
        .arg("--mods-dir")
        .arg(mods)
        .args([
            "--no-inject",
            "--env-prefix",
            "LARP_",
            "--startup-timeout",
            "900",
        ])
        .args(port_args(play));
    runner
}

// Load VIrage's DLL without inheriting the player's executable-side mods.
fn isolate_mods(runner: &mut Command, mods: &Path) {
    runner
        .env_remove("BENCHMARK_BOOT_FALLBACK")
        .env_remove("VIRAGE_SCOUT")
        .env_remove("LARP_LOAD_DLLS")
        .env("LARP_MODS_DIR", mods)
        .env("LARP_MODS_DIR_ONLY", "1")
        .env_remove("LARP_NO_MODS");
}

/// Closing the job on Stop can interrupt record.py's finally block. Preserve
/// leftovers as a unit outside the search path. Never load unexpected files,
/// follow links or recursively delete a pre-existing directory.
fn clear_leftover_mods(mods: &Path, backup: &Path) -> Result<()> {
    if !crate::mods::check_dir(mods)? {
        return Ok(());
    }
    let mut empty = true;
    for item in fs::read_dir(mods)? {
        let file = item?;
        let info = crate::mods::metadata(&file.path())?.context("Missing VIrage mod file")?;
        ensure!(
            match file.file_name().to_str() {
                Some("virage.dll") => info.is_file(),
                Some("virage-track" | "VIrage") => info.is_dir(),
                _ => false,
            },
            "Unexpected file in the private VIrage mods folder: {}",
            file.path().display()
        );
        empty = false;
    }
    if empty {
        return Ok(());
    }
    ensure!(
        crate::mods::metadata(backup)?.is_none(),
        "VIrage recovery folder already exists"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        match fs::rename(mods, backup) {
            Ok(()) => return Ok(()),
            Err(e) if std::time::Instant::now() >= deadline => {
                anyhow::bail!("Cannot move {}: {e}", mods.display())
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(500)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_release_requires_exact_stable_asset_and_one_github_delivery() {
        let release = serde_json::json!({
            "tag_name": "v1.0.0", "draft": false, "prerelease": false,
            "assets": [{
                "name": "virage-v1.0.0-win-x64.zip", "id": 939977290, "size": 9985690,
                "state": "uploaded", "digest": format!("sha256:{SHA256}"),
            }]
        });
        let valid = |r: &serde_json::Value| verify_release(&serde_json::to_vec(r).unwrap()).is_ok();
        assert!(valid(&release));
        for (path, bad) in [
            ("/tag_name", "v1.0.1".into()),
            ("/draft", true.into()),
            ("/prerelease", true.into()),
            ("/assets/0/id", 939977297.into()),
            (
                "/assets/0/name",
                "virage-v1.0.0-headless-win-x64.zip".into(),
            ),
            ("/assets/0/state", "new".into()),
            ("/assets/0/size", 9985689.into()),
            (
                "/assets/0/digest",
                format!("sha256:{}", "0".repeat(64)).into(),
            ),
        ] {
            let mut other = release.clone();
            *other.pointer_mut(path).unwrap() = bad;
            assert!(!valid(&other), "{path}");
        }
        let mut duplicate = release.clone();
        duplicate["assets"]
            .as_array_mut()
            .unwrap()
            .push(release["assets"][0].clone());
        assert!(!valid(&duplicate));
        let ok = "https://release-assets.githubusercontent.com/github-production-release-asset/123/id?sig=abc";
        assert!(package_redirect(&ok.parse().unwrap()));
        for url in [
            ok.replace("https:", "http:"),
            ok.replace(".com/", ".com.invalid/"),
            ok.replace(".com/", ".com:444/"),
            ok.replace("https://", "https://user@"),
            ok.replace("release-asset", "other"),
            format!("{ok}#fragment"),
        ] {
            assert!(!package_redirect(&url.parse().unwrap()), "{url}");
        }
    }

    #[test]
    fn runner_loads_only_the_benchmark_mods() {
        let mut runner = Command::new("virage.exe");
        runner
            .env("LARP_NO_MODS", "1")
            .env("LARP_LOAD_DLLS", "player.dll")
            .env("LARP_MODS_DIR", "player");
        isolate_mods(&mut runner, Path::new("benchmark-mods"));
        assert_eq!(env_value(&runner, "LARP_MODS_DIR"), Some("benchmark-mods"));
        assert_eq!(env_value(&runner, "LARP_MODS_DIR_ONLY"), Some("1"));
        assert_eq!(env_value(&runner, "LARP_LOAD_DLLS"), None);
        assert!(
            runner
                .get_envs()
                .any(|(key, value)| key == "LARP_NO_MODS" && value.is_none())
        );
    }

    #[test]
    fn interrupted_track_and_logs_are_retained_outside_the_private_search_path() {
        let base = tempfile::tempdir().unwrap();
        let mods = base.path().join("private");
        let backup = base.path().join("interrupted-mods");
        fs::create_dir_all(mods.join("virage-track")).unwrap();
        fs::create_dir(mods.join("VIrage")).unwrap();
        fs::write(mods.join("virage.dll"), "dll").unwrap();
        fs::write(mods.join("other.dll"), "unowned").unwrap();
        assert!(clear_leftover_mods(&mods, &backup).is_err());
        assert!(!backup.exists());
        fs::remove_file(mods.join("other.dll")).unwrap();
        clear_leftover_mods(&mods, &backup).unwrap();
        assert!(backup.join("virage-track").is_dir() && backup.join("VIrage").is_dir());
        assert_eq!(fs::read(backup.join("virage.dll")).unwrap(), b"dll");
        assert!(!mods.exists());
    }

    fn write_pass(
        root: &Path,
        folder: &str,
        index: usize,
        frames: usize,
        ms: u32,
    ) -> serde_json::Value {
        let path = root.join(folder);
        fs::create_dir_all(&path).unwrap();
        let mut csv = String::from(
            "# schema: 1\nframe_idx,elapsed_ms,dt_ms,inst_fps,pos_x,pos_y,pos_z,sys_pause,live\n",
        );
        for i in 0..frames {
            csv.push_str(&format!("{i},0.000,{ms}.0000,0.00,0,0,0,0,1\n"));
        }
        fs::write(path.join("run_01.csv"), &csv).unwrap();
        let doc = serde_json::json!({
            "valid": true, "is_warmup_run": false, "frames": frames,
            "integrity": {"csv_sha256": format!("{:x}", Sha256::digest(csv.as_bytes()))}
        });
        fs::write(path.join("run_01.json"), doc.to_string()).unwrap();
        serde_json::json!({
            "index": index, "name": "day-night", "part": format!("zone-{index}"),
            "status": "complete", "document": format!("{folder}/run_01.json"),
            "summary": {"frames": frames, "avg_fps": 1000 / ms, "p95_ms": ms, "p99_ms": ms}
        })
    }

    #[test]
    fn schema_three_pools_frames_once_and_retains_legacy_history() {
        let base = tempfile::tempdir().unwrap();
        let history = base.path().join("benchmarks");
        let dir = history.join("current");
        let root = dir.join("session");
        let mut recording = serde_json::json!({
            "schema": 3, "status": "complete",
            "track": {"name": "fast-drive", "sha256": "5".repeat(64)},
            "summary": {"frames": 21, "fps_mean": 70.0, "fps_mean_of_passes": 55.0},
            "passes": [
                write_pass(&root, "virage/pass_01_zone-1", 1, 20, 10),
                write_pass(&root, "virage/pass_02_zone-2", 2, 1, 100)
            ]
        });
        let save = |v: &serde_json::Value| fs::write(root.join("run.json"), v.to_string()).unwrap();
        save(&recording);
        let read = || recorded_report(&dir, "fast-drive", "complete");
        let report = read().unwrap();
        let summary = report.summary.as_ref().unwrap();
        assert_eq!(summary.fps_mean, 70.0);
        assert_eq!(summary.frametime_p95_ms, 10.0);
        assert_eq!(summary.frametime_p99_ms, 100.0);
        assert_eq!(report.passes[1].name, "zone-2 / day-night");
        assert!(recorded_report(&dir, "atlantic", "complete").is_err());
        for (path, bad) in [
            ("/passes/0/document", "virage/../run_01.json".into()),
            ("/passes/0/status", "failed".into()),
            ("/passes/0/index", 2.into()),
            ("/passes/0/summary/frames", 19.into()),
            ("/summary/frames", 20.into()),
        ] {
            let mut invalid = recording.clone();
            *invalid.pointer_mut(path).unwrap() = bad;
            save(&invalid);
            assert!(read().is_err(), "{path}");
        }
        save(&recording);
        fs::write(root.join("virage/pass_01_zone-1/run_01.csv"), "corrupt").unwrap();
        assert!(read().is_err());

        // The saved conversion survives restart without rereading large CSVs.
        let mut meta: Metadata = serde_json::from_value(serde_json::json!({
            "batch": "series", "variant": 0, "repeat": 1, "warmup": false,
            "warmed": false, "started": 1, "track": "fast-drive", "status": "complete",
            "settings": {}, "vodka": "test", "virage": VERSION
        }))
        .unwrap();
        meta.measured = Some(report);
        write_metadata(&dir, &meta).unwrap();
        let old = history.join("old");
        fs::create_dir_all(old.join("session")).unwrap();
        meta.measured = None;
        meta.virage = "0.7.3.post1".into();
        write_metadata(&old, &meta).unwrap();
        fs::write(
            old.join("session/run.json"),
            serde_json::json!({
                "track": {"sha256": "old-hash"},
                "summary": {"fps_mean": 60, "frametime_p95_ms": 18, "frametime_p99_ms": 21}
            })
            .to_string(),
        )
        .unwrap();
        let runs = overview(base.path(), &Control::default(), base.path()).runs;
        assert_eq!(runs.len(), 2);
        let fps = |id: &str| {
            runs.iter()
                .find(|r| r.id == id)
                .unwrap()
                .summary
                .as_ref()
                .unwrap()
                .fps_mean
        };
        assert_eq!(fps("old"), 60.0);
        assert_eq!(fps("current"), 70.0);

        recording["passes"] = serde_json::json!([write_pass(&root, "virage", 1, 21, 10)]);
        recording["summary"]["fps_mean"] = 100.into();
        recording["track"]["name"] = "atlantic".into();
        save(&recording);
        let single = recorded_report(&dir, "atlantic", "complete").unwrap();
        assert_eq!(single.summary.unwrap().frametime_p99_ms, 10.0);
    }

    #[test]
    fn cache_needs_nonempty_compiled_entries() {
        for (folder, len) in [("shaders", 62), ("pipelines/blobs", 30)] {
            let base = tempfile::tempdir().unwrap();
            let root = base.path().join("cache");
            assert!(!cache_ready(&root));
            let shard = root.join(folder).join("af");
            fs::create_dir_all(&shard).unwrap();
            assert!(!cache_ready(&root));
            fs::write(shard.join("pending.tmp"), "partial").unwrap();
            let entry = shard.join("b".repeat(len));
            fs::write(&entry, []).unwrap();
            assert!(!cache_ready(&root));
            fs::write(entry, "compiled").unwrap();
            assert!(cache_ready(&root));
        }
    }

    #[cfg(windows)]
    #[test]
    fn runner_exit_one_is_reported() {
        let control = Control::default();
        let mut command = Command::new("cmd.exe");
        command.args(["/C", "exit", "1"]);
        let error = supervise(command, &control.reset())
            .unwrap_err()
            .to_string();
        assert!(error.contains("1"), "{error}");
    }

    #[cfg(windows)]
    #[test]
    fn failed_warmup_stops_series_and_records_exit_code() {
        let base = tempfile::tempdir().unwrap();
        let history = base.path().join("benchmarks");
        fs::create_dir(&history).unwrap();
        let control = Control::default();
        let result = (|| -> Result<()> {
            for repeat in 0..=1 {
                let dir = history.join(format!("run-{repeat}"));
                fs::create_dir(&dir)?;
                let mut meta = Metadata {
                    batch: "test".into(),
                    variant: 0,
                    repeat,
                    warmup: repeat == 0,
                    warmed: false,
                    started: now(),
                    duration: None,
                    track: "jason-house".into(),
                    status: "running".into(),
                    message: None,
                    settings: Values::new(),
                    vodka: "test".into(),
                    virage: VERSION.into(),
                    adapter: None,
                    measured: None,
                };
                let mut runner = Command::new("cmd.exe");
                runner.args(["/C", "exit", "1"]);
                execute_run(runner, &control.reset(), &dir, &mut meta)?;
            }
            Ok(())
        })();
        assert!(result.unwrap_err().to_string().contains("1"));
        let history = overview(base.path(), &control, base.path());
        assert_eq!(history.runs.len(), 1);
        let warmup = &history.runs[0].meta;
        assert!(warmup.warmup);
        assert_eq!(warmup.status, "failed");
        assert!(warmup.message.as_deref().unwrap().contains("1"));
        assert!(
            warmup
                .message
                .as_deref()
                .unwrap()
                .contains("runner-errors.log")
        );
        assert!(report::<Outcome>(&base.path().join("benchmarks/run-0")).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn contaminated_exit_stops_the_series_and_keeps_the_reason() {
        let error = contaminated_exit(r#""Background CPU load too high""#, 19);
        assert!(error.contains("Background CPU load too high"), "{error}");
        assert!(error.contains("19"), "{error}");
    }

    #[cfg(windows)]
    #[test]
    fn contaminated_exit_three_explains_a_missing_reason() {
        assert_eq!(contaminated_exit("null", 3), DISTURBED);
        assert_eq!(contaminated_exit(r#""   ""#, 3), DISTURBED);
    }

    #[cfg(windows)]
    fn contaminated_exit(reason: &str, code: u8) -> String {
        let base = tempfile::tempdir().unwrap();
        let history = base.path().join("benchmarks");
        fs::create_dir(&history).unwrap();
        let control = Control::default();
        let result = (|| -> Result<()> {
            for repeat in 1..=3 {
                let dir = history.join(format!("run-{repeat}"));
                fs::create_dir(&dir)?;
                fs::write(
                    dir.join("runner.cmd"),
                    format!(
                        "@echo off\r\nmkdir result\r\necho {{\"status\":\"contaminated\",\"reason\":{reason}}} >result\\run.json\r\nexit /b {code}\r\n"
                    ),
                )?;
                let mut runner = Command::new("cmd.exe");
                runner.current_dir(&dir).args(["/D", "/C", r".\runner.cmd"]);
                let mut meta = Metadata {
                    batch: "test".into(),
                    variant: 0,
                    repeat,
                    warmup: false,
                    warmed: false,
                    started: now(),
                    duration: None,
                    track: "jason-house".into(),
                    status: "running".into(),
                    message: None,
                    settings: Values::new(),
                    vodka: "test".into(),
                    virage: VERSION.into(),
                    adapter: None,
                    measured: None,
                };
                execute_run(runner, &control.reset(), &dir, &mut meta)?;
            }
            Ok(())
        })();
        let error = result.unwrap_err().to_string();
        let history = overview(base.path(), &control, base.path());
        assert_eq!(history.runs.len(), 1);
        assert_eq!(history.runs[0].meta.status, "contaminated");
        assert_eq!(
            history.runs[0].meta.message.as_deref(),
            Some(error.as_str())
        );
        error
    }

    #[test]
    fn only_existing_run_directories_can_be_managed() {
        let base = tempfile::tempdir().unwrap();
        let control = Control::default();
        let run = base.path().join("benchmarks/run-1");
        fs::create_dir_all(&run).unwrap();
        for other in [base.path().join("foo"), base.path().join("benchmarks/a/b")] {
            fs::create_dir_all(&other).unwrap();
            fs::write(other.join("vodka.json"), "{}").unwrap();
        }
        for drive in 'A'..='Z' {
            assert!(run_directory(base.path(), &format!(r"{drive}:\x")).is_err());
        }
        for id in ["../foo", "..", "a/b", "", "run-1"] {
            assert!(run_directory(base.path(), id).is_err());
            assert!(delete_run(base.path(), id, &control).is_err());
        }
        fs::write(run.join("vodka.json"), "{}").unwrap();
        for id in [
            "run-1/",
            "run-1/.",
            "run-1.",
            "run-1 ",
            r"run-1\",
            "run-1:stream",
        ] {
            assert!(run_directory(base.path(), id).is_err());
        }
        assert_eq!(run_directory(base.path(), "run-1").unwrap(), run);
        control.active.store(true, Ordering::Release);
        assert!(delete_run(base.path(), "run-1", &control).is_err());
        assert!(run.is_dir());
        control.active.store(false, Ordering::Release);
        delete_run(base.path(), "run-1", &control).unwrap();
        assert!(!run.exists());
    }

    #[test]
    fn unverified_cached_executables_are_never_launched_or_replaced() {
        let base = tempfile::tempdir().unwrap();
        let package = base.path().join("benchmark-tools").join(PACKAGE);
        fs::create_dir_all(package.join("tools")).unwrap();
        for file in [
            "virage.exe",
            "tools/virage.dll",
            "tools/VIrage-App.exe",
            "manifest.json",
        ] {
            fs::write(package.join(file), "fake").unwrap();
        }
        let control = Control::default();
        let error = install(base.path(), &control.reset()).unwrap_err();
        assert!(format!("{error:#}").contains("manifest mismatch"));
        assert_eq!(fs::read(package.join("virage.exe")).unwrap(), b"fake");
    }

    #[test]
    #[ignore = "Provide the official CLI ZIP via VODKA_TEST_VIRAGE_ZIP. No subprocesses or downloads."]
    fn verified_cli_package_and_all_tracks_can_be_reused_offline() {
        let bytes = fs::read(std::env::var_os("VODKA_TEST_VIRAGE_ZIP").unwrap()).unwrap();
        assert_eq!(bytes.len() as u64, ARCHIVE_SIZE);
        assert_eq!(format!("{:x}", Sha256::digest(&bytes)), SHA256);
        let base = tempfile::tempdir().unwrap();
        let tools = base.path().join("benchmark-tools");
        fs::create_dir(&tools).unwrap();
        zip::ZipArchive::new(std::io::Cursor::new(bytes))
            .unwrap()
            .extract(&tools)
            .unwrap();
        let package = tools.join(PACKAGE);
        verify_package(&package).unwrap();
        for name in TRACKS {
            assert!(track_path(&package, name).is_file(), "{name}");
        }
        let control = Control::default();
        assert_eq!(
            install(base.path(), &control.reset()).unwrap().as_ref(),
            Some(&package)
        );
        fs::write(package.join("tools/virage.dll"), "modified").unwrap();
        assert!(install(base.path(), &control.reset()).is_err());
    }

    #[test]
    fn stop_interrupts_stalled_headers_and_partial_downloads() {
        use std::{io::Read, net::TcpListener, sync::mpsc};
        for partial in [false, true] {
            let base = tempfile::tempdir().unwrap();
            let control = Control::default();
            let cancel = control.reset();
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let request = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap()
                .get(format!("http://{}", server.local_addr().unwrap()));
            let (tx, rx) = mpsc::channel();
            thread::scope(|scope| {
                scope.spawn(|| {
                    tx.send(download(request, &cancel, base.path())).unwrap();
                });
                let (mut socket, _) = server.accept().unwrap();
                let mut buf = [0; 1024];
                assert!(socket.read(&mut buf).unwrap() > 0);
                if partial {
                    socket
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 42\r\n\r\nx")
                        .unwrap();
                }
                control.stop();
                assert!(
                    rx.recv_timeout(Duration::from_secs(2))
                        .unwrap()
                        .unwrap()
                        .is_none()
                );
            });
            assert_eq!(fs::read_dir(base.path()).unwrap().count(), 0);
            assert!(install(base.path(), &cancel).unwrap().is_none());
        }
    }

    #[cfg(windows)]
    #[test]
    fn explicit_cancellation_is_recorded_separately() {
        let dir = tempfile::tempdir().unwrap();
        let control = Control::default();
        let cancel = control.reset();
        control.stop();
        let mut meta = Metadata {
            batch: "test".into(),
            variant: 0,
            repeat: 0,
            warmup: true,
            warmed: false,
            started: now(),
            duration: None,
            track: "jason-house".into(),
            status: "running".into(),
            message: None,
            settings: Values::new(),
            vodka: "test".into(),
            virage: VERSION.into(),
            adapter: None,
            measured: None,
        };
        let mut runner = Command::new("cmd.exe");
        runner.args(["/C", "exit", "1"]);
        execute_run(runner, &cancel, dir.path(), &mut meta).unwrap();
        let saved: Metadata = read_json(&dir.path().join("vodka.json")).unwrap();
        assert_eq!(saved.status, "cancelled");
        assert!(saved.message.is_none());
    }

    #[test]
    fn uncapped_runs_use_the_numeric_cap_and_never_generate_frames() {
        let mut base = Config::default();
        base.launch.vsync = true;
        let values = Values::from([("frame_pacing".into(), "on".into())]);
        let (config, overrides) = variant_config(&base, None, true).unwrap();
        assert!(!config.launch.vsync);
        let mut runner = Command::new("virage.exe");
        let snapshot = settings_for_run(
            &mut runner,
            Command::new("vodka.exe").env("LARP_XESS_FG", "3"),
            &config,
            &values,
            &overrides,
        );
        assert_eq!(env_value(&runner, "LARP_XESS_FG"), Some("0"));
        assert_eq!(snapshot["vsync"], "off");
        assert_eq!(snapshot["frame_pacing"], "off");
        assert_eq!(env_value(&runner, "LARP_FRAME_PACING"), Some("off"));
        assert_eq!(snapshot["frame_rate"], "unlimited");
        assert_eq!(snapshot["frame_generation"], "off");
        assert_eq!(env_value(&runner, "LARP_FRAME_RATE"), Some("1000"));
        assert_eq!(env_value(&runner, "LARP_FRAME_GENERATION"), Some("off"));

        let (config, overrides) = variant_config(&base, None, false).unwrap();
        assert!(config.launch.vsync);
        let mut runner = Command::new("virage.exe");
        let snapshot = settings_for_run(
            &mut runner,
            &Command::new("vodka.exe"),
            &config,
            &values,
            &overrides,
        );
        assert_eq!(snapshot["vsync"], "on");
        assert_eq!(snapshot["frame_pacing"], "on");
        assert_eq!(env_value(&runner, "LARP_FRAME_PACING"), None);
        assert_eq!(env_value(&runner, "LARP_FRAME_RATE"), None);
    }

    #[test]
    fn the_core_arguments_reach_virage_without_the_title_arguments() {
        let mut play = Command::new("vodka.exe");
        play.args([
            "run",
            "game.exe",
            "--execute",
            "--console",
            "series-x",
            "--",
            "-skipToIIS",
        ]);
        assert_eq!(port_args(&play), ["--arg=--console", "--arg=series-x"]);
        let mut config = Config::default();
        config.paths.larp_exe = "app/vodka.exe".into();
        config.paths.game_dir = "game".into();
        config.paths.cache_dir = "cache".into();
        config.paths.data_dir = "player".into();
        let package = Path::new("package");
        let track = track_path(package, "fast-drive");
        let command = cli(
            package,
            &config,
            &track,
            Path::new("private/7952987A"),
            Path::new("results"),
            Path::new("mods"),
            &play,
        );
        assert_eq!(
            command.get_program(),
            package.join("virage.exe").as_os_str()
        );
        let args: Vec<_> = command.get_args().map(|s| s.to_str().unwrap()).collect();
        assert!(args.contains(&"--no-inject"));
        for pair in [
            ["--env-prefix", "LARP_"],
            ["--mods-dir", "mods"],
            ["--title-settings", "private/7952987A"],
            ["--runs", "results"],
            ["--arg=--console", "--arg=series-x"],
        ] {
            assert!(args.windows(2).any(|v| v == pair));
        }
        assert!(
            !args
                .iter()
                .any(|arg| arg.contains("player") || arg.contains("skipToIIS"))
        );
    }

    #[test]
    fn the_upscaler_mode_reaches_the_core_as_its_render_scale() {
        assert_eq!(launch_value("upscaler_mode", "performance"), "0.5");
        assert_eq!(launch_value("upscaler", "dlss"), "dlss");
    }

    #[test]
    fn a_variant_changes_only_what_it_names() {
        let variant = Variant {
            resolution: "current".into(),
            profile: "series-x".into(),
            upscaler: "dlss".into(),
            upscaler_mode: "current".into(),
            texture_detail: "current".into(),
        };
        let (config, overrides) =
            variant_config(&Config::default(), Some(&variant), false).unwrap();
        assert_eq!(config.launch.console, "series-x");
        assert_eq!(overrides.get("upscaler").map(String::as_str), Some("dlss"));
        assert!(!overrides.contains_key("upscaler_mode"));
        assert!(!overrides.contains_key("frame_rate"));
    }
}
