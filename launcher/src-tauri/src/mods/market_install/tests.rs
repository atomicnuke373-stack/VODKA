use super::*;
use crate::mods::{self, profiles::Action};

pub(super) struct Fixture {
    pub(super) temp: tempfile::TempDir,
    pub(super) root: PathBuf,
    pub(super) config: Config,
    pub(super) pkg: Package,
}

impl Fixture {
    pub(super) fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("runner");
        let mut config = Config::default();
        config.paths.larp_exe = root.join("vodka.exe");
        config.paths.mods_dir = temp.path().join("extra mods");
        config.paths.game_dir = temp.path().join("game");
        for folder in [&root, &config.paths.game_dir, &config.paths.mods_dir] {
            fs::create_dir(folder)?;
        }
        fs::write(&config.paths.larp_exe, b"test runner")?;
        let pkg = Package {
            key: "github:1000000000000".into(),
            title: "Sample".into(),
            version: "v1.0.0".into(),
            repo: Some("example/sample".into()),
        };
        Ok(Self {
            temp,
            root,
            config,
            pkg,
        })
    }
    pub(super) fn base(&self) -> &Path {
        self.temp.path()
    }
    pub(super) fn part(&self, area: Area, name: &str, data: &[u8]) -> Result<Payload> {
        let source = self.base().join(format!("{:x}.part", Sha256::digest(data)));
        fs::write(&source, data)?;
        Ok(Payload {
            area,
            relative: name.into(),
            source,
        })
    }
    pub(super) fn sample(&self) -> Result<Vec<Payload>> {
        Ok(vec![
            self.part(Area::Native, "sample.asi", b"executable 1")?,
            self.part(Area::Native, "sample/settings.ini", b"setting=1")?,
        ])
    }
    pub(super) fn add(&self, files: &[Payload]) -> Result<()> {
        let plan = preview(self.base(), &self.config, &self.pkg, files)?;
        install(self.base(), &self.config, &self.pkg, files, &plan)
    }
    fn vise(&self) -> Result<()> {
        fs::write(self.root.join("vise_core.dll"), b"fixture")?;
        let mut proxy = b"MZ...vise_core_bootstrap\0".to_vec();
        proxy.extend(
            "VISE_XINPUT_NO_BOOTSTRAP\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        fs::write(self.root.join("xinput1_4.dll.off"), proxy)?;
        fs::write(
            self.root.join("vise.ini"),
            "plugins_dir=custom/addons\nscripts_dir=custom/scripts\n",
        )?;
        Ok(())
    }
}

#[test]
fn hook_plugins_follow_the_reviewed_provider_without_enabling_it() -> Result<()> {
    let mut f = Fixture::new()?;
    f.pkg.key = crate::marketplace::types::ModKey::new("6769746875623031", "eeoonf/vicecarsleep")
        .to_string();
    let files = [f.part(Area::Native, "CarSleep.asi", b"inert test plugin")?];
    assert!(preview(f.base(), &f.config, &f.pkg, &files).is_err());
    let native = f.root.join("mods");
    fs::create_dir(&native)?;
    let host = native.join("ViceHook.dll.disabled");
    fs::write(&host, b"test host")?;
    let standalone = preview(f.base(), &f.config, &f.pkg, &files)?;
    assert_eq!(standalone.files, [native.join("CarSleep.asi")]);
    f.vise()?;
    fs::write(f.root.join("ViceHook.dll"), b"compatibility")?;
    assert!(preview(f.base(), &f.config, &f.pkg, &files).is_err());
    fs::remove_file(host)?;
    assert!(install(f.base(), &f.config, &f.pkg, &files, &standalone).is_err());
    assert!(!native.join("CarSleep.asi").exists());
    let plugin = f.root.join("custom/addons/CarSleep.asi");
    f.add(&files)?;
    assert!(plugin.is_file());
    assert!(f.root.join("xinput1_4.dll.off").is_file());
    remove(f.base(), &f.config, &f.pkg.key)?;
    assert!(!plugin.exists());
    assert_eq!(fs::read(f.root.join("ViceHook.dll"))?, b"compatibility");
    Ok(())
}

