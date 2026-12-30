//! Bind relative package members to verified loader folders. Paths from the
//! archive, a receipt or a pending operation are never used as an authority.
use super::*;
use std::io::Read;

const ENTRY_LIMIT: u64 = 16 * 1024 * 1024 * 1024;

pub(crate) fn allowed_sidecar(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "ini"
            | "json"
            | "toml"
            | "cfg"
            | "xml"
            | "txt"
            | "yml"
            | "yaml"
            | "dat"
            | "bin"
            | "meta"
            | "lang"
            | "csv"
            | "loc"
            | "po"
            | "mo"
            | "strings"
            | "png"
            | "jpg"
            | "jpeg"
            | "bmp"
            | "webp"
            | "dds"
            | "ico"
            | "gif"
            | "tga"
            | "wav"
            | "ogg"
            | "mp3"
            | "wem"
            | "flac"
            | "mp4"
            | "webm"
            | "ttf"
            | "otf"
            | "font"
            | "atlas"
    )
}

pub(crate) fn reserved_binary(name: &str) -> bool {
    if runtime_file(name) {
        return true;
    }
    let name = name.to_ascii_lowercase();
    let Some(stem) = name.strip_suffix(".dll") else {
        return false;
    };
    matches!(
        stem,
        "version"
            | "winmm"
            | "dinput"
            | "dinput8"
            | "dxgi"
            | "dbghelp"
            | "dbgcore"
            | "opengl32"
            | "dsound"
            | "hid"
            | "winhttp"
            | "wininet"
            | "ws2_32"
            | "advapi32"
            | "gdi32"
            | "shell32"
            | "dxcore"
            | "dxcompiler"
            | "dxil"
            | "optiscaler"
            | "vodka"
            | "vodka-launcher"
            | "vicehook"
            | "tequila"
            | "tequila_native"
    ) || [
        "d3d",
        "xinput",
        "steam_api",
        "crypt",
        "msvcp",
        "vcruntime",
        "api-ms-win-",
    ]
    .iter()
    .any(|prefix| stem.starts_with(prefix))
}

pub(super) fn folded(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/").to_lowercase()
}

fn within(p: &Path, root: &Path) -> bool {
    root.is_absolute() && Path::new(&folded(p)).starts_with(folded(root))
}

pub(super) fn digest(path: &Path) -> Result<String> {
    ensure!(
        check_dir(path.parent().context("Invalid file location")?)?,
        "Missing file folder"
    );
    let info = metadata(path)?.with_context(|| format!("Missing {}", path.display()))?;
    ensure!(
        info.is_file() && info.len() <= ENTRY_LIMIT,
        "Invalid mod file"
    );
    let mut file = fs::File::open(path)?.take(info.len() + 1);
    let mut buf = [0u8; 32768];
    let mut hash = Sha256::new();
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        total += n as u64;
    }
    ensure!(total == info.len(), "Mod file changed during verification");
    Ok(format!("{:x}", hash.finalize()))
}

fn valid_path(area: Area, path: &Path, pinned: bool) -> Result<()> {
    let text = path.to_str().context("Invalid package name")?;
    let pieces: Vec<_> = text.split(['/', '\\']).collect();
    ensure!(
        !text.is_empty()
            && text.len() <= 1024
            && pieces.len() <= 32
            && pieces.len() == path.components().count()
            && path.is_relative()
            && pieces.iter().all(|p| safe_name(p)
                && !p.starts_with('.')
                && !p.contains('~')
                && !runtime_folder(p)
                && !p.eq_ignore_ascii_case("disabled")),
        "Unsafe mod path"
    );
    // A pinned member has already matched its exact area, name and digest.
    // Ordinary archives cannot provide a proxy, VISE core or Phone Kit helper.
    ensure!(area != Area::Vise || pinned, "Reserved loader destination");
    if pinned {
        return Ok(());
    }
    if allowed_sidecar(path) {
        if pieces.len() > 1 {
            let (name, _) = crate::mods::loaded_name(pieces[0]);
            ensure!(
                crate::mods::native_kind(name).is_none() && !crate::mods::ext_is(name, "luau"),
                "A mod folder cannot occupy a loader file or its disabled name"
            );
        }
        return Ok(());
    }
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    ensure!(
        pieces.len() == 1
            && !reserved_binary(text)
            && match area {
                Area::Native => matches!(ext.as_str(), "dll" | "asi"),
                Area::Plugin => ext == "asi",
                Area::Script => ext == "luau",
                Area::Vise => false,
            },
        "Unsupported mod file {}",
        path.display()
    );
    Ok(())
}

