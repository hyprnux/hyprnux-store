//! The search budget: on 15,000 documents, each query under 15 ms median
//! and 95 % of all runs under 100 ms. The worst run is printed, never
//! checked: tests run in parallel and other builds share the machine, so
//! one slow run proves nothing. The test builds a deterministic synthetic
//! catalog (invented names, French and English text, every kind) with one
//! known app planted in it, checks that the known app is found, then prints
//! the build, the heap and the median and worst of each query:
//!
//! ```text
//! cargo test --release -- --ignored --nocapture search_latency
//! ```
//!
//! Only a release build checks the budget; a debug build checks the
//! results alone.

use std::time::{Duration, Instant};

use super::*;

const DOCS: usize = 15_000;
const MEDIAN_BUDGET: Duration = Duration::from_millis(15);
const P95_BUDGET: Duration = Duration::from_millis(100);
const RUNS: usize = 20;

const SYLLABLES: [&str; 24] = [
    "ka", "lo", "mi", "ra", "ven", "tor", "bel", "sun", "dri", "pha", "nox", "qui", "zel", "mar",
    "tis", "gro", "fen", "lu", "op", "cy", "dax", "wen", "sho", "bri",
];
const WORDS_EN: [&str; 16] = [
    "fast", "simple", "editor", "viewer", "player", "manager", "client", "tool", "library",
    "music", "video", "image", "network", "office", "game", "terminal",
];
const WORDS_FR: [&str; 16] = [
    "rapide",
    "simple",
    "éditeur",
    "visionneuse",
    "lecteur",
    "gestionnaire",
    "client",
    "outil",
    "bibliothèque",
    "musique",
    "vidéo",
    "image",
    "réseau",
    "bureautique",
    "jeu",
    "terminal",
];
const CATEGORIES: [&str; 12] = [
    "WebBrowser",
    "Email",
    "Office",
    "WordProcessor",
    "Graphics",
    "Viewer",
    "Audio",
    "Video",
    "Player",
    "Game",
    "TerminalEmulator",
    "Utility",
];

/// A xorshift generator: the same catalog on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 as usize
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.next() % items.len()]
    }
}

fn word(rng: &mut Rng) -> String {
    let syllables = 2 + rng.next() % 3;
    (0..syllables).map(|_| rng.pick(&SYLLABLES)).collect()
}

fn sentence(rng: &mut Rng, words: &[&str]) -> String {
    let count = 4 + rng.next() % 6;
    (0..count)
        .map(|_| rng.pick(words))
        .collect::<Vec<_>>()
        .join(" ")
}

fn synthetic(count: usize) -> Vec<SearchDoc> {
    let mut rng = Rng(0x5eed_1234_abcd_9876);
    let fr: Lang = "fr".parse().unwrap();
    let mut docs: Vec<SearchDoc> = (0..count)
        .map(|i| {
            let base = word(&mut rng);
            let mut name = base[..1].to_uppercase() + &base[1..];
            if rng.next().is_multiple_of(3) {
                name = format!("{name} {}", rng.pick(&WORDS_EN));
            }
            let kind = match rng.next() % 20 {
                0..=11 => Kind::Application,
                12..=14 => Kind::Tool,
                _ => Kind::System,
            };
            let package: PackageName = format!("{base}{i}").parse().unwrap();
            let id = match kind {
                Kind::System => DocId::Package(PackageKey::Pacman {
                    repo: Some("extra".parse().unwrap()),
                    name: package.clone(),
                }),
                _ => DocId::App(format!("org.synthetic.{base}{i}").parse().unwrap()),
            };
            let keywords: Vec<String> = (0..3).map(|_| rng.pick(&WORDS_EN).to_string()).collect();
            let mots: Vec<String> = (0..3).map(|_| rng.pick(&WORDS_FR).to_string()).collect();
            SearchDoc {
                id,
                name: Localized::untranslated(name),
                aliases: Vec::new(),
                packages: vec![package],
                keywords: Localized::untranslated(keywords).with(Some(fr.clone()), mots),
                categories: (0..2).map(|_| rng.pick(&CATEGORIES).to_string()).collect(),
                summary: Localized::untranslated(sentence(&mut rng, &WORDS_EN))
                    .with(Some(fr.clone()), sentence(&mut rng, &WORDS_FR)),
                jobs: Localized::new(),
                tagline: Localized::new(),
                kind,
                installed: i % 7 == 0,
                editorial: i % 50 == 0,
            }
        })
        .collect();
    docs.insert(
        count / 2,
        SearchDoc {
            categories: vec!["Network".to_string(), "WebBrowser".to_string()],
            ..SearchDoc::package(
                PackageKey::Pacman {
                    repo: Some("extra".parse().unwrap()),
                    name: "firefox".parse().unwrap(),
                },
                "firefox".parse().unwrap(),
                Localized::untranslated("Fast, Private & Safe Web Browser".to_string()),
                Kind::Application,
                true,
            )
        },
    );
    docs
}

