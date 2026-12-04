//! The AUR review, read as a person reads it: the rules of its button, its
//! words in both languages and both levels, and what its controls send.

use std::collections::BTreeSet;

use hyprnux_ui::theme::HyprnuxTheme;
use iced_test::Simulator;

use super::facts::AurFacts;
use super::model::*;
use super::state::Blocked;
use super::view::sheet;
use super::*;
use crate::i18n::wording::{forbidden_words, promise_words};
use crate::i18n::{french_typography, I18n};
use crate::ui::level::Level;

// --- fixtures: what the recipe parser will fill, by hand ---

const YAY_PKGBUILD: &str = "\
# Maintainer: Someone <someone@example.org>
pkgname=yay-bin
pkgver=12.5.0
pkgrel=1
arch=('x86_64')
url=\"https://github.com/Jguer/yay\"
source_x86_64=(\"${pkgname}-${pkgver}.tar.gz::https://github.com/Jguer/yay/releases/download/v${pkgver}/yay_${pkgver}_x86_64.tar.gz\")
sha256sums_x86_64=('0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef')

package() {
  install -Dm755 yay \"$pkgdir/usr/bin/yay\"
}
";

const GIT_PKGBUILD: &str = "\
pkgname=hyprnux-widget-git
pkgver=r12.abc1234
pkgrel=1
makedepends=('git')
source=('hyprnux-widget::git+https://example.org/widget.git#commit=0123456789abcdef0123456789abcdef01234567')
sha256sums=('SKIP')

pkgver() {
  cd hyprnux-widget && git describe --long
}
";

const CARGO_PKGBUILD: &str = "\
pkgname=fastgrep
pkgver=2.0.1
pkgrel=1
makedepends=('cargo')
source=(\"$pkgname-$pkgver.tar.gz::https://example.org/fastgrep/archive/$pkgver.tar.gz\")
sha256sums=('fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210')

build() {
  cargo build --release
}
";

const SUM: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn archive(url: &str) -> Source {
    Source {
        url: url.to_string(),
        kind: SourceKind::Archive,
        sum: Some(Sum {
            algo: "sha256".into(),
            hex: SUM.into(),
        }),
        status: SourceStatus::Allowed,
    }
}

/// `yay-bin`: a binary release, one recipe file, nothing else.
fn yay_bin() -> AurReview {
    let mut node = AurNode::new(
        "yay-bin",
        "12.5.0-1",
        vec![RecipeFile::text("PKGBUILD", YAY_PKGBUILD)],
    );
    node.maintainer = Some("jguer".into());
    node.votes = 1893;
    node.last_updated = Some(1_790_000_000);
    node.sources = vec![archive(
        "https://github.com/Jguer/yay/releases/download/v12.5.0/yay_12.5.0_x86_64.tar.gz",
    )];
    AurReview::new(node).unwrap()
}

/// A `-git` package: a source pinned to one commit, with an `.install`
/// script and a patch.
fn widget_git() -> AurReview {
    let mut node = AurNode::new(
        "hyprnux-widget-git",
        "r12.abc1234-1",
        vec![
            RecipeFile::text("PKGBUILD", GIT_PKGBUILD),
            RecipeFile::text("widget.install", "post_install() {\n  echo done\n}\n")
                .install_script(),
            RecipeFile::text("fix-build.patch", "--- a/Makefile\n+++ b/Makefile\n"),
        ],
    );
    node.sources = vec![Source {
        url: "git+https://example.org/widget.git".into(),
        kind: SourceKind::Git,
        sum: None,
        status: SourceStatus::Pinned {
            reference: Some(GitRefShown::Commit(
                "0123456789abcdef0123456789abcdef01234567".into(),
            )),
        },
    }];
    AurReview::new(node).unwrap()
}

/// A cargo package that asks for the network, with one AUR dependency.
fn fastgrep() -> AurReview {
    let mut node = AurNode::new(
        "fastgrep",
        "2.0.1-1",
        vec![RecipeFile::text("PKGBUILD", CARGO_PKGBUILD)],
    );
    node.out_of_date = true;
    node.fetchers = vec![Fetcher::Cargo];
    node.sources = vec![archive("https://example.org/fastgrep/archive/2.0.1.tar.gz")];
    let mut dep = AurNode::new(
        "libfast",
        "0.3-2",
        vec![RecipeFile::text("PKGBUILD", "pkgname=libfast\n")],
    );
    dep.sources = vec![archive("https://example.org/libfast.tar.gz")];
    node.deps = vec![dep];
    AurReview::new(node).unwrap()
}

const ROOT: NodeId = NodeId(0);
const DEP: NodeId = NodeId(1);

fn i18n(tag: &str) -> I18n {
    I18n::builtin_for(tag)
}

/// Opens every file of every package.
fn read_all(state: &mut AurReviewState, i18n: &I18n) {
    let all: Vec<(NodeId, usize)> = state
        .review()
        .nodes()
        .iter()
        .flat_map(|(id, _, node)| (0..node.files.len()).map(move |n| (*id, n)))
        .collect();
    for (node, file) in all {
        state.read(node, file, i18n);
    }
}

fn ready(review: AurReview) -> AurReviewState {
    let i18n = i18n("en");
    let mut state = AurReviewState::new(review, Level::Basic);
    read_all(&mut state, &i18n);
    let ids: Vec<NodeId> = state
        .review()
        .nodes()
        .iter()
        .map(|(id, _, _)| *id)
        .collect();
    for id in ids {
        state.set_trusted(id, true);
    }
    state
}

// --- the model ---

#[test]
fn the_fixtures_build_and_count() {
    let total = yay_bin().total();
    assert_eq!((total.nodes, total.files, total.sources), (1, 1, 1));
    assert_eq!(total.bytes, YAY_PKGBUILD.len() as u64);

    let total = widget_git().total();
    assert_eq!((total.nodes, total.files), (1, 3));

    let review = fastgrep();
    assert_eq!(review.total().nodes, 2);
    let nodes = review.nodes();
    assert_eq!((nodes[0].0, nodes[0].1), (ROOT, 0));
    assert_eq!((nodes[1].0, nodes[1].1), (DEP, 1));
}

/// Kinds come from names, except the install script: a name never makes
/// one (`foo.install` that no `install` names runs nowhere), and the file an
/// `install` names is one, called `foo.sh` or anything else.
#[test]
fn file_kinds_come_from_names() {
    assert_eq!(FileKind::of("PKGBUILD"), FileKind::Pkgbuild);
    assert_eq!(FileKind::of("foo.install"), FileKind::Other);
    assert_eq!(
        RecipeFile::text("foo.sh", "post_install() { :; }\n")
            .install_script()
            .kind,
        FileKind::Install
    );
    assert_eq!(FileKind::of("a.patch"), FileKind::Patch);
    assert_eq!(FileKind::of("a.diff"), FileKind::Patch);
    assert_eq!(FileKind::of("README"), FileKind::Other);
}

#[test]
fn a_review_that_is_too_deep_too_big_or_unreadable_is_refused() {
    let pkg = |name: &str| AurNode::new(name, "1-1", vec![RecipeFile::text("PKGBUILD", "x")]);

    // Depth 2 passes, 3 does not.
    let mut deep = pkg("a");
    let mut b = pkg("b");
    let mut c = pkg("c");
    c.deps = vec![pkg("d")];
    b.deps = vec![c];
    deep.deps = vec![b];
    assert_eq!(AurReview::new(deep).unwrap_err(), ModelError::TooDeep);

    let mut wide = pkg("root");
    wide.deps = (0..MAX_NODES).map(|n| pkg(&format!("d{n}"))).collect();
    assert_eq!(AurReview::new(wide).unwrap_err(), ModelError::TooMany);
    let mut ok = pkg("root");
    ok.deps = (0..MAX_NODES - 1).map(|n| pkg(&format!("d{n}"))).collect();
    assert!(AurReview::new(ok).is_ok());

    assert_eq!(AurReview::new(pkg(" ")).unwrap_err(), ModelError::NoName);
    let no_recipe = AurNode::new("a", "1", vec![RecipeFile::text("a.patch", "x")]);
    assert_eq!(
        AurReview::new(no_recipe).unwrap_err(),
        ModelError::NoPkgbuild
    );
}

// --- the state machine ---

#[test]
fn the_button_stays_off_until_every_file_is_read_and_every_tick_is_done() {
    let i18n = i18n("en");
    let mut state = AurReviewState::new(widget_git(), Level::Basic);
    assert_eq!(state.can_build(), Err(Blocked::UnreadFiles(3)));

    // Ticking first is not enough: the files are still unread.
    state.set_trusted(ROOT, true);
    assert_eq!(state.can_build(), Err(Blocked::UnreadFiles(3)));
    assert_eq!(state.confirm(), None);

    state.read(ROOT, 0, &i18n);
    state.read(ROOT, 1, &i18n);
    assert_eq!(state.can_build(), Err(Blocked::UnreadFiles(1)));
    state.read(ROOT, 2, &i18n);
    assert_eq!(state.can_build(), Ok(()));

    // Unticking switches it off again.
    state.set_trusted(ROOT, false);
    assert_eq!(state.can_build(), Err(Blocked::NotTrusted(ROOT)));
    state.set_trusted(ROOT, true);
    assert_eq!(state.can_build(), Ok(()));
}

/// The gate « Build and install » waits on, file by file: with every tick
/// done and every other file of every package opened, any one file left
/// unopened keeps the build off, through the messages the window sends as
/// through the state.
#[test]
fn every_file_of_every_package_is_needed_one_by_one() {
    let i18n = i18n("en");
    for review in [yay_bin(), widget_git(), fastgrep()] {
        let all: Vec<(NodeId, usize)> = review
            .nodes()
            .iter()
            .flat_map(|(id, _, node)| (0..node.files.len()).map(move |n| (*id, n)))
            .collect();
        let ids: Vec<NodeId> = review.nodes().iter().map(|(id, _, _)| *id).collect();
        for left in &all {
            let mut state = AurReviewState::new(review.clone(), Level::Basic);
            for id in &ids {
                state.update(AurMsg::Trust(*id, true), &i18n);
            }
            for key in all.iter().filter(|key| *key != left) {
                state.update(AurMsg::Read(key.0, key.1), &i18n);
            }
            assert_eq!(state.can_build(), Err(Blocked::UnreadFiles(1)), "{left:?}");
            assert!(!state.is_opened(left.0, left.1));
            assert_eq!(state.update(AurMsg::Build, &i18n), None, "{left:?}");
            state.update(AurMsg::Read(left.0, left.1), &i18n);
            assert_eq!(state.can_build(), Ok(()), "{left:?}");
            assert!(matches!(
                state.update(AurMsg::Build, &i18n),
                Some(Outcome::Build(_))
            ));
        }
    }
}

/// Only a file that is there counts: opening one twice, one past the end
/// or one of a package that is not in the review opens nothing more.
#[test]
fn opening_a_file_that_is_not_there_counts_for_nothing() {
    let i18n = i18n("en");
    let mut state = AurReviewState::new(fastgrep(), Level::Basic);
    let total = state.review().total();
    assert!(total.files > 1);
    let reads = [
        (ROOT, 0),
        (ROOT, 0),
        (ROOT, 0),
        (ROOT, usize::MAX),
        (ROOT, 64),
        (NodeId(7), 0),
        (NodeId(usize::MAX), 0),
    ];
    for (node, file) in reads {
        state.update(AurMsg::Read(node, file), &i18n);
    }
    assert_eq!(
        state.can_build(),
        Err(Blocked::UnreadFiles(total.files - 1))
    );
}

#[test]
fn closing_a_file_does_not_unread_it() {
    let i18n = i18n("en");
    let mut state = AurReviewState::new(yay_bin(), Level::Basic);
    state.read(ROOT, 0, &i18n);
    assert!(state.reading().is_some());
    state.read(ROOT, 0, &i18n);
    assert!(state.reading().is_none());
    assert!(state.is_opened(ROOT, 0));
    // A file that does not exist changes nothing.
    state.read(ROOT, 9, &i18n);
    state.read(NodeId(5), 0, &i18n);
    assert!(state.reading().is_none());
}

#[test]
fn each_aur_dependency_needs_its_own_tick() {
    let i18n = i18n("en");
    let mut state = AurReviewState::new(fastgrep(), Level::Basic);
    read_all(&mut state, &i18n);
    state.set_trusted(ROOT, true);
    assert_eq!(state.can_build(), Err(Blocked::NotTrusted(DEP)));
    // The dependency's tick alone does not do either.
    state.set_trusted(ROOT, false);
    state.set_trusted(DEP, true);
    assert_eq!(state.can_build(), Err(Blocked::NotTrusted(ROOT)));
    state.set_trusted(ROOT, true);
    assert_eq!(state.can_build(), Ok(()));
}

#[test]
fn a_refused_source_blocks_whatever_is_ticked() {
    for why in [
        Refusal::Unpinned,
        Refusal::WeakSum,
        Refusal::Insecure,
        Refusal::Signed,
        Refusal::Unusable,
    ] {
        let mut review = yay_bin();
        review.root_mut().sources[0].status = SourceStatus::Refused(why);
        let mut state = ready(review);
        assert_eq!(
            state.can_build(),
            Err(Blocked::Refused {
                node: ROOT,
                source: Some(0),
                why
            })
        );
        assert_eq!(state.confirm(), None);
        // Reading and ticking more changes nothing.
        state.set_trusted(ROOT, true);
        state.set_network(ROOT, true);
        assert_eq!(state.confirm(), None, "{why:?}");
    }
}

#[test]
fn a_dependency_with_a_refused_source_blocks_the_whole_build() {
    let mut review = fastgrep();
    review.root_mut().deps[0].sources[0].status = SourceStatus::Refused(Refusal::Insecure);
    let state = ready(review);
    assert!(matches!(
        state.can_build(),
        Err(Blocked::Refused { node: DEP, .. })
    ));
    let facts = AurFacts::of(&state, &i18n("en"));
    assert!(!facts.can_confirm);
    let reason = facts.reason.unwrap();
    assert!(reason.contains("libfast"), "{reason}");
    assert!(reason.contains("https"), "{reason}");
}

/// The opt-in is off in this version: no tick allows the network, for the
/// package asked for or a dependency, and a confirmed build hands back an
/// empty set, so the request says `network=off` for every package.
#[test]
fn the_network_is_never_allowed_while_the_opt_in_is_off() {
    let i18n = i18n("en");
    let mut state = ready(fastgrep());
    assert!(state.network().is_empty());
    for node in [ROOT, DEP] {
        state.set_network(node, true);
        assert!(!state.network_allowed(node), "{node:?}");
        assert_eq!(state.update(AurMsg::Network(node, true), &i18n), None);
        assert!(!state.network_allowed(node), "{node:?}");
    }
    let facts = AurFacts::of(&state, &i18n);
    assert!(!facts.nodes[0].network.on);
    assert!(!facts.nodes[1].network.on);
    let go = state.confirm().unwrap();
    assert!(go.network.is_empty());
    let action = fastgrep().helper_action(&go.network, &go.ignore_arch);
    assert!(action.nodes.iter().all(|node| !node.network));

    // The request follows the set it is given, node by node: one network
    // set would reach the helper, which refuses it.
    let action = fastgrep().helper_action(&BTreeSet::from([ROOT]), &BTreeSet::new());
    assert_eq!(
        action.nodes.iter().map(|n| n.network).collect::<Vec<_>>(),
        [true, false]
    );
}

#[test]
fn a_package_without_fetchers_shows_the_warning_without_the_added_line() {
    let state = AurReviewState::new(yay_bin(), Level::Basic);
    let facts = AurFacts::of(&state, &i18n("fr"));
    let network = &facts.nodes[0].network;
    assert_eq!(network.warning, house(WARNING_FR));
    assert_eq!(network.emphasized, house(EMPHASIZED_FR));
    assert_eq!(network.fetchers, None);
}

#[test]
fn the_build_is_confirmed_once() {
    let mut state = ready(yay_bin());
    assert_eq!(state.confirm().unwrap().network.len(), 0);
    assert_eq!(state.confirm(), None);
    assert_eq!(state.can_build(), Err(Blocked::Started));
    // Nothing can be changed once it started.
    state.set_network(ROOT, true);
    state.set_trusted(ROOT, false);
    assert!(state.is_trusted(ROOT));
}

#[test]
fn only_the_build_message_can_lead_to_a_build() {
    let i18n = i18n("en");
    let mut state = AurReviewState::new(yay_bin(), Level::Basic);
    assert_eq!(state.update(AurMsg::Build, &i18n), None);
    assert_eq!(state.update(AurMsg::Read(ROOT, 0), &i18n), None);
    assert_eq!(state.update(AurMsg::Trust(ROOT, true), &i18n), None);
    assert_eq!(state.update(AurMsg::ToggleDetails, &i18n), None);
    assert_eq!(
        state.update(AurMsg::Build, &i18n),
        Some(Outcome::Build(Go {
            network: BTreeSet::new(),
            ignore_arch: BTreeSet::new(),
        }))
    );
    assert_eq!(state.update(AurMsg::Build, &i18n), None);
    assert_eq!(state.update(AurMsg::Close, &i18n), Some(Outcome::Close));
    assert_eq!(
        state.update(AurMsg::Copy("x".into()), &i18n),
        Some(Outcome::Copy("x".into()))
    );
}

// --- a recipe made for another computer ---

/// `review` with its package asked for made for another computer only.
fn other_arch(mut review: AurReview) -> AurReview {
    review.root_mut().other_arch = true;
    review
}

#[test]
fn another_architecture_blocks_and_says_it_cannot_be_built_here() {
    let i18n = i18n("fr");
    let mut state = ready(other_arch(fastgrep()));
    assert_eq!(state.can_build(), Err(Blocked::OtherArch(ROOT)));
    let facts = AurFacts::of(&state, &i18n);
    assert_eq!(
        facts.reason.as_deref(),
        Some(
            french_typography(
                "fastgrep n\u{2019}est pas prévu pour cet ordinateur : impossible de le construire ici"
            )
            .as_str()
        )
    );
    assert_eq!(state.confirm(), None);

    assert_eq!(state.update(AurMsg::TryAnyway(ROOT, true), &i18n), None);
    assert!(state.tried_anyway(ROOT));
    assert_eq!(state.can_build(), Ok(()));
    let go = state.confirm().unwrap();
    assert_eq!(go.ignore_arch, BTreeSet::from([ROOT]));
    assert!(go.network.is_empty());
    let action = other_arch(fastgrep()).helper_action(&go.network, &go.ignore_arch);
    assert_eq!(
        action
            .nodes
            .iter()
            .map(|n| (n.ignore_arch, n.network))
            .collect::<Vec<_>>(),
        [(true, false), (false, false)]
    );
    assert!(action
        .display_for_reading()
        .contains("network=off ignore_arch=on"));
}

#[test]
fn try_anyway_is_off_by_default_and_said_plainly_in_both_languages() {
    let state = AurReviewState::new(other_arch(fastgrep()), Level::Basic);
    assert!(state.ignore_arch().is_empty());
    let fr = AurFacts::of(&state, &i18n("fr"));
    let other = fr.nodes[0].other_arch.as_ref().unwrap();
    assert!(!other.on);
    assert_eq!(other.label, "Essayer quand même");
    assert_eq!(
        other.reason,
        house("Pas prévue pour cet ordinateur : construction et fonctionnement non garantis.")
    );
    assert_eq!(fr.nodes[1].other_arch, None);
    let en = AurFacts::of(&state, &i18n("en"));
    let other = en.nodes[0].other_arch.as_ref().unwrap();
    assert_eq!(other.label, "Try anyway");
    assert_eq!(
        other.reason,
        "Not made for this computer: it may not build or work."
    );
}

#[test]
fn try_anyway_only_exists_for_a_package_made_for_another_computer() {
    let i18n = i18n("en");
    let mut state = ready(other_arch(fastgrep()));
    state.set_try_anyway(DEP, true);
    state.set_try_anyway(NodeId(7), true);
    assert!(state.ignore_arch().is_empty());
    state.set_try_anyway(ROOT, true);
    state.set_try_anyway(ROOT, false);
    assert!(!state.tried_anyway(ROOT));
    assert_eq!(state.can_build(), Err(Blocked::OtherArch(ROOT)));

    // A dependency made for another computer is named, and has its own.
    let mut review = fastgrep();
    review.root_mut().deps[0].other_arch = true;
    let mut state = ready(review);
    assert_eq!(state.can_build(), Err(Blocked::OtherArch(DEP)));
    let reason = AurFacts::of(&state, &i18n).reason.unwrap();
    assert!(
        reason.contains("libfast") && reason.contains("can’t be built here"),
        "{reason}"
    );
    state.set_try_anyway(ROOT, true);
    assert!(state.ignore_arch().is_empty());
    state.set_try_anyway(DEP, true);
    assert_eq!(state.confirm().unwrap().ignore_arch, BTreeSet::from([DEP]));
    // Nothing changes once it started.
    state.set_try_anyway(DEP, false);
    assert!(state.tried_anyway(DEP));
}

#[test]
fn try_anyway_does_not_lift_a_refusal() {
    let mut review = other_arch(yay_bin());
    review.root_mut().sources[0].status = SourceStatus::Refused(Refusal::Signed);
    let mut state = ready(review);
    assert!(matches!(state.can_build(), Err(Blocked::Refused { .. })));
    state.set_try_anyway(ROOT, true);
    assert!(matches!(state.can_build(), Err(Blocked::Refused { .. })));
    assert_eq!(state.confirm(), None);
}

#[test]
fn advanced_shows_ignore_arch_in_the_exact_action() {
    let i18n = i18n("en");
    let mut state = AurReviewState::new(other_arch(yay_bin()), Level::Advanced);
    let texts = |state: &AurReviewState| {
        AurFacts::of(state, &i18n)
            .details
            .unwrap()
            .texts()
            .join("\n")
    };
    assert!(texts(&state).contains("ignore_arch=off"));
    state.set_try_anyway(ROOT, true);
    assert!(texts(&state).contains("ignore_arch=on"));
}

// --- untrusted text ---

#[test]
fn a_recipe_with_markup_and_control_characters_is_shown_literally() {
    let i18n = i18n("en");
    let text = "<b>trust me</b> &amp; {{name}}\u{1b}[2J\rhidden\u{202e}gnp.exe\n";
    let mut node = AurNode::new(
        "<i>evil</i>\u{1b}",
        "1\u{202e}",
        vec![RecipeFile::text("PKGBUILD", text)],
    );
    node.maintainer = Some("<script>\n".into());
    let mut state = AurReviewState::new(AurReview::new(node).unwrap(), Level::Basic);
    state.read(ROOT, 0, &i18n);
    let (_, _, block) = state.reading().unwrap();
    assert_eq!(
        block.code(),
        "<b>trust me</b> &amp; {{name}}\u{241b}[2J\u{240d}hidden<U+202E>gnp.exe\n"
    );

    let facts = AurFacts::of(&state, &i18n);
    assert_eq!(facts.app, "<i>evil</i>\u{241b} 1<U+202E>");
    assert!(facts.meta.contains("<script>\u{240a}"), "{}", facts.meta);
    for text in [&facts.app, &facts.meta, &facts.nodes[0].trust_label] {
        assert!(!text.chars().any(|c| c.is_control()), "{text:?}");
    }
}

#[test]
fn a_file_that_is_not_text_is_listed_with_its_fingerprint() {
    let i18n = i18n("en");
    let node = AurNode::new(
        "a",
        "1",
        vec![
            RecipeFile::text("PKGBUILD", "x"),
            RecipeFile::binary("logo.png", 2048, "ab12"),
        ],
    );
    let mut state = AurReviewState::new(AurReview::new(node).unwrap(), Level::Basic);
    state.read(ROOT, 1, &i18n);
    let (_, _, block) = state.reading().unwrap();
    assert!(block.code().contains("ab12"), "{}", block.code());
    assert!(state.is_opened(ROOT, 1));
}

/// An install script that is not text shows only its size and its
/// fingerprint: opening it never counts as reading it, and its recipe is
/// refused, so the build never starts. The labels say what runs as
/// administrator, in both languages.
#[test]
fn an_install_script_that_is_not_text_never_counts_as_read() {
    let i18n = i18n("en");
    let node = AurNode::new(
        "a",
        "1",
        vec![
            RecipeFile::text("PKGBUILD", "x"),
            RecipeFile::binary("foo.dat", 64, "ab12").install_script(),
        ],
    );
    assert!(node.install_not_text());
    let mut review = AurReview::new(node).unwrap();
    // Even with no refusal on its recipe, it stays unread.
    let mut state = AurReviewState::new(review.clone(), Level::Basic);
    state.read(ROOT, 0, &i18n);
    state.read(ROOT, 1, &i18n);
    assert!(state.reading().is_some());
    assert!(!state.is_opened(ROOT, 1));
    state.set_trusted(ROOT, true);
    assert_eq!(state.can_build(), Err(Blocked::UnreadFiles(1)));
    let facts = AurFacts::of(&state, &i18n);
    assert_eq!(
        facts.nodes[0].files[1].kind,
        "Install script: runs as administrator"
    );
    let fr = AurFacts::of(&state, &self::i18n("fr"));
    assert_eq!(
        fr.nodes[0].files[1].kind,
        french_typography("Script d’installation : s’exécute en administrateur")
    );

    review.root_mut().recipe_refused = Some(Refusal::InstallNotText);
    let mut state = AurReviewState::new(review, Level::Basic);
    read_all(&mut state, &i18n);
    state.set_trusted(ROOT, true);
    assert_eq!(
        state.can_build(),
        Err(Blocked::Refused {
            node: ROOT,
            source: None,
            why: Refusal::InstallNotText
        })
    );
    let reason = AurFacts::of(&state, &i18n).reason.unwrap();
    assert!(
        reason.contains("its install script is not text, so nobody can read it"),
        "{reason}"
    );
}

#[test]
fn an_edit_of_the_file_on_screen_changes_nothing() {
    use iced::widget::text_editor::{Action, Edit};
    let i18n = i18n("en");
    let mut state = AurReviewState::new(yay_bin(), Level::Basic);
    state.read(ROOT, 0, &i18n);
    state.perform(Action::Edit(Edit::Insert('x')));
    state.perform(Action::SelectAll);
    let (_, _, block) = state.reading().unwrap();
    assert_eq!(block.code(), YAY_PKGBUILD);
}

// --- the words ---

/// Everything a person reads in Basic, once.
fn basic_texts(facts: &AurFacts) -> Vec<&str> {
    let mut texts = vec![
        facts.title.as_str(),
        facts.summary.as_str(),
        facts.password.as_str(),
        facts.meta.as_str(),
        facts.total.as_str(),
        facts.details_title.as_str(),
        facts.cancel.as_str(),
        facts.confirm.as_str(),
    ];
    texts.extend(facts.out_of_date.as_deref());
    texts.extend(facts.deps_heading.as_deref());
    texts.extend(facts.reason.as_deref());
    for node in &facts.nodes {
        texts.push(&node.trust_label);
        for file in &node.files {
            texts.extend([
                file.kind.as_str(),
                file.action.as_str(),
                file.read_mark.as_str(),
            ]);
        }
        texts.push(&node.network.label);
        if let Some(other) = &node.other_arch {
            texts.extend([other.reason.as_str(), other.label.as_str()]);
        }
    }
    texts
}

#[test]
fn basic_says_it_in_plain_words_in_both_languages() {
    for review in [yay_bin(), widget_git(), fastgrep(), other_arch(yay_bin())] {
        for tag in ["en", "fr"] {
            let state = AurReviewState::new(review.clone(), Level::Basic);
            let facts = AurFacts::of(&state, &i18n(tag));
            assert!(facts.details.is_none());
            for text in basic_texts(&facts) {
                assert!(forbidden_words(text).is_empty(), "{tag}: {text}");
                assert!(promise_words(text).is_empty(), "{tag}: {text}");
            }
        }
    }
}

#[test]
fn the_password_line_does_not_promise_a_password_to_build() {
    // Building runs under the person's own account: the line never counts the
    // prompts, and presents the lack of a prompt for the next community apps
    // as a possibility, never a promise.
    let state = AurReviewState::new(yay_bin(), Level::Basic);
    let en = AurFacts::of(&state, &i18n("en"));
    assert_eq!(
        en.password,
        "Password may be asked again; for a few minutes, other apps may install without asking."
    );
    assert!(
        !en.password.to_lowercase().contains("build"),
        "{}",
        en.password
    );
    assert!(
        en.password.contains("may install without asking"),
        "{}",
        en.password
    );
    assert!(
        !en.password.contains("does not ask again"),
        "{}",
        en.password
    );
    let fr = AurFacts::of(&state, &i18n("fr"));
    assert_eq!(
        fr.password,
        french_typography(
            "Mot de passe parfois redemandé ; puis d’autres apps peuvent s’installer sans le redemander quelques minutes."
        )
    );
    assert!(
        !fr.password.to_lowercase().contains("constru"),
        "{}",
        fr.password
    );
    assert!(
        fr.password.contains("peuvent s’installer"),
        "{}",
        fr.password
    );
    assert!(
        !fr.password.contains("ne le redemande pas"),
        "{}",
        fr.password
    );
}

#[test]
fn the_summary_and_the_title_are_the_ones_asked_for() {
    let state = AurReviewState::new(yay_bin(), Level::Basic);
    let fr = AurFacts::of(&state, &i18n("fr"));
    assert_eq!(fr.title, "Vérifier avant de construire");
    assert_eq!(fr.confirm, "Construire et installer");
    assert_eq!(
        fr.summary,
        french_typography(
            "De l’AUR : écrit par des bénévoles, non vérifié par Hyprnux, construit ici."
        )
    );
    assert_eq!(
        fr.nodes[0].trust_label,
        "J’ai lu la recette et je lui fais confiance"
    );
    assert_eq!(fr.nodes[0].files[0].action, "Lire");
}

/// The opt-in's words, byte for byte as the design writes them (9.5). The
/// locales write the apostrophe as ’ (`--check-locales` refuses a straight
/// one) with French spacing: [`house`] applies exactly that, nothing else.
const WARNING_FR: &str = "ce paquet se construit avec accès réseau ; son script peut récupérer du code non relu, le contenu du paquet n'est donc pas borné par les sources affichées";
const EMPHASIZED_FR: &str = "le contenu n'est pas borné par les sources affichées";
const FETCHERS_FR: &str = "ces builds tirent des dépendances non relues, le contenu n'est pas borné par les sources affichées";

fn house(design: &str) -> String {
    french_typography(&design.replace('\'', "\u{2019}"))
}

#[test]
fn every_package_gets_the_same_warning_and_fetchers_add_their_line() {
    for fetcher in Fetcher::ALL {
        let mut review = fastgrep();
        review.root_mut().fetchers = vec![fetcher];
        for level in [Level::Basic, Level::Advanced] {
            let state = AurReviewState::new(review.clone(), level);
            let fr = AurFacts::of(&state, &i18n("fr"));
            let network = &fr.nodes[0].network;
            assert!(!network.on);
            assert_eq!(network.warning, house(WARNING_FR), "{fetcher:?}");
            assert_eq!(network.emphasized, house(EMPHASIZED_FR), "{fetcher:?}");
            assert_eq!(
                network.fetchers.as_deref(),
                Some(house(FETCHERS_FR).as_str()),
                "{fetcher:?}"
            );
        }
    }
}

#[test]
fn a_dependency_with_fetchers_gets_the_added_line_and_the_other_does_not() {
    let mut review = fastgrep();
    review.root_mut().fetchers.clear();
    review.root_mut().deps[0].fetchers = vec![Fetcher::Go, Fetcher::Npm];
    let state = AurReviewState::new(review, Level::Advanced);
    let fr = AurFacts::of(&state, &i18n("fr"));
    assert_eq!(fr.nodes[0].network.fetchers, None);
    assert_eq!(
        fr.nodes[1].network.fetchers.as_deref(),
        Some(house(FETCHERS_FR).as_str())
    );
    for node in &fr.nodes {
        assert_eq!(node.network.warning, house(WARNING_FR));
        assert_eq!(node.network.emphasized, house(EMPHASIZED_FR));
    }
    // Advanced names the tools, by their own names.
    let texts = fr.details.unwrap().texts().join("\n");
    assert!(texts.contains("go, npm"), "{texts}");
}

#[test]
fn the_english_opt_in_says_the_same() {
    let state = AurReviewState::new(fastgrep(), Level::Basic);
    let en = AurFacts::of(&state, &i18n("en"));
    let network = &en.nodes[0].network;
    assert!(network.warning.contains("not bounded by the sources shown"));
    assert_eq!(
        network.emphasized,
        "the content is not bounded by the sources shown"
    );
    assert!(network
        .fetchers
        .as_deref()
        .is_some_and(|line| line.contains("dependencies nobody reviewed")));
}

#[test]
fn a_git_source_shows_the_ref_its_recipe_names_and_that_the_fetch_fixes_it() {
    let state = AurReviewState::new(widget_git(), Level::Advanced);
    let facts = AurFacts::of(&state, &i18n("en"));
    assert!(!facts.nodes[0].network.on);
    let texts = facts.details.unwrap().texts().join("\n");
    assert!(
        texts.contains("fixed when fetched, from commit=0123456789ab"),
        "{texts}"
    );
    // No tree before the fetch: the build's confirm shows it.
    assert!(!texts.contains("tree "), "{texts}");
    assert!(texts.contains("no network"), "{texts}");
}

#[test]
fn the_reason_under_the_button_follows_the_first_rule_broken() {
    let i18n = i18n("en");
    let mut state = AurReviewState::new(fastgrep(), Level::Basic);
    let reason = |state: &AurReviewState| AurFacts::of(state, &i18n).reason;
    assert_eq!(reason(&state).as_deref(), Some("2 files left to read"));
    read_all(&mut state, &i18n);
    assert_eq!(
        reason(&state).as_deref(),
        Some("Tick the box once you have read the recipe")
    );
    state.set_trusted(ROOT, true);
    assert_eq!(
        reason(&state).as_deref(),
        Some("Tick the box of libfast too")
    );
    state.set_trusted(DEP, true);
    assert_eq!(reason(&state), None);
    assert!(AurFacts::of(&state, &i18n).can_confirm);
}

// --- Advanced ---

#[test]
fn advanced_shows_sums_pins_the_tree_and_the_exact_action() {
    let i18n = i18n("en");
    let state = AurReviewState::new(widget_git(), Level::Advanced);
    let facts = AurFacts::of(&state, &i18n);
    let texts = facts.details.as_ref().unwrap().texts().join("\n");
    assert!(
        texts.contains("git+https://example.org/widget.git"),
        "{texts}"
    );
    assert!(texts.contains("commit=0123456789ab"), "{texts}");
    assert!(
        !texts.contains("0123456789abcdef0123456789abcdef01234567"),
        "{texts}"
    );
    assert!(texts.contains("pkexec /usr/lib/hyprnux-store/hyprnux-store-helper-build"));
    assert!(texts.contains("PKGBUILD (") && texts.contains("widget.install ("));
    assert!(texts.contains("network=off"));

    let state = AurReviewState::new(yay_bin(), Level::Advanced);
    let texts = AurFacts::of(&state, &i18n)
        .details
        .unwrap()
        .texts()
        .join("\n");
    assert!(texts.contains(&format!("sha256:{SUM}")), "{texts}");
    assert!(texts.contains("allowed"), "{texts}");
}

#[test]
fn advanced_lists_the_tree_and_no_network_for_any_package() {
    let i18n = i18n("en");
    let mut state = AurReviewState::new(fastgrep(), Level::Advanced);
    let texts = |state: &AurReviewState| {
        AurFacts::of(state, &i18n)
            .details
            .unwrap()
            .texts()
            .join("\n")
    };
    let before = texts(&state);
    assert!(before.contains("↳ libfast"), "{before}");
    assert!(
        before.contains("2.0.1-1 · no network · tools that download: cargo"),
        "{before}"
    );
    assert!(before.contains("network=off"), "{before}");
    // The opt-in is off in this version: a tick that reached the state
    // anyway changes neither line.
    state.set_network(ROOT, true);
    let after = texts(&state);
    assert_eq!(after, before);
    assert!(!after.contains("network allowed"), "{after}");
    assert!(
        after.contains("node 0: fastgrep") && !after.contains("network=on"),
        "{after}"
    );
}

#[test]
fn every_kind_of_source_is_named_in_the_details() {
    let mut review = yay_bin();
    let source = |kind, url: &str| Source {
        url: url.into(),
        kind,
        sum: None,
        status: SourceStatus::Allowed,
    };
    review.root_mut().sources = vec![
        source(SourceKind::Archive, "https://a/x.tar.gz"),
        source(SourceKind::File, "https://a/x.patch"),
        source(SourceKind::Git, "git+https://a/x.git"),
        source(SourceKind::Other, "https://a/x"),
    ];
    let state = AurReviewState::new(review, Level::Advanced);
    let details = AurFacts::of(&state, &i18n("en")).details.unwrap();
    let texts = details.texts();
    for (url, kind) in [
        ("https://a/x.tar.gz", "archive"),
        ("https://a/x.patch", "file"),
        ("git+https://a/x.git", "git"),
        ("https://a/x", "other"),
    ] {
        assert!(texts.contains(&url), "{url}");
        assert!(
            texts
                .iter()
                .any(|t| t.starts_with(&format!("{kind} · no sum"))),
            "{kind}"
        );
    }
}

#[test]
fn a_refused_source_shows_its_reason_in_the_details() {
    let mut review = yay_bin();
    review.root_mut().sources[0].sum = None;
    review.root_mut().sources[0].status = SourceStatus::Refused(Refusal::Unpinned);
    let state = AurReviewState::new(review, Level::Advanced);
    let texts = AurFacts::of(&state, &i18n("en"))
        .details
        .unwrap()
        .texts()
        .join("\n");
    assert!(texts.contains("no sum"), "{texts}");
    assert!(
        texts.contains("refused: what it downloads is not fixed in advance"),
        "{texts}"
    );
}

#[test]
fn basic_opens_the_details_on_a_press_and_advanced_at_once() {
    let i18n = i18n("en");
    let mut state = AurReviewState::new(yay_bin(), Level::Basic);
    assert!(AurFacts::of(&state, &i18n).details.is_none());
    state.update(AurMsg::ToggleDetails, &i18n);
    assert!(AurFacts::of(&state, &i18n).details.is_some());
    assert!(AurReviewState::new(yay_bin(), Level::Advanced).details_open());
}

// --- the window ---

fn simulate<'a>(
    state: &'a AurReviewState,
    facts: &'a AurFacts,
    theme: &'a HyprnuxTheme,
) -> Simulator<'a, AurMsg> {
    Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(900.0, 1600.0),
        sheet(state, facts, theme),
    )
}

