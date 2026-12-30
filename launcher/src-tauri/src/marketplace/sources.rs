// Adapted from Tequila v0.8.3-rc2. See docs/development/mod-catalog.md for authors and changes.
//! The sources the player added, in `marketplace-sources.json` beside the
//! launcher's settings. The compiled GitHub selection is kept separate.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use super::{
    adapters::{self, Found, Listing},
    cache::{Cache, Index, now, write_json},
    fetch::{FetchError, Http, source_url},
    types::{
        DefaultSourcesReport, Format, HealthStatus, ProbeResult, SourceConfig, SourceView,
        StoredMod, is_short_hash, short_hash,
    },
};

const VERSION: u32 = 1;
/// A source is asked again after this.
pub const FRESH: u64 = 15 * 60;
/// The lists that are read at once.
const PAGES: usize = 3;
/// A source that was read to its end is read that far again after this; until
/// then only its first lists are, where new mods are.
const WHOLE: u64 = 24 * 3600;
/// More mods of a source than this are not kept.
const MOST_MODS: usize = 20_000;

/// Optional preset source addresses, stored masked so they are only materialized
/// on explicit player action.
const DEFAULT_SOURCE_PRESETS: &[&[u8]] = &[
    &[
        0x32, 0xf3, 0xc0, 0x91, 0x7d, 0x01, 0x47, 0xba, 0xa5, 0x9b, 0x7d, 0x7f, 0x5b, 0xce, 0xbf,
        0x99, 0x59, 0x79, 0xe2, 0xc3, 0xf1,
    ],
    &[
        0x32, 0xf3, 0xc0, 0x91, 0x7d, 0x01, 0x47, 0xba, 0xae, 0x86, 0x7e, 0x2c, 0x04, 0xd7, 0xa9,
        0x9e, 0x43, 0x23, 0xfd, 0x9f, 0xb0, 0x6e, 0x4c, 0x4a, 0xf4, 0xd6, 0x80, 0x7c, 0x35, 0x5c,
        0xc7, 0xb9, 0x9b, 0x0a, 0x62, 0xae,
    ],
];

fn decode_preset(bytes: &[u8]) -> Option<String> {
    let raw: Vec<u8> = bytes
        .iter()
        .enumerate()
        .map(|(i, &b)| b ^ ((0x5Au16 + (i as u16).wrapping_mul(0x2D)) as u8))
        .collect();
    String::from_utf8(raw).ok()
}

pub fn default_source_urls() -> Vec<String> {
    DEFAULT_SOURCE_PRESETS
        .iter()
        .filter_map(|preset| decode_preset(preset))
        .collect()
}

// source_url normalizes the host and drops fragments. The path and query
// are case sensitive and can identify entirely different publishers.
fn new_id(sources: &[SourceConfig], url: &str) -> Result<String> {
    let id = short_hash(url);
    ensure!(
        id != super::featured::ID,
        "The built-in selection is read-only"
    );
    if let Some(there) = sources.iter().find(|s| s.id == id || s.url == url) {
        bail!("This address is there already, as {}", there.name);
    }
    Ok(id)
}

#[derive(Serialize, Deserialize)]
struct Saved {
    version: u32,
    sources: Vec<SourceConfig>,
}

#[derive(Clone)]
pub struct Sources {
    pub path: PathBuf,
    pub cache: Cache,
}

fn changing() -> MutexGuard<'static, ()> {
    static CHANGING: Mutex<()> = Mutex::new(());
    CHANGING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What the player fills in.
#[derive(Clone, Debug, Default)]
pub struct Wanted {
    pub url: String,
    /// Empty: what the source calls itself.
    pub name: String,
    /// None: found out.
    pub format: Option<Format>,
}

impl Sources {
    pub fn list(&self) -> Result<Vec<SourceConfig>> {
        let mut sources = vec![super::featured::source()];
        sources.extend(read(&self.path)?);
        Ok(sources)
    }

