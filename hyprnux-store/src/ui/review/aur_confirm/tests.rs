//! The AUR flow's strings, read as a person reads them: the build's plan
//! with its pinned downloads, the install, the causes of a prepare that
//! failed, the phases, in both languages and both levels.

use std::collections::BTreeSet;

use serde_json::{json, Value};

use super::facts::*;
use super::prepare::{HandRefusal, PrepareFailure, PrepareInputs, PreparedRef, Preparer};
use super::state::{Ask, StartRefusal};
use crate::actions::AurShown;
use crate::aur::recipe::{PrepareError, RecipeChanged};
use crate::backend::pacman::syncdb::{DbReadError, DbReadKind};
use crate::catalog::community::VariantKind;
use crate::helper::aur::protocol::{AurOutcome, AurPhase, AurPhaseMessage, BuildPlan, Built};
use crate::i18n::wording::{forbidden_words, promise_words};
use crate::i18n::{french_typography, keys, I18n};
use crate::ident::AurBase;
use crate::planner::aur_runner::AskId;
use crate::planner::StoreError;
use crate::runners::ConfirmBlocked;
use crate::ui::level::Level;
use crate::ui::review::aur::model::ModelError;

pub(crate) const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
pub(crate) const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
pub(crate) const TREE: &str = "fedcba9876543210fedcba9876543210fedcba98";
const ID: &str = "0123456789abcdef";
const BUILT_FILE: &str = "aurpaint-git-r12.abc1234-1-x86_64.pkg.tar.zst";

/// The warning for a pinned download, shortened
///: its heading says the author gave no check.
const PINNED_FR: &str =
    "La Boutique épingle les octets reçus, sans pouvoir prouver qu’ils sont intacts.";

/// No test reaches the AUR: the window's tests prepare through this one
/// unless they hand their own.
pub(crate) struct Offline;

impl Preparer for Offline {
    fn prepare(&self, _inputs: PrepareInputs) -> Result<PreparedRef, PrepareFailure> {
        Err(PrepareFailure::NoNetwork)
    }
}

fn source(file: &str, bytes: u64) -> Value {
    json!({
        "file": file,
        "url": format!("https://example.org/{file}"),
        "sum": {"algo": "sha256", "hex": SHA},
        "bytes": bytes,
        "pinned": false,
    })
}

/// Two recipes: `libpaint`, built without the network, then
/// `aurpaint-git`, which needs it, built with the network from a git tag
/// and two downloads. `pinned` lists the downloads (node, source) the
/// store pinned itself.
pub(crate) fn plan(pinned: &[(usize, usize)]) -> BuildPlan {
    let mut nodes = vec![
        json!({
            "base": "libpaint",
            "version": "0.3-2",
            "pkgnames": ["libpaint"],
            "repo_deps": [],
            "aur_deps": [],
            "sources": [source("libpaint-0.3.tar.gz", 2048)],
            "git": [],
            "network": false,
            "fetchers": [],
            "ignore_arch": false,
        }),
        json!({
            "base": "aurpaint-git",
            "version": "r12.abc1234-1",
            "pkgnames": ["aurpaint-git"],
            "repo_deps": [{"repo": "extra", "name": "zlib", "version": "1:1.3.1-2"}],
            "aur_deps": [0],
            "sources": [source("icons.tar.gz", 4096), source("fonts.zip", 1_048_576)],
            "git": [{
                "name": "aurpaint",
                "url": "https://example.org/aurpaint.git",
                "ref": {"kind": "tag", "value": "v1.0"},
                "commit": COMMIT,
                "tree": TREE,
                "bundle_bytes": 100,
            }],
            "network": true,
            "fetchers": ["cargo"],
            "ignore_arch": false,
        }),
    ];
    for &(node, source) in pinned {
        nodes[node]["sources"][source]["pinned"] = json!(true);
    }
    serde_json::from_value(json!({
        "id": ID,
        "nodes": nodes,
        "fetched_bytes": 110,
        "download_bytes": 2000,
        "base_tree": "updated",
        "resolvers": ["9.9.9.9"],
    }))
    .unwrap()
}