#[test]
fn the_button_is_off_with_its_reason_and_sends_nothing() {
    let theme = HyprnuxTheme::new(false);
    let i18n = i18n("en");
    let state = AurReviewState::new(yay_bin(), Level::Basic);
    let facts = AurFacts::of(&state, &i18n);
    let mut ui = simulate(&state, &facts, &theme);
    assert!(ui.find("1 file left to read").is_ok());
    assert!(ui.find("Check before building").is_ok());
    ui.click("Build and install").unwrap();
    assert!(!ui.into_messages().any(|m| matches!(m, AurMsg::Build)));
}

#[test]
fn a_refused_source_shows_its_reason_and_sends_nothing() {
    let theme = HyprnuxTheme::new(false);
    let i18n = i18n("en");
    let mut review = yay_bin();
    review.root_mut().sources[0].status = SourceStatus::Refused(Refusal::Signed);
    let state = ready(review);
    let facts = AurFacts::of(&state, &i18n);
    let mut ui = simulate(&state, &facts, &theme);
    assert!(ui
        .find("yay-bin cannot be built: it asks for a signature the Store cannot check")
        .is_ok());
    ui.click("Build and install").unwrap();
    assert!(!ui.into_messages().any(|m| matches!(m, AurMsg::Build)));
}

#[test]
fn the_button_sends_build_once_everything_is_done() {
    let theme = HyprnuxTheme::new(false);
    let i18n = i18n("en");
    let state = ready(yay_bin());
    let facts = AurFacts::of(&state, &i18n);
    let mut ui = simulate(&state, &facts, &theme);
    ui.click("Build and install").unwrap();
    assert_eq!(
        ui.into_messages()
            .filter(|m| matches!(m, AurMsg::Build))
            .count(),
        1
    );
}