    pub fn get(&self, id: &str) -> Result<SourceConfig> {
        self.list()?
            .into_iter()
            .find(|source| source.id == id)
            .context("This source is no longer there")
    }

    fn change(&self, change: impl FnOnce(&mut Vec<SourceConfig>) -> Result<()>) -> Result<()> {
        let _held = changing();
        let mut sources = read(&self.path)?;
        change(&mut sources)?;
        write_json(
            &self.path,
            &Saved {
                version: VERSION,
                sources,
            },
        )
    }

    pub fn view(&self, config: SourceConfig) -> SourceView {
        self.snapshot(config).0
    }

    /// Keep the source counts and the rows searched by one request in sync.
    pub(super) fn snapshot(&self, config: SourceConfig) -> (SourceView, Arc<Index>) {
        let index = self.cache.index(&config.id);
        let tried = index.tried_at.unwrap_or(0);
        let now = now();
        let view = SourceView {
            status: index.status,
            message: index.message.clone(),
            synced_at: index.synced_at,
            count: index.mods.len(),
            has_more: index.next.is_some(),
            // (A clock set back must not keep a list for ever.)
            stale: config.id != super::featured::ID
                && config.enabled
                && !(tried <= now && now - tried < FRESH),
            config,
        };
        (view, index)
    }

    pub fn views(&self) -> Result<Vec<SourceView>> {
        Ok(self
            .list()?
            .into_iter()
            .map(|source| self.view(source))
            .collect())
    }

    /// Adds a source after reading its first list, so that one that is of no use
    /// never gets in.
    pub fn add(&self, http: &Http, wanted: &Wanted) -> Result<SourceView> {
        let url = source_url(&wanted.url)?;
        let id = new_id(&self.list()?, url.as_str())?;
        let found = adapters::probe(http, &id, url.as_str(), wanted.format)?;
        let config = SourceConfig {
            name: name_for(&wanted.name, &found, &url),
            id,
            url: url.into(),
            enabled: true,
            format: found.format,
            endpoint: found.endpoint,
            added_at: now(),
        };
        self.change(|sources| {
            ensure!(sources.len() < 128, "Remove a source before adding another");
            new_id(sources, &config.url)?;
            self.take_in(&config.id, vec![found.listing], true)?;
            sources.push(config.clone());
            Ok(())
        })?;
        Ok(self.view(config))
    }

    /// Adds a batch of preset source URLs, skipping any already configured and
    /// recording per-source errors so a single unreachable site does not block
    /// the rest.
    pub fn add_presets<F>(&self, urls: &[String], http_for: F) -> Result<DefaultSourcesReport>
    where
        F: Fn(&str) -> Result<Http>,
    {
        let mut existing: HashSet<String> =
            self.list()?.into_iter().map(|source| source.url).collect();
        let mut report = DefaultSourcesReport::default();
        for raw in urls {
            let url = match source_url(raw) {
                Ok(url) => url,
                Err(error) => {
                    report.errors.push(error.to_string());
                    continue;
                }
            };
            if existing.contains(url.as_str()) {
                report.skipped += 1;
                continue;
            }
            let added = http_for(url.as_str()).and_then(|http| {
                self.add(
                    &http,
                    &Wanted {
                        url: url.as_str().to_owned(),
                        name: String::new(),
                        format: None,
                    },
                )
            });
            match added {
                Ok(view) => {
                    existing.insert(view.config.url.clone());
                    report.added.push(view);
                }
                Err(error) => report.errors.push(error.to_string()),
            }
        }
        Ok(report)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        self.change(|sources| {
            let old = sources
                .iter_mut()
                .find(|source| source.id == id)
                .context("This source is no longer there")?;
            old.enabled = enabled;
            Ok(())
        })
    }

    /// Forgets a source and what it gave. What is installed stays.
    pub fn remove(&self, id: &str) -> Result<()> {
        ensure!(
            is_short_hash(id) && id != super::featured::ID,
            "Choose a saved mod source"
        );
        self.change(|sources| {
            sources.retain(|source| source.id != id);
            Ok(())
        })?;
        let _held = changing();
        if self.list()?.iter().all(|source| source.id != id) {
            self.cache.remove(id);
        }
        Ok(())
    }