fn summary() -> Value {
    json!({
        "install_script": null,
        "setid_entries": 0,
        "outside_usr": 1,
        "systemd_units": 0,
        "pacman_hooks": 0,
        "entries": 40,
    })
}

/// The install of what [`built`] made, with `zlib` from the system's
/// sources, and one app taken away.
pub(crate) fn outcome() -> AurOutcome {
    serde_json::from_value(json!({
        "id": ID,
        "verb": "install_aur",
        "files": [BUILT_FILE],
        "plan": [
            {"source": "repo", "repo": "extra", "name": "zlib", "version": "1.3-1",
             "action": "install", "third_party": null},
            {"source": "built", "name": "aurpaint-git", "version": "r12.abc1234-1",
             "action": "install", "file": BUILT_FILE, "summary": summary()},
        ],
        "replacements": [],
        "removals": [{"name": "oldpaint", "version": "1-1"}],
        "download_bytes": 5000,
        "commit_argv": [["pacman", "-U", "--", "/run/x"]],
    }))
    .unwrap()
}

pub(crate) fn built() -> Built {
    serde_json::from_value(json!({
        "id": ID,
        "packages": [{
            "node": 1,
            "name": "aurpaint-git",
            "version": "r12.abc1234-1",
            "file": BUILT_FILE,
            "sha256": SHA,
            "size": 3_000_000,
            "summary": summary(),
        }],
    }))
    .unwrap()
}

fn i18n(tag: &str) -> I18n {
    I18n::builtin_for(tag)
}

/// The plan's facts for the author's binary: taken by the preference
/// (`silent`) or by the person, with `others` to offer.
fn binary_facts(plan: &BuildPlan, silent: bool, others: &[VariantKind], i18n: &I18n) -> BuildFacts {
    BuildFacts::of(
        plan,
        BuildInputs {
            name: "AurPaint",
            full_hashes: false,
            prebuilt: &BTreeSet::from([0]),
            silent_binary: silent,
            others,
            details_open: false,
        },
        i18n,
    )
}

fn build_facts(
    plan: &BuildPlan,
    full_hashes: bool,
    prebuilt: &BTreeSet<usize>,
    details_open: bool,
    i18n: &I18n,
) -> BuildFacts {
    BuildFacts::of(
        plan,
        BuildInputs {
            name: "AurPaint",
            full_hashes,
            prebuilt,
            silent_binary: false,
            others: &[],
            details_open,
        },
        i18n,
    )
}

/// The downloads the store pinned, each on its own line with
/// its sha256 (shortened in Basic, whole in Advanced) and « no integrity
/// check from the author », under the pinned warning; one « Construire »
/// for them all, with no tick of their own.
#[test]
fn each_pinned_download_has_its_own_line_and_one_confirmation_covers_them() {
    let plan = plan(&[(1, 0), (1, 1)]);
    assert_eq!(
        pinned_sources(&plan),
        [
            SourceAt { node: 1, source: 0 },
            SourceAt { node: 1, source: 1 }
        ]
    );
    let en = i18n("en");
    let basic = build_facts(&plan, false, &BTreeSet::new(), false, &en);
    assert_eq!(basic.pinned.len(), 2);
    assert_eq!(
        basic.pinned[0].line,
        format!("icons.tar.gz · {}", crate::ui::format::size(&en, 4096))
    );
    assert_eq!(
        basic.pinned[1].line,
        format!("fonts.zip · {}", crate::ui::format::size(&en, 1_048_576))
    );
    for pinned in &basic.pinned {
        assert_eq!(
            pinned.sha256,
            ("SHA-256".to_string(), "0123456789ab…".to_string())
        );
        assert_eq!(pinned.no_check, "No integrity check from the author");
        // The protocol does not say yet whether a weak sum matched too.
        assert_eq!(pinned.weak, None);
    }
    let advanced = build_facts(&plan, true, &BTreeSet::new(), false, &en);
    for pinned in &advanced.pinned {
        assert_eq!(pinned.sha256.1, SHA);
    }
    assert_eq!(basic.confirm, "Build");
    let ask = Ask::Build {
        ask: AskId(1),
        plan: Box::new(plan.clone()),
    };
    assert_eq!(ask.id(), AskId(1));
}

