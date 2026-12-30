// Adapted from Tequila v0.8.3-rc2. See docs/development/mod-catalog.md for authors and changes.
//! What every source is turned into, and what the page reads.
//! `src/marketplace/model.ts` has the same names.

use std::{fmt, str::FromStr};

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A short name for `text`, made of hexadecimal digits only.
pub fn short_hash(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes())[..8])
}

/// A mod of a source, written `<source>-<mod>`. Both are hashes: nothing a
/// source writes becomes part of a path or an address.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModKey {
    pub source: String,
    pub id: String,
}

impl ModKey {
    pub fn new(source: &str, native: &str) -> Self {
        ModKey {
            source: source.to_owned(),
            id: short_hash(native),
        }
    }
}

/// Whether `text` is a hash as `short_hash` makes them.
pub fn is_short_hash(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl fmt::Display for ModKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.source, self.id)
    }
}

impl FromStr for ModKey {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> anyhow::Result<Self> {
        let (source, id) = text.split_once('-').context("Unknown mod")?;
        ensure!(is_short_hash(source) && is_short_hash(id), "Unknown mod");
        Ok(ModKey {
            source: source.to_owned(),
            id: id.to_owned(),
        })
    }
}

impl Serialize for ModKey {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ModKey {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// How a source is written. Nothing here is about one site.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// A JSON mod catalog (`MOD-CATALOG.md`).
    Catalog,
    /// The releases of one GitHub repository.
    Github,
    /// WordPress' REST interface.
    Wordpress,
    /// RSS or Atom.
    Feed,
    /// Web pages that list mods.
    Html,
}

/// A source the player added.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceConfig {
    pub id: String,
    /// As the player gave it.
    pub url: String,
    pub name: String,
    pub enabled: bool,
    pub format: Format,
    /// Where its first list is, which may be another address.
    pub endpoint: String,
    pub added_at: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HealthStatus {
    /// Not read yet.
    #[default]
    Never,
    Ok,
    /// It wants a person: a check that the launcher does not try to pass.
    Challenge,
    /// Its robots.txt asks programs to stay away.
    Robots,
    RateLimited,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceView {
    #[serde(flatten)]
    pub config: SourceConfig,
    pub status: HealthStatus,
    pub message: Option<String>,
    /// When it was last read, in seconds since 1970.
    pub synced_at: Option<u64>,
    /// The mods of it that are known here.
    pub count: usize,
    /// It has more lists that were not read yet.
    pub has_more: bool,
    /// It is time to read it again.
    pub stale: bool,
}

/// What a source would give, before it is added.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeResult {
    pub url: String,
    pub name: String,
    pub format: Format,
    pub count: usize,
    pub has_more: bool,
    /// The titles of some of its mods.
    pub sample: Vec<String>,
}

/// Result of adding the optional built-in default sources.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultSourcesReport {
    pub added: Vec<SourceView>,
    pub skipped: usize,
    pub errors: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    #[default]
    Newest,
    Name,
    /// Those of `BrowseQuery::first`, then the newest: what is installed, or has
    /// an update.
    First,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketplaceMod {
    pub key: ModKey,
    pub title: String,
    pub summary: String,
    pub author: String,
    pub version: Option<String>,
    /// `YYYY-MM-DD`.
    pub updated_at: Option<String>,
    pub downloads: Option<u64>,
    /// Of ten.
    pub rating: Option<f32>,
    pub file_size_bytes: Option<u64>,
    pub categories: Vec<String>,
    pub tags: Vec<String>,
    pub license: Option<String>,
    /// Its own page.
    pub page_url: Option<String>,
    /// How many pictures it has. They come from `market-img:`, never from the
    /// source itself.
    pub pictures: usize,
    /// The list gave none, and its own page was not looked at yet: the small one
    /// can be asked for and may come from there.
    #[serde(default)]
    pub picture_on_page: bool,
    /// Only built-in entries link to a known, separately installed component.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_tool: Option<(String, ModKey)>,
    /// The source marks it as one for adults.
    pub adult: bool,
}

/// How a file gets here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Delivery {
    /// The launcher downloads it.
    Direct { url: String },
    /// The site requires a visit to the publisher page.
    Page { url: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModFile {
    /// Tells the files of one mod apart.
    pub id: String,
    /// Its file name; empty when the page does not tell it.
    pub name: String,
    pub version: Option<String>,
    /// What sets it apart from others of the same version; often empty.
    pub variant: String,
    pub date: Option<String>,
    pub size_bytes: Option<u64>,
    /// A rounded display value from a web page is never a byte contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_hint: Option<u64>,
    pub sha256: Option<String>,
    pub delivery: Delivery,
    /// The newest of its variant.
    pub latest: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub version: String,
    pub date: Option<String>,
    /// Sanitized, as `description_html`.
    pub notes_html: String,
}

/// All that is known of a mod, as it is kept.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredMod {
    pub item: MarketplaceMod,
    pub thumbnail: Option<String>,
    pub screenshots: Vec<String>,
    /// Sanitized: a few text tags without a single attribute.
    pub description_html: String,
    pub files: Vec<ModFile>,
    pub history: Vec<Change>,
    /// What it needs, as its source says.
    #[serde(default)]
    pub requirements: Vec<String>,
    /// Its own page has more than the list did.
    pub has_page: bool,
    /// When that was last read.
    pub page_read_at: Option<u64>,
}

impl StoredMod {
    pub fn new(key: ModKey, title: String) -> Self {
        StoredMod {
            item: MarketplaceMod {
                key,
                title,
                summary: String::new(),
                author: String::new(),
                version: None,
                updated_at: None,
                downloads: None,
                rating: None,
                file_size_bytes: None,
                categories: Vec::new(),
                tags: Vec::new(),
                license: None,
                page_url: None,
                pictures: 0,
                picture_on_page: false,
                required_tool: None,
                adult: false,
            },
            thumbnail: None,
            screenshots: Vec::new(),
            description_html: String::new(),
            files: Vec::new(),
            history: Vec::new(),
            requirements: Vec::new(),
            has_page: false,
            page_read_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModDetail {
    #[serde(flatten)]
    pub item: MarketplaceMod,
    pub source_name: String,
    pub description_html: String,
    pub files: Vec<ModFile>,
    pub history: Vec<Change>,
    /// What it needs, as its source says.
    pub requirements: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BrowseQuery {
    pub query: String,
    pub source: Option<String>,
    pub category: Option<String>,
    pub tag: Option<String>,
    pub sort: Sort,
    pub first: Vec<ModKey>,
    /// From 1.
    pub page: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Facet {
    pub name: String,
    pub count: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowseResult {
    pub mods: Vec<MarketplaceMod>,
    pub total: usize,
    pub has_more: bool,
    pub categories: Vec<Facet>,
    pub tags: Vec<Facet>,
    pub sources: Vec<SourceView>,
}