    /// Reads a source again from the start, or goes on where it stopped. What
    /// went wrong is kept with the source, not given back.
    pub fn sync(&self, http: &Http, id: &str, more: bool) -> Result<SourceView> {
        let config = self.get(id)?;
        ensure!(
            config.enabled && config.id != super::featured::ID,
            "Choose an enabled source"
        );
        let start = if more {
            match self.cache.index(id).next.clone() {
                Some(next) => next,
                None => return Ok(self.view(config)),
            }
        } else {
            config.endpoint.clone()
        };
        let mut lists: Vec<Listing> = Vec::new();
        let mut next = Some(start);
        let mut read = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut failed = None;
        while let Some(url) = next.take() {
            if lists.len() >= PAGES || read.contains(&url) {
                break;
            }
            match adapters::read(http, id, config.format, &url) {
                Ok(list) => {
                    // The same mods once more: the site has no such page and
                    // shows another one in its place.
                    let mut new = 0;
                    for own in &list.mods {
                        new += usize::from(seen.insert(own.item.key.id.clone()));
                    }
                    if new == 0
                        && let Some(last) = lists.last_mut()
                    {
                        last.next = None;
                        break;
                    }
                    next.clone_from(&list.next);
                    lists.push(list);
                }
                Err(error) => {
                    failed = Some(error);
                    break;
                }
            }
            read.push(url);
        }
        let _held = changing();
        ensure!(
            self.get(id)? == config,
            "This source changed while updating"
        );
        match failed {
            // (Half of what was wanted is no failure; the rest can be had later.)
            Some(error) if lists.is_empty() => self.cache.update(id, |index| {
                index.tried_at = Some(now());
                index.status = error.status();
                index.message = Some(error.to_string());
                // The end of the pages is not always marked.
                if more && matches!(error, FetchError::Format(_) | FetchError::Status(400 | 404)) {
                    index.next = None;
                    index.whole_at = index.tried_at;
                    index.status = HealthStatus::Ok;
                    index.message = None;
                }
            })?,
            _ => self.take_in(id, lists, !more)?,
        }
        Ok(self.view(config))
    }

    /// Puts lists into a source's index.
    fn take_in(&self, id: &str, lists: Vec<Listing>, from_start: bool) -> Result<()> {
        let complete = from_start && lists.first().is_some_and(|list| list.complete);
        let next = lists.last().and_then(|list| list.next.clone());
        let last: Vec<String> = lists
            .last()
            .into_iter()
            .flat_map(|list| &list.mods)
            .map(|own| own.item.key.id.clone())
            .collect();
        let mods: Vec<StoredMod> = lists.into_iter().flat_map(|list| list.mods).collect();
        self.cache.update(id, |index| {
            let mut old: HashMap<String, StoredMod> = std::mem::take(&mut index.mods)
                .into_iter()
                .map(|own| (own.item.key.id.clone(), own))
                .collect();
            let order: Vec<String> = mods.iter().map(|own| own.item.key.id.clone()).collect();
            let had_more = !old.is_empty();
            let meets_known = last.iter().any(|id| old.contains_key(id));
            for own in mods {
                let own = match old.remove(&own.item.key.id) {
                    Some(before) => with_page_of(own, before),
                    None => own,
                };
                old.insert(own.item.key.id.clone(), own);
            }
            let first: Vec<StoredMod> = order.iter().filter_map(|id| old.remove(id)).collect();
            let mut rest: Vec<StoredMod> = if complete {
                Vec::new()
            } else {
                old.into_values().collect()
            };
            rest.sort_by(|a, b| a.item.key.cmp(&b.item.key));
            index.mods = if from_start {
                first.into_iter().chain(rest).collect()
            } else {
                rest.into_iter().chain(first).collect()
            };
            index.mods.truncate(MOST_MODS);
            let now = now();
            let whole = meets_known
                && index
                    .whole_at
                    .is_some_and(|at| at <= now && now - at < WHOLE);
            // (Read again from the start, it goes on where it had come to.)
            if !from_start || !had_more || complete || (index.next.is_none() && !whole) {
                index.next = next;
                if index.next.is_none() {
                    index.whole_at = Some(now);
                }
            }
            index.synced_at = Some(now);
            index.tried_at = index.synced_at;
            index.status = HealthStatus::Ok;
            index.message = None;
        })
    }
}