/// The warning, word for word, once above the pinned downloads.
#[test]
fn the_pinned_downloads_come_under_security_s_sentence() {
    let fr = i18n("fr");
    let facts = build_facts(&plan(&[(1, 1)]), false, &BTreeSet::new(), false, &fr);
    let (heading, warning) = facts.pinned_heading.expect("a pinned download");
    assert!(!heading.is_empty());
    assert_eq!(warning, french_typography(PINNED_FR));
    assert_eq!(facts.pinned.len(), 1);
    assert_eq!(
        facts.pinned[0].no_check,
        "Aucun contrôle d’intégrité de l’auteur"
    );
    assert_eq!(facts.confirm, "Construire");
}

#[test]
fn a_plan_without_pinned_downloads_lists_none() {
    let facts = build_facts(&plan(&[]), false, &BTreeSet::new(), false, &i18n("en"));
    assert_eq!(facts.pinned_heading, None);
    assert!(facts.pinned.is_empty());
}

/// Each recipe with its version, and the network as it was ticked in the
/// review: in Basic on each recipe, in the details as its exact row.
#[test]
fn each_recipe_says_its_network_as_ticked() {
    let en = i18n("en");
    let facts = build_facts(&plan(&[]), false, &BTreeSet::new(), true, &en);
    assert_eq!(facts.nodes[0].title, "libpaint 0.3-2");
    assert_eq!(facts.nodes[1].title, "aurpaint-git r12.abc1234-1");
    assert_eq!(
        facts.nodes[0].network,
        en.t(keys::AUR_CONFIRM_BUILD_NETWORK_OFF)
    );
    assert_eq!(
        facts.nodes[1].network,
        en.t(keys::AUR_CONFIRM_BUILD_NETWORK_ON)
    );
    let details = facts.details.expect("open");
    let texts = details.texts();
    let network = en.t(keys::AUR_CONFIRM_ADVANCED_NETWORK);
    let rows: Vec<&str> = texts
        .windows(2)
        .filter(|pair| pair[0] == network)
        .map(|pair| pair[1])
        .collect();
    assert_eq!(rows, ["denied", "allowed"]);
}

/// A `-git` source shows the commit and the tree the helper pinned, with
/// what the build container gets, the fetchers and the resolvers.
#[test]
fn the_details_show_a_git_source_s_commit_and_tree() {
    let en = i18n("en");
    let closed = build_facts(&plan(&[]), false, &BTreeSet::new(), false, &en);
    assert_eq!(closed.details, None);
    let open = build_facts(&plan(&[]), false, &BTreeSet::new(), true, &en);
    let details = open.details.expect("open");
    let texts = details.texts();
    let after = |key: &str| {
        texts
            .iter()
            .position(|text| *text == key)
            .and_then(|at| texts.get(at + 1))
            .copied()
    };
    assert_eq!(after("Commit"), Some(COMMIT));
    assert_eq!(after("Tree"), Some(TREE));
    assert!(texts.contains(&"extra/zlib"), "{texts:?}");
    assert!(texts.contains(&"1:1.3.1-2"));
    assert_eq!(after("Download tools"), Some("cargo"));
    assert_eq!(after("Built after"), Some("libpaint"));
    assert_eq!(after("DNS resolvers"), Some("9.9.9.9"));
    assert!(
        texts
            .iter()
            .any(|text| text.starts_with("https://example.org/aurpaint.git at v1.0")),
        "{texts:?}"
    );
}

/// The `-bin` line, once the variant picker chooses a prebuilt one.
#[test]
fn a_prebuilt_recipe_says_it_is_not_built_here() {
    let fr = i18n("fr");
    let facts = build_facts(&plan(&[]), false, &BTreeSet::from([1]), false, &fr);
    assert_eq!(facts.nodes[0].prebuilt, None);
    assert_eq!(
        facts.nodes[1].prebuilt.as_deref(),
        Some("Binaire de l’auteur, pas construit sur votre ordinateur, source non relue")
    );
}

