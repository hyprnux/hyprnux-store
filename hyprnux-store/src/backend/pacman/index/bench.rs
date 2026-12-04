//! The search budget: under 50 ms on about 15,000 packages. An `#[ignore]`d
//! test, since it builds a large system and its numbers only mean something
//! in a release build:
//!
//! ```text
//! cargo test --release -- --ignored --nocapture pacman_index_benchmark
//! ```
//!
//! It builds an in-memory system of 15,000 sync packages in three
//! repositories and 1,500 installed ones, then prints the cold build, the
//! rebuild with every database kept, and the median and worst of 20 runs of
//! each search. In a release build it fails when a search takes 50 ms or
//! more.

use std::time::{Duration, Instant};

use super::*;
use crate::backend::pacman::conf::read_repo_order;
use crate::backend::transaction::FingerprintInput;
use crate::test_support::{conf_dump_all, pacman_sandbox, TestPkg};

const SEARCH_BUDGET: Duration = Duration::from_millis(50);
const RUNS: usize = 20;

const PREFIXES: [&str; 12] = [
    "python", "lib", "qt6", "gtk4", "perl", "ruby", "rust", "go", "kde", "gnome", "texlive", "ttf",
];
const TOPICS: [&str; 10] = [
    "video player",
    "image viewer",
    "text editor",
    "network tool",
    "audio codec",
    "font collection",
    "terminal emulator",
    "build system",
    "database driver",
    "theme and icons",
];

fn packages(repo: &str, count: usize) -> Vec<TestPkg> {
    (0..count)
        .map(|i| {
            let prefix = PREFIXES[i % PREFIXES.len()];
            let topic = TOPICS[(i / PREFIXES.len()) % TOPICS.len()];
            TestPkg::sync(
                &format!("{prefix}-{repo}{i}"),
                "1.0-1",
                &format!("A {topic} for the {repo} repository"),
            )
        })
        .collect()
}

fn median_and_worst(mut times: Vec<Duration>) -> (Duration, Duration) {
    times.sort();
    (times[times.len() / 2], times[times.len() - 1])
}

#[test]
#[ignore = "benchmark: cargo test --release -- --ignored --nocapture pacman_index_benchmark"]
fn pacman_index_benchmark() {
    let core = packages("core", 300);
    let extra = packages("extra", 13_700);
    let own = packages("hyprnux-core", 1_000);
    let installed: Vec<TestPkg> = extra
        .iter()
        .step_by(9)
        .take(1_500)
        .map(|package| {
            TestPkg::local(
                &package.name,
                "1.0-1",
                "Installed",
                (package.name.len() % 2 == 0).then_some("1"),
            )
        })
        .collect();
    let sandbox = pacman_sandbox(
        "pacman-bench",
        &[("core", &core), ("extra", &extra), ("hyprnux-core", &own)],
        &installed,
    );
    let runtime = sandbox.runtime();
    let order = || read_repo_order(&conf_dump_all(&["core", "extra", "hyprnux-core"]));
    let mut cache = RepoIndexCache::new();
    let build = |cache: &mut RepoIndexCache| {
        let started = Instant::now();
        let copy = RuntimeDbCopy::prepare(&runtime, &sandbox.root).unwrap();
        let parts = IndexParts::read(
            &sandbox.root,
            &copy,
            order(),
            DbFingerprint::of(&[FingerprintInput::Contents(Vec::new())]),
            cache,
        )
        .unwrap();
        let index = PacmanIndex::build(parts).unwrap();
        (index, started.elapsed())
    };

    let (index, cold) = build(&mut cache);
    let (_, warm) = build(&mut cache);
    println!(
        "packages {}  installed {}  cold build {cold:?}  rebuild with the databases kept {warm:?}",
        index.len(),
        index.installed().len(),
    );

    let mut worst_of_all = Duration::ZERO;
    for text in ["a", "lib", "video player", "python-", "go-extra13", "zzzz"] {
        let query = SearchQuery::new(text).unwrap();
        let mut times = Vec::with_capacity(RUNS);
        let mut hits = 0;
        for _ in 0..RUNS {
            let started = Instant::now();
            hits = index.search(&query).len();
            times.push(started.elapsed());
        }
        let (median, worst) = median_and_worst(times);
        worst_of_all = worst_of_all.max(worst);
        println!("search {text:?}: {hits} results, median {median:?}, worst {worst:?}");
    }
    if !cfg!(debug_assertions) {
        assert!(
            worst_of_all < SEARCH_BUDGET,
            "a search took {worst_of_all:?}, over the {SEARCH_BUDGET:?} budget"
        );
    }
}