/// A list tells less than a mod's own page. What that told stays, unless the
/// mod has changed since.
fn with_page_of(mut new: StoredMod, before: StoredMod) -> StoredMod {
    if !new.has_page || before.page_read_at.is_none() {
        return new;
    }
    let same = (new.item.updated_at.is_none() || new.item.updated_at <= before.item.updated_at)
        && (new.item.version.is_none() || new.item.version == before.item.version);
    new.page_read_at = before.page_read_at.filter(|_| same);
    new.files = before.files;
    new.description_html = before.description_html;
    new.history = before.history;
    new.requirements = before.requirements;
    new.thumbnail = new.thumbnail.or(before.thumbnail);
    if !before.screenshots.is_empty() {
        new.screenshots = before.screenshots;
        new.item.pictures = new.screenshots.len();
    }
    let (item, old) = (&mut new.item, before.item);
    item.version = item.version.take().or(old.version);
    item.updated_at = item.updated_at.take().or(old.updated_at);
    item.license = item.license.take().or(old.license);
    item.file_size_bytes = item.file_size_bytes.or(old.file_size_bytes);
    if item.author.is_empty() {
        item.author = old.author;
    }
    if item.summary.is_empty() {
        item.summary = old.summary;
    }
    new
}

fn read(path: &Path) -> Result<Vec<SourceConfig>> {
    let Some(bytes) = crate::mods::read_optional(path, 4 << 20)? else {
        return Ok(Vec::new());
    };
    let saved: Saved = serde_json::from_slice(&bytes)
        .context("marketplace-sources.json is damaged. Rename it to start a new one")?;
    ensure!(
        saved.version == VERSION,
        "marketplace-sources.json was written by another version of the launcher"
    );
    // (The id names files. Anyone can edit this one.)
    let mut ids = HashSet::new();
    ensure!(
        saved.sources.len() <= 128
            && saved
                .sources
                .iter()
                .all(|source| source.id == short_hash(&source.url)
                    && source.id != super::featured::ID
                    && ids.insert(source.id.clone())),
        "marketplace-sources.json is damaged. Rename it to start a new one"
    );
    Ok(saved.sources)
}

fn short_name(name: &str) -> String {
    super::text::shorten(&super::text::words(name), 60)
}

fn name_for(wanted: &str, found: &Found, url: &reqwest::Url) -> String {
    let own = found.listing.name.as_deref().unwrap_or_default();
    [wanted, own, url.host_str().unwrap_or("Source")]
        .into_iter()
        .map(short_name)
        .find(|name| !name.is_empty())
        .unwrap_or_default()
}

/// Reads a source without adding it.
pub fn probe(http: &Http, wanted: &Wanted) -> Result<ProbeResult> {
    let url = source_url(&wanted.url)?;
    let found = adapters::probe(http, &short_hash("probe"), url.as_str(), wanted.format)?;
    Ok(ProbeResult {
        name: name_for(&wanted.name, &found, &url),
        url: url.into(),
        format: found.format,
        count: found.listing.mods.len(),
        has_more: found.listing.next.is_some(),
        sample: found
            .listing
            .mods
            .iter()
            .take(5)
            .map(|own| own.item.title.clone())
            .collect(),
    })
}

/// Its index has the mod.
pub fn find<'a>(index: &'a Index, id: &str) -> Option<&'a StoredMod> {
    index.mods.iter().find(|own| own.item.key.id == id)
}