/// A recipe not made for this computer that the person chose to build
/// anyway (« Essayer quand même » in the review) says so again, with no
/// tick of its own.
#[test]
fn a_recipe_built_against_its_architecture_says_so_without_a_tick() {
    let mut plan = plan(&[]);
    let mut value = serde_json::to_value(&plan).unwrap();
    value["nodes"][1]["ignore_arch"] = json!(true);
    plan = serde_json::from_value(value).unwrap();
    let fr = i18n("fr");
    let facts = build_facts(&plan, false, &BTreeSet::new(), false, &fr);
    assert_eq!(facts.nodes[0].ignore_arch, None);
    assert_eq!(
        facts.nodes[1].ignore_arch.as_deref(),
        Some(
            french_typography("Pas prévue pour cet ordinateur : construction à vos risques.")
                .as_str()
        )
    );
    assert!(facts.pinned.is_empty());
}

/// The install: what was built and what it needs, each with its size,
/// then what it takes away.
#[test]
fn the_install_lists_what_was_built_and_what_it_needs() {
    let en = i18n("en");
    let built = built();
    let facts = InstallFacts::of("AurPaint", &outcome(), Some(&built), false, &en);
    assert_eq!(facts.title, "Install AurPaint?");
    assert_eq!(facts.lines.len(), 2);
    assert_eq!(facts.lines[0].0, "zlib");
    assert_eq!(facts.lines[0].1, "1.3-1 · needed to run it");
    assert_eq!(facts.lines[1].0, "aurpaint-git");
    assert_eq!(
        facts.lines[1].1,
        format!(
            "r12.abc1234-1 · built here · {}",
            crate::ui::format::size(&en, 3_000_000)
        )
    );
    assert_eq!(
        facts.summary,
        en.t_count_with(
            keys::REVIEW_INSTALL_SUMMARY_SIZE,
            2,
            &[("size", &crate::ui::format::size(&en, 3_005_000))],
        )
    );
    assert_eq!(facts.notes, ["1 other item will be removed or replaced"]);
    assert_eq!(facts.details, None);
    let open = InstallFacts::of("AurPaint", &outcome(), Some(&built), true, &en);
    let texts = open.details.expect("open").texts().join("\n");
    assert!(texts.contains(SHA), "{texts}");
    assert!(texts.contains("extra/zlib"));
    assert!(texts.contains("oldpaint"));
}

fn base(name: &str) -> AurBase {
    AurBase::new(name.parse().unwrap())
}

fn changed() -> RecipeChanged {
    RecipeChanged {
        base: base("aurpaint-git"),
        file: "PKGBUILD".parse().unwrap(),
    }
}

