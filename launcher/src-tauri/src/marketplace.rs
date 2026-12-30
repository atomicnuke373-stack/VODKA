//! Optional mods. The source adapters, pictures and browsing code adapt
//! Tequila v0.8.3-rc2 (see docs/development/mod-catalog.md). File placement
//! belongs to VODKA, using its existing runtime, profiles and VISE folders.

mod adapters;
#[cfg(test)]
mod browse_tests;
mod cache;
pub(crate) mod delivery;
mod featured;
mod fetch;
pub(crate) use featured::needs_vicehook;
mod robots;
mod sources;
mod text;
pub mod types;

use crate::{Launcher, Reply, reply};
use anyhow::{Context, Result, ensure};
use cache::{Cache, now};
use fetch::{FetchError, Http, source_url};
use sources::{Sources, Wanted, find};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, State, async_runtime, http};
use types::*;

pub const PICTURES: &str = "market-img";
const PER_PAGE: usize = 24;
const MOST_FACETS: usize = 40;
/// A mod's own page is read again after this.
const PAGE_AGE: u64 = 6 * 3600;

// ------------------------------------------------------------------ browsing --

/// Looks through what is kept of the sources. This asks no site anything.
fn browse(sources: &Sources, query: &BrowseQuery) -> Result<BrowseResult> {
    let catalog = sources
        .list()?
        .into_iter()
        .map(|config| sources.snapshot(config))
        .collect();
    Ok(browse_catalog(catalog, query))
}

struct Match<'a> {
    row: &'a StoredMod,
    position: usize,
    name: String,
    first: bool,
}

// Each word stays within one field because the original combined search
// text separated fields with spaces. Stop once all words have matched.
fn matches_words<'a>(
    item: &MarketplaceMod,
    title: &str,
    words: &[&'a str],
    remaining: &mut Vec<&'a str>,
) -> bool {
    remaining.clear();
    remaining.extend(words.iter().copied().filter(|&word| !title.contains(word)));
    for field in [&item.author, &item.summary]
        .into_iter()
        .chain(&item.categories)
        .chain(&item.tags)
    {
        if remaining.is_empty() {
            break;
        }
        let lower = field.to_lowercase();
        remaining.retain(|&word| !lower.contains(word));
    }
    remaining.is_empty()
}

fn browse_catalog(
    catalog: Vec<(SourceView, Arc<cache::Index>)>,
    query: &BrowseQuery,
) -> BrowseResult {
    let text = if query.query.trim().is_empty() {
        String::new()
    } else {
        query.query.to_lowercase()
    };
    let words: Vec<_> = text.split_whitespace().collect();
    let mut remaining = Vec::with_capacity(words.len());
    let first: HashSet<_> = if query.sort == Sort::First {
        query.first.iter().collect()
    } else {
        HashSet::new()
    };
    let has = |list: &[String], wanted: &Option<String>| {
        wanted
            .as_ref()
            .is_none_or(|wanted| list.iter().any(|name| name.eq_ignore_ascii_case(wanted)))
    };
    let (mut categories, mut tags) = (Facets::default(), Facets::default());
    let mut found = Vec::new();
    for (view, index) in &catalog {
        if !view.config.enabled
            || query
                .source
                .as_ref()
                .is_some_and(|id| id != &view.config.id)
        {
            continue;
        }
        for own in &index.mods {
            let item = &own.item;
            if item.adult || item.key.source != view.config.id {
                continue;
            }
            categories.add(&item.categories);
            tags.add(&item.tags);
            if !has(&item.categories, &query.category) || !has(&item.tags, &query.tag) {
                continue;
            }
            let mut name = String::new();
            if !words.is_empty() || query.sort == Sort::Name {
                let title = item.title.to_lowercase();
                if !words.is_empty() && !matches_words(item, &title, &words, &mut remaining) {
                    continue;
                }
                if query.sort == Sort::Name {
                    name = title;
                }
            }
            found.push(Match {
                row: own,
                position: found.len(),
                name,
                first: !first.is_empty() && first.contains(&item.key),
            });
        }
    }
    // The catalog position breaks ties even across the page boundary.
    // This lets us select just the cumulative prefix before ordering it.
    let compare = |a: &Match<'_>, b: &Match<'_>| {
        match query.sort {
            Sort::Name => a.name.cmp(&b.name),
            Sort::Newest | Sort::First => b
                .first
                .cmp(&a.first)
                .then_with(|| b.row.item.updated_at.cmp(&a.row.item.updated_at)),
        }
        .then_with(|| a.position.cmp(&b.position))
    };
    let total = found.len();
    let shown = query.page.max(1).saturating_mul(PER_PAGE);
    if total > shown {
        found.select_nth_unstable_by(shown, compare);
        found.truncate(shown);
    }
    found.sort_unstable_by(compare);
    let mods = found
        .into_iter()
        .map(|hit| {
            let mut item = hit.row.item.clone();
            item.picture_on_page = picture_on_page(hit.row);
            item
        })
        .collect();
    BrowseResult {
        has_more: total > shown,
        mods,
        total,
        categories: categories.list(),
        tags: tags.list(),
        sources: catalog.into_iter().map(|(view, _)| view).collect(),
    }
}