fn median_and_worst(mut times: Vec<Duration>) -> (Duration, Duration) {
    times.sort();
    (times[times.len() / 2], times[times.len() - 1])
}

#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "wall-clock budget: run alone by the gate's latency step, never by the package build"
)]
fn search_latency() {
    let docs = synthetic(DOCS);
    let started = Instant::now();
    let index = SearchIndex::build(docs, &"fr".parse().unwrap());
    let build = started.elapsed();
    assert_eq!(index.len(), DOCS + 1);
    println!(
        "documents {}  build {build:?}  heap {:.1} MiB",
        index.len(),
        index.heap_bytes() as f64 / (1024.0 * 1024.0)
    );

    let long = "lecteur vidéo ".repeat(SEARCH_QUERY_MAX / 14 + 1);
    let queries = [
        "m",
        "ka",
        "lib",
        "firefox",
        "firfox",
        "navigateur",
        "navigateur web",
        "lecteur vidéo",
        "éditeur",
        "kalomir",
        "venortis",
        "gestionnaire de fichiers",
        "simple rapide lecteur",
        "ka lo mi ra ven tor bel sun",
        long.as_str(),
        "zzzzqx",
    ];
    let mut medians = Vec::new();
    let mut all: Vec<Duration> = Vec::new();
    for text in queries {
        let mut times = Vec::with_capacity(RUNS);
        let mut results = Results::default();
        for _ in 0..RUNS {
            let started = Instant::now();
            results = index.search(text, Disclosure::Advanced, 50);
            times.push(started.elapsed());
        }
        all.extend(&times);
        let (median, worst) = median_and_worst(times);
        medians.push((median, text));
        println!(
            "search {:?}: {} matched, median {median:?}, worst {worst:?}",
            text.chars().take(30).collect::<String>(),
            results.matched
        );
        if matches!(text, "firefox" | "firfox") {
            assert_eq!(results.main[0].id.text(), "firefox", "{text}");
        }
        if text == "zzzzqx" {
            assert_eq!(results.matched, 0);
        }
    }
    let (slowest, text) = medians.iter().copied().max().unwrap();
    all.sort();
    let p95 = all[(all.len() * 95).div_ceil(100) - 1];
    let worst = all[all.len() - 1];
    println!(
        "slowest median {slowest:?}, p95 of {} runs {p95:?}, worst {worst:?}",
        all.len()
    );
    if !cfg!(debug_assertions) {
        assert!(
            slowest <= MEDIAN_BUDGET,
            "{text:?} takes {slowest:?} (median), over the {MEDIAN_BUDGET:?} budget"
        );
        assert!(
            p95 <= P95_BUDGET,
            "95 % of the searches take up to {p95:?}, over the {P95_BUDGET:?} budget"
        );
    }
}