/// Developer integration check. Read only the public listings in a disposable
/// profile. Never follow publisher download links or install any package.
#[test]
#[ignore = "contacts the optional public catalog sites and GitHub"]
fn verify_source_listings_in_an_empty_profile() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let sources = crate::Launcher::new(temp.path().to_owned()).market_sources();
    let urls = default_source_urls();
    ensure!(!urls.is_empty());
    let added = sources.add_presets(&urls, super::http_for)?;
    for view in &added.added {
        let index = sources.cache.index(&view.config.id);
        ensure!(!index.mods.is_empty(), "Empty preset");
        let images = index
            .mods
            .iter()
            .filter(|own| own.thumbnail.is_some())
            .count();
        let descriptions = index
            .mods
            .iter()
            .filter(|own| !own.item.summary.is_empty())
            .count();
        let next = view.has_more;
        println!(
            "{:?} {} records, {images} thumbnails, {descriptions} summaries, more pages {next}",
            view.config.format,
            index.mods.len()
        );
        let http = super::http_for(&view.config.url)?;
        let own = index
            .mods
            .iter()
            .find(|m| !m.item.adult)
            .context("No public listing")?;
        let details = super::read_or_known(&sources, &http, &own.item.key, false)?;
        ensure!(details.item.key == own.item.key);
        let direct = details
            .files
            .iter()
            .filter(|f| matches!(f.delivery, super::types::Delivery::Direct { .. }))
            .count();
        println!(
            "  Detail has {} characters, {} pictures, {} direct links, {} other links",
            super::text::plain(&details.description_html)
                .chars()
                .count(),
            details.item.pictures,
            direct,
            details.files.len() - direct
        );
        ensure!(
            !details.item.summary.is_empty() || !details.description_html.is_empty(),
            "The first detail page had no description"
        );
        if next {
            let more = sources.sync(&http, &view.config.id, true)?;
            println!(
                "  After one request for more listings, {} records, further pages {}",
                more.count, more.has_more
            );
            ensure!(
                more.count > view.count || !more.has_more,
                "Pagination did not advance"
            );
        }
        sources.set_enabled(&view.config.id, false)?;
        sources.set_enabled(&view.config.id, true)?;
    }
    let home = super::featured::index().mods[0]
        .item
        .page_url
        .clone()
        .unwrap();
    let gh = sources.add(
        &super::http_for(&home)?,
        &Wanted {
            url: home,
            ..Wanted::default()
        },
    )?;
    ensure!(gh.config.format == Format::Github && gh.count == 1);
    let index = sources.cache.index(&gh.config.id);
    ensure!(index.mods[0].files.iter().any(|v| v.sha256.is_some()));
    sources.remove(&gh.config.id)?;
    ensure!(sources.get(&gh.config.id).is_err());
    ensure!(added.errors.is_empty(), "{}", added.errors.join(" / "));
    let repeated = sources.add_presets(&urls, |_| anyhow::bail!("Duplicate request"))?;
    ensure!(repeated.skipped == urls.len());
    Ok(())
}

#[test]
fn source_ids_respect_distinct_paths_and_reject_aliases_before_cache_writes() -> Result<()> {
    let mut a = super::featured::source();
    a.url = source_url("https://Example.org/Mods?dir=Upper")?.into();
    a.id = new_id(&[], &a.url)?;
    let sources = [a.clone()];
    assert!(
        new_id(
            &sources,
            source_url("https://example.org/Mods?dir=Upper#part")?.as_str()
        )
        .is_err()
    );
    for url in [
        "https://example.org/mods?dir=Upper",
        "https://example.org/Mods?dir=upper",
        "https://example.org/Mods/?dir=Upper",
    ] {
        assert_ne!(new_id(&sources, url)?, a.id);
    }
    a.url = "https://different.example.org/".into();
    assert!(new_id(&[a], &sources[0].url).is_err());
    Ok(())
}