/// Every cause of a prepare that failed the window maps, with the
/// sentence it must get.
fn failures() -> Vec<(PrepareFailure, crate::i18n::Key)> {
    #[cfg_attr(not(feature = "net"), allow(unused_mut))]
    let mut failures = vec![
        (
            PrepareFailure::Prepare(PrepareError::WrongBase {
                asked: base("aurpaint-git"),
                found: base("otherpaint"),
            }),
            keys::AUR_FLOW_FAILED_WRONG,
        ),
        (
            PrepareFailure::Prepare(PrepareError::Model(ModelError::TooMany)),
            keys::AUR_FLOW_FAILED_TOO_BIG,
        ),
        (
            PrepareFailure::Prepare(PrepareError::Model(ModelError::NoPkgbuild)),
            keys::AUR_FLOW_FAILED_UNREADABLE,
        ),
        (
            PrepareFailure::Prepare(PrepareError::NoCache),
            keys::AUR_FLOW_FAILED_DEV_BUILD,
        ),
        (
            PrepareFailure::Prepare(PrepareError::Cancelled),
            keys::AUR_FLOW_FAILED_STOPPED,
        ),
        (
            PrepareFailure::DbRead(DbReadError::new(
                "/var/lib/pacman/sync/core.db",
                DbReadKind::NotOwned,
            )),
            keys::AUR_FLOW_FAILED_SYSTEM,
        ),
        (PrepareFailure::AurOff, keys::AUR_FLOW_FAILED_OFF),
        (PrepareFailure::NoPacman, keys::AUR_FLOW_FAILED_NO_MANAGER),
        (PrepareFailure::NoIndex, keys::AUR_FLOW_FAILED_NO_INDEX),
        (PrepareFailure::NoNetwork, keys::AUR_FLOW_FAILED_NO_NETWORK),
        (
            PrepareFailure::Stopped(StoreError::JobLost),
            keys::AUR_FLOW_FAILED_INTERNAL,
        ),
        // An app installed outside the store, checked again.
        (
            PrepareFailure::Hand(HandRefusal::NotListed("aurpaint".parse().unwrap())),
            keys::AUR_FLOW_FAILED_NOT_FOUND,
        ),
        (
            PrepareFailure::Hand(HandRefusal::Answer {
                name: "aurpaint".parse().unwrap(),
                why: crate::aur::archive::InfoError::Json,
            }),
            keys::AUR_FLOW_FAILED_SERVER,
        ),
        (
            PrepareFailure::Hand(HandRefusal::SyncRepo("aurlib".parse().unwrap())),
            keys::AUR_FLOW_FAILED_SYNC_REPO,
        ),
    ];
    #[cfg(feature = "net")]
    {
        use crate::net::error::FetchError;
        let net = |error| {
            PrepareFailure::Prepare(PrepareError::Net {
                base: base("aurpaint-git"),
                error,
            })
        };
        failures.extend([
            (
                net(FetchError::Status(404)),
                keys::AUR_FLOW_FAILED_NOT_FOUND,
            ),
            (net(FetchError::Status(503)), keys::AUR_FLOW_FAILED_SERVER),
            (
                net(FetchError::HashMismatch),
                keys::AUR_FLOW_FAILED_UNSAFE_DOWNLOAD,
            ),
            (net(FetchError::Cancelled), keys::AUR_FLOW_FAILED_STOPPED),
        ]);
    }
    failures
}

/// Each cause its own sentence, never a generic one; the exact cause only
/// in Advanced.
#[test]
fn a_prepare_that_failed_says_its_own_cause() {
    for tag in ["en", "fr"] {
        let i18n = i18n(tag);
        for (failure, key) in failures() {
            let basic = FailureFacts::of(&failure, Level::Basic, &i18n);
            assert_eq!(basic.basic, i18n.t(key), "{tag}: {failure:?}");
            assert_eq!(basic.detail, None);
            let advanced = FailureFacts::of(&failure, Level::Advanced, &i18n);
            assert_eq!(advanced.basic, basic.basic);
            assert!(advanced.detail.is_some(), "{tag}: {failure:?}");
        }
    }
    let en = i18n("en");
    let wrong = &failures()[0].0;
    let detail = FailureFacts::of(wrong, Level::Advanced, &en).detail;
    let detail = detail.expect("Advanced");
    assert!(detail.starts_with("Exact cause: "), "{detail}");
    assert!(detail.contains("otherpaint"), "{detail}");
}

#[test]
fn a_changed_recipe_says_so_in_the_words_asked_for() {
    let fr = i18n("fr");
    let (basic, detail) = changed_text(&changed(), Level::Basic, &fr);
    assert_eq!(
        basic,
        french_typography(
            "La recette a changé depuis votre lecture. Relisez-la avant de construire."
        )
    );
    assert_eq!(detail, None);
    let (_, detail) = changed_text(&changed(), Level::Advanced, &fr);
    assert_eq!(
        detail.as_deref(),
        Some("PKGBUILD de aurpaint-git a changé après votre lecture.")
    );
}