pub(super) fn validate_bundle(b: &Bundle, root: &Path) -> Result<()> {
    b.package.validate()?;
    let component = components::find(&b.package)?;
    ensure!(
        component.is_none_or(|c| c.count() == b.files.len()),
        "Incomplete component record"
    );
    ensure!(
        !b.files.is_empty() && b.files.len() <= MAX_FILES,
        "Invalid mod file count"
    );
    let mut seen = BTreeSet::new();
    let mut entries = BTreeSet::new();
    for (i, member) in b.files.iter().enumerate() {
        ensure!(
            component.is_none_or(|c| c.matches(i, member.area, &member.relative, &member.sha256)),
            "Unrecognized component member"
        );
        valid_path(member.area, &member.relative, component.is_some())?;
        ensure!(
            member.folder.starts_with(root)
                && (member.area == Area::Vise) == (member.folder == root)
                && (member.area != Area::Native || member.folder == root.join("mods")),
            "Invalid mod root"
        );
        ensure!(
            member.sha256.len() == 64 && member.sha256.bytes().all(|c| c.is_ascii_hexdigit()),
            "Invalid mod checksum"
        );
        ensure!(seen.insert(folded(&member.logical())), "Duplicate mod file");
        ensure!(
            (member.entry() || matches!(member.slot, Slot::Active | Slot::Missing))
                && (!(member.area == Area::Native || member.adapter())
                    || member.slot != Slot::Parked),
            "Invalid inactive file location"
        );
        if member.entry() {
            ensure!(
                entries.insert(folded(&member.relative)),
                "Duplicate loader entry"
            );
        }
    }
    for area in [Area::Native, Area::Plugin, Area::Script] {
        let mut members = b.files.iter().filter(|m| m.area == area).peekable();
        ensure!(
            members.peek().is_none() || members.any(Member::entry),
            "A mod folder needs a loadable entry"
        );
    }
    Ok(())
}

pub(super) struct Layout {
    pub(super) root: PathBuf,
    supports_vise: bool,
    native: PathBuf,
    // Include disabled copies and shadows in the same lookup as the launcher.
    loaded: BTreeMap<String, Vec<PathBuf>>,
    vise: Option<super::super::ViseConfig>,
    blocked: Vec<PathBuf>,
}

impl Layout {
    pub(super) fn read(config: &Config, fixed_vise: bool) -> Result<Self> {
        Self::load(config, fixed_vise, false)
    }

    pub(super) fn for_vise_recovery(config: &Config) -> Result<Self> {
        Self::load(config, true, true)
    }

    fn load(config: &Config, fixed_vise: bool, recovering: bool) -> Result<Self> {
        let root = runner(config)?.to_path_buf();
        ensure!(
            metadata(&root.join(crate::config::GAME_EXE))?.is_none(),
            "Choose a runner folder outside the game folder"
        );
        let paths = &config.paths;
        let mut blocked = vec![
            paths.game_dir.clone(),
            paths.data_dir.clone(),
            paths.cache_dir.clone(),
            paths.shader_replace.clone(),
        ];
        for var in [
            "SystemRoot",
            "WINDIR",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramW6432",
            "ProgramData",
        ] {
            if let Some(dir) = std::env::var_os(var) {
                blocked.push(dir.into());
            }
        }
        let native = root.join("mods");
        let extra = if recovering {
            None
        } else {
            extra_dir(config)?.filter(|p| folded(p) != folded(&native))
        };
        ensure!(
            !(extra.is_some()
                && std::env::var("LARP_MODS_DIR_ONLY").is_ok_and(|s| s.trim() == "1")),
            "The extra mods folder is currently exclusive"
        );
        let vise = if recovering {
            None
        } else {
            vise_root(config)?.map(vise_config).transpose()?
        };
        let mut loaded = BTreeMap::<String, Vec<PathBuf>>::new();
        let mut collect = |dir: &Path, ext: Option<&str>| -> Result<()> {
            for item in super::super::scan(dir, ext)? {
                loaded
                    .entry(item.name.to_lowercase())
                    .or_default()
                    .push(item.path);
            }
            Ok(())
        };
        if !recovering {
            collect(&native, None)?;
            if let Some(dir) = extra.as_deref() {
                collect(dir, None)?;
            }
            if fixed_vise {
                // Preflight both folders before installing the core. Also find
                // the remaining plugins if the core itself needs repair.
                collect(&root.join("plugins"), Some("asi"))?;
                collect(&root.join("scripts"), Some("luau"))?;
            } else if let Some(v) = vise.as_ref() {
                collect(&v.plugins, Some("asi"))?;
                collect(&v.scripts, Some("luau"))?;
            }
        }
        let out = Self {
            supports_vise: cfg!(windows)
                && paths.larp_exe.file_name().is_some_and(|n| {
                    n.eq_ignore_ascii_case("vodka.exe") || n.eq_ignore_ascii_case("larp.exe")
                }),
            root,
            native,
            loaded,
            vise,
            blocked,
        };
        out.folder(Area::Native)?;
        Ok(out)
    }

