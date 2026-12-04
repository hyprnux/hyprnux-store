//! The budget of sorting and filtering: on a snapshot of 15,000 items, each
//! sort and filter combination, and each search with filters (which now
//! reads every match before cutting the lists), stays under 15 ms median,
//! the search budget (`search/latency.rs`). The worst run is printed, never
//! checked, for the reason given there. The snapshot is built the way the
//! app builds it, from invented, deterministic rows (licenses of every
//! verdict, some build dates missing, a fifth of the items also offered by
//! Flatpak); then the test prints the median and worst of each run:
//!
//! ```text
//! cargo test --release -- --ignored --nocapture listing_latency
//! ```
//!
//! Only a release build checks the budget; a debug build checks the results
//! alone.

use std::time::{Duration, Instant};

use super::*;
use crate::backend::pacman::index::{OfferedRow, PackageRow};
use crate::backend::pacman::questions::ShownText;
use crate::backend::pacman::syncdb::LicenseText;
use crate::catalog::appstream::{self, Origin};
use crate::catalog::search::Disclosure;
use crate::catalog::snapshot::{ItemSource, Snapshot};
use crate::catalog::swcatalog::{CollectionName, State, SwCatalog};
use crate::ident::SourceId::{Flatpak, Pacman};
use crate::ui::search::{find_with, MAIN_LIMIT};

const ITEMS: usize = 15_000;
const MEDIAN_BUDGET: Duration = Duration::from_millis(15);
const RUNS: usize = 20;

const SYLLABLES: [&str; 12] = [
    "ka", "lo", "mi", "ra", "ven", "tor", "bel", "sun", "dri", "pha", "nox", "qui",
];
const LICENSES: [&str; 6] = [
    "GPL-3.0-or-later",
    "MIT",
    "Apache-2.0",
    "CC-BY-NC-4.0",
    "custom",
    "LicenseRef-something",
];

fn synthetic() -> Snapshot {
    let mut seed = 0x5eed_1234_abcd_9876_u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    let mut components = String::new();
    let mut rows = Vec::with_capacity(ITEMS);
    for i in 0..ITEMS {
        let syllables = 2 + next() % 3;
        let word: String = (0..syllables)
            .map(|_| SYLLABLES[next() % SYLLABLES.len()])
            .collect();
        let package = format!("{word}{i}");
        match next() % 20 {
            0..=11 => components.push_str(&format!(
                "<component type=\"desktop-application\"><id>org.synthetic.{package}</id>\
                 <name>{word} {i}</name><summary>A fast simple app</summary>\
                 <pkgname>{package}</pkgname></component>"
            )),
            12..=14 => components.push_str(&format!(
                "<component type=\"console-application\"><id>org.synthetic.{package}</id>\
                 <name>{word} {i}</name><summary>A fast simple tool</summary>\
                 <pkgname>{package}</pkgname></component>"
            )),
            _ => {}
        }
        // One license in two, none in five.
        let licenses = match next() % 10 {
            0 | 1 => Vec::new(),
            n => LicenseText::new(LICENSES[n % LICENSES.len()])
                .into_iter()
                .collect(),
        };
        rows.push(PackageRow {
            name: package.parse().unwrap(),
            offered: Some(OfferedRow {
                repo: "extra".parse().unwrap(),
                version: Some(ShownText::new("1-1")),
                summary: Some(ShownText::new("A public test package")),
                download_bytes: None,
                installed_bytes: None,
                licenses,
                build_date: (next() % 8 != 0)
                    .then(|| 1_600_000_000 + (next() % 100_000_000) as u64),
                pinned: true,
                url: None,
            }),
            installed: None,
        });
    }
    let xml = format!("<components version=\"1.0\">{components}</components>");
    let catalog = SwCatalog {
        state: State::Present,
        collections: vec![(
            CollectionName::parse("extra.xml").unwrap(),
            appstream::parse(xml.as_bytes(), &Origin::default()).unwrap(),
        )],
        unread: Vec::new(),
    };
    let mut snapshot = Snapshot::build(&rows, &catalog, &"en".parse().unwrap(), 1, None);
    for (at, item) in snapshot.items.iter_mut().enumerate() {
        if at % 5 == 0 {
            item.sources.push(ItemSource {
                source: Flatpak,
                repos: Vec::new(),
            });
        }
    }
    snapshot
}

