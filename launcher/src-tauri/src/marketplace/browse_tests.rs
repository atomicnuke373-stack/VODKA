//! Offline comparisons against the original full scan, stable sort and page truncation.
use super::*;

type Snapshot = (SourceView, Arc<cache::Index>);

fn fixture(label: &str, count: usize, enabled: bool) -> Snapshot {
    let id = short_hash(label);
    let config = SourceConfig {
        id: id.clone(),
        url: format!("https://example.invalid/{label}"),
        name: label.to_owned(),
        enabled,
        format: Format::Catalog,
        endpoint: String::new(),
        added_at: 0,
    };
    let view = SourceView {
        config,
        status: HealthStatus::Ok,
        message: None,
        synced_at: Some(1),
        count,
        has_more: false,
        stale: false,
    };
    let mut index = cache::Index::default();
    for i in 0..count {
        // IDs intentionally repeat across sources. Equal names and dates span pages.
        let key = ModKey {
            source: id.clone(),
            id: format!("{i:016x}"),
        };
        let title = ["ΟΣ", "Ärches", "ÄRCHES", "雪景色", "Night lights"][i % 5];
        let mut row = StoredMod::new(key, title.into());
        row.item.author = "İREM".into();
        row.item.summary = format!("Café signs and lighting for district {}", i % 20);
        row.item.categories = vec![["Transit", "TRANSIT"][i % 2].into()];
        row.item.tags = vec![["Élan", "élan"][i % 2].into(), format!("area {}", i % 53)];
        row.item.updated_at = (i % 4 != 0).then(|| format!("2026-04-{:02}", i % 13 + 1));
        row.item.adult = i % 13 == 12;
        if i % 17 == 16 {
            row.item.key.source = short_hash("wrong");
        }
        if row.item.adult || row.item.key.source != id || !enabled {
            row.item.tags = vec!["Hidden".into()];
        }
        row.has_page = i % 2 == 0;
        row.thumbnail = (i % 3 == 1).then(|| "thumb".into());
        row.page_read_at = (i % 7 == 6).then_some(2);
        row.item.picture_on_page = !picture_on_page(&row);
        index.mods.push(row);
    }
    (view, Arc::new(index))
}

fn reference(catalog: &[Snapshot], q: &BrowseQuery) -> BrowseResult {
    fn add(facets: &mut HashMap<String, Facet>, names: &[String]) {
        for name in names {
            facets
                .entry(name.to_lowercase())
                .or_insert_with(|| Facet {
                    name: name.clone(),
                    count: 0,
                })
                .count += 1;
        }
    }
    fn list(map: HashMap<String, Facet>) -> Vec<Facet> {
        let mut values: Vec<_> = map.into_values().collect();
        values.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
        values.truncate(MOST_FACETS);
        values
    }
    let (mut categories, mut tags) = (HashMap::new(), HashMap::new());
    let mut mods = Vec::new();
    let lower = q.query.to_lowercase();
    let words: Vec<_> = lower.split_whitespace().collect();
    for (view, index) in catalog {
        let source = &view.config.id;
        if !view.config.enabled || q.source.as_ref().is_some_and(|id| id != source) {
            continue;
        }
        for row in &index.mods {
            let item = &row.item;
            if item.adult || &item.key.source != source {
                continue;
            }
            add(&mut categories, &item.categories);
            add(&mut tags, &item.tags);
            if q.category
                .as_ref()
                .is_some_and(|c| !item.categories.iter().any(|s| s.eq_ignore_ascii_case(c)))
                || q.tag
                    .as_ref()
                    .is_some_and(|t| !item.tags.iter().any(|s| s.eq_ignore_ascii_case(t)))
            {
                continue;
            }
            let text = [&item.title, &item.author, &item.summary]
                .into_iter()
                .chain(&item.categories)
                .chain(&item.tags)
                .map(|s| s.to_lowercase())
                .collect::<Vec<_>>()
                .join(" ");
            if words.iter().all(|&word| text.contains(word)) {
                let mut card = item.clone();
                card.picture_on_page = picture_on_page(row);
                mods.push(card);
            }
        }
    }
    let first = |item: &MarketplaceMod| q.sort == Sort::First && q.first.contains(&item.key);
    mods.sort_by(|a, b| match q.sort {
        Sort::Name => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
        _ => first(b)
            .cmp(&first(a))
            .then_with(|| b.updated_at.cmp(&a.updated_at)),
    });
    let total = mods.len();
    mods.truncate(q.page.max(1).saturating_mul(PER_PAGE));
    BrowseResult {
        has_more: total > mods.len(),
        mods,
        total,
        categories: list(categories),
        tags: list(tags),
        sources: catalog.iter().map(|(view, _)| view.clone()).collect(),
    }
}

fn compare(catalog: &[Snapshot], query: &BrowseQuery) -> BrowseResult {
    let expected = reference(catalog, query);
    let actual = browse_catalog(catalog.to_vec(), query);
    assert_eq!(actual.total, expected.total);
    assert_eq!(actual.has_more, expected.has_more);
    assert_eq!(actual.sources, expected.sources);
    assert_eq!(actual.categories, expected.categories);
    assert_eq!(actual.tags, expected.tags);
    assert_eq!(actual.mods.len(), expected.mods.len());
    for (i, (a, b)) in actual.mods.iter().zip(&expected.mods).enumerate() {
        assert_eq!(
            a, b,
            "card {i} on page {} in {:?} order",
            query.page, query.sort
        );
    }
    actual
}

