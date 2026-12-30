//! Read-only starter selection. These are project links and release metadata,
//! never third-party binaries or a copy of a publisher's images.
use super::{adapters, cache::Index, text, types::*};
use serde::Deserialize;
use std::sync::{Arc, OnceLock};

pub(super) const ID: &str = "6769746875623031";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Entry {
    pub repo: String,
    pub tag: String,
    pub title: String,
    pub summary: String,
    pub category: String,
    pub area: String,
    pub requirements: Vec<String>,
    pub provider: Option<String>,
    pub asset: u64,
    pub bytes: u64,
    pub sha256: String,
    pub name: String,
    pub image: String,
    pub date: String,
}

fn entries() -> &'static [Entry] {
    static DATA: OnceLock<Vec<Entry>> = OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(include_str!("featured.json"))
            .expect("compiled mod catalog must match Entry")
    })
}

impl Entry {
    fn key(&self) -> ModKey {
        ModKey::new(ID, &self.repo.to_ascii_lowercase())
    }

    fn card(&self) -> StoredMod {
        let mut own = StoredMod::new(self.key(), self.title.clone());
        let item = &mut own.item;
        item.author = self.repo.split('/').next().unwrap_or_default().to_owned();
        item.summary.clone_from(&self.summary);
        item.page_url = Some(format!("https://github.com/{}", self.repo));
        item.categories.push(self.category.clone());
        item.tags.push(
            match self.area.as_str() {
                "plugin" => "VISE plugin",
                "script" => "VISE script",
                "vise" => "Mod tools",
                _ => "Native",
            }
            .into(),
        );
        item.tags.push("GitHub".into());
        let required = match self.area.as_str() {
            "plugin" | "script" => Some("letilav0/VISE"),
            _ => self.provider.as_deref(),
        };
        item.required_tool = required
            .and_then(|repo| entries().iter().find(|e| e.repo == repo))
            .map(|e| (e.title.clone(), e.key()));
        if self
            .image
            .starts_with("https://avatars.githubusercontent.com/")
        {
            item.tags.push("Publisher image".into());
        }
        own.description_html = text::describe(&self.summary);
        own.requirements.clone_from(&self.requirements);
        own.thumbnail = Some(self.image.clone());
        let url = format!(
            "https://api.github.com/repos/{}/releases/assets/{}",
            self.repo, self.asset
        );
        let mut file = text::file_at(&url, self.name.clone());
        file.version = Some(self.tag.clone());
        file.date = Some(self.date.clone());
        file.sha256 = Some(self.sha256.clone());
        file.size_bytes = Some(self.bytes);
        own.files.push(file);
        adapters::finish(&mut own);
        own
    }
}

pub(super) fn find(key: &ModKey) -> Option<&'static Entry> {
    if key.source != ID {
        return None;
    }
    entries().iter().find(|e| e.key() == *key)
}

// Only the built-in entries may request a particular host. Third-party
// catalog titles and requirements are display text, never routing rules.
pub(crate) fn needs_vicehook(key: &str) -> bool {
    key.starts_with(ID)
        && entries().iter().any(|entry| {
            entry.provider.as_deref() == Some("0x000NULL/vicehook")
                && entry.key().to_string() == key
        })
}

pub(super) fn index() -> Arc<Index> {
    static INDEX: OnceLock<Arc<Index>> = OnceLock::new();
    INDEX
        .get_or_init(|| {
            Arc::new(Index {
                mods: entries().iter().map(Entry::card).collect(),
                status: HealthStatus::Ok,
                ..Index::default()
            })
        })
        .clone()
}

pub(super) fn source() -> SourceConfig {
    SourceConfig {
        id: ID.to_owned(),
        name: "GitHub".to_owned(),
        url: "https://github.com/".to_owned(),
        enabled: true,
        format: Format::Github,
        endpoint: "https://api.github.com".to_owned(),
        added_at: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    #[test]
    fn starters_have_unique_release_pins_and_previews() {
        let mut keys = HashSet::new();
        let mut assets = HashSet::new();
        assert!(entries().len() >= 14);
        for e in entries() {
            assert!(keys.insert(e.key().to_string()));
            assert!(e.asset > 0 && assets.insert(e.asset));
            assert!(e.bytes > 0 && e.bytes <= 256 << 20);
            assert!(e.sha256.len() == 64 && e.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(
                e.image.starts_with("https://raw.githubusercontent.com/")
                    || e.image
                        .starts_with("https://avatars.githubusercontent.com/")
            );
            assert!(matches!(
                e.area.as_str(),
                "native" | "plugin" | "script" | "vise"
            ));
            assert_eq!(e.repo.split('/').count(), 2);
            let m = e.card();
            if e.provider.is_some() || matches!(e.area.as_str(), "plugin" | "script") {
                assert!(m.item.required_tool.is_some());
            }
            assert_eq!(m.item.pictures, 1);
            assert!(m.files[0].latest);
            assert_eq!(m.item.version.as_deref(), Some(e.tag.as_str()));
            assert_eq!(find(&m.item.key).unwrap().repo, e.repo);
        }
    }
}