fn query(sort: Sort, free_only: bool, sources: &[SourceId]) -> ListQuery {
    ListQuery {
        sort,
        filters: Filters {
            free_only,
            sources: sources.iter().copied().collect(),
            picks_only: false,
        },
    }
}

fn median_and_worst(mut times: Vec<Duration>) -> (Duration, Duration) {
    times.sort();
    (times[times.len() / 2], times[times.len() - 1])
}

/// Runs `work` [`RUNS`] times, prints and returns the median.
fn measure<T>(label: &str, mut work: impl FnMut() -> T) -> (Duration, T) {
    let mut times = Vec::with_capacity(RUNS);
    let mut last = work();
    for _ in 0..RUNS {
        let started = Instant::now();
        last = work();
        times.push(started.elapsed());
    }
    let (median, worst) = median_and_worst(times);
    println!("{label}: median {median:?}, worst {worst:?}");
    (median, last)
}

#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "wall-clock budget: run alone by the gate's latency step, never by the package build"
)]
fn listing_latency() {
    let started = Instant::now();
    let snapshot = synthetic();
    println!(
        "items {}  build {:?}  apps {} tools {}",
        snapshot.items.len(),
        started.elapsed(),
        snapshot.counts.apps,
        snapshot.counts.tools
    );
    assert_eq!(snapshot.items.len(), ITEMS);
    let everything: Vec<usize> = (0..snapshot.items.len()).collect();
    let mut medians = Vec::new();

    // The engine alone, on every item.
    let combos = [
        ("A-Z, no filter", query(Sort::Name, false, &[])),
        (
            "recently updated, no filter",
            query(Sort::Updated, false, &[]),
        ),
        ("relevance, free", query(Sort::Relevance, true, &[])),
        ("A-Z, free", query(Sort::Name, true, &[])),
        ("updated, flatpak", query(Sort::Updated, false, &[Flatpak])),
        (
            "updated, free + flatpak",
            query(Sort::Updated, true, &[Flatpak]),
        ),
    ];
    for (label, list) in &combos {
        let (median, listing) = measure(&format!("engine {label}"), || {
            list.apply(&snapshot.items, &everything)
        });
        assert_eq!(listing.counts.candidates, ITEMS);
        assert_eq!(listing.items.len(), listing.counts.kept);
        assert!(listing.counts.kept <= ITEMS);
        if list.filters.is_empty() {
            assert_eq!(listing.counts.kept, ITEMS);
        } else {
            assert!(listing.counts.kept < ITEMS, "{label}");
            assert!(listing.counts.kept > 0, "{label}");
        }
        medians.push((median, format!("engine {label}")));
    }

    // A whole search: every match is read, filtered and sorted, then cut.
    let queries = ["m", "ka", "fast", "kalomir", "fast simple app", "zzzzqx"];
    for text in queries {
        for (label, list) in &combos {
            let (median, found) = measure(&format!("search {text:?}, {label}"), || {
                find_with(&snapshot, text, list)
            });
            assert!(found.apps.len() + found.tools.len() <= MAIN_LIMIT);
            assert!(found.more.len() <= MAIN_LIMIT);
            if text == "zzzzqx" {
                assert_eq!(found.matched, 0);
                assert!(found.is_empty());
            }
            medians.push((median, format!("search {text:?}, {label}")));
        }
    }
    // What reading every match costs over the old cut at the limit, in the
    // index alone.
    for limit in [MAIN_LIMIT, usize::MAX] {
        measure(&format!("index alone, limit {limit}"), || {
            snapshot
                .search
                .search("fast simple app", Disclosure::Basic, limit)
        });
    }
    let (slowest, label) = medians.iter().max().cloned().unwrap();
    println!("slowest median {slowest:?} ({label})");
    // Pacman alone offers every item: the source filter is a choice only
    // once something else does.
    assert!(snapshot
        .items
        .iter()
        .any(|item| item.sources.iter().any(|s| s.source == Pacman)));
    if !cfg!(debug_assertions) {
        assert!(
            slowest <= MEDIAN_BUDGET,
            "{label} takes {slowest:?} (median), over the {MEDIAN_BUDGET:?} budget"
        );
    }
}
