use super::*;
use crate::marketplace::{text, types::short_hash};

fn sample(data: &[u8]) -> ModFile {
    let mut f = text::file_at("https://example.com/mod.zip", "mod.zip".to_owned());
    f.sha256 = Some(hex(&Sha256::digest(data)));
    f.size_bytes = Some(data.len() as u64);
    f
}

#[test]
fn only_complete_matching_downloads_reach_layout() {
    let data = b"plain fixture";
    let file = sample(data);
    let stop = AtomicBool::new(false);
    let mut saved = Vec::new();
    let mut progress = Vec::new();
    let got = receive(
        data.as_slice(),
        &mut saved,
        &file,
        file.size_bytes,
        &stop,
        |n, _| progress.push(n),
    )
    .unwrap();
    assert_eq!(got.0, data.len() as u64);
    assert_eq!(Some(got.1), file.sha256);
    assert_eq!(progress, [0, data.len() as u64]);
    assert_eq!(saved, data);
    let attempt = |data: &[u8], file: &ModFile, reported: Option<u64>| {
        receive(data, Vec::new(), file, reported, &stop, |_, _| {})
    };
    assert!(attempt(data, &file, Some(4)).is_err());
    assert!(attempt(&data[1..], &file, None).is_err());
    let mut bad = data.to_vec();
    bad[1] ^= 1;
    assert!(attempt(&bad, &file, None).is_err());
    let mut f = file.clone();
    f.size_bytes = Some(MAX_DOWNLOAD + 1);
    assert!(attempt(data, &f, None).is_err());
    f.size_bytes = None;
    assert!(attempt(data, &f, Some(MAX_DOWNLOAD + 2)).is_err());
    assert!(attempt(data, &f, Some(1)).is_err());
    f.sha256 = Some("bad".into());
    assert!(attempt(data, &f, None).is_err());
    let mut f = file.clone();
    f.delivery = Delivery::Page {
        url: "https://example.com".into(),
    };
    assert!(attempt(data, &f, None).is_err());
    for url in [
        "http://example.com/",
        "file:///mod.zip",
        "https://u:p@example.com",
    ] {
        f.delivery = Delivery::Direct { url: url.into() };
        assert!(attempt(data, &f, None).is_err());
    }
    stop.store(true, Ordering::Release);
    assert!(attempt(data, &file, None).is_err());
}

#[test]
fn staged_review_is_exclusive_and_cancel_is_scoped() -> Result<()> {
    let jobs = Jobs::default();
    let one = ModKey::new(featured::ID, "one");
    let other = ModKey::new(featured::ID, "other");
    let active = jobs.start(&one)?;
    assert!(jobs.start(&other).is_err());
    jobs.cancel(&other);
    check_cancel(&active.cancel)?;
    jobs.cancel(&one);
    assert!(check_cancel(&active.cancel).is_err());
    drop(active);
    assert!(jobs.start(&other).is_ok());
    assert!(jobs.take("guessed").is_err());
    Ok(())
}

#[test]
fn all_starters_resolve_offline_and_cannot_be_redirected() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let owner = Launcher::new(dir.path().to_owned());
    let sources = owner.market_sources();
    let page = super::super::browse(&sources, &Default::default())?;
    assert_eq!(page.total, featured::index().mods.len());
    assert_eq!(page.sources.len(), 1);
    assert!(sources.remove("../other").is_err());
    assert!(sources.remove(featured::ID).is_err());
    assert!(sources.set_enabled(featured::ID, false).is_err());
    for item in &featured::index().mods {
        let (source, own, mut file, http) = offer(&sources, &item.item.key, &item.files[0].id)?;
        let (pkg, area) = package(&source, &own, &file, &http)?;
        assert!(pkg.repo.is_some() && area.is_some());
        assert_eq!(pkg.key, item.item.key.to_string());
        file.delivery = Delivery::Direct {
            url: "https://example.com/other".into(),
        };
        assert!(package(&source, &own, &file, &http).is_err());
    }
    assert!(offer(&sources, &page.mods[0].key, &short_hash("wrong asset")).is_err());
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    Ok(())
}

