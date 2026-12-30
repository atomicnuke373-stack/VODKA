//! Prepare a mod in a new private staging folder. Archive path names remain
//! metadata. Only the transaction in market_install can touch a loader folder.
//! Routing follows Tequila's marketplace and named VISE export convention
//! (Ememas07/tequila at e515ed9000f29352804044d8583a8ad1d75786b0, GPL-3.0).

use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

use super::market_install::{Area, Payload, allowed_sidecar, reserved_binary};
use anyhow::{Context, Result, bail, ensure};

mod archive;
mod pe;
#[cfg(test)]
mod tests;

const MAX_FILE: u64 = 256 * 1024 * 1024;
const MAX_EXPANDED: u64 = 512 * 1024 * 1024;
const MAX_FILES: usize = 2048;

#[derive(Debug)]
struct Staged {
    name: String,
    source: PathBuf,
}

// Apply both Windows and native rules, even when testing on a different OS.
fn valid_part(part: &str) -> bool {
    super::safe_name(part)
        && part.len() <= 200
        && !part.contains(['\u{fffd}', '\u{200e}', '\u{200f}'])
        && !part.contains(['\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}'])
        && !part.contains(['\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'])
        && !part
            .as_bytes()
            .windows(2)
            .any(|w| w[0] == b'~' && w[1].is_ascii_digit())
}

fn safe_path(name: &str) -> Result<String> {
    let name = name.replace('\\', "/");
    ensure!(
        name.len() <= 512 && name.split('/').count() <= 16 && name.split('/').all(valid_part),
        "Unsafe mod path. Choose an archive with ordinary relative file names."
    );
    for part in name.split('/').rev().skip(1) {
        ensure!(
            !super::runtime_folder(part)
                && !matches!(
                    part.to_ascii_lowercase().as_str(),
                    ".disabled"
                        | "disabled"
                        | ".removed"
                        | ".git"
                        | "modlibrary"
                        | "packages"
                        | "optiscaler"
                        | "optiscaler-runtime"
                        | "dlss-nr-compat"
                        | "dlssg-to-xefg"
                ),
            "The package includes a reserved folder."
        );
    }
    Ok(name)
}