/// An app installed outside the store the AUR's answer of the moment no
/// longer lets the group's button take: why, and where it can still be
/// updated; never « the AUR sent another software's recipe ».
#[test]
fn an_app_no_longer_eligible_says_why_and_where_to_update_it() {
    use crate::sources::updates::community::Exclusion;
    let failure = |why| {
        PrepareFailure::Hand(HandRefusal::NotEligible {
            name: "aurpaint".parse().unwrap(),
            why,
        })
    };
    let en = i18n("en");
    let fr = i18n("fr");
    assert_eq!(
        FailureFacts::of(&failure(Exclusion::Recreated), Level::Basic, &en).basic,
        "Left out: recipe recreated: maybe another app. If you’re sure, update it on its own line."
    );
    assert_eq!(
        FailureFacts::of(&failure(Exclusion::OtherRecipe), Level::Basic, &fr).basic,
        french_typography(
            "Laissée de côté : recette d’origine introuvable. Si vous êtes sûr, passez par sa ligne."
        )
    );
    for i18n in [&en, &fr] {
        for why in [
            Exclusion::OtherRecipe,
            Exclusion::Recreated,
            Exclusion::Unknown,
        ] {
            let facts = FailureFacts::of(&failure(why), Level::Advanced, i18n);
            assert_ne!(facts.basic, i18n.t(keys::AUR_FLOW_FAILED_WRONG));
            assert!(
                facts.detail.as_deref().unwrap().contains("aurpaint"),
                "{facts:?}"
            );
        }
    }
}

/// The line above the review of an app installed outside the store:
/// the warning's words (« installée hors de la Boutique, l'auteur a pu
/// changer ») for each, and for a recipe created again after the install,
/// that it may not be the same app.
#[test]
fn the_review_of_an_app_installed_outside_the_store_says_its_author_may_have_changed() {
    use crate::sources::updates::community::{Caution, Exclusion};
    let fr = i18n("fr");
    let en = i18n("en");
    assert_eq!(
        caution_text(Caution::Elsewhere, &fr),
        french_typography(
            "Installée hors de la Boutique, l’auteur a pu changer : lisez chaque fichier."
        )
    );
    assert_eq!(
        caution_text(Caution::Elsewhere, &en),
        "Installed outside the Store, the author may have changed: read every file."
    );
    assert_eq!(
        caution_text(Caution::Excluded(Exclusion::Recreated), &en),
        "Installed outside the Store, the author may have changed: read every file. \
         Recipe recreated after your install: maybe another app or another author."
    );
    for why in [
        Exclusion::OtherRecipe,
        Exclusion::Unknown,
        Exclusion::SyncRepo,
    ] {
        assert_eq!(
            caution_text(Caution::Excluded(why), &fr),
            caution_text(Caution::Elsewhere, &fr)
        );
    }
}

fn phase(phase: &str, node: Option<usize>) -> AurPhaseMessage {
    serde_json::from_value(json!({"phase": phase, "node": node})).unwrap()
}

#[test]
fn an_aur_action_says_its_phase_or_its_question() {
    let en = i18n("en");
    assert_eq!(phase_text(AurPhase::Building, false, &en), "Building…");
    assert_eq!(
        phase_text(AurPhase::Building, true, &en),
        "Waiting for your answer"
    );
    assert_eq!(
        phase_text(AurPhase::Downloading, false, &en),
        en.t(keys::ACTION_PHASE_DOWNLOADING)
    );
    let shown = AurShown {
        bases: vec!["libpaint".into(), "aurpaint-git".into()],
        network: true,
    };
    assert_eq!(
        advanced_lines(&shown, Some(phase("building", Some(1))), None, &en),
        ["At aurpaint-git", "Internet access allowed while building"]
    );
    let offline = AurShown {
        network: false,
        ..shown
    };
    assert!(advanced_lines(&offline, Some(phase("finishing", None)), None, &en).is_empty());
}

const PHASES: [AurPhase; 9] = [
    AurPhase::Preparing,
    AurPhase::Fetching,
    AurPhase::Evaluating,
    AurPhase::Building,
    AurPhase::Syncing,
    AurPhase::Downloading,
    AurPhase::Checking,
    AurPhase::Committing,
    AurPhase::Finishing,
];