/// Fold each distinct spelling once. Keep the first spelling for display.
#[derive(Default)]
struct Facets<'a> {
    spellings: HashMap<&'a str, usize>,
    groups: HashMap<String, usize>,
    values: Vec<Facet>,
}

impl<'a> Facets<'a> {
    fn add(&mut self, names: &'a [String]) {
        for name in names {
            let index = *self.spellings.entry(name).or_insert_with(|| {
                *self.groups.entry(name.to_lowercase()).or_insert_with(|| {
                    self.values.push(Facet {
                        name: name.clone(),
                        count: 0,
                    });
                    self.values.len() - 1
                })
            });
            self.values[index].count += 1;
        }
    }

    fn list(self) -> Vec<Facet> {
        let mut all = self.values;
        all.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
        all.truncate(MOST_FACETS);
        all
    }
}

/// A mod with what its own page tells, which is read when it is time to.
fn read_mod(sources: &Sources, http: &Http, key: &ModKey, refresh: bool) -> Result<StoredMod> {
    let index = sources.cache.index(&key.source);
    let mut own = find(&index, &key.id)
        .context("This mod is no longer in the list of its source")?
        .clone();
    ensure!(
        !own.item.adult && own.item.key == *key,
        "This item is unavailable"
    );
    let page = own.item.page_url.clone().filter(|_| own.has_page);
    let Some(url) = page else { return Ok(own) };
    let fresh = own
        .page_read_at
        .is_some_and(|at| at <= now() && now() - at < PAGE_AGE);
    if fresh && !refresh {
        return Ok(own);
    }
    let page = http.page(&url)?;
    adapters::html::read_detail(&mut own, &page)?;
    adapters::finish(&mut own);
    own.page_read_at = Some(now());
    sources.cache.update(&key.source, |index| {
        if let Some(old) = index.mods.iter_mut().find(|old| old.item.key.id == key.id) {
            old.clone_from(&own);
        }
    })?;
    Ok(own)
}

/// What is known already is better than nothing. A page only for people still
/// leads to the player's own download.
fn read_or_known(sources: &Sources, http: &Http, key: &ModKey, refresh: bool) -> Result<StoredMod> {
    let error = match read_mod(sources, http, key, refresh) {
        Ok(own) => return Ok(own),
        Err(error) => error,
    };
    let index = sources.cache.index(&key.source);
    let Some(own) = find(&index, &key.id) else {
        return Err(error);
    };
    let person = error
        .downcast_ref::<FetchError>()
        .is_some_and(FetchError::wants_a_person);
    ensure!(
        !own.item.adult && own.item.key == *key,
        "This item is unavailable"
    );
    let mut own = own.clone();
    if own.files.is_empty() && person {
        own.files = own
            .item
            .page_url
            .iter()
            .map(|url| ModFile {
                delivery: Delivery::Page { url: url.clone() },
                latest: true,
                ..text::file_at(url, String::new())
            })
            .collect();
    }
    if own.page_read_at.is_none() && own.files.is_empty() {
        return Err(error);
    }
    Ok(own)
}

