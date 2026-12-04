//! The golden queries of `tests/fixtures/catalog/search/queries.json`, on
//! public data only: the AppStream components of the catalog fixtures
//! (`root/`, `appstream/extra-kinds.xml.gz`, and the search corpus
//! `appstream/search-corpus.xml.gz`), the packages of `root/`'s sync
//! databases that no component holds, read through the pacman index, and
//! the packages of `search/packages.json`. Each query must find its app in
//! the top 3 (or, for a system component, under « Plus de résultats »
//! only), and the top 3 must stay what the snapshot says.

use std::collections::{HashMap, HashSet};
use std::fs;

use serde::Deserialize;

use super::*;
use crate::backend::pacman::conf::read_repo_order;
use crate::backend::pacman::dbcopy::RuntimeDbCopy;
use crate::backend::pacman::index::{IndexParts, PacmanIndex, RepoIndexCache};
use crate::backend::transaction::{DbFingerprint, FingerprintInput};
use crate::backend::types::InstallReason;
use crate::catalog::appstream::{self, Origin as IconOrigin};
use crate::catalog::classify::{classify, Signals, Source};
use crate::ident::RepoName;
use crate::test_support::{catalog_root, conf_dump_all, fixtures_dir, runtime_fixture, Scratch};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    about: String,
    queries: Vec<Query>,
}

/// One golden query: exactly one of `expect`, `expect_more` and `none`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    q: String,
    lang: String,
    #[serde(default)]
    advanced: bool,
    /// In the top 3 of the main results.
    expect: Option<String>,
    /// Under « Plus de résultats », and not in the main results.
    expect_more: Option<String>,
    /// Nothing at all.
    #[serde(default)]
    none: bool,
    /// The snapshot: the ids of the first three main results.
    top3: Vec<String>,
    note: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Packages {
    about: String,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    name: PackageName,
    repo: RepoName,
    summary: String,
    kind: Kind,
    installed: bool,
}

/// Every package of the sync databases of `root/`.
const ROOT_PACKAGES: [&str; 9] = [
    "zlib",
    "archlinux-appstream-data",
    "blobby2",
    "cantarell-fonts",
    "firefox",
    "gimp",
    "plan9port",
    "vlc",
    "steam",
];

fn search_fixture(file: &str) -> String {
    fs::read_to_string(fixtures_dir().join("catalog/search").join(file)).unwrap()
}

/// A result as the fixture names it: the app id, or `pacman:<name>`.
fn label(id: &DocId) -> String {
    match id {
        DocId::App(id) => id.to_string(),
        DocId::Package(key) => format!("{}:{}", key.source(), id.text()),
    }
}

/// Every document of the public corpus (see the module docs).
fn corpus() -> Vec<SearchDoc> {
    let root = catalog_root();
    let scratch = Scratch::new("search-golden");
    let copy = RuntimeDbCopy::prepare(&runtime_fixture(&scratch), &root).unwrap();
    let parts = IndexParts::read(
        &root,
        &copy,
        read_repo_order(&conf_dump_all(&["core", "extra", "multilib"])),
        DbFingerprint::of(&[FingerprintInput::Contents(Vec::new())]),
        &mut RepoIndexCache::new(),
    )
    .unwrap();
    let pacman = PacmanIndex::build(parts).unwrap();
    let installed: HashMap<PackageName, InstallReason> = pacman
        .installed()
        .into_iter()
        .map(|package| (package.name, package.reason))
        .collect();

    let mut docs = Vec::new();
    let mut held = HashSet::new();
    let dir = root.swcatalog_xml_dir();
    for file in [
        dir.join("core.xml.gz"),
        dir.join("extra.xml.gz"),
        dir.join("multilib.xml.gz"),
        fixtures_dir().join("catalog/appstream/extra-kinds.xml.gz"),
        fixtures_dir().join("catalog/appstream/search-corpus.xml.gz"),
    ] {
        let bytes = fs::read(file).unwrap();
        let collection = appstream::parse(&bytes[..], &IconOrigin::default()).unwrap();
        for component in &collection.components {
            let mut doc = SearchDoc::from(component);
            doc.installed = component
                .packages
                .iter()
                .any(|name| installed.contains_key(name));
            held.extend(component.packages.iter().cloned());
            docs.push(doc);
        }
    }

    // The fixture system's packages no component holds, as the pacman
    // index has them (blobby2's component has an id `AppId` refuses).
    assert_eq!(pacman.len(), ROOT_PACKAGES.len());
    for name in ROOT_PACKAGES {
        let name: PackageName = name.parse().unwrap();
        if held.contains(&name) {
            continue;
        }
        let mut signals = Signals::new(Source::Pacman);
        signals.installed = installed.get(&name).copied();
        let entry = pacman.info(&name).unwrap().entry;
        let kind = classify(&signals).kind;
        docs.push(SearchDoc::from_pacman(&entry, kind, signals.installed.is_some()).unwrap());
        held.insert(name);
    }

    let packages: Packages = serde_json::from_str(&search_fixture("packages.json")).unwrap();
    assert!(!packages.about.is_empty());
    for package in packages.packages {
        assert!(held.insert(package.name.clone()), "{} twice", package.name);
        let key = PackageKey::Pacman {
            repo: Some(package.repo),
            name: package.name.clone(),
        };
        docs.push(SearchDoc::package(
            key,
            package.name,
            Localized::untranslated(package.summary),
            package.kind,
            package.installed,
        ));
    }
    docs
}