#[test]
fn never_mutate_a_runner_in_use_by_another_launcher() -> Result<()> {
    let f = Fixture::new()?;
    let files = f.sample()?;
    let plan = preview(f.base(), &f.config, &f.pkg, &files)?;
    let busy = crate::instance::lock_install(&f.root)?;
    assert!(
        mods::lock_runner_changes(&f.config)
            .unwrap_err()
            .is::<crate::instance::InstallBusy>()
    );
    let blocked = install(f.base(), &f.config, &f.pkg, &files, &plan).unwrap_err();
    assert!(blocked.is::<crate::instance::InstallBusy>());
    assert!(!has_pending(f.base())? && !f.root.join("mods").exists());
    drop(busy);
    f.add(&files)?;
    let busy = crate::instance::lock_install(&f.root)?;
    assert!(
        remove(f.base(), &f.config, &f.pkg.key)
            .unwrap_err()
            .is::<crate::instance::InstallBusy>()
    );
    assert!(f.root.join("mods/sample.asi").is_file());
    drop(busy);
    remove(f.base(), &f.config, &f.pkg.key)?;
    Ok(())
}

#[test]
fn support_directories_cannot_block_a_manual_mod_toggle() -> Result<()> {
    for (existing, folder, enable) in [
        ("other.asi", "other.asi.disabled", false),
        ("other.asi.off", "other.asi", true),
        ("other.dll", "other.DLL.OFF", false),
    ] {
        let f = Fixture::new()?;
        let mods = f.root.join("mods");
        fs::create_dir(&mods)?;
        let manual = mods.join(existing);
        fs::write(&manual, b"manual")?;
        let files = [
            f.part(Area::Native, "sample.asi", b"inert")?,
            f.part(Area::Native, &format!("{folder}/settings.ini"), b"data")?,
        ];
        assert!(f.add(&files).is_err());
        assert!(!mods.join(folder).exists());
        assert!(!mods.join("sample.asi").exists());
        assert_eq!(
            fs::read(mods::set_enabled(&f.config, &manual, enable)?)?,
            b"manual"
        );
    }
    Ok(())
}

#[test]
fn preview_is_read_only_and_installed_files_follow_the_native_profile() -> Result<()> {
    let mut f = Fixture::new()?;
    let first = f.sample()?;
    let plan = preview(f.base(), &f.config, &f.pkg, &first)?;
    assert!(!plan.replacing);
    assert_eq!(plan.files[0], f.root.join("mods/sample.asi"));
    assert!(!f.root.join("mods").exists());
    assert!(installed(f.base(), &f.config)?.is_empty());
    f.config = profiles::edit(f.base(), f.config.clone(), Action::Create("Test".into()))?;
    assert!(install(f.base(), &f.config, &f.pkg, &first, &plan).is_err());
    f.add(&first)?;
    assert!(f.config.launch.disable_native_mods);
    let active = f.root.join("mods/sample.asi");
    assert_eq!(fs::read(&active)?, b"executable 1");
    let records = updates::load(f.base())?;
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[&active],
        updates::github("example/sample", "v1.0.0")?
    );
    f.config = profiles::edit(f.base(), f.config.clone(), Action::Select("Default".into()))?;
    let parked = f.root.join("mods/sample.asi.disabled");
    assert!(parked.is_file() && !active.exists());
    let listed = updates::list_with_sources(f.base(), &f.config);
    assert_eq!(listed.updates[&parked].as_ref(), Some(&records[&active]));
    f.pkg.version = "v2.0.0".into();
    let replacement = [f.part(Area::Native, "sample.asi", b"executable 2")?];
    let update = preview(f.base(), &f.config, &f.pkg, &replacement)?;
    assert!(update.replacing);
    assert_eq!(update.files, vec![parked.clone()]);
    f.add(&replacement)?;
    assert_eq!(fs::read(&parked)?, b"executable 2");
    assert!(!f.root.join("mods/sample/settings.ini").exists());
    assert_eq!(
        updates::load(f.base())?[&active],
        updates::github("example/sample", "v2.0.0")?
    );
    assert_eq!(installed(f.base(), &f.config)?, vec![f.pkg.clone()]);
    remove(f.base(), &f.config, &f.pkg.key)?;
    assert!(!parked.exists() && !active.exists());
    assert!(updates::load(f.base())?.is_empty());
    assert!(installed(f.base(), &f.config)?.is_empty());
    assert!(!has_pending(f.base())?);
    Ok(())
}