fn leaf(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

fn is_entry(name: &str) -> bool {
    super::native_kind(name).is_some() || super::ext_is(name, "luau")
}

fn keep(name: &str) -> Result<bool> {
    let file = leaf(name);
    if name.starts_with("__MACOSX/") || file.starts_with("._") {
        return Ok(false);
    }
    if is_entry(file) {
        ensure!(
            !reserved_binary(file),
            "This package includes a protected runtime or proxy."
        );
        return Ok(true);
    }
    let lower = file.to_ascii_lowercase();
    let (stem, ext) = lower.rsplit_once('.').unwrap_or((&lower, ""));
    if matches!(
        ext,
        "md" | "rst" | "pdf" | "pdb" | "sha256" | "sha512" | "sha1" | "sig"
    ) || matches!(
        lower.as_str(),
        ".ds_store" | "thumbs.db" | ".gitignore" | "desktop.ini"
    ) || (matches!(ext, "" | "txt")
        && [
            "readme",
            "license",
            "licence",
            "copying",
            "notice",
            "changelog",
            "credits",
            "instructions",
            "install",
            "sha256sums",
            "checksums",
            "third_party_notices",
        ]
        .iter()
        .any(|prefix| stem.starts_with(prefix)))
    {
        return Ok(false);
    }
    ensure!(
        allowed_sidecar(Path::new(file)),
        "Unsupported file {file}. Choose a mod package without installers, nested archives or unrelated programs."
    );
    Ok(true)
}

fn stage(
    scratch: &Path,
    name: String,
    ordinal: usize,
    size: u64,
    input: impl Read,
) -> Result<Staged> {
    ensure!(size <= MAX_FILE, "One file exceeds the mod size limit.");
    let source = scratch.join(format!("item-{ordinal}.part"));
    let mut output = File::create_new(&source).context("Creating the private mod staging file")?;
    // Require the end of the stream, including the ZIP reader's CRC check.
    let copied = io::copy(&mut input.take(size + 1), &mut output)?;
    ensure!(copied == size, "The mod file has the wrong expanded size.");
    Ok(Staged { name, source })
}

pub(crate) fn unpack(
    path: &Path,
    name: &str,
    scratch: &Path,
    hint: Option<Area>,
) -> Result<Vec<Payload>> {
    ensure!(
        valid_part(name),
        "Choose a release asset with a valid file name."
    );
    ensure!(
        super::check_dir(scratch)? && fs::read_dir(scratch)?.next().is_none(),
        "Mod staging requires an empty private folder."
    );
    let meta = super::metadata(path)?.context("The downloaded mod is missing.")?;
    ensure!(
        meta.is_file() && (1..=MAX_FILE).contains(&meta.len()),
        "Empty or oversized mod download."
    );
    let input = File::open(path)?;
    let files = if super::ext_is(name, "zip") {
        archive::unzip(input, scratch)?
    } else {
        ensure!(
            is_entry(name) && keep(name)?,
            "Choose a ZIP, DLL, ASI or Luau release asset."
        );
        vec![stage(scratch, name.to_owned(), 0, meta.len(), input)?]
    };
    arrange(files, hint)
}

fn folder(part: &str) -> Option<Area> {
    match part.to_ascii_lowercase().as_str() {
        "mods" => Some(Area::Native),
        "plugins" => Some(Area::Plugin),
        "scripts" => Some(Area::Script),
        _ => None,
    }
}

fn classify(item: &Staged, explicit: Option<Area>, hint: Option<Area>) -> Result<Area> {
    let file = leaf(&item.name);
    let target = explicit.or(hint);
    if super::ext_is(file, "luau") {
        ensure!(
            target.is_none_or(|a| a == Area::Script),
            "A Luau script is in the wrong folder."
        );
        ensure!(
            fs::metadata(&item.source)?.len() <= 16 * 1024 * 1024,
            "Oversized Luau script."
        );
        let source = fs::read(&item.source)?;
        ensure!(
            !source.is_empty() && !source.contains(&0) && std::str::from_utf8(&source).is_ok(),
            "Expected a plain UTF-8 Luau script."
        );
        return Ok(Area::Script);
    }
    let vise = pe::inspect(&item.source).with_context(|| format!("Checking the x64 mod {file}"))?;
    if super::ext_is(file, "dll") {
        ensure!(
            !vise && target.is_none_or(|a| a == Area::Native),
            "A DLL cannot go in a VISE folder."
        );
        return Ok(Area::Native);
    }
    ensure!(
        target != Some(Area::Script),
        "An ASI cannot go in a scripts folder."
    );
    Ok(if vise || target == Some(Area::Plugin) {
        Area::Plugin
    } else {
        Area::Native
    })
}

struct Owner {
    stem: String,
    folder: Option<Area>,
    area: Area,
}

fn stem(file: &str) -> String {
    file.rsplit_once('.')
        .map_or(file, |(s, _)| s)
        .to_uppercase()
}

fn sidecar(owners: &[Owner], anchor: Option<Area>, relative: &str) -> Result<Area> {
    let first = relative.split('/').next().unwrap_or(relative);
    let key = stem(first);
    let directory = first.to_uppercase();
    // A specific .ini or asset tree follows its module, including an ASI
    // redirected by its export. Generic data needs a single destination.
    let candidates = |owner: &&Owner| anchor.is_none() || anchor == owner.folder;
    for specific in [true, false] {
        let mut found = owners
            .iter()
            .filter(candidates)
            .filter(|o| !specific || o.stem == key || o.stem == directory);
        if let Some(owner) = found.next() {
            ensure!(
                found.all(|o| o.area == owner.area),
                "The package has no unambiguous destination for {relative}."
            );
            return Ok(owner.area);
        }
    }
    bail!("A support file targets a folder with no matching mod.")
}

fn arrange(files: Vec<Staged>, hint: Option<Area>) -> Result<Vec<Payload>> {
    let mut root: Option<Vec<String>> = None;
    let mut owners = Vec::new();
    let mut primary = Vec::new();
    for entry in &files {
        if !is_entry(leaf(&entry.name)) {
            primary.push(None);
            continue;
        }
        let mut parents: Vec<_> = entry.name.split('/').map(str::to_uppercase).collect();
        parents.pop();
        let explicit = parents.last().and_then(|name| folder(name));
        if explicit.is_some() {
            parents.pop();
        }
        ensure!(
            parents.iter().all(|name| folder(name).is_none()),
            "A mod entry is nested too deeply for its loader."
        );
        ensure!(
            root.get_or_insert_with(|| parents.clone()).as_slice() == parents.as_slice(),
            "This download contains separate layouts or variants. Choose a single version."
        );
        let area = classify(entry, explicit, hint)?;
        owners.push(Owner {
            stem: stem(leaf(&entry.name)),
            folder: explicit,
            area,
        });
        primary.push(Some(area));
    }
    let root = root.context("No DLL, ASI or Luau mod was found in this package.")?;
    let mut destinations = Names::default();
    let mut result = Vec::new();
    for (entry, known) in files.into_iter().zip(primary) {
        let parts: Vec<_> = entry.name.split('/').collect();
        ensure!(
            parts.len() > root.len()
                && parts
                    .iter()
                    .zip(&root)
                    .all(|(part, expected)| part.to_uppercase() == *expected),
            "The package contains data outside its mod folder."
        );
        let mut parts = &parts[root.len()..];
        let anchor = if parts.len() > 1 {
            folder(parts[0])
        } else {
            None
        };
        if anchor.is_some() {
            parts = &parts[1..];
        }
        let rel = parts.join("/");
        let area = match known {
            Some(area) => area,
            None => sidecar(&owners, anchor, &rel)?,
        };
        destinations.add(&format!("{area:?}/{rel}"), false)?;
        result.push(Payload {
            area,
            relative: parts.iter().collect(),
            source: entry.source,
        });
    }
    Ok(result)
}

// Do not let a case variant or file/directory pair masquerade as a
// distinct item. Apply this both before and after stripping wrappers.
#[derive(Default)]
struct Names {
    entries: HashSet<String>,
    files: HashSet<String>,
    folders: HashSet<String>,
}

impl Names {
    fn add(&mut self, name: &str, directory: bool) -> Result<()> {
        let path = name.to_uppercase();
        ensure!(
            self.entries.insert(path.clone()),
            "Duplicate path in the mod package."
        );
        for (end, _) in path.match_indices('/') {
            let parent = &path[..end];
            ensure!(
                !self.files.contains(parent),
                "A mod file also names a folder."
            );
            self.folders.insert(parent.to_owned());
        }
        if directory {
            self.folders.insert(path);
        } else {
            ensure!(
                !self.folders.contains(&path),
                "A mod folder also names a file."
            );
            self.files.insert(path);
        }
        Ok(())
    }
}