#[test]
fn read_sends_the_file_and_the_tick_sends_its_box() {
    let theme = HyprnuxTheme::new(false);
    let i18n = i18n("en");
    let state = AurReviewState::new(yay_bin(), Level::Basic);
    let facts = AurFacts::of(&state, &i18n);
    let mut ui = simulate(&state, &facts, &theme);
    ui.click("Read").unwrap();
    ui.click("I read the recipe and I trust it").unwrap();
    let messages: Vec<AurMsg> = ui.into_messages().collect();
    assert!(messages.iter().any(|m| matches!(m, AurMsg::Read(ROOT, 0))));
    assert!(messages
        .iter()
        .any(|m| matches!(m, AurMsg::Trust(ROOT, true))));
}

/// The network opt-in is off in this version: neither its tick nor its
/// warnings are drawn, at either level, so nothing can send it.
#[test]
fn the_network_opt_in_is_not_drawn_at_either_level() {
    let theme = HyprnuxTheme::new(false);
    let i18n = i18n("en");
    for level in [Level::Basic, Level::Advanced] {
        let state = AurReviewState::new(fastgrep(), level);
        let facts = AurFacts::of(&state, &i18n);
        let network = &facts.nodes[0].network;
        let mut ui = simulate(&state, &facts, &theme);
        // The sheet is drawn: its tick of trust is there.
        assert!(ui.find(facts.nodes[0].trust_label.as_str()).is_ok());
        for node in &facts.nodes {
            assert!(ui.find(node.network.label.as_str()).is_err(), "{level:?}");
        }
        assert!(ui.find(network.warning.as_str()).is_err(), "{level:?}");
        assert!(ui.find(network.emphasized.as_str()).is_err(), "{level:?}");
        assert!(ui.find(network.fetchers.as_deref().unwrap()).is_err());
        assert!(ui
            .click("Allow internet access while fastgrep is built")
            .is_err());
        assert!(!ui.into_messages().any(|m| matches!(m, AurMsg::Network(..))));
    }
}