fn detail_of(own: StoredMod, source_name: String) -> ModDetail {
    ModDetail {
        requirements: own.requirements,
        item: own.item,
        source_name,
        description_html: text::plain(&own.description_html),
        files: own.files,
        history: own
            .history
            .into_iter()
            .take(5)
            .map(|mut change| {
                change.notes_html = text::shorten(&text::plain(&change.notes_html), 2000);
                change
            })
            .collect(),
    }
}

// ------------------------------------------------------------------ pictures --

/// A list without pictures: the mod's own page may have one.
fn picture_on_page(own: &StoredMod) -> bool {
    own.thumbnail.is_none() && own.has_page && own.page_read_at.is_none() && !own.item.adult
}

/// A mod whose list gave no picture, with what its own page tells. The cards that
/// can be seen ask for it, one after the other, so that a click on a mod never
/// waits behind all of them. A page that failed is left alone for a time.
fn page_for_picture(
    sources: &Sources,
    http: &dyn Fn(&str) -> Result<Http>,
    key: &ModKey,
) -> Option<StoredMod> {
    static FAILED: Mutex<Option<HashMap<ModKey, Instant>>> = Mutex::new(None);
    const REST: Duration = Duration::from_secs(600);
    let mut failed = FAILED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let failed = failed.get_or_insert_default();
    if failed.get(key).is_some_and(|at| at.elapsed() < REST) {
        return None;
    }
    // (Its page may have been read while this waited, or its source removed.)
    let read = || -> Result<StoredMod> {
        let source = sources.get(&key.source)?;
        read_mod(sources, &http(&source.url)?, key, false)
    };
    let own = read().ok();
    if own.is_none() {
        failed.insert(key.clone(), Instant::now());
    }
    own
}

/// The picture at `/<source>-<mod>-<number>` ("t": the small one), from the
/// cache or from its source. The page can ask for no other address.
fn picture(
    sources: &Sources,
    http: &dyn Fn(&str) -> Result<Http>,
    path: &str,
) -> Option<(Vec<u8>, &'static str)> {
    let (key, number) = path.trim_start_matches('/').rsplit_once('-')?;
    let key: ModKey = key.parse().ok()?;
    let source = sources.get(&key.source).ok().filter(|s| s.enabled)?;
    let index = sources.cache.index(&key.source);
    let mut own = find(&index, &key.id).filter(|own| !own.item.adult)?.clone();
    if number == "t" && picture_on_page(&own) {
        own = page_for_picture(sources, http, &key)?;
    }
    let url = match number {
        "t" => own.thumbnail.as_ref()?,
        number => own.screenshots.get(number.parse::<usize>().ok()?)?,
    };
    if let Some(bytes) = sources.cache.picture(url) {
        let kind = fetch::picture_type(&bytes)?;
        return Some((bytes, kind));
    }
    let (bytes, kind) = http(&source.url).ok()?.picture(url).ok()?;
    let _ = sources.cache.keep_picture(url, &bytes);
    Some((bytes, kind))
}

/// Answers `market-img:` for the page.
pub fn answer_picture(
    app: &AppHandle,
    request: &http::Request<Vec<u8>>,
    answer: tauri::UriSchemeResponder,
) {
    let sources = app.state::<Launcher>().market_sources();
    let path = request.uri().path().to_owned();
    async_runtime::spawn_blocking(move || {
        let response = http::Response::builder();
        let response = match picture(&sources, &http_for, &path) {
            Some((bytes, kind)) => response
                .header(http::header::CONTENT_TYPE, kind)
                .header(http::header::CACHE_CONTROL, "max-age=86400")
                .header("x-content-type-options", "nosniff")
                .body(bytes),
            None => response
                .status(http::StatusCode::NOT_FOUND)
                .body(Vec::new()),
        };
        if let Ok(response) = response {
            answer.respond(response);
        }
    });
}

// ------------------------------------------------------------------ commands --