#[test]
fn uses_vise_folders_without_enabling_the_proxy_or_the_script() -> Result<()> {
    let mut f = Fixture::new()?;
    let files = [
        f.part(Area::Plugin, "test.asi", b"plugin")?,
        f.part(Area::Script, "menu.luau", b"script")?,
    ];
    assert!(preview(f.base(), &f.config, &f.pkg, &files).is_err());
    f.vise()?;
    f.add(&files)?;
    let plugin = f.root.join("custom/addons/test.asi");
    let script = f.root.join("custom/scripts/menu.luau");
    assert!(plugin.is_file() && script.is_file());
    mods::set_vise_item_enabled(&f.config, "script", "menu.luau", false)?;
    let off = f.root.join("custom/scripts/.disabled/menu.luau");
    f.pkg.version = "2".into();
    f.add(&[
        f.part(Area::Plugin, "test.asi", b"plugin2")?,
        f.part(Area::Script, "menu.luau", b"script2")?,
    ])?;
    assert!(!script.exists());
    assert_eq!(fs::read(&off)?, b"script2");
    assert!(updates::load(f.base())?.contains_key(&script));
    assert!(f.root.join("xinput1_4.dll.off").is_file());
    fs::write(f.root.join("vise.ini"), "scripts_dir=elsewhere\n")?;
    assert!(remove(f.base(), &f.config, &f.pkg.key).is_err());
    assert!(plugin.is_file() && off.is_file());
    f.vise()?;
    remove(f.base(), &f.config, &f.pkg.key)?;
    assert!(!plugin.exists() && !off.exists());
    Ok(())
}

#[test]
fn files_must_match_the_approved_contents_and_live_locations() -> Result<()> {
    let f = Fixture::new()?;
    let files = f.sample()?;
    let approved = preview(f.base(), &f.config, &f.pkg, &files)?;
    fs::write(&files[0].source, b"changed after preview")?;
    assert!(install(f.base(), &f.config, &f.pkg, &files, &approved).is_err());
    assert!(!f.root.join("mods").exists());
    let files = f.sample()?;
    f.add(&files)?;
    let update = preview(f.base(), &f.config, &f.pkg, &files)?;
    let target = f.root.join("mods/sample.asi");
    let hidden = f.root.join("mods/sample.asi.off");
    fs::rename(&target, &hidden)?;
    assert!(install(f.base(), &f.config, &f.pkg, &files, &update).is_err());
    assert_eq!(
        preview(f.base(), &f.config, &f.pkg, &files)?.files[0],
        hidden
    );
    fs::write(f.root.join("mods/sample/settings.ini"), b"user settings")?;
    assert!(remove(f.base(), &f.config, &f.pkg.key).is_err());
    assert!(f.add(&files).is_err());
    assert_eq!(fs::read(&hidden)?, b"executable 1");
    assert_eq!(
        fs::read(f.root.join("mods/sample/settings.ini"))?,
        b"user settings"
    );
    Ok(())
}