#[test]
fn the_golden_queries_find_their_app_in_the_top_three() {
    let table: Table = serde_json::from_str(&search_fixture("queries.json")).unwrap();
    assert!(!table.about.is_empty());
    assert_eq!(table.queries.len(), 40);
    let docs = corpus();
    assert!(docs.len() >= 70, "{} documents", docs.len());
    let english = SearchIndex::build(docs.clone(), &"en".parse().unwrap());
    let french = SearchIndex::build(docs, &"fr".parse().unwrap());
    assert_eq!(english.skipped(), 0);

    let mut failures = Vec::new();
    let mut snapshot = Vec::new();
    for query in &table.queries {
        let wants = [
            query.expect.is_some(),
            query.expect_more.is_some(),
            query.none,
        ];
        assert_eq!(
            wants.iter().filter(|want| **want).count(),
            1,
            "{:?}",
            query.q
        );
        assert!(!query.note.is_empty(), "{:?}", query.q);
        let index = match query.lang.as_str() {
            "en" => &english,
            "fr" => &french,
            other => panic!("{:?}: no index in {other}", query.q),
        };
        let disclosure = match query.advanced {
            true => Disclosure::Advanced,
            false => Disclosure::Basic,
        };
        let results = index.search(&query.q, disclosure, 10);
        let main: Vec<String> = results.main.iter().map(|hit| label(&hit.id)).collect();
        let more: Vec<String> = results.more.iter().map(|hit| label(&hit.id)).collect();
        let top3: Vec<String> = main.iter().take(3).cloned().collect();
        let mut fail =
            |why: String| failures.push(format!("{:?} ({}): {why}", query.q, query.lang));
        if let Some(expect) = &query.expect {
            if !top3.contains(expect) {
                fail(format!("{expect} not in the top 3 {top3:?}"));
            }
        }
        if let Some(expect) = &query.expect_more {
            if main.contains(expect) || !more.contains(expect) {
                fail(format!("{expect} not only under more: {main:?} / {more:?}"));
            }
        }
        if query.none && (!main.is_empty() || !more.is_empty()) {
            fail(format!("results: {main:?} / {more:?}"));
        }
        let explained = results
            .main
            .iter()
            .chain(&results.more)
            .all(|hit| hit.why.is_empty() != query.advanced);
        if !explained {
            fail("why is given in Advanced only".to_string());
        }
        if top3 != query.top3 {
            fail(format!("top 3 {top3:?}, snapshot {:?}", query.top3));
        }
        snapshot.push(format!(
            "{:?} ({}): {top3:?} more {more:?}",
            query.q, query.lang
        ));
    }
    assert!(
        failures.is_empty(),
        "{}\n\nwhat the index gives now:\n{}",
        failures.join("\n"),
        snapshot.join("\n")
    );
}

/// Basic and Advanced give the same results in the same order; Advanced
/// only adds why.
#[test]
fn advanced_ranks_like_basic() {
    let index = SearchIndex::build(corpus(), &"fr".parse().unwrap());
    for query in [
        "firfox",
        "navigateur",
        "libre office",
        "linux",
        "mes",
        "jeux",
    ] {
        let basic = index.search(query, Disclosure::Basic, 10);
        let advanced = index.search(query, Disclosure::Advanced, 10);
        let ids = |hits: &[Hit]| hits.iter().map(|hit| hit.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&basic.main), ids(&advanced.main), "{query}");
        assert_eq!(ids(&basic.more), ids(&advanced.more), "{query}");
        assert!(
            advanced.main.iter().all(|hit| !hit.why.is_empty()),
            "{query}"
        );
    }
}

/// What Advanced says of the first result, on real data.
#[test]
fn advanced_says_why_the_first_result_matched() {
    let index = SearchIndex::build(corpus(), &"fr".parse().unwrap());
    let why = |query: &str| {
        let results = index.search(query, Disclosure::Advanced, 3);
        let first = &results.main[0];
        (label(&first.id), first.why.clone())
    };
    let why_of = |term: &str, field, word: &str, how| Why {
        term: term.to_string(),
        field,
        word: word.to_string(),
        how,
    };
    assert_eq!(
        why("firfox"),
        (
            "org.mozilla.firefox".to_string(),
            vec![why_of("firfox", Field::Name, "firefox", How::Typo)]
        )
    );
    assert_eq!(
        why("keepass"),
        (
            "org.keepassxc.KeePassXC.desktop".to_string(),
            vec![why_of("keepass", Field::Name, "keepassxc", How::Prefix)]
        )
    );
    assert_eq!(
        why("navigateur"),
        (
            "org.mozilla.firefox".to_string(),
            vec![why_of(
                "navigateur",
                Field::Category,
                "WebBrowser",
                How::Synonym
            )]
        )
    );
}