    fn folder(&self, area: Area) -> Result<&Path> {
        let folder = match area {
            Area::Vise => {
                ensure!(
                    self.supports_vise,
                    "Choose the Windows VODKA core to install VISE."
                );
                return Ok(&self.root);
            }
            Area::Native => &self.native,
            Area::Plugin | Area::Script => {
                let vise = self
                    .vise
                    .as_ref()
                    .context("This mod needs VISE installed first")?;
                if area == Area::Plugin {
                    &vise.plugins
                } else {
                    &vise.scripts
                }
            }
        };
        check_dir(folder)?;
        ensure!(
            !self
                .blocked
                .iter()
                .any(|b| within(folder, b) || within(b, folder)),
            "Choose a mod folder outside the game, data, cache, or system folders"
        );
        if let Some(vise) = &self.vise {
            for (kind, other) in [
                (Area::Native, &self.native),
                (Area::Plugin, &vise.plugins),
                (Area::Script, &vise.scripts),
            ] {
                if area != kind {
                    ensure!(
                        !within(folder, other) && !within(other, folder),
                        "Overlapping mod loader folders"
                    );
                }
            }
        }
        Ok(folder)
    }

    // Rebind to the live loader settings on updates and every recovery.
    pub(super) fn validate(&self, b: &Bundle) -> Result<()> {
        validate_bundle(b, &self.root)?;
        if b.files
            .iter()
            .any(|m| matches!(m.area, Area::Plugin | Area::Script))
        {
            proxy(&self.root)?;
        }
        for file in &b.files {
            ensure!(
                self.folder(file.area)? == file.folder,
                "Restore the previous mod folder settings first"
            );
            if file.area == Area::Vise {
                let path = file.path();
                ensure!(
                    !self
                        .blocked
                        .iter()
                        .any(|p| within(&path, p) || within(p, &path)),
                    "A VISE file overlaps a reserved folder"
                );
            }
            check_dir(file.path().parent().context("Missing package folder")?)?;
        }
        Ok(())
    }

    fn position(&self, file: &Member) -> Result<Slot> {
        let mut parked = file.clone();
        parked.slot = slot_on_disk(file)?.unwrap_or(Slot::Missing);
        if file.entry() && !file.adapter() {
            let name = file.relative.file_name().context("Invalid entry")?;
            let paths = self
                .loaded
                .get(&folded(Path::new(name)))
                .map(Vec::as_slice)
                .unwrap_or_default();
            let matches = if parked.slot == Slot::Missing {
                paths.is_empty()
            } else {
                paths.len() == 1 && paths[0] == parked.path()
            };
            ensure!(
                matches,
                "A second or ambiguous copy of {} exists in a mod folder",
                file.relative.display()
            );
        }
        Ok(parked.slot)
    }

    pub(super) fn verify_slots(&self, b: &Bundle) -> Result<()> {
        self.validate(b)?;
        if b.files
            .iter()
            .any(|f| f.adapter() && f.slot != Slot::Missing)
        {
            proxy(&self.root)?;
        }
        for file in &b.files {
            ensure!(
                self.position(file)? == file.slot,
                "Mod status changed before installation"
            );
        }
        Ok(())
    }

    pub(super) fn locate(&self, b: &mut Bundle) -> Result<()> {
        self.validate(b)?;
        for file in &mut b.files {
            file.slot = self.position(file)?;
            if file.slot != Slot::Missing {
                ensure!(
                    digest(&file.path())? == file.sha256,
                    "The file {} was edited outside Browse Mods. It was left alone.",
                    file.relative.display()
                );
            }
        }
        Ok(())
    }

