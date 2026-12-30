//! Three optional, reviewed releases have layouts that a generic archive must
//! never be able to request. The manifest fixes the repository, version, full
//! archive digest, individual member digests and destination of every file.
//! Keep previous records when updating the pins so old receipts still validate.
use super::*;
use std::{
    io::{Read, Seek},
    sync::OnceLock,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Component {
    repo: String,
    version: String,
    archive: String,
    prefix: String,
    // Loader area, source under prefix, relative destination, SHA-256.
    files: Vec<(Area, String, String, String)>,
}

const INVALID: &str = "This component does not match the launcher's approved release.";

fn records() -> &'static [Component] {
    static ALL: OnceLock<Vec<Component>> = OnceLock::new();
    ALL.get_or_init(|| {
        let all: Vec<Component> = serde_json::from_str(include_str!("components.json"))
            .expect("invalid bundled component records");
        #[cfg(test)]
        let all = all
            .into_iter()
            .chain([tests::fixture_component()])
            .collect();
        all
    })
}

pub(super) fn find(package: &Package) -> Result<Option<&'static Component>> {
    let mut reserved = false;
    for item in records() {
        if package.key == crate::marketplace::starter_key(&item.repo) {
            reserved = true;
            if package.repo.as_ref() == Some(&item.repo) && package.version == item.version {
                return Ok(Some(item));
            }
        }
    }
    ensure!(!reserved, INVALID);
    Ok(None)
}

impl Component {
    pub(super) fn matches(&self, i: usize, area: Area, relative: &Path, hash: &str) -> bool {
        self.files.get(i).is_some_and(|(a, _, dest, expected)| {
            *a == area && relative.as_os_str() == Path::new(dest).as_os_str() && hash == expected
        })
    }

    pub(super) fn count(&self) -> usize {
        self.files.len()
    }

    fn unpack(&self, path: &Path, scratch: &Path) -> Result<Vec<Payload>> {
        ensure!(
            check_dir(scratch)? && fs::read_dir(scratch)?.next().is_none(),
            "Choose empty staging space"
        );
        let mut input = fs::File::open(path)?;
        ensure!((1..=256 << 20).contains(&input.metadata()?.len()), INVALID);
        let mut sum = Sha256::new();
        io::copy(&mut input.by_ref().take((256 << 20) + 1), &mut sum)?;
        ensure!(format!("{:x}", sum.finalize()) == self.archive, INVALID);
        input.rewind()?;
        // Only the hash-pinned ZIP can reach this reader. Ignore installers,
        // sample mods, developer tooling and other unlisted content entirely.
        let mut zip = zip::ZipArchive::new(input)?;
        let mut payload = Vec::new();
        let mut total = 0;
        for (i, (area, name, dest, sha256)) in self.files.iter().enumerate() {
            let mut member = zip.by_name(&format!("{}{name}", self.prefix))?;
            let size = member.size();
            ensure!(
                member.is_file() && size <= 256 << 20 && total + size <= 512 << 20,
                INVALID
            );
            let source = scratch.join(format!("{i}.part"));
            let mut out = fs::File::create_new(&source)?;
            ensure!(
                io::copy(&mut member.by_ref().take(size + 1), &mut out)? == size,
                INVALID
            );
            drop(out);
            ensure!(&digest(&source)? == sha256, INVALID);
            if *area == Area::Vise && dest == crate::mods::PROXY {
                crate::mods::verify_proxy(scratch, &source)?;
            }
            total += size;
            payload.push(Payload {
                area: *area,
                relative: dest.into(),
                source,
            });
        }
        Ok(payload)
    }
}

