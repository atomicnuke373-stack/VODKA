//! The receipt is the commit point. Stage inert files on the destination
//! volume, then record an intent before moving anything live. Until the
//! receipt is committed every move is reversible, including after restart.
use super::*;
use std::io::Write;

const PREFIX: &str = ".vodka-install-";
const LIMIT: u64 = MANIFEST_LIMIT * 3;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    stage: String,
    change: Change,
}

fn sources(bundle: Option<&Bundle>) -> Result<updates::Registry> {
    bundle
        .map(Bundle::origins)
        .transpose()
        .map(Option::unwrap_or_default)
}

pub(super) fn changed_links(base: &Path, change: &Change) -> Result<BTreeSet<PathBuf>> {
    let old = sources(change.before.as_ref())?;
    let new = sources(change.after.as_ref())?;
    let mut keys = BTreeSet::new();
    if old == new {
        return Ok(keys);
    }
    let current = updates::load(base)?;
    for path in old.keys().chain(new.keys()) {
        if old.get(path) == new.get(path) {
            continue;
        }
        if !old.contains_key(path) {
            ensure!(
                !current.keys().any(|p| folded(p) == folded(path)),
                "An existing mod link already uses {}",
                path.display()
            );
        }
        // The player can unlink or change an association manually.
        if current.get(path) == old.get(path) {
            keys.insert(path.clone());
        }
    }
    Ok(keys)
}

fn links(base: &Path, change: &Change, undo: bool) -> Result<()> {
    if change.links.is_empty() {
        return Ok(());
    }
    let mut from = sources(change.before.as_ref())?;
    let mut to = sources(change.after.as_ref())?;
    if undo {
        std::mem::swap(&mut from, &mut to);
    }
    let current = updates::load(base)?;
    let mut next = current.clone();
    for path in &change.links {
        ensure!(from.get(path) != to.get(path), "Invalid link transaction");
        if undo && current.get(path) == to.get(path) {
            continue;
        }
        ensure!(
            current.get(path) == from.get(path),
            "Mod links changed during installation"
        );
        if let Some(source) = to.get(path) {
            next.insert(path.clone(), source.clone());
        } else {
            next.remove(path);
        }
    }
    if current != next {
        updates::replace_checked(base, &current, &next)?;
    }
    Ok(())
}

fn incoming(stage: &Path, index: usize) -> PathBuf {
    stage.join(format!("new-{index}"))
}
fn saved(stage: &Path, index: usize) -> PathBuf {
    stage.join(format!("old-{index}"))
}

fn members(bundle: &Option<Bundle>) -> &[Member] {
    bundle
        .as_ref()
        .map(|b| b.files.as_slice())
        .unwrap_or_default()
}

fn marker(path: &Path, data: &[u8]) -> Result<()> {
    let mut out = fs::File::create_new(path)?;
    out.write_all(data)?;
    out.sync_all()?;
    Ok(())
}

fn stamp(data: &[u8]) -> Vec<u8> {
    Sha256::digest(data).to_vec()
}

fn stage(base: &Path, change: Change, payload: &[Payload]) -> Result<(Intent, PathBuf)> {
    let mods = change.root.join("mods");
    create_dir(&mods)?;
    let temp = tempfile::Builder::new()
        .prefix(PREFIX)
        .rand_bytes(24)
        .tempdir_in(&mods)?;
    let stage = temp.path();
    ensure!(
        payload.len() == members(&change.after).len(),
        "Changed mod file list"
    );
    for (i, (part, expected)) in payload.iter().zip(members(&change.after)).enumerate() {
        let path = incoming(stage, i);
        let size = metadata(&part.source)?
            .context("Missing staged mod file")?
            .len();
        let mut input = io::Read::take(fs::File::open(&part.source)?, size.saturating_add(1));
        let mut out = fs::File::create_new(&path)?;
        ensure!(
            io::copy(&mut input, &mut out)? == size,
            "Mod copy changed size"
        );
        out.sync_all()?;
        drop(out);
        ensure!(
            digest(&path)? == expected.sha256,
            "Mod changed since preview"
        );
    }
    let op = Intent {
        stage: stage
            .file_name()
            .and_then(|x| x.to_str())
            .context("Invalid staging directory")?
            .to_owned(),
        change,
    };
    let serialized = serde_json::to_vec(&op)?;
    ensure!(
        serialized.len() as u64 <= LIMIT,
        "The mod transaction is too large"
    );
    marker(&stage.join("intent"), &stamp(&serialized))?;
    let pending = base.join(PENDING);
    settings::stage_write(&pending, &serialized)?.persist_noclobber(&pending)?;
    Ok((op, temp.keep()))
}