    pub(super) fn incoming(
        &self,
        pkg: &Package,
        payload: &[Payload],
        old: Option<&Bundle>,
    ) -> Result<Bundle> {
        ensure!(
            !payload.is_empty() && payload.len() <= MAX_FILES,
            "Invalid mod file count"
        );
        let mut b = Bundle {
            package: pkg.clone(),
            files: Vec::with_capacity(payload.len()),
        };
        let previous: BTreeMap<_, _> = old
            .into_iter()
            .flat_map(|x| x.files.iter())
            .map(|m| (folded(&m.logical()), m))
            .collect();
        let disabled = old.is_some_and(|b| {
            b.files
                .iter()
                .filter(|m| m.entry())
                .all(|m| m.slot != Slot::Active)
        });
        let component = components::find(pkg)?;
        ensure!(
            component.is_none_or(|c| c.count() == payload.len()),
            "Incomplete component"
        );
        if component.is_some() {
            if payload.iter().any(|p| p.area == Area::Vise) {
                ensure!(
                    (self.vise.is_none() || old.is_some())
                        && !self.loaded.contains_key("vicehook.dll"),
                    "An existing loader is present. Keep it or remove it with its original manager."
                );
                for name in [
                    ".vise-install-manifest.json",
                    ".vise-stage-manifest.json",
                    ".vise-manage-manifest.json",
                ] {
                    ensure!(
                        metadata(&self.root.join(name))?.is_none(),
                        "An existing VISE installation is present."
                    );
                }
            } else if payload.iter().any(|p| p.area == Area::Native) {
                ensure!(
                    self.vise.is_none() && metadata(&self.root.join("ViceHook.dll"))?.is_none(),
                    "An existing loader is present. Choose a single ViceHook provider."
                );
            }
        }
        // A standalone ViceHook loads ASIs beside itself. The VISE bundle
        // includes a compatibility DLL and reads the configured plugins_dir.
        // Re-evaluate at confirmation so a changed loader invalidates review.
        let hook_area = if crate::marketplace::needs_vicehook(&pkg.key) {
            let native = self.loaded.get("vicehook.dll");
            let bundled = metadata(&self.root.join("ViceHook.dll"))?.is_some_and(|m| m.is_file());
            if self.vise.is_some() {
                ensure!(
                    native.is_none() && bundled,
                    "Check VISE's ViceHook support. Only one ViceHook provider may be installed."
                );
                Some(Area::Plugin)
            } else {
                ensure!(
                    !bundled
                        && native.is_some_and(|paths| paths.len() == 1
                            && paths[0]
                                .parent()
                                .is_some_and(|p| folded(p) == folded(&self.native))),
                    "Install ViceHook in the default mods folder, or use VISE with ViceHook support."
                );
                Some(Area::Native)
            }
        } else {
            None
        };
        for (i, part) in payload.iter().enumerate() {
            let sha256 = digest(&part.source)?;
            ensure!(
                component.is_none_or(|c| c.matches(i, part.area, &part.relative, &sha256)),
                "Component file changed after download"
            );
            let area = hook_area.unwrap_or(part.area);
            valid_path(area, &part.relative, component.is_some())?;
            let mut member = Member {
                area,
                folder: self.folder(area)?.to_path_buf(),
                relative: part.relative.clone(),
                sha256,
                slot: Slot::Active,
            };
            if member.entry() {
                ensure!(
                    metadata(&part.source)?.is_some_and(|m| m.len() > 0),
                    "Empty mod entry"
                );
            }
            if let Some(existing) = previous.get(&folded(&member.logical())) {
                ensure!(
                    member.logical() == existing.logical() && member.area == existing.area,
                    "Ambiguous change in mod file name"
                );
                // A user deleting an entry outside the launcher may have been
                // turning it off. Repair the file without undoing that choice.
                member.slot = match (existing.slot, member.entry(), member.area) {
                    (Slot::Missing, true, Area::Vise) if member.adapter() => Slot::Off,
                    (Slot::Missing, false, _) => Slot::Active,
                    (Slot::Missing, true, Area::Native) => Slot::Disabled,
                    (Slot::Missing, true, _) => Slot::Parked,
                    (slot, _, _) => slot,
                };
            } else {
                ensure!(
                    self.position(&member)? == Slot::Missing,
                    "{} already exists. No files were replaced.",
                    member.logical().display()
                );
                if member.adapter() {
                    // VISE is an independent loader. Only its existing switch
                    // in Installed may activate it after a first installation.
                    member.slot = Slot::Off;
                } else if disabled && member.entry() {
                    member.slot = if member.area == Area::Native {
                        Slot::Disabled
                    } else {
                        Slot::Parked
                    };
                }
            }
            b.files.push(member);
        }
        self.validate(&b)?;
        Ok(b)
    }
}

fn slot_on_disk(file: &Member) -> Result<Option<Slot>> {
    let mut candidate = file.clone();
    let mut found = None;
    for slot in [Slot::Active, Slot::Off, Slot::Disabled, Slot::Parked] {
        if slot == Slot::Parked && (file.area == Area::Native || file.adapter()) {
            continue;
        }
        candidate.slot = slot;
        let path = candidate.path();
        if check_dir(path.parent().context("Invalid mod destination")?)?
            && let Some(meta) = metadata(&path)?
        {
            ensure!(
                meta.is_file() && found.is_none() && (slot == Slot::Active || file.entry()),
                "Conflicting copies of {}",
                file.relative.display()
            );
            found = Some(slot);
        }
    }
    Ok(found)
}