#[test]
fn catalog_pages_preserve_stable_ties_exact_keys_and_visibility() {
    let catalog = [
        fixture("one", 179, true),
        fixture("hidden", 50, false),
        fixture("two", 120, true),
    ];
    let mut query = BrowseQuery::default();
    query.first = catalog[2]
        .1
        .mods
        .iter()
        .take(43)
        .rev()
        .map(|row| row.item.key.clone())
        .collect();
    query.first.push(query.first[0].clone());
    for sort in [Sort::First, Sort::Name, Sort::Newest] {
        query.sort = sort;
        for page in [0, 1, 2, 8, usize::MAX] {
            query.page = page;
            let result = compare(&catalog, &query);
            assert_eq!(result.tags.len(), MOST_FACETS);
            assert!(!result.mods.iter().any(|m| m.adult || m.tags[0] == "Hidden"));
            if sort == Sort::First && page <= 1 {
                assert!(
                    result
                        .mods
                        .iter()
                        .all(|m| m.key.source == catalog[2].0.config.id)
                );
            }
        }
    }
}

#[test]
fn catalog_unicode_terms_and_facets_preserve_field_boundaries_and_filters() {
    let catalog = [fixture("on", 85, true), fixture("off", 31, false)];
    let mut query = BrowseQuery {
        sort: Sort::Name,
        page: usize::MAX,
        ..Default::default()
    };
    let all = compare(&catalog, &query);
    assert_eq!(all.tags[0].name, "Élan");
    assert_eq!(all.tags[0].count, all.total);
    assert_eq!(all.categories[0].name, "Transit");
    assert_eq!(all.categories[0].count, all.total);
    for text in [
        "  \t\u{2003}",
        "ΟΣ  İREM\u{2003}CAFÉ Transit ÉLAN",
        "ärCh ärCH",
        "雪景",
        "lightsi",
        "missing",
    ] {
        query.query = text.into();
        let filtered = compare(&catalog, &query);
        assert_eq!(filtered.tags, all.tags);
        assert_eq!(filtered.categories, all.categories);
        match text {
            "lightsi" | "missing" => assert_eq!(filtered.total, 0),
            _ => assert!(filtered.total > 0),
        }
    }
    query.query.clear();
    query.category = Some("transit".into());
    query.tag = Some("ÉLAN".into());
    query.source = Some(catalog[0].0.config.id.clone());
    let filtered = compare(&catalog, &query);
    assert!(filtered.total > 0 && filtered.total < all.total);
    assert!(filtered.mods.iter().all(|m| m.tags[0] == "Élan"));
    for source in [&catalog[1].0.config.id, &short_hash("missing")] {
        query.source = Some(source.clone());
        let result = compare(&catalog, &query);
        assert!(result.mods.is_empty() && result.tags.is_empty() && result.categories.is_empty());
        assert_eq!(result.sources.len(), 2);
    }
}

#[test]
fn catalog_large_first_list_keeps_the_same_prefix_across_pages() {
    let catalog = [fixture("many", 20_000, true)];
    let mut query = BrowseQuery {
        sort: Sort::First,
        ..Default::default()
    };
    let rows = &catalog[0].1.mods;
    query.first = rows
        .iter()
        .step_by(3)
        .map(|row| row.item.key.clone())
        .collect();
    let mut expected: Vec<_> = rows
        .iter()
        .step_by(3)
        .filter(|r| !r.item.adult && r.item.key.source == catalog[0].0.config.id)
        .map(|r| &r.item)
        .collect();
    expected.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    let total = rows
        .iter()
        .filter(|r| !r.item.adult && r.item.key.source == catalog[0].0.config.id)
        .count();
    for page in [1, 2, 77] {
        query.page = page;
        let result = browse_catalog(catalog.to_vec(), &query);
        assert!(result.has_more);
        assert_eq!(result.total, total);
        assert_eq!(result.mods.len(), page * PER_PAGE);
        for (actual, wanted) in result.mods.iter().zip(&expected) {
            assert_eq!(actual.key, wanted.key);
        }
    }
}

#[test]
#[ignore = "manual CPU comparison of in-memory catalog queries"]
fn catalog_browse_timings() {
    use std::hint::black_box;
    for count in [256, 2_500, 20_000] {
        let catalog = [fixture("timing", count, true)];
        for (sort, text) in [(Sort::Newest, ""), (Sort::Name, ""), (Sort::First, "café")] {
            let query = BrowseQuery {
                sort,
                query: text.into(),
                first: catalog[0]
                    .1
                    .mods
                    .iter()
                    .take(48)
                    .map(|r| r.item.key.clone())
                    .collect(),
                ..Default::default()
            };
            compare(&catalog, &query);
            let mut times = [[Duration::ZERO; 5]; 2];
            for round in 0..5 {
                for route in [round % 2, 1 - round % 2] {
                    let start = Instant::now();
                    black_box(if route == 0 {
                        reference(&catalog, &query)
                    } else {
                        browse_catalog(catalog.to_vec(), &query)
                    });
                    times[route][round] = start.elapsed();
                }
            }
            times.iter_mut().for_each(|row| row.sort());
            eprintln!(
                "catalog rows={count} sort={sort:?} median legacy={:?} current={:?}",
                times[0][2], times[1][2]
            );
        }
    }
}