#[test]
fn try_anyway_is_not_offered_but_its_reason_is_said() {
    let theme = HyprnuxTheme::new(false);
    let i18n = i18n("en");
    let state = AurReviewState::new(other_arch(yay_bin()), Level::Basic);
    let facts = AurFacts::of(&state, &i18n);
    let mut ui = simulate(&state, &facts, &theme);
    assert!(ui
        .find("Not made for this computer: it may not build or work.")
        .is_ok());
    // The choice is not drawn: the build it would ask for always refuses.
    assert!(ui.find("Try anyway").is_err());
    assert!(ui.click("Try anyway").is_err());
    assert!(ui.find(facts.nodes[0].network.label.as_str()).is_err());
    assert!(!ui
        .into_messages()
        .any(|m| matches!(m, AurMsg::TryAnyway(..))));

    let state = AurReviewState::new(yay_bin(), Level::Basic);
    let facts = AurFacts::of(&state, &i18n);
    let mut ui = simulate(&state, &facts, &theme);
    assert!(ui.find("Try anyway").is_err());
}

#[test]
fn the_file_on_screen_is_drawn_and_a_dependency_has_its_own_tick() {
    let theme = HyprnuxTheme::new(false);
    let i18n = i18n("en");
    let mut state = AurReviewState::new(fastgrep(), Level::Basic);
    state.read(DEP, 0, &i18n);
    let facts = AurFacts::of(&state, &i18n);
    let mut ui = simulate(&state, &facts, &theme);
    assert_eq!(
        facts.deps_heading.as_deref(),
        Some("It also needs the AUR software below")
    );
    assert_eq!(facts.nodes[1].title.as_deref(), Some("libfast 0.3-2"));
    assert!(ui.find("Close").is_ok());
    ui.click("I read the recipe of libfast and I trust it")
        .unwrap();
    let messages: Vec<AurMsg> = ui.into_messages().collect();
    assert!(messages
        .iter()
        .any(|m| matches!(m, AurMsg::Trust(DEP, true))));
}