fn transfer(from: &Path, to: &Path, file: &Member) -> Result<()> {
    ensure!(
        digest(from)? == file.sha256,
        "{} changed during the operation. It was left alone.",
        from.display()
    );
    create_dir(to.parent().context("Invalid mod destination")?)?;
    move_file(from, to)
}

fn publish(base: &Path, config: &Config, op: &Intent, stage: &Path, book: &Book) -> Result<()> {
    let change = &op.change;
    let mut next = book.clone();
    next.generation = op.stage.clone();
    let key = change.key()?;
    if let Some(new) = &change.after {
        next.packages.insert(key.to_owned(), new.logical());
    } else {
        next.packages.remove(key);
    }
    let bytes = serde_json::to_vec(&next)?;
    ensure!(
        bytes.len() as u64 <= MANIFEST_LIMIT,
        "The installed mod list is too large"
    );
    let target = book_path(base, &change.root);
    let receipt = settings::stage_write(&target, &bytes)?;
    if let Some(old) = &change.before {
        Layout::read(config, old.contains_vise())?.verify_slots(old)?;
    }
    for (i, file) in members(&change.before).iter().enumerate() {
        if file.slot == Slot::Missing {
            continue;
        }
        transfer(&file.path(), &saved(stage, i), file)?;
    }
    for (i, file) in members(&change.after).iter().enumerate() {
        transfer(&incoming(stage, i), &file.path(), file)?;
    }
    if let Some(new) = &change.after {
        Layout::read(config, new.contains_vise())?.verify_slots(new)?;
    }
    links(base, change, false)?;
    settings::persist_staged(receipt, &target, || {
        ensure!(
            Book::read(base, &change.root)? == *book,
            "The installed mod list changed"
        );
        Ok(())
    })
}

pub(super) fn commit(
    base: &Path,
    config: &Config,
    change: Change,
    book: Book,
    payload: &[Payload],
) -> Result<()> {
    let (op, dir) = stage(base, change, payload)?;
    let applied = publish(base, config, &op, &dir, &book);
    let settled = recover(base, config);
    match (applied, settled) {
        (Err(error), Err(recovery)) => bail!("{error:#}. Recovery is still required. {recovery:#}"),
        (Ok(()), Err(recovery)) => bail!("Mod change committed. Pending cleanup. {recovery:#}"),
        (result, Ok(())) => result,
    }
}

fn undo(base: &Path, change: &Change, dir: &Path) -> Result<()> {
    // New files exist in one place only. Move them back instead of deleting
    // them so a second interruption can resume the exact same undo.
    for (i, file) in members(&change.after).iter().enumerate().rev() {
        let staged = incoming(dir, i);
        if metadata(&staged)?.is_none() {
            transfer(&file.path(), &staged, file)?;
        }
    }
    for (i, file) in members(&change.before).iter().enumerate().rev() {
        if file.slot == Slot::Missing {
            continue;
        }
        let backup = saved(dir, i);
        if metadata(&backup)?.is_some() {
            transfer(&backup, &file.path(), file)?;
        } else {
            ensure!(
                digest(&file.path())? == file.sha256,
                "Original mod changed during recovery"
            );
        }
    }
    links(base, change, true)
}