#[test]
fn real_review_token_must_match_and_can_be_used_only_once() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let state = Launcher::new(temp.path().to_owned());
    let mut config = Config::default();
    let root = temp.path().join("runner");
    fs::create_dir(&root)?;
    config.paths.larp_exe = root.join("vodka.exe");
    fs::write(&config.paths.larp_exe, b"fixture")?;
    config.paths.game_dir = temp.path().join("game");
    fs::create_dir(&config.paths.game_dir)?;
    config.save(&state.base)?;
    let item = featured::index()
        .mods
        .iter()
        .find(|v| v.files[0].name.ends_with(".dll"))
        .unwrap()
        .clone();
    let key = item.item.key.clone();
    let (origin, own, asset, http) = offer(&state.market_sources(), &key, &item.files[0].id)?;
    let (pkg, _) = package(&origin, &own, &asset, &http)?;
    let scratch = tempfile::tempdir_in(temp.path())?;
    let file = scratch.path().join("inert.part");
    fs::write(&file, b"test payload only")?;
    let payload = vec![Payload {
        area: Area::Native,
        relative: asset.name.clone().into(),
        source: file,
    }];
    let plan = market_install::preview(&state.base, &config, &pkg, &payload)?;
    let path = plan.files[0].clone();
    let preview = Preview {
        token: "approved".into(),
        package: pkg,
        sha256: String::new(),
        verified: true,
        bytes: 17,
        file_name: asset.name.clone(),
        source_name: origin.name.clone(),
        requirements: own.requirements,
        host: "api.github.com".into(),
        files: plan.files.clone(),
        replacing: false,
    };
    state.mod_jobs.lock().pending = Some(Staged {
        _scratch: scratch,
        payload,
        plan,
        preview,
        key: key.clone(),
        origin,
        asset,
        paths: config.paths.clone(),
        ready: Instant::now(),
    });
    assert!(apply(&state, &config, "old", false).is_err());
    assert!(!path.exists());
    let mut other = config.clone();
    other.paths.mods_dir = temp.path().to_owned();
    assert!(apply(&state, &other, "approved", false).is_err());
    apply(&state, &config, "approved", false).map_err(anyhow::Error::msg)?;
    assert_eq!(fs::read(path)?, b"test payload only");
    assert!(apply(&state, &config, "approved", false).is_err());
    assert_eq!(market_install::installed(&state.base, &config)?.len(), 1);
    market_install::remove(&state.base, &config, &key.to_string())?;
    assert!(market_install::installed(&state.base, &config)?.is_empty());
    Ok(())
}