/// Every Basic string of the flow, in plain words: no technical word, no
/// promise, in both languages.
#[test]
fn basic_says_it_in_plain_words_in_both_languages() {
    let plan = plan(&[(1, 0), (1, 1)]);
    let built = built();
    for tag in ["en", "fr"] {
        let i18n = i18n(tag);
        let mut texts: Vec<String> = Vec::new();
        let build = build_facts(&plan, false, &BTreeSet::from([1]), false, &i18n);
        texts.extend([
            build.title,
            build.subtitle,
            build.headline,
            build.password,
            build.details_title,
            build.cancel,
            build.confirm,
        ]);
        if let Some((heading, warning)) = build.pinned_heading {
            texts.extend([heading, warning]);
        }
        for node in build.nodes {
            texts.push(node.network);
            texts.extend(node.prebuilt);
        }
        texts.push(i18n.t(keys::AUR_CONFIRM_BUILD_IGNORE_ARCH));
        for pinned in build.pinned {
            texts.extend([pinned.line, pinned.sha256.0, pinned.no_check]);
            texts.extend(pinned.weak);
        }
        let install = InstallFacts::of("AurPaint", &outcome(), Some(&built), false, &i18n);
        texts.extend([
            install.title,
            install.subtitle,
            install.headline,
            install.summary,
            install.details_title,
            install.cancel,
            install.confirm,
        ]);
        texts.extend(install.lines.into_iter().map(|(_, value)| value));
        texts.extend(install.notes);
        for (failure, _) in failures() {
            texts.push(FailureFacts::of(&failure, Level::Basic, &i18n).basic);
        }
        texts.push(changed_text(&changed(), Level::Basic, &i18n).0);
        {
            use crate::sources::updates::community::{Caution, Exclusion};
            texts.push(caution_text(Caution::Elsewhere, &i18n));
            texts.push(caution_text(Caution::Excluded(Exclusion::Recreated), &i18n));
            for why in [
                Exclusion::OtherRecipe,
                Exclusion::Recreated,
                Exclusion::Unknown,
                Exclusion::SyncRepo,
            ] {
                let failure = PrepareFailure::Hand(HandRefusal::NotEligible {
                    name: "aurpaint".parse().unwrap(),
                    why,
                });
                texts.push(FailureFacts::of(&failure, Level::Basic, &i18n).basic);
            }
        }
        for refusal in [
            StartRefusal::Blocked(ConfirmBlocked::NoRunner),
            StartRefusal::Blocked(ConfirmBlocked::NoHelper),
            StartRefusal::Refused(StoreError::JobLost),
        ] {
            let (basic, detail) = refusal_text(&refusal, Level::Basic, &i18n);
            assert_eq!(detail, None);
            texts.push(basic);
        }
        for phase in PHASES {
            texts.push(phase_text(phase, false, &i18n));
        }
        texts.push(phase_text(AurPhase::Building, true, &i18n));
        texts.push(i18n.t(keys::AUR_FLOW_PREPARING));
        for text in &texts {
            assert!(forbidden_words(text).is_empty(), "{tag}: {text}");
            assert!(promise_words(text).is_empty(), "{tag}: {text}");
            assert!(!text.contains('\''), "{tag}: {text}");
        }
    }
}

/// The author's binary taken by the
/// preference is never built with a download of its own recipe its author
/// declared no strong sum for. Its plan says why, has no « Construire », and
/// offers the app's other variants: never a dead end.
#[test]
fn a_preferred_binary_with_an_unchecked_download_is_refused_with_the_other_versions() {
    for tag in ["en", "fr"] {
        let i18n = i18n(tag);
        let others = [VariantKind::Build, VariantKind::Nightly];
        let facts = binary_facts(&plan(&[(0, 0)]), true, &others, &i18n);
        assert_eq!(
            facts.refused,
            Some(i18n.t(keys::AUR_CONFIRM_BUILD_BINARY_UNCHECKED))
        );
        let (heading, offered) = facts.others.expect("the other versions");
        assert_eq!(heading, i18n.t(keys::AUR_FLOW_OTHER_VARIANTS));
        assert_eq!(
            offered,
            [
                (
                    VariantKind::Build,
                    i18n.t(crate::ui::variant_picker::kind_key(VariantKind::Build))
                ),
                (
                    VariantKind::Nightly,
                    i18n.t(crate::ui::variant_picker::kind_key(VariantKind::Nightly))
                ),
            ]
        );
        for text in [&facts.refused.unwrap(), &heading] {
            assert!(forbidden_words(text).is_empty(), "{tag}: {text}");
            assert!(!text.contains('\''), "{tag}: {text}");
        }
    }
    let en = i18n("en");
    let others = [VariantKind::Build];
    // A pin in another recipe of the build is not the binary's own.
    let facts = binary_facts(&plan(&[(1, 0)]), true, &others, &en);
    assert_eq!((facts.refused, facts.others), (None, None));
    // The person chose the binary: its pinned download is listed as any.
    let facts = binary_facts(&plan(&[(0, 0)]), false, &others, &en);
    assert_eq!((facts.refused, facts.others), (None, None));
    assert_eq!(facts.pinned.len(), 1);
    // The binary says it is not built here, whoever chose it.
    assert!(facts.nodes[0].prebuilt.is_some());
}