#[test]
fn refuses_unsafe_members_unrecognized_folders_and_non_mod_payloads() -> Result<()> {
    let mut f = Fixture::new()?;
    for name in [
        "",
        "a/../file.dll",
        "../a.dll",
        r"..\evil.ini",
        "/root.ini",
        "a:stream.ini",
        "NUL.ini",
        "a/COM¹.ini",
        "CONIN$.txt",
        "a. /x.txt",
        "sample.asi.disabled",
        "other/test.dll",
        "xinput1_4.dll",
        "d3d12.dll",
        "winmm.dll",
        "mfgunlocker.dll",
        "nvngx_dlss.dll",
        "setup.exe",
        "readme.lnk",
        "setup.cmd",
        "off.ps1",
        "script.lua",
        "sample/.disabled/token.txt",
    ] {
        let mut items = f.sample()?;
        items.push(f.part(Area::Native, name, b"other")?);
        assert!(
            preview(f.base(), &f.config, &f.pkg, &items).is_err(),
            "Accepted {name}"
        );
    }
    assert!(
        f.add(&[f.part(Area::Native, "info.txt", b"text")?])
            .is_err()
    );
    let mut files = f.sample()?;
    files.push(f.part(Area::Native, "SAMPLE.ASI", b"case collision")?);
    assert!(f.add(&files).is_err());
    assert!(!f.root.join("mods").exists());
    let valid = f.sample()?;
    f.config.paths.game_dir = f.root.clone();
    assert!(f.add(&valid).is_err());
    f.config.paths.game_dir = f.base().join("game");
    fs::write(f.root.join(crate::config::GAME_EXE), [])?;
    assert!(f.add(&valid).is_err());
    assert!(!f.root.join("mods").exists());
    Ok(())
}

#[test]
fn separate_owners_existing_copies_and_edited_links_are_protected() -> Result<()> {
    let mut f = Fixture::new()?;
    let files = f.sample()?;
    fs::create_dir(f.root.join("mods"))?;
    for path in [
        f.root.join("mods/sample.asi"),
        f.root.join("mods/sample.asi.off"),
        f.root.join("mods/sample.asi.disabled"),
        f.config.paths.mods_dir.join("sample.asi"),
    ] {
        fs::write(&path, b"previous")?;
        assert!(f.add(&files).is_err());
        assert_eq!(fs::read(&path)?, b"previous");
        fs::remove_file(path)?;
    }
    f.add(&files)?;
    let original = f.pkg.clone();
    f.pkg.key = "github:2000000000000".into();
    assert!(f.add(&files).is_err());
    f.pkg = original;
    let before = updates::load(f.base())?;
    let mut custom = before.clone();
    let name = f.root.join("mods/sample.asi");
    custom.insert(name, updates::github("other/publisher", "v9")?);
    updates::replace_checked(f.base(), &before, &custom)?;
    f.pkg.version = "2".into();
    f.add(&files)?;
    assert_eq!(updates::load(f.base())?, custom);
    remove(f.base(), &f.config, &f.pkg.key)?;
    assert_eq!(updates::load(f.base())?, custom);
    Ok(())
}

#[test]
fn pending_profile_and_corrupt_ownership_are_never_overwritten() -> Result<()> {
    let f = Fixture::new()?;
    let files = f.sample()?;
    let sidecar = f.base().join("mod-profiles.json");
    let pending=br#"{"active":"Default","saved":{},"pending":{"outgoing":{"native_off":true,"folders":{},"vise":{}},"destinations":[]}}"#;
    fs::write(&sidecar, pending)?;
    assert!(f.add(&files).is_err());
    assert_eq!(fs::read(&sidecar)?, pending);
    fs::remove_file(sidecar)?;
    f.add(&files)?;
    let receipt = book_path(f.base(), &f.root);
    let mut book = Book::read(f.base(), &f.root)?;
    book.packages.get_mut(&f.pkg.key).unwrap().files[0].relative = "../other.dll".into();
    fs::write(&receipt, serde_json::to_vec(&book)?)?;
    assert!(remove(f.base(), &f.config, &f.pkg.key).is_err());
    assert!(installed(f.base(), &f.config).is_err());
    assert_eq!(fs::read(f.root.join("mods/sample.asi"))?, b"executable 1");
    Ok(())
}