// Explicit developer check. This exercises the real network and parser.
// Downloaded bytes remain inert in a private TempDir, never loaded as code.
#[test]
#[ignore = "uses public GitHub over HTTPS"]
fn verify_published_assets_without_installing() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let state = Launcher::new(tmp.path().to_owned());
    let mut failed = vec![];
    let mut checked = 0;
    for item in &featured::index().mods {
        if std::env::var("VODKA_VERIFY_MOD").is_ok_and(|title| !item.item.title.contains(&title)) {
            continue;
        }
        checked += 1;
        let check = || -> Result<()> {
            let (origin, own, file, http) =
                offer(&state.market_sources(), &item.item.key, &item.files[0].id)?;
            let (pkg, area) = package(&origin, &own, &file, &http)?;
            let temp = tempfile::tempdir_in(tmp.path())?;
            let (parts, bytes, hash, host) = fetch_payload(
                &http,
                &file,
                &AtomicBool::new(false),
                &temp,
                area,
                &pkg,
                |_, _| {},
            )?;
            ensure!(!host.is_empty(), "Missing final download host");
            ensure!(
                Some(bytes) == file.size_bytes && Some(hash) == file.sha256,
                "Release mismatch"
            );
            ensure!(
                parts.iter().all(|p| (Some(p.area) == area
                    || (pkg.repo.as_deref() == Some("dazacode/phone-kit")
                        && p.area == Area::Script))
                    && p.source.starts_with(temp.path())),
                "Unexpected placement"
            );
            // Bind the inert staged members to a mock runner. Never transfer
            // these real files into a loader folder or run any of them.
            let root = temp.path().join("runner");
            fs::create_dir(&root)?;
            let mut cfg = Config::default();
            cfg.paths.larp_exe = root.join("vodka.exe");
            cfg.paths.game_dir = temp.path().join("game");
            fs::write(&cfg.paths.larp_exe, b"inert runner")?;
            if crate::marketplace::needs_vicehook(&pkg.key) {
                ensure!(
                    market_install::preview(temp.path(), &cfg, &pkg, &parts).is_err(),
                    "A missing provider was not detected"
                );
                fs::create_dir(root.join("mods"))?;
                fs::write(root.join("mods/ViceHook.dll.disabled"), b"inert fixture")?;
                let plan = market_install::preview(temp.path(), &cfg, &pkg, &parts)?;
                ensure!(plan.files == [root.join("mods").join(&file.name)]);
                fs::remove_file(root.join("mods/ViceHook.dll.disabled"))?;
                fs::remove_dir(root.join("mods"))?;
                fs::write(root.join("ViceHook.dll"), b"fixture")?;
            }
            if matches!(area, Some(Area::Plugin | Area::Script))
                || crate::marketplace::needs_vicehook(&pkg.key)
            {
                fs::write(root.join("vise_core.dll"), b"fixture")?;
                let mut stub = b"MZ...vise_core_bootstrap\0".to_vec();
                stub.extend(
                    "VISE_XINPUT_NO_BOOTSTRAP\0"
                        .encode_utf16()
                        .flat_map(u16::to_le_bytes),
                );
                fs::write(root.join("xinput1_4.dll.off"), stub)?;
            }
            let plan = market_install::preview(temp.path(), &cfg, &pkg, &parts)?;
            if crate::marketplace::needs_vicehook(&pkg.key) {
                ensure!(plan.files == [root.join("plugins").join(&file.name)]);
            }
            ensure!(
                plan.files.len() == parts.len() && !plan.replacing,
                "Unexpected file count"
            );
            if area == Some(Area::Vise) {
                ensure!(
                    plan.files.contains(&root.join("xinput1_4.dll.off"))
                        && !plan.files.contains(&root.join("xinput1_4.dll")),
                    "The adapter must start disabled"
                );
                fs::write(root.join("xinput1_4.dll"), b"existing adapter")?;
                ensure!(
                    market_install::preview(temp.path(), &cfg, &pkg, &parts).is_err(),
                    "Failed to protect a loader"
                );
            }
            ensure!(!root.join("mods").exists(), "Preview wrote to the runner");
            println!(
                "Verified {} {} bytes in {} files, {:?}",
                pkg.title,
                bytes,
                parts.len(),
                area
            );
            Ok(())
        };
        if let Err(e) = check() {
            failed.push(format!("{} {e:#}", item.item.title));
        }
    }
    ensure!(checked > 0, "No matching releases");
    ensure!(failed.is_empty(), "{}", failed.join("\n"));
    Ok(())
}

#[test]
#[ignore = "uses public GitHub images over HTTPS"]
fn verify_starter_thumbnails_and_offline_cache() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let sources = Launcher::new(tmp.path().to_owned()).market_sources();
    let mut failed = Vec::new();
    for item in &featured::index().mods {
        let path = format!("{}-t", item.item.key);
        let Some((bytes, mime)) = super::super::picture(&sources, &super::super::http_for, &path)
        else {
            failed.push(item.item.title.clone());
            continue;
        };
        ensure!(
            bytes.len() > 0 && mime.starts_with("image/"),
            "Invalid thumbnail"
        );
        let cached = super::super::picture(&sources, &|_| anyhow::bail!("offline"), &path);
        ensure!(
            cached
                .as_ref()
                .is_some_and(|(data, kind)| data == &bytes && *kind == mime),
            "Missing offline picture"
        );
        println!("{} {} {} bytes", item.item.title, mime, bytes.len());
    }
    ensure!(
        failed.is_empty(),
        "Missing images for {}",
        failed.join(", ")
    );
    Ok(())
}