/// Basic says what will act with administrator rights before « Installer »:
/// an install script, programs with administrator rights (setuid), services
/// and system hooks, each from the summary root's checker gave, and only
/// those the built packages have.
#[test]
fn the_install_says_what_runs_as_administrator() {
    let mut value = serde_json::to_value(outcome()).unwrap();
    value["plan"][1]["summary"] = json!({
        "install_script": SHA,
        "setid_entries": 1,
        "outside_usr": 0,
        "systemd_units": 2,
        "pacman_hooks": 1,
        "entries": 40,
    });
    value["removals"] = json!([]);
    let flagged: AurOutcome = serde_json::from_value(value.clone()).unwrap();
    let en = i18n("en");
    let facts = InstallFacts::of("AurPaint", &flagged, None, false, &en);
    assert_eq!(
        facts.notes,
        [
            "An install script will run as administrator",
            "Some of its programs run with administrator rights",
            "It adds services that can start on their own",
            "It adds actions the system runs at each install or update",
        ]
    );
    let fr = InstallFacts::of("AurPaint", &flagged, None, false, &i18n("fr"));
    assert_eq!(
        fr.notes[0],
        french_typography("Un script d’installation s’exécutera en administrateur")
    );
    // The script alone says only its line.
    value["plan"][1]["summary"] = json!({
        "install_script": SHA,
        "setid_entries": 0,
        "outside_usr": 3,
        "systemd_units": 0,
        "pacman_hooks": 0,
        "entries": 40,
    });
    let script: AurOutcome = serde_json::from_value(value).unwrap();
    let facts = InstallFacts::of("AurPaint", &script, None, false, &en);
    assert_eq!(facts.notes, ["An install script will run as administrator"]);
    // None of them: none of these lines.
    let plain = InstallFacts::of("AurPaint", &outcome(), None, false, &en);
    assert_eq!(plain.notes, ["1 other item will be removed or replaced"]);
}

/// The refusal for another computer's recipe says its real trigger, in the
/// person's language, in Advanced only.
#[test]
fn the_refusal_for_another_computer_is_worded_in_both_languages() {
    for language in ["en", "fr"] {
        let i18n = I18n::builtin_for(language);
        let (basic, none) = refusal_text(&StartRefusal::NotForThisComputer, Level::Basic, &i18n);
        assert_eq!(basic, i18n.t(keys::AUR_FLOW_NOT_FOR_THIS_COMPUTER));
        assert_eq!(none, None);
        let (_, detail) = refusal_text(&StartRefusal::NotForThisComputer, Level::Advanced, &i18n);
        assert_eq!(detail, Some(i18n.t(keys::AUR_FLOW_OTHER_ARCH_DETAIL)));
        assert!(detail.unwrap().contains("ignore_arch"), "{language}");
    }
    let en = I18n::builtin_for("en");
    let fr = I18n::builtin_for("fr");
    assert_ne!(
        en.t(keys::AUR_FLOW_OTHER_ARCH_DETAIL),
        fr.t(keys::AUR_FLOW_OTHER_ARCH_DETAIL)
    );
}