#[cfg(unix)]
#[test]
fn linked_destinations_and_sources_are_rejected_before_any_copy() -> Result<()> {
    use std::os::unix::fs::symlink;
    let f = Fixture::new()?;
    let files = f.sample()?;
    let link = f.root.join("mods");
    symlink(&f.config.paths.game_dir, &link)?;
    assert!(f.add(&files).is_err());
    fs::remove_file(link)?;
    let mut changed = files.clone();
    changed[0].source = f.base().join("source-link");
    symlink(&files[0].source, &changed[0].source)?;
    assert!(f.add(&changed).is_err());
    assert_eq!(fs::read_dir(&f.config.paths.game_dir)?.count(), 0);
    Ok(())
}

#[test]
fn explicit_repair_restores_missing_files_parked_and_remove_forgets_missing_members() -> Result<()>
{
    let f = Fixture::new()?;
    let items = f.sample()?;
    f.add(&items)?;
    let binary = f.root.join("mods/sample.asi");
    let parked = f.root.join("mods/sample.asi.disabled");
    let settings = f.root.join("mods/sample/settings.ini");
    fs::remove_file(&binary)?;
    fs::remove_file(&settings)?;
    let plan = preview(f.base(), &f.config, &f.pkg, &items)?;
    assert!(plan.replacing);
    assert_eq!(plan.files, vec![parked.clone(), settings.clone()]);
    install(f.base(), &f.config, &f.pkg, &items, &plan)?;
    assert_eq!(fs::read(&parked)?, b"executable 1");
    assert_eq!(fs::read(&settings)?, b"setting=1");
    assert!(!binary.exists());
    fs::remove_file(&parked)?;
    remove(f.base(), &f.config, &f.pkg.key)?;
    assert!(!settings.exists());
    assert!(updates::load(f.base())?.is_empty() && installed(f.base(), &f.config)?.is_empty());
    Ok(())
}

#[test]
fn missing_script_repairs_to_the_configured_disabled_folder_unless_a_copy_appeared() -> Result<()> {
    let f = Fixture::new()?;
    f.vise()?;
    let files = [f.part(Area::Script, "menu.luau", b"script")?];
    f.add(&files)?;
    let active = f.root.join("custom/scripts/menu.luau");
    let parked = f.root.join("custom/scripts/.disabled/menu.luau");
    fs::remove_file(&active)?;
    let plan = preview(f.base(), &f.config, &f.pkg, &files)?;
    assert_eq!(plan.files, vec![parked.clone()]);
    fs::write(&active, b"local version")?;
    assert!(install(f.base(), &f.config, &f.pkg, &files, &plan).is_err());
    assert!(remove(f.base(), &f.config, &f.pkg.key).is_err());
    assert_eq!(fs::read(&active)?, b"local version");
    fs::remove_file(&active)?;
    f.add(&files)?;
    assert_eq!(fs::read(&parked)?, b"script");
    fs::remove_file(parked)?;
    remove(f.base(), &f.config, &f.pkg.key)?;
    assert!(installed(f.base(), &f.config)?.is_empty());
    Ok(())
}

#[test]
fn case_only_alias_in_extra_folder_cannot_be_shadowed() -> Result<()> {
    let f = Fixture::new()?;
    let extra = f.config.paths.mods_dir.join("SAMPLE.ASI.off");
    fs::write(&extra, b"manual")?;
    assert!(f.add(&f.sample()?).is_err());
    assert!(!f.root.join("mods").exists());
    assert_eq!(fs::read(extra)?, b"manual");
    Ok(())
}