pub(crate) fn stage_component(
    package: &Package,
    path: &Path,
    scratch: &Path,
) -> Result<Option<Vec<Payload>>> {
    find(package)?
        .map(|component| component.unpack(path, scratch))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;

    fn mock_files() -> Vec<(&'static str, Vec<u8>)> {
        let mut adapter = b"MZ...vise_core_bootstrap\0".to_vec();
        adapter.extend(
            "VISE_XINPUT_NO_BOOTSTRAP\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        vec![
            ("profiles/example.json", b"{}".to_vec()),
            ("plugins/vise-test.asi", b"inert plugin".to_vec()),
            ("scripts/lib/helper.luau", b"-- placeholder".to_vec()),
            ("vise_core.dll", b"inert loader".to_vec()),
            ("ViceHook.dll", b"inert compat".to_vec()),
            ("vise.ini", b"[vise]\nenable_luau_watch = true".to_vec()),
            ("xinput1_4.dll", adapter),
        ]
    }

    pub(super) fn fixture_component() -> Component {
        Component {
            repo: "fixture/loader".into(),
            version: "v1".into(),
            archive: "0".repeat(64),
            prefix: String::new(),
            files: mock_files()
                .into_iter()
                .map(|(p, bytes)| {
                    (
                        Area::Vise,
                        p.into(),
                        p.into(),
                        format!("{:x}", Sha256::digest(bytes)),
                    )
                })
                .collect(),
        }
    }

    #[cfg(windows)]
    fn vise() -> Result<(Fixture, Vec<Payload>)> {
        let mut f = Fixture::new()?;
        let c = fixture_component();
        f.pkg = Package {
            key: crate::marketplace::starter_key(&c.repo),
            repo: Some(c.repo),
            title: "Test component".into(),
            version: c.version,
        };
        let payload = mock_files()
            .into_iter()
            .map(|(name, bytes)| f.part(Area::Vise, name, &bytes))
            .collect::<Result<Vec<_>>>()?;
        Ok((f, payload))
    }

    #[cfg(windows)]
    #[test]
    fn inactive_loader_survives_toggles_repair_missing_core_and_removal() -> Result<()> {
        let (f, payload) = vise()?;
        f.add(&payload)?;
        assert!(f.root.join("xinput1_4.dll.off").exists());
        assert!(!f.root.join("xinput1_4.dll").exists());
        crate::mods::set_vise_enabled(&f.config, true)?;
        crate::mods::set_vise_item_enabled(&f.config, "plugin", "vise-test.asi", false)?;
        fs::remove_file(f.root.join("vise_core.dll"))?;
        f.add(&payload)?;
        assert!(f.root.join("vise_core.dll").exists());
        assert!(f.root.join("xinput1_4.dll").exists());
        let plugins = crate::mods::list(&f.config).vise.unwrap().plugins;
        assert!(plugins.len() == 1 && !plugins[0].enabled);
        let conflict = f.root.join("mods/ViceHook.dll");
        fs::write(&conflict, b"other")?;
        assert!(f.add(&payload).is_err());
        assert_eq!(fs::read(&conflict)?, b"other");
        fs::remove_file(conflict)?;
        fs::remove_file(f.root.join("vise_core.dll"))?;
        remove(f.base(), &f.config, &f.pkg.key)?;
        assert!(!f.root.join("xinput1_4.dll").exists());
        assert!(!f.root.join("ViceHook.dll").exists());
        assert!(!has_pending(f.base())?);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn loader_preflights_disabled_folders_and_recovery_uses_only_its_own_pins() -> Result<()> {
        let (f, payload) = vise()?;
        let folder = f.root.join("scripts");
        fs::create_dir(&folder)?;
        fs::write(folder.join(".disabled"), b"manual")?;
        assert!(f.add(&payload).is_err());
        assert!(!has_pending(f.base())? && !f.root.join("vise_core.dll").exists());
        Layout::for_vise_recovery(&f.config)?;
        assert_eq!(fs::read(folder.join(".disabled"))?, b"manual");
        Ok(())
    }

    #[test]
    fn only_complete_pinned_bundles_can_use_the_special_paths() -> Result<()> {
        for c in records() {
            let mut pkg = Package {
                key: crate::marketplace::starter_key(&c.repo),
                title: "Tool".into(),
                version: c.version.clone(),
                repo: Some(c.repo.clone()),
            };
            let f = super::super::tests::Fixture::new()?;
            let root = &f.root;
            let files = c
                .files
                .iter()
                .map(|(area, _, name, sha)| Member {
                    area: *area,
                    relative: name.into(),
                    sha256: sha.clone(),
                    slot: Slot::Active,
                    folder: match area {
                        Area::Vise => root.clone(),
                        Area::Native => root.join("mods"),
                        Area::Plugin => root.join("plugins"),
                        Area::Script => root.join("scripts"),
                    },
                })
                .collect();
            let bundle = Bundle {
                package: pkg.clone(),
                files,
            };
            layout::validate_bundle(&bundle, root)?;
            let mut bad = bundle.clone();
            bad.files.remove(0);
            assert!(layout::validate_bundle(&bad, root).is_err());
            let mut bad = bundle.clone();
            bad.files[0].sha256 = "0".repeat(64);
            assert!(layout::validate_bundle(&bad, root).is_err());
            let mut bad = bundle.clone();
            bad.files[0].relative = "other.dll".into();
            assert!(layout::validate_bundle(&bad, root).is_err());
            pkg.version.push('x');
            assert!(find(&pkg).is_err());
            let path = f.base().join("release.part");
            fs::write(&path, b"wrong package")?;
            let stage = tempfile::tempdir_in(f.base())?;
            assert!(stage_component(&bundle.package, &path, stage.path()).is_err());
            assert_eq!(fs::read_dir(stage.path())?.count(), 0);
        }
        Ok(())
    }
}