pub(super) fn recover(base: &Path, config: &Config) -> Result<()> {
    ensure!(check_dir(base)?, "The launcher folder is unavailable");
    let journal = base.join(PENDING);
    let Some(raw) = read_optional(&journal, LIMIT)? else {
        return Ok(());
    };
    let op: Intent = serde_json::from_slice(&raw).context("Unreadable install recovery record")?;
    let change = &op.change;
    // During a VISE rollback the core, configuration or proxy may still be
    // staged. All members have fixed, hash-pinned locations in this case.
    let layout = if change
        .before
        .iter()
        .chain(&change.after)
        .all(|b| b.files.iter().all(|m| m.area == Area::Vise))
    {
        Layout::for_vise_recovery(config)?
    } else {
        Layout::read(config, false)?
    };
    let profile = profiles::summary(base)?;
    ensure!(
        layout.root == change.root && !profile.pending && profile.active == change.profile,
        "Restore the original runner and mod profile for recovery"
    );
    ensure!(
        op.stage
            .strip_prefix(PREFIX)
            .is_some_and(|s| s.len() == 24 && s.bytes().all(|b| b.is_ascii_alphanumeric())),
        "Invalid recovery folder"
    );
    let dir = layout.root.join("mods").join(&op.stage);
    let proof = stamp(&raw);
    let seal = dir.join("intent");
    ensure!(
        check_dir(&dir)? && read_optional(&seal, 32)?.as_ref() == Some(&proof),
        "Mod recovery data is missing or has changed"
    );
    let book = Book::read(base, &layout.root)?;
    let committed = book.generation == op.stage;
    ensure!(
        committed || book.generation == change.generation,
        "A different installation is active"
    );
    let key = change.key()?;
    for b in change.before.iter().chain(&change.after) {
        layout.validate(b)?;
        ensure!(
            b.package.key == key,
            "Mixed package identities in recovery record"
        );
    }
    ensure!(
        !members(&change.after)
            .iter()
            .any(|f| f.slot == Slot::Missing),
        "Missing destination in recovery record"
    );
    let expected = if committed {
        &change.after
    } else {
        &change.before
    };
    ensure!(
        book.packages.get(key) == expected.as_ref().map(Bundle::logical).as_ref(),
        "Installed mod ownership changed before recovery"
    );
    let restored = dir.join("restored");
    if !committed {
        if let Some(mark) = read_optional(&restored, 32)? {
            ensure!(mark == proof, "Damaged rollback marker");
        } else {
            undo(base, change, &dir)?;
            settings::stage_write(&restored, &proof)?.persist_noclobber(&restored)?;
        }
    }
    // Only discard backups of committed files, or the returned staged files
    // of a completed rollback. An edited backup is retained for inspection.
    let discarded = if committed {
        &change.before
    } else {
        &change.after
    };
    for (i, file) in members(discarded).iter().enumerate() {
        if file.slot == Slot::Missing {
            continue;
        }
        let path = if committed {
            saved(&dir, i)
        } else {
            incoming(&dir, i)
        };
        if metadata(&path)?.is_some() {
            ensure!(
                digest(&path)? == file.sha256,
                "A staged file changed and was retained"
            );
            fs::remove_file(path)?;
        }
    }
    ensure!(
        read_optional(&journal, LIMIT)?.as_ref() == Some(&raw),
        "Recovery record changed"
    );
    fs::remove_file(journal)?;
    fs::remove_file(seal)?;
    if !committed {
        fs::remove_file(restored)?;
    }
    fs::remove_dir(dir)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;

    #[test]
    fn every_interruption_before_receipt_commit_restores_the_old_files_and_links() -> Result<()> {
        for stop in 0..=5 {
            let mut f = Fixture::new()?;
            let original = f.pkg.clone();
            let old = f.sample()?;
            f.add(&old)?;
            let records = updates::load(f.base())?;
            f.pkg.version = "2".into();
            let new = [
                f.part(Area::Native, "sample.asi", b"new")?,
                f.part(Area::Native, "data/new.json", b"{}")?,
            ];
            let plan = preview(f.base(), &f.config, &f.pkg, &new)?;
            let (op, dir) = stage(f.base(), plan.change, &new)?;
            let change = &op.change;
            for (i, file) in members(&change.before).iter().enumerate().take(stop) {
                transfer(&file.path(), &saved(&dir, i), file)?;
            }
            for (i, file) in members(&change.after)
                .iter()
                .enumerate()
                .take(stop.saturating_sub(2))
            {
                transfer(&incoming(&dir, i), &file.path(), file)?;
            }
            if stop == 5 {
                links(f.base(), change, false)?;
            }
            assert!(has_pending(f.base())?);
            assert!(preview(f.base(), &f.config, &f.pkg, &new).is_err());
            recover(f.base(), &f.config)?;
            recover(f.base(), &f.config)?;
            assert!(!dir.exists() && !has_pending(f.base())?);
            assert_eq!(installed(f.base(), &f.config)?, vec![original]);
            assert_eq!(updates::load(f.base())?, records);
            assert_eq!(fs::read(f.root.join("mods/sample.asi"))?, b"executable 1");
            assert_eq!(
                fs::read(f.root.join("mods/sample/settings.ini"))?,
                b"setting=1"
            );
            assert!(!f.root.join("mods/data/new.json").exists());
        }
        Ok(())
    }

    #[test]
    fn ordinary_toggle_settles_an_interrupted_install_before_moving_files() -> Result<()> {
        let f = Fixture::new()?;
        f.config.save(f.base())?;
        let state = crate::Launcher::new(f.base().to_owned());
        let files = f.sample()?;
        let plan = preview(f.base(), &f.config, &f.pkg, &files)?;
        let (op, dir) = stage(f.base(), plan.change, &files)?;
        let file = &members(&op.change.after)[0];
        transfer(&incoming(&dir, 0), &file.path(), file)?;
        let manual = f.root.join("mods/manual.asi");
        fs::write(&manual, b"manual")?;
        let path = crate::change_mod(&state, || {
            crate::mods::set_enabled(&f.config, &manual, false)
        })
        .map_err(anyhow::Error::msg)?;
        assert_eq!(fs::read(path)?, b"manual");
        assert!(!file.path().exists());
        assert!(!has_pending(f.base())?);
        assert!(!dir.exists());
        Ok(())
    }

    #[test]
    fn committed_install_survives_restart_before_cleanup() -> Result<()> {
        let f = Fixture::new()?;
        let items = f.sample()?;
        let (plan, book) = prepare(f.base(), &f.config, &f.pkg.key, Some((&f.pkg, &items)))?;
        let (op, dir) = stage(f.base(), plan.change, &items)?;
        publish(f.base(), &f.config, &op, &dir, &book)?;
        assert!(has_pending(f.base())?);
        recover(f.base(), &f.config)?;
        assert!(!has_pending(f.base())?);
        assert_eq!(fs::read(f.root.join("mods/sample.asi"))?, b"executable 1");
        assert_eq!(installed(f.base(), &f.config)?, vec![f.pkg.clone()]);
        assert_eq!(updates::load(f.base())?.len(), 1);
        Ok(())
    }

    #[test]
    fn user_file_appearing_after_preview_is_never_replaced_even_on_rollback() -> Result<()> {
        let f = Fixture::new()?;
        let items = f.sample()?;
        let (plan, book) = prepare(f.base(), &f.config, &f.pkg.key, Some((&f.pkg, &items)))?;
        let (op, dir) = stage(f.base(), plan.change, &items)?;
        let manual = f.root.join("mods/sample/settings.ini");
        fs::create_dir(manual.parent().unwrap())?;
        fs::write(&manual, b"user settings")?;
        assert!(publish(f.base(), &f.config, &op, &dir, &book).is_err());
        recover(f.base(), &f.config)?;
        assert_eq!(fs::read(&manual)?, b"user settings");
        assert!(!f.root.join("mods/sample.asi").exists());
        assert!(updates::load(f.base())?.is_empty());
        assert!(installed(f.base(), &f.config)?.is_empty());
        Ok(())
    }

    #[test]
    fn recovery_requires_the_original_profile_root_intent_and_file_bytes() -> Result<()> {
        let f = Fixture::new()?;
        let items = f.sample()?;
        let plan = preview(f.base(), &f.config, &f.pkg, &items)?;
        let (op, dir) = stage(f.base(), plan.change, &items)?;
        let file = &members(&op.change.after)[0];
        transfer(&incoming(&dir, 0), &file.path(), file)?;
        let other = Fixture::new()?;
        assert!(recover(f.base(), &other.config).is_err());
        let intent = f.base().join(PENDING);
        let raw = fs::read(&intent)?;
        fs::write(&intent, [&raw[..], b" "].concat())?;
        assert!(recover(f.base(), &f.config).is_err());
        fs::write(&intent, raw)?;
        fs::write(file.path(), b"manual edit")?;
        assert!(recover(f.base(), &f.config).is_err());
        assert_eq!(fs::read(file.path())?, b"manual edit");
        assert!(has_pending(f.base())?);
        fs::write(file.path(), b"executable 1")?;
        recover(f.base(), &f.config)?;
        assert!(!file.path().exists() && !has_pending(f.base())?);
        Ok(())
    }

    #[test]
    fn interrupted_repair_preserves_the_original_missing_state() -> Result<()> {
        let f = Fixture::new()?;
        let items = f.sample()?;
        f.add(&items)?;
        let old = f.root.join("mods/sample.asi");
        fs::remove_file(&old)?;
        let plan = preview(f.base(), &f.config, &f.pkg, &items)?;
        let (op, dir) = stage(f.base(), plan.change, &items)?;
        let old_assets = members(&op.change.before);
        assert_eq!(old_assets[0].slot, Slot::Missing);
        transfer(&old_assets[1].path(), &saved(&dir, 1), &old_assets[1])?;
        let restored = &members(&op.change.after)[0];
        transfer(&incoming(&dir, 0), &restored.path(), restored)?;
        recover(f.base(), &f.config)?;
        assert!(!old.exists() && !restored.path().exists());
        assert_eq!(fs::read(old_assets[1].path())?, b"setting=1");
        assert!(updates::load(f.base())?.contains_key(&old));
        Ok(())
    }

    #[test]
    fn external_parked_copy_during_staging_rolls_back_only_our_new_file() -> Result<()> {
        let f = Fixture::new()?;
        let items = f.sample()?;
        let (plan, book) = prepare(f.base(), &f.config, &f.pkg.key, Some((&f.pkg, &items)))?;
        let (op, dir) = stage(f.base(), plan.change, &items)?;
        let saved_by_player = f.root.join("mods/sample.asi.disabled");
        fs::write(&saved_by_player, b"untouched")?;
        assert!(publish(f.base(), &f.config, &op, &dir, &book).is_err());
        recover(f.base(), &f.config)?;
        assert!(!f.root.join("mods/sample.asi").exists());
        assert_eq!(fs::read(saved_by_player)?, b"untouched");
        assert!(!has_pending(f.base())?);
        Ok(())
    }
}