fn http_for(url: &str) -> Result<Http> {
    Ok(Http::for_source(url)?)
}

impl Launcher {
    fn market_sources(&self) -> Sources {
        Sources {
            path: self.base.join("marketplace-sources.json"),
            cache: Cache::new(self.base.join("marketplace-cache")),
        }
    }
}

/// Runs beside the window, which stays usable.
async fn off_thread<T: Send + 'static>(
    action: impl FnOnce() -> Result<T> + Send + 'static,
) -> Reply<T> {
    async_runtime::spawn_blocking(move || reply(action()))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn marketplace_list_sources(state: State<'_, Launcher>) -> Reply<Vec<SourceView>> {
    let sources = state.market_sources();
    off_thread(move || sources.views()).await
}

/// Tries a source without adding it.
#[tauri::command]
pub async fn marketplace_probe_source(
    url: String,
    name: String,
    format: Option<Format>,
) -> Reply<ProbeResult> {
    off_thread(move || {
        let http = Http::for_url(&source_url(&url)?)?;
        sources::probe(&http, &Wanted { url, name, format })
    })
    .await
}

#[tauri::command]
pub async fn marketplace_add_source(
    state: State<'_, Launcher>,
    url: String,
    name: String,
    format: Option<Format>,
) -> Reply<SourceView> {
    let sources = state.market_sources();
    off_thread(move || {
        let http = Http::for_url(&source_url(&url)?)?;
        sources.add(&http, &Wanted { url, name, format })
    })
    .await
}

#[tauri::command]
pub async fn marketplace_add_default_sources(
    state: State<'_, Launcher>,
) -> Reply<DefaultSourcesReport> {
    let sources = state.market_sources();
    off_thread(move || {
        let urls = sources::default_source_urls();
        sources.add_presets(&urls, |url| Ok(Http::for_url(&source_url(url)?)?))
    })
    .await
}

#[tauri::command]
pub async fn marketplace_enable_source(
    state: State<'_, Launcher>,
    id: String,
    enabled: bool,
) -> Reply<Vec<SourceView>> {
    let sources = state.market_sources();
    off_thread(move || {
        sources.set_enabled(&id, enabled)?;
        sources.views()
    })
    .await
}

#[tauri::command]
pub async fn marketplace_remove_source(
    state: State<'_, Launcher>,
    id: String,
) -> Reply<Vec<SourceView>> {
    let sources = state.market_sources();
    off_thread(move || {
        sources.remove(&id)?;
        sources.views()
    })
    .await
}

/// Reads a source again, or with `more` its next lists.
#[tauri::command]
pub async fn marketplace_sync_source(
    state: State<'_, Launcher>,
    id: String,
    more: bool,
) -> Reply<SourceView> {
    let sources = state.market_sources();
    off_thread(move || {
        let http = http_for(&sources.get(&id)?.url)?;
        sources.sync(&http, &id, more)
    })
    .await
}

#[tauri::command]
pub async fn marketplace_browse(
    state: State<'_, Launcher>,
    query: BrowseQuery,
) -> Reply<BrowseResult> {
    let sources = state.market_sources();
    off_thread(move || {
        if query.page <= 1 && query.query.is_empty() {
            sources.cache.prune();
        }
        browse(&sources, &query)
    })
    .await
}

#[tauri::command]
pub async fn marketplace_mod_detail(
    state: State<'_, Launcher>,
    key: ModKey,
    refresh: bool,
) -> Reply<ModDetail> {
    let sources = state.market_sources();
    off_thread(move || {
        let source = sources.get(&key.source)?;
        ensure!(source.enabled, "Enable this source to browse its mods");
        let own = read_or_known(&sources, &http_for(&source.url)?, &key, refresh)?;
        Ok(detail_of(own, source.name))
    })
    .await
}

#[tauri::command]
pub fn marketplace_defaults() -> Vec<String> {
    sources::default_source_urls()
}

pub(crate) fn starter_key(repo: &str) -> String {
    ModKey::new(featured::ID, &repo.to_ascii_lowercase()).to_string()
}
