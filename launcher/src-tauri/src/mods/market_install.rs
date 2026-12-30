//! Marketplace ownership is scoped to one runner. A package owns logical files,
//! not the positions a profile happens to have moved them to. Only the live
//! runner, loader settings and fresh file checks can authorize an operation.
use super::{
    check_dir, create_dir, extra_dir, metadata, move_file, profiles, proxy, read_optional, runner,
    runtime_file, runtime_folder, safe_name, updates, vise_config, vise_root,
};
use crate::{config::Config, settings};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

mod components;
mod layout;
mod transaction;
pub(crate) use components::stage_component;
use layout::{Layout, digest, folded};
pub(crate) use layout::{allowed_sidecar, reserved_binary};

const MANIFEST_LIMIT: u64 = 16 * 1024 * 1024;
const MAX_FILES: usize = 20_000;
const PENDING: &str = "marketplace-pending.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Area {
    Native,
    Plugin,
    Script,
    // Only a complete, hash-pinned VISE package can use this area.
    Vise,
}

#[derive(Debug, Clone)]
pub(crate) struct Payload {
    pub area: Area,
    pub relative: PathBuf,
    pub source: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Package {
    pub key: String,
    pub title: String,
    pub version: String,
    pub repo: Option<String>,
}

impl Package {
    fn validate(&self) -> Result<()> {
        ensure!(
            (16..=128).contains(&self.key.len())
                && self
                    .key
                    .bytes()
                    .all(|c| { c.is_ascii_alphanumeric() || matches!(c, b'-' | b':' | b'.') })
                && self.key.bytes().any(|c| c.is_ascii_alphanumeric()),
            "Invalid mod identifier"
        );
        ensure!(
            !self.title.trim().is_empty()
                && self.title.len() <= 1024
                && self.version.len() <= 255
                && !self
                    .title
                    .chars()
                    .chain(self.version.chars())
                    .any(char::is_control),
            "Invalid mod title or version"
        );
        if let Some(repo) = &self.repo {
            updates::github(repo, &self.version)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Slot {
    Active,
    Disabled,
    Off,
    Parked,
    // Used for the pre-image of an explicitly requested repair or removal.
    Missing,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Member {
    area: Area,
    folder: PathBuf,
    relative: PathBuf,
    sha256: String,
    slot: Slot,
}

impl Member {
    fn logical(&self) -> PathBuf {
        self.folder.join(&self.relative)
    }

    fn path(&self) -> PathBuf {
        match self.slot {
            Slot::Active | Slot::Missing => self.logical(),
            Slot::Parked => {
                let path = self.logical();
                path.with_file_name(".disabled")
                    .join(path.file_name().expect("validated file"))
            }
            Slot::Off | Slot::Disabled => {
                let mut file = self.logical().into_os_string();
                file.push(if self.slot == Slot::Off {
                    ".off"
                } else {
                    ".disabled"
                });
                file.into()
            }
        }
    }

    fn entry(&self) -> bool {
        let name = self.relative.to_str().unwrap_or_default();
        if self.area == Area::Vise {
            return self.adapter() || (name.starts_with("plugins/") && super::ext_is(name, "asi"));
        }
        super::native_kind(name).is_some() || super::ext_is(name, "luau")
    }

    fn adapter(&self) -> bool {
        self.area == Area::Vise && self.relative == Path::new(super::PROXY)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Bundle {
    package: Package,
    files: Vec<Member>,
}

impl Bundle {
    fn contains_vise(&self) -> bool {
        self.files.iter().any(Member::adapter)
    }

    fn provides_vicehook(&self) -> bool {
        self.files
            .iter()
            .any(|m| m.relative.as_os_str().eq_ignore_ascii_case("vicehook.dll"))
    }

    fn origins(&self) -> Result<updates::Registry> {
        let Some(repo) = &self.package.repo else {
            return Ok(BTreeMap::new());
        };
        let source = updates::github(repo, &self.package.version)?;
        Ok(self
            .files
            .iter()
            .filter(|m| m.entry())
            .map(|m| (m.logical(), source.clone()))
            .collect())
    }

    // Parking is a live profile choice. Never authorize a move from an old slot.
    fn logical(&self) -> Self {
        let mut bundle = self.clone();
        for member in &mut bundle.files {
            member.slot = Slot::Active;
        }
        bundle
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Book {
    schema: u8,
    generation: String,
    runner: PathBuf,
    packages: BTreeMap<String, Bundle>,
}

fn book_path(base: &Path, root: &Path) -> PathBuf {
    let key = Sha256::digest(folded(root).as_bytes());
    base.join(format!("marketplace-{key:x}.json"))
}

impl Book {
    fn read(base: &Path, root: &Path) -> Result<Self> {
        ensure!(check_dir(base)?, "The launcher folder is unavailable");
        let Some(json) = read_optional(&book_path(base, root), MANIFEST_LIMIT)? else {
            return Ok(Self {
                schema: 1,
                generation: String::new(),
                runner: root.to_owned(),
                packages: BTreeMap::new(),
            });
        };
        let book: Self = serde_json::from_slice(&json).context("Unreadable installed mod list")?;
        ensure!(
            book.schema == 1 && book.runner == root,
            "Wrong runner or mod list format"
        );
        let mut seen = BTreeSet::new();
        for (key, bundle) in &book.packages {
            ensure!(
                key == &bundle.package.key,
                "Inconsistent installed mod list"
            );
            layout::validate_bundle(bundle, root)?;
            for file in &bundle.files {
                ensure!(
                    file.slot == Slot::Active && seen.insert(folded(&file.logical())),
                    "Conflicting ownership in installed mod list"
                );
            }
        }
        Ok(book)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Change {
    root: PathBuf,
    profile: String,
    generation: String,
    before: Option<Bundle>,
    after: Option<Bundle>,
    /// Only the logical keys we will actually change, never an entire registry.
    links: BTreeSet<PathBuf>,
}

impl Change {
    fn key(&self) -> Result<&str> {
        let b = self
            .before
            .as_ref()
            .or(self.after.as_ref())
            .context("Empty mod transaction")?;
        Ok(&b.package.key)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    pub files: Vec<PathBuf>,
    pub replacing: bool,
    change: Change,
}

pub(crate) fn has_pending(base: &Path) -> Result<bool> {
    Ok(metadata(&base.join(PENDING))?.is_some())
}

pub(crate) fn installed(base: &Path, config: &Config) -> Result<Vec<Package>> {
    if config.paths.larp_exe.as_os_str().is_empty() {
        return Ok(Vec::new());
    }
    let book = Book::read(base, runner(config)?)?;
    Ok(book.packages.into_values().map(|b| b.package).collect())
}

fn prepare(
    base: &Path,
    config: &Config,
    key: &str,
    incoming: Option<(&Package, &[Payload])>,
) -> Result<(Plan, Book)> {
    ensure!(
        !has_pending(base)?,
        "Recover the interrupted mod installation first"
    );
    let profile = profiles::summary(base)?;
    ensure!(
        !profile.pending,
        "Restore the interrupted mod profile first"
    );
    let book = Book::read(base, runner(config)?)?;
    let mut before = book.packages.get(key).cloned();
    let fixed_vise = before.as_ref().is_some_and(Bundle::contains_vise)
        || incoming.is_some_and(|(_, files)| files.iter().any(|f| f.area == Area::Vise));
    let layout = Layout::read(config, fixed_vise)?;
    if let Some(old) = &mut before {
        layout.locate(old)?;
    }
    let after = if let Some((pkg, files)) = incoming {
        pkg.validate()?;
        let new = layout.incoming(pkg, files, before.as_ref())?;
        let wanted: BTreeSet<_> = new.files.iter().map(|m| folded(&m.logical())).collect();
        for other in book.packages.values().filter(|b| b.package.key != key) {
            ensure!(
                !(new.provides_vicehook() && other.provides_vicehook()),
                "Another managed package already provides ViceHook."
            );
            ensure!(
                !other
                    .files
                    .iter()
                    .any(|m| wanted.contains(&folded(&m.logical()))),
                "A destination belongs to {}",
                other.package.title
            );
        }
        Some(new)
    } else {
        ensure!(
            before.is_some(),
            "This mod was not installed by Browse Mods"
        );
        if before
            .iter()
            .flat_map(|bundle| &bundle.files)
            .any(Member::adapter)
        {
            ensure!(
                !book.packages.values().any(|b| b
                    .files
                    .iter()
                    .any(|m| matches!(m.area, Area::Plugin | Area::Script))),
                "Remove catalog plugins and scripts that use VISE first."
            );
        }
        if before.as_ref().is_some_and(Bundle::provides_vicehook) {
            ensure!(
                !book
                    .packages
                    .keys()
                    .any(|id| crate::marketplace::needs_vicehook(id)),
                "Remove catalog mods that require ViceHook first."
            );
        }
        None
    };
    let mut change = Change {
        root: layout.root,
        profile: profile.active,
        generation: book.generation.clone(),
        before,
        after,
        links: BTreeSet::new(),
    };
    change.links = transaction::changed_links(base, &change)?;
    let files = change
        .after
        .iter()
        .flat_map(|b| b.files.iter().map(Member::path))
        .collect();
    Ok((
        Plan {
            files,
            replacing: change.before.is_some(),
            change,
        },
        book,
    ))
}

pub(crate) fn preview(
    base: &Path,
    config: &Config,
    pkg: &Package,
    payload: &[Payload],
) -> Result<Plan> {
    Ok(prepare(base, config, &pkg.key, Some((pkg, payload)))?.0)
}

pub(crate) fn install(
    base: &Path,
    config: &Config,
    pkg: &Package,
    payload: &[Payload],
    expected: &Plan,
) -> Result<()> {
    // A second launcher can point to the same core. Share the runner's
    // installation lock during mutations, never while browsing or downloading.
    let _held = crate::instance::lock_install(runner(config)?)?;
    let (plan, book) = prepare(base, config, &pkg.key, Some((pkg, payload)))?;
    ensure!(
        &plan == expected,
        "Mod files, links or profile changed. Review the installation again."
    );
    transaction::commit(base, config, plan.change, book, payload)
}

pub(crate) fn remove(base: &Path, config: &Config, key: &str) -> Result<()> {
    let _held = crate::instance::lock_install(runner(config)?)?;
    let (plan, book) = prepare(base, config, key, None)?;
    transaction::commit(base, config, plan.change, book, &[])
}

pub(crate) fn recover(base: &Path, config: &Config) -> Result<()> {
    let _held = crate::instance::lock_install(runner(config)?)?;
    transaction::recover(base, config)
}

#[cfg(test)]
mod tests;
