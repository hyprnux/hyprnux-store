//! The AUR flow through `update`, as a person goes through it: Install on
//! an AUR app's page prepares its review, the review's build takes the
//! files again and queues one action, each question of the action opens
//! the sheet, and only a Confirm the sheet allows reaches the action.
//!
//! Nothing here reaches the network, pkexec, pacman or makepkg: the review
//! is a fake prepare's, handed to the window as its task would; the action
//! is a sim's plan through a scripted runner; its events are fed by hand;
//! and the answers are recorded where the AUR runner would take them.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::json;

use super::action_tests::Bench;
use super::*;
use crate::aur::local::input::{LocalFile, LocalInput, LocalNode};
use crate::aur::recipe::RecipeChanged;
use crate::backend::registry::RegistryError;
use crate::backend::sim::fixtures::name;
use crate::catalog::community::{Community, VariantKind};
use crate::catalog::search::DocId;
use crate::catalog::snapshot::ItemId;
use crate::catalog::PackageKey;
use crate::config::{EffectiveConfig, LockState, Problems, StoreConfig};
use crate::helper::aur::protocol::AurPhaseMessage;
use crate::ident::AurBase;
use crate::ident::PackageName;
use crate::planner::aur_runner::{AskId, AurAnswer, AurProgress};
use crate::planner::engine::Ended;
use crate::planner::job::Event;
use crate::planner::local_runner::{DepsAsk, LocalJob, LocalProgress, PackageAsk};
use crate::planner::test_runner::Script;
use crate::planner::{Progress, StoreError};
use crate::runners::ConfirmBlocked;
use crate::ui::page::AurInstall;
use crate::ui::review::aur::model::{AurNode, AurReview, NodeId, RecipeFile};
use crate::ui::review::aur::AurMsg;
use crate::ui::review::aur_confirm::prepare::{PrepareFailure, Prepared, PreparedRef};
use crate::ui::review::aur_confirm::state::VariantChoice;
use crate::ui::review::aur_confirm::state::{Ask, Stage, StartRefusal};
use crate::ui::review::aur_confirm::tests::{built, outcome, plan, SHA};
use crate::ui::variant_picker::PickerMsg;
use VariantKind::{Binary, Build, Nightly};

/// A prepared review of `aurpaint`: one recipe, one file. Its files
/// "changed" once when `changed` is set, so the first build press finds
/// them changed and the next one does not.
struct Fake {
    review: AurReview,
    bases: Vec<AurBase>,
    changed: AtomicBool,
}

impl Prepared for Fake {
    fn review(&self) -> &AurReview {
        &self.review
    }

    fn bases(&self) -> &[AurBase] {
        &self.bases
    }

    fn local_input(&self, _asked: &[PackageName]) -> Result<LocalInput, RecipeChanged> {
        if self.changed.swap(false, Ordering::SeqCst) {
            return Err(RecipeChanged {
                base: self.bases[0].clone(),
                file: "PKGBUILD".parse().unwrap(),
            });
        }
        Ok(local_input())
    }
}

/// What the build press hands the run for `aurpaint`: one recipe, one
/// file, the repository's `base-devel` to install first.
fn local_input() -> LocalInput {
    LocalInput::new(
        vec![LocalNode {
            base: AurBase::new("aurpaint".parse().unwrap()),
            commit: None,
            aur_deps: Vec::new(),
            declared: vec![name("aurpaint")],
            // The sim plans its own app: the action is that plan's.
            install: vec![name("vlc")],
            files: vec![LocalFile {
                name: "PKGBUILD".parse().unwrap(),
                bytes: b"pkgname=aurpaint\n".to_vec(),
            }],
        }],
        vec![name("base-devel")],
    )
}

pub(super) fn prepared(changed: bool) -> PreparedRef {
    let node = AurNode::new(
        "aurpaint",
        "1.0-1",
        vec![RecipeFile::text("PKGBUILD", "pkgname=aurpaint\n")],
    );
    PreparedRef(Arc::new(Fake {
        review: AurReview::new(node).unwrap(),
        bases: vec![AurBase::new("aurpaint".parse().unwrap())],
        changed: AtomicBool::new(changed),
    }))
}

fn sources(aur: bool) -> SourcesState {
    // The warning before the download has its own tests.
    sources_asking(aur, false)
}

pub(super) fn sources_asking(aur: bool, confirm_each_install: bool) -> SourcesState {
    sources_with(aur, false, confirm_each_install)
}

/// The settings with `enabled` and `browse` as given.
fn sources_with(aur: bool, browse: bool, confirm_each_install: bool) -> SourcesState {
    let mut config = StoreConfig::default();
    config.sources.aur.enabled = aur;
    config.sources.aur.browse = browse;
    config.sources.aur.confirm_each_install = confirm_each_install;
    SourcesState::Detected(Arc::new(SourcesUpdate {
        config: Arc::new(EffectiveConfig {
            config,
            locks: LockState::Free,
            problems: Problems::default(),
        }),
        config_followed: false,
        sources: Err(RegistryError::Duplicate(SourceId::Pacman)),
    }))
}

/// A window whose catalog holds the AUR's apps, with the AUR on (or off),
/// and the item of `aurpaint`.
fn window(runners: Option<Runners>, aur: bool) -> (Bench, Option<Script>, ItemId) {
    let (mut bench, script) = match runners {
        Some(runners) => (Bench::new(runners), None),
        None => {
            let (bench, script) = Bench::scripted();
            (bench, Some(script))
        }
    };
    let community = crate::aur::fixture::community();
    let item = community
        .items
        .iter()
        .find(|item| item.name == "aurpaint")
        .unwrap()
        .id
        .clone();
    let snapshot = crate::ui::test_snapshot("en").with_community(Some(Arc::new(community)));
    bench.app.catalog = CatalogState::Ready(Arc::new(snapshot));
    bench.app.sources = sources(aur);
    (bench, script, item)
}

/// A window whose AUR app `aurpaint` comes as the variants `names`
/// (`aurpaint`, `aurpaint-bin`, `aurpaint-git`), all of one upstream, and
/// that app's item.
fn variants_window(names: &[&str]) -> (Bench, Option<Script>, ItemId) {
    let (mut bench, script, _) = window(None, true);
    let entries: Vec<String> = names
        .iter()
        .map(|name| {
            crate::aur::fixture::entry(name, "Paint program").replace(
                &format!(r#""URL":"https://example.org/{name}""#),
                r#""URL":"https://example.org/aurpaint""#,
            )
        })
        .collect();
    let community = Community::build(
        crate::aur::archive::read(&crate::aur::fixture::archive(&entries)).unwrap(),
        &"en".parse().unwrap(),
    );
    let key = PackageKey::Aur {
        name: names[0].parse().unwrap(),
    };
    let item = community.item(&DocId::Package(key)).unwrap();
    assert_eq!(item.entry.offerings().len(), names.len(), "one item");
    let item = item.id.clone();
    let snapshot = crate::ui::test_snapshot("en").with_community(Some(Arc::new(community)));
    bench.app.catalog = CatalogState::Ready(Arc::new(snapshot));
    (bench, script, item)
}

fn install(item: &ItemId) -> Message {
    aur(AurFlowMsg::Picker(item.clone(), PickerMsg::Install))
}

fn variant(bench: &Bench) -> (&str, &VariantChoice) {
    let flow = bench.app.aur_flow.as_ref().expect("a flow");
    (&flow.name, &flow.variant)
}

fn choice(kind: VariantKind, explicit: bool, others: &[VariantKind]) -> VariantChoice {
    VariantChoice {
        kind,
        explicit,
        others: others.to_vec(),
    }
}

fn aur(message: AurFlowMsg) -> Message {
    Message::Aur(message)
}

pub(super) fn stage(bench: &Bench) -> &Stage {
    &bench.app.aur_flow.as_ref().expect("a flow").stage
}

fn is_open(bench: &Bench) -> bool {
    bench.app.aur_flow.as_ref().is_some_and(|flow| flow.open)
}

/// Whether the whole window, as `bench` draws it, shows `text`.
pub(super) fn window_shows(bench: &Bench, text: &str) -> bool {
    let mut ui = iced_test::Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1200.0, 900.0),
        bench.app.view(bench.app.window_id),
    );
    ui.find(text).is_ok()
}

fn en() -> I18n {
    I18n::builtin_for("en")
}

/// The answer of the prepare in flight, as its task would bring it.
pub(super) fn answer_prepare(bench: &mut Bench, result: Result<PreparedRef, PrepareFailure>) {
    let epoch = match stage(bench) {
        Stage::Preparing { epoch, .. } => *epoch,
        _ => panic!("no prepare in flight"),
    };
    bench.send(aur(AurFlowMsg::Prepared(epoch, result.map_err(Arc::new))));
}

/// Reads the recipe, ticks it, presses the build.
pub(super) fn read_and_build(bench: &mut Bench) {
    for msg in [
        AurMsg::Read(NodeId(0), 0),
        AurMsg::Trust(NodeId(0), true),
        AurMsg::Build,
    ] {
        bench.send(aur(AurFlowMsg::Review(msg)));
    }
}

/// From Install to the action queued, the review read and ticked.
fn running(bench: &mut Bench, item: &ItemId) -> ActionId {
    bench.send(aur(AurFlowMsg::Picker(item.clone(), PickerMsg::Install)));
    answer_prepare(bench, Ok(prepared(false)));
    read_and_build(bench);
    bench
        .app
        .aur_flow
        .as_ref()
        .and_then(|flow| flow.action())
        .cloned()
        .expect("the action queued")
}

fn progress(bench: &mut Bench, id: &ActionId, progress: AurProgress) {
    bench.feed(id, Event::Progress(Progress::Aur(progress)));
}

fn ask(bench: &Bench) -> Option<&Ask> {
    match stage(bench) {
        Stage::Running(running) => running.ask.as_ref(),
        _ => None,
    }
}

fn ask_build(bench: &mut Bench, id: &ActionId) {
    progress(
        bench,
        id,
        AurProgress::ConfirmBuild {
            ask: AskId(1),
            plan: Box::new(plan(&[(1, 0), (1, 1)])),
        },
    );
}

fn ask_install(bench: &mut Bench, id: &ActionId) {
    progress(bench, id, AurProgress::Built(Box::new(built())));
    progress(
        bench,
        id,
        AurProgress::ConfirmInstall {
            ask: AskId(2),
            outcome: Box::new(outcome()),
        },
    );
}

fn answers(bench: &Bench) -> &[(ActionId, AurAnswer)] {
    &bench.app.actions.aur_answers
}

#[test]
fn install_on_an_aur_app_s_page_prepares_its_review() {
    let (mut bench, _script, item) = window(None, true);
    assert!(bench.app.aur_installable());
    bench.send(aur(AurFlowMsg::Picker(item, PickerMsg::Install)));
    assert!(matches!(stage(&bench), Stage::Preparing { epoch: 1, .. }));
    assert!(is_open(&bench));
    assert!(window_shows(&bench, &en().t(keys::AUR_FLOW_PREPARING)));
    assert_eq!(bench.count(), 0);
}

#[test]
fn with_the_aur_off_install_opens_nothing() {
    let (mut bench, _script, item) = window(None, false);
    assert!(!bench.app.aur_installable());
    bench.send(aur(AurFlowMsg::Picker(item, PickerMsg::Install)));
    assert!(bench.app.aur_flow.is_none());
}

/// `browse` alone shows the AUR's apps and nothing more: the page has no
/// Install, and an Install sent anyway prepares no review and queues
/// nothing. Basic's page of an AUR app, with `enabled` on, is complete: its
/// Install and the community badge.
#[test]
fn browse_alone_never_installs_and_enabled_gives_basic_a_usable_page() {
    let (mut bench, _script, item) = window(None, false);
    bench.app.sources = sources_with(false, true, false);
    assert!(bench.app.sources.aur_shown());
    assert!(!bench.app.aur_enabled());
    assert_eq!(bench.app.aur_install(), AurInstall::Off);
    assert!(!bench.app.aur_installable());
    bench.app.browsing = Browsing::new(History::new(Route::App(item.clone())));
    let i18n = en();
    assert!(!window_shows(&bench, &i18n.t(keys::CARD_INSTALL)));
    bench.send(install(&item));
    assert!(bench.app.aur_flow.is_none());
    assert_eq!(bench.count(), 0);

    // The AUR on, in Basic: the same page installs.
    assert_eq!(bench.app.level, Level::Basic);
    bench.app.sources = sources_with(true, false, false);
    assert!(bench.app.sources.aur_shown());
    assert_eq!(bench.app.aur_install(), AurInstall::On);
    assert!(window_shows(&bench, &i18n.t(keys::CARD_INSTALL)));
    assert!(window_shows(&bench, &i18n.t(keys::CARD_COMMUNITY)));
    bench.send(install(&item));
    assert!(matches!(stage(&bench), Stage::Preparing { .. }));
}

/// Before any press, the page of an AUR app says the build offers to add
/// its tools when `base-devel` is known to be missing, and says nothing
/// when it is there or unknown. The install's own question adds them in
/// the same gesture.
#[test]
fn the_page_warns_before_a_click_when_the_build_tools_are_missing() {
    let sentence = en().t(keys::AUR_BUILD_TOOLS);
    for (installed, said) in [(Some(false), true), (Some(true), false), (None, false)] {
        let (mut bench, _script, item) = window(None, true);
        let community = crate::aur::fixture::community();
        let snapshot = crate::ui::test_snapshot("en")
            .with_community(Some(Arc::new(community)))
            .with_build_tools(installed);
        bench.app.catalog = CatalogState::Ready(Arc::new(snapshot));
        bench.app.browsing = Browsing::new(History::new(Route::App(item)));
        assert_eq!(
            window_shows(&bench, &sentence),
            said,
            "base-devel installed: {installed:?}"
        );
        // Either way Install is the one gesture.
        assert!(window_shows(&bench, &en().t(keys::CARD_INSTALL)));
    }
    // With the AUR off there is no Install and no sentence.
    let (mut bench, _script, item) = window(None, false);
    let snapshot = crate::ui::test_snapshot("en")
        .with_community(Some(Arc::new(crate::aur::fixture::community())))
        .with_build_tools(Some(false));
    bench.app.catalog = CatalogState::Ready(Arc::new(snapshot));
    bench.app.browsing = Browsing::new(History::new(Route::App(item)));
    assert!(!window_shows(&bench, &sentence));
}

/// With the AUR on but its install entry point not installed, an AUR app's
/// page has nothing to press, no Install and no variants, and says AUR
/// support is missing; Install, sent anyway, prepares no review and queues
/// nothing.
#[test]
fn without_the_install_entry_point_the_aur_offers_nothing_and_says_so() {
    let (mut bench, _script, item) = window(None, true);
    bench.app.install_aur = false;
    assert_eq!(bench.app.aur_install(), AurInstall::Missing);
    assert!(!bench.app.aur_installable());
    bench.app.browsing = Browsing::new(History::new(Route::App(item.clone())));
    let i18n = en();
    assert!(window_shows(&bench, &i18n.t(keys::AUR_MISSING_BASIC)));
    assert!(!window_shows(&bench, &i18n.t(keys::CARD_INSTALL)));
    bench.send(install(&item));
    assert!(bench.app.aur_flow.is_none());
    assert_eq!(bench.count(), 0);
    // Installed again (a sources update reads it again): Install is back.
    bench.app.install_aur = true;
    assert_eq!(bench.app.aur_install(), AurInstall::On);
    assert!(window_shows(&bench, &i18n.t(keys::CARD_INSTALL)));
    assert!(!window_shows(&bench, &i18n.t(keys::AUR_MISSING_BASIC)));
}

/// The AUR gate reads the root helper's `install-aur` entry point where a
/// real elevation would start it (here a stand-in's sandbox), again at each
/// sources update: with it alone, as the release ships it, Install is
/// offered; without it, nothing is. `build`, the optional AUR building's,
/// plays no part.
#[test]
fn the_aur_gate_reads_the_install_aur_entry_point_alone() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = crate::test_support::Scratch::new("app-aur-gate");
    let base = sandbox.path().join("root");
    let dir = base.join("usr/lib/hyprnux-store");
    std::fs::create_dir_all(&dir).unwrap();
    for part in ["", "usr", "usr/lib", "usr/lib/hyprnux-store"] {
        std::fs::set_permissions(base.join(part), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let elevation = crate::elevation::Elevation::stand_in(
        crate::test_support::fixtures_dir().join("fake-pkexec"),
        base.clone(),
    )
    .unwrap();
    let (mut bench, _, _) = window(Some(Runners::Real(elevation)), true);
    let SourcesState::Detected(update) = sources(true) else {
        unreachable!()
    };
    // The update carries no pacman, which would drop the planner: kept, so
    // only the gate's reading changes.
    let update_sources = |bench: &mut Bench| {
        let planner = bench.app.planner.clone();
        bench.send(Message::SourcesUpdated(Arc::clone(&update)));
        bench.app.planner = planner;
    };
    update_sources(&mut bench);
    assert_eq!(bench.app.aur_install(), AurInstall::Missing);
    let entry = dir.join(crate::helper::Family::InstallAur.program());
    std::fs::write(&entry, "").unwrap();
    std::fs::set_permissions(&entry, std::fs::Permissions::from_mode(0o755)).unwrap();
    update_sources(&mut bench);
    assert!(!dir.join(crate::helper::Family::Build.program()).exists());
    assert_eq!(bench.app.aur_install(), AurInstall::On);
}

/// The build network is never asked for: the review draws no tick for it,
/// a network message that reached it anyway changes nothing, and the job
/// queued has no node with the network and does not assume it on.
#[test]
fn the_flow_never_asks_for_the_build_network() {
    let (mut bench, _script, item) = window(None, true);
    bench.send(aur(AurFlowMsg::Picker(item, PickerMsg::Install)));
    answer_prepare(&mut bench, Ok(prepared(false)));
    assert!(matches!(stage(&bench), Stage::Reviewing(_)));
    assert!(window_shows(&bench, &en().t(keys::AUR_REVIEW_TRUST_ROOT)));
    let label = en().t_with(keys::AUR_REVIEW_NETWORK_LABEL, &[("name", "aurpaint")]);
    assert!(!window_shows(&bench, &label));
    for msg in [
        AurMsg::Read(NodeId(0), 0),
        AurMsg::Trust(NodeId(0), true),
        AurMsg::Network(NodeId(0), true),
        AurMsg::Build,
    ] {
        bench.send(aur(AurFlowMsg::Review(msg)));
    }
    assert_eq!(bench.count(), 1);
    let job = LocalJob::new(local_input());
    assert_eq!(bench.app.actions.local_jobs, [job]);
}

/// The whole way: the review, a recipe that changed before the build, the
/// review again, the build plan with two pinned downloads, the install,
/// the end.
#[test]
fn the_flow_from_install_to_the_end() {
    let (mut bench, _script, item) = window(None, true);
    let en = en();
    bench.send(aur(AurFlowMsg::Picker(item.clone(), PickerMsg::Install)));
    let fake = prepared(true);
    answer_prepare(&mut bench, Ok(fake.clone()));
    assert!(matches!(stage(&bench), Stage::Reviewing(_)));

    // The files changed since they were read: nothing is queued, the
    // review is prepared again and says why.
    read_and_build(&mut bench);
    assert_eq!(bench.count(), 0);
    assert!(matches!(stage(&bench), Stage::Preparing { epoch: 2, .. }));
    assert!(is_open(&bench));
    answer_prepare(&mut bench, Ok(fake));
    let Stage::Reviewing(reviewing) = stage(&bench) else {
        panic!("the review again");
    };
    assert!(reviewing.changed.is_some());
    assert!(window_shows(&bench, &en.t(keys::AUR_FLOW_CHANGED_BASIC)));

    // Read and ticked again: one action, the sheet out of the way.
    read_and_build(&mut bench);
    assert_eq!(bench.count(), 1);
    let id = bench
        .app
        .aur_flow
        .as_ref()
        .unwrap()
        .action()
        .unwrap()
        .clone();
    assert!(!is_open(&bench));
    assert_eq!(bench.app.actions.aur_item(&id), Some(&item));

    let phase: AurPhaseMessage =
        serde_json::from_value(json!({"phase": "fetching", "node": 0})).unwrap();
    progress(&mut bench, &id, AurProgress::Phase(phase));
    assert!(!is_open(&bench));
    // The action's line says the AUR phase; Advanced names the recipe.
    let panel = |bench: &Bench, level| {
        crate::ui::action_panel::Panel::of(bench.app.actions.get(&id).unwrap(), &en, level)
    };
    assert_eq!(
        panel(&bench, Level::Basic).status.as_deref(),
        Some("Downloading the sources…")
    );
    assert!(panel(&bench, Level::Basic).advanced.is_empty());
    assert_eq!(panel(&bench, Level::Advanced).advanced, ["At aurpaint"]);

    // The build plan: each pinned download on its own line, one confirm.
    ask_build(&mut bench, &id);
    assert!(is_open(&bench));
    assert_eq!(
        panel(&bench, Level::Basic).status.as_deref(),
        Some("Waiting for your answer")
    );
    let title = en.t_with(keys::AUR_CONFIRM_BUILD_TITLE, &[("name", "aurpaint")]);
    assert!(window_shows(&bench, &title), "{title}");
    for line in [
        format!("icons.tar.gz · {}", crate::ui::format::size(&en, 4096)),
        format!("fonts.zip · {}", crate::ui::format::size(&en, 1_048_576)),
        "No integrity check from the author".to_string(),
        "0123456789ab…".to_string(),
    ] {
        assert!(window_shows(&bench, &line), "{line}");
    }
    bench.send(aur(AurFlowMsg::Answer(
        id.clone(),
        AurAnswer::Confirm(AskId(1)),
    )));
    assert_eq!(
        answers(&bench),
        [(id.clone(), AurAnswer::Confirm(AskId(1)))]
    );
    assert!(ask(&bench).is_none());
    assert!(!is_open(&bench));

    // The install, with what was built.
    ask_install(&mut bench, &id);
    assert!(is_open(&bench));
    let title = en.t_with(keys::AUR_CONFIRM_INSTALL_TITLE, &[("name", "aurpaint")]);
    assert!(window_shows(&bench, &title), "{title}");
    bench.send(aur(AurFlowMsg::Answer(
        id.clone(),
        AurAnswer::Confirm(AskId(2)),
    )));
    assert_eq!(answers(&bench).len(), 2);
    assert_eq!(
        answers(&bench)[1],
        (id.clone(), AurAnswer::Confirm(AskId(2)))
    );
    assert!(!is_open(&bench));

    // The end: the flow goes once its sheet is out.
    bench.feed(
        &id,
        Event::Done(Ok(Ended {
            problems: false,
            steps: Vec::new(),
        })),
    );
    assert!(bench
        .app
        .actions
        .get(&id)
        .unwrap()
        .action
        .state()
        .is_final());
    bench.send(aur(AurFlowMsg::Closed));
    assert!(bench.app.aur_flow.is_none());
}

/// An answer for another question, or for another action, is dropped.
#[test]
fn a_stale_answer_reaches_nothing() {
    let (mut bench, _script, item) = window(None, true);
    let id = running(&mut bench, &item);
    ask_build(&mut bench, &id);
    bench.send(aur(AurFlowMsg::Answer(
        id.clone(),
        AurAnswer::Cancel(AskId(9)),
    )));
    let stranger: ActionId = "0123456789abcdef0123456789abcdef".parse().unwrap();
    bench.send(aur(AurFlowMsg::Answer(
        stranger,
        AurAnswer::Cancel(AskId(1)),
    )));
    assert!(answers(&bench).is_empty());
    assert!(ask(&bench).is_some());
}

/// Cancel at the build plan, by its button or by closing the sheet, needs
/// no tick; Escape at the install answers Cancel too.
#[test]
fn cancel_at_each_question() {
    for close in [false, true] {
        let (mut bench, _script, item) = window(None, true);
        let id = running(&mut bench, &item);
        ask_build(&mut bench, &id);
        if close {
            bench.send(aur(AurFlowMsg::Close));
        } else {
            bench.send(aur(AurFlowMsg::Answer(
                id.clone(),
                AurAnswer::Cancel(AskId(1)),
            )));
        }
        assert_eq!(answers(&bench), [(id.clone(), AurAnswer::Cancel(AskId(1)))]);
        assert!(!is_open(&bench));
        assert!(ask(&bench).is_none());
    }

    let (mut bench, _script, item) = window(None, true);
    let id = running(&mut bench, &item);
    ask_install(&mut bench, &id);
    bench.send(Message::Shortcut(Shortcut::Escape));
    assert_eq!(answers(&bench), [(id.clone(), AurAnswer::Cancel(AskId(2)))]);
    assert!(!is_open(&bench));
    // The action ends cancelled: nothing opens again.
    bench.feed(&id, Event::Done(Err(StoreError::Cancelled)));
    assert!(!is_open(&bench));
}

/// The helper stops while a question is on screen (its deadline, its
/// end): the action ends at once as stopped, with no progress before. Its
/// sheet closes on that end, and a late answer reaches nothing.
#[test]
fn a_helper_that_stops_during_a_question_closes_it() {
    for install in [false, true] {
        let (mut bench, _script, item) = window(None, true);
        let id = running(&mut bench, &item);
        let asked = if install {
            ask_install(&mut bench, &id);
            AskId(2)
        } else {
            ask_build(&mut bench, &id);
            AskId(1)
        };
        assert!(is_open(&bench));
        bench.feed(
            &id,
            Event::Done(Err(StoreError::Helper(
                crate::planner::HelperFailure::Stopped,
            ))),
        );
        assert!(!is_open(&bench), "install: {install}");
        assert!(ask(&bench).is_none());
        assert!(matches!(
            bench.app.actions.get(&id).unwrap().action.state(),
            crate::planner::action::ActionState::Failed(_)
        ));
        bench.send(aur(AurFlowMsg::Answer(
            id.clone(),
            AurAnswer::Confirm(asked),
        )));
        assert!(answers(&bench).is_empty(), "install: {install}");
        bench.send(aur(AurFlowMsg::Closed));
        assert!(bench.app.aur_flow.is_none());
    }
}

/// While the action runs, Install on its page never starts another
/// prepare: it only brings back the question the action waits on.
#[test]
fn install_again_while_it_runs_only_shows_its_question() {
    let (mut bench, _script, item) = window(None, true);
    let id = running(&mut bench, &item);
    bench.send(aur(AurFlowMsg::Picker(item.clone(), PickerMsg::Install)));
    assert!(!is_open(&bench));
    assert!(matches!(stage(&bench), Stage::Running(_)));
    ask_build(&mut bench, &id);
    // The sheet slid out without an answer (a click beside it answers
    // Cancel, so only its own Closed can do that here).
    bench.app.aur_flow.as_mut().unwrap().open = false;
    bench.send(aur(AurFlowMsg::Closed));
    assert!(bench.app.aur_flow.is_some(), "its action still runs");
    bench.send(aur(AurFlowMsg::Picker(item, PickerMsg::Install)));
    assert!(is_open(&bench));
    assert!(ask(&bench).is_some());
    assert_eq!(bench.app.aur_epoch, 1);
    assert_eq!(bench.count(), 1);
}

/// A prepare that failed says its cause; « Réessayer » prepares again,
/// and the old answer is dropped.
#[test]
fn a_prepare_that_failed_says_why_and_retries() {
    let (mut bench, _script, item) = window(None, true);
    bench.send(aur(AurFlowMsg::Picker(item, PickerMsg::Install)));
    answer_prepare(&mut bench, Err(PrepareFailure::NoIndex));
    assert!(matches!(stage(&bench), Stage::Failed(_)));
    assert!(window_shows(
        &bench,
        &en().t(keys::AUR_FLOW_FAILED_NO_INDEX)
    ));
    bench.send(aur(AurFlowMsg::Retry));
    assert!(matches!(stage(&bench), Stage::Preparing { epoch: 2, .. }));
    bench.send(aur(AurFlowMsg::Prepared(1, Ok(prepared(false)))));
    assert!(matches!(stage(&bench), Stage::Preparing { epoch: 2, .. }));
    assert_eq!(bench.count(), 0);
}

/// Escape while the review is prepared stops the prepare; the flow goes
/// once its sheet is out.
#[test]
fn escape_while_preparing_stops_it() {
    let (mut bench, _script, item) = window(None, true);
    bench.send(aur(AurFlowMsg::Picker(item, PickerMsg::Install)));
    bench.send(Message::Shortcut(Shortcut::Escape));
    assert!(!is_open(&bench));
    let Stage::Preparing { cancel, .. } = stage(&bench) else {
        panic!("still preparing");
    };
    assert!(cancel.is_cancelled());
    bench.send(aur(AurFlowMsg::Closed));
    assert!(bench.app.aur_flow.is_none());
}

/// A build that may run nothing says so on the review, and queues
/// nothing.
#[test]
fn a_build_that_may_run_nothing_says_so() {
    let (mut bench, _script, item) = window(Some(Runners::Refuse), true);
    bench.send(aur(AurFlowMsg::Picker(item, PickerMsg::Install)));
    answer_prepare(&mut bench, Ok(prepared(false)));
    read_and_build(&mut bench);
    assert_eq!(bench.count(), 0);
    let Stage::Reviewing(reviewing) = stage(&bench) else {
        panic!("the review stays");
    };
    assert!(matches!(
        reviewing.refused,
        Some(StartRefusal::Blocked(ConfirmBlocked::NoRunner))
    ));
    assert!(reviewing.state.can_build().is_ok());
    assert!(window_shows(&bench, &en().t(keys::REVIEW_BLOCKED_BASIC)));
}

/// Install takes the variant the page's picker has chosen, the
/// preference preselected (the author's binary by default), or the
/// segment the person clicked.
#[test]
fn install_takes_the_preferred_variant_or_the_one_chosen() {
    let (mut bench, _script, item) = variants_window(&["aurpaint", "aurpaint-bin", "aurpaint-git"]);
    bench.send(install(&item));
    assert!(matches!(stage(&bench), Stage::Preparing { .. }));
    assert_eq!(
        variant(&bench),
        ("aurpaint-bin", &choice(Binary, false, &[Build, Nightly]))
    );
    bench.send(aur(AurFlowMsg::Close));
    bench.send(aur(AurFlowMsg::Closed));
    assert!(bench.app.aur_flow.is_none());

    // A segment only chooses; Install takes it.
    bench.send(aur(AurFlowMsg::Picker(
        item.clone(),
        PickerMsg::Choose(Nightly),
    )));
    assert!(bench.app.aur_flow.is_none());
    bench.send(install(&item));
    assert_eq!(
        variant(&bench),
        ("aurpaint-git", &choice(Nightly, true, &[Build, Binary]))
    );
}

/// The preferred variant is not one the app has: Install asks which, and
/// Escape closes the question with nothing installed.
#[test]
fn install_asks_when_the_preferred_variant_is_missing() {
    let (mut bench, _script, item) = variants_window(&["aurpaint", "aurpaint-git"]);
    // The question's title is an engraved heading, drawn on a canvas: its
    // body is the text the window shows.
    let title = en().t(keys::VARIANT_ASK_BODY);
    bench.send(install(&item));
    assert!(bench.app.aur_flow.is_none());
    assert!(window_shows(&bench, &title), "{title}");
    bench.send(Message::Shortcut(Shortcut::Escape));
    assert!(!window_shows(&bench, &title));
    assert!(bench.app.aur_flow.is_none());

    bench.send(install(&item));
    bench.send(aur(AurFlowMsg::Picker(
        item.clone(),
        PickerMsg::Pick(Nightly),
    )));
    assert!(!window_shows(&bench, &title));
    assert_eq!(
        variant(&bench),
        ("aurpaint-git", &choice(Nightly, true, &[Build]))
    );
}

/// The author's binary the preference took is not
/// built with a download its author declared no strong sum for. Its plan
/// says so, takes no « Construire », and offers the other versions: the
/// one taken is prepared once the action, answered Cancel, ends.
#[test]
fn a_preferred_binary_with_an_unchecked_download_offers_the_other_versions() {
    let (mut bench, _script, item) = variants_window(&["aurpaint", "aurpaint-bin"]);
    let en = en();
    let id = running(&mut bench, &item);
    progress(
        &mut bench,
        &id,
        AurProgress::ConfirmBuild {
            ask: AskId(1),
            plan: Box::new(plan(&[(0, 0)])),
        },
    );
    assert!(is_open(&bench));
    for text in [
        en.t(keys::AUR_CONFIRM_BUILD_BINARY_UNCHECKED),
        // A group header draws its label in capitals.
        en.t(keys::AUR_FLOW_OTHER_VARIANTS).to_uppercase(),
        en.t(keys::VARIANT_KIND_BUILD),
    ] {
        assert!(window_shows(&bench, &text), "{text}");
    }
    bench.send(aur(AurFlowMsg::Answer(
        id.clone(),
        AurAnswer::Confirm(AskId(1)),
    )));
    assert!(answers(&bench).is_empty());
    assert!(ask(&bench).is_some());

    bench.send(aur(AurFlowMsg::Variant(Build)));
    assert_eq!(answers(&bench), [(id.clone(), AurAnswer::Cancel(AskId(1)))]);
    bench.feed(&id, Event::Done(Err(StoreError::Cancelled)));
    assert!(matches!(stage(&bench), Stage::Preparing { .. }));
    assert!(is_open(&bench));
    assert_eq!(
        variant(&bench),
        ("aurpaint", &choice(Build, true, &[Binary]))
    );
    // The page's picker follows the version taken.
    assert_eq!(
        bench.app.aur_pick.as_ref().map(|pick| pick.picker.chosen()),
        Some(Some(Build))
    );
}

/// The person chose the author's binary: its pinned download is listed as
/// any other, and « Construire » takes it.
#[test]
fn a_binary_the_person_chose_builds_with_its_pinned_download() {
    let (mut bench, _script, item) = variants_window(&["aurpaint", "aurpaint-bin"]);
    bench.send(aur(AurFlowMsg::Picker(
        item.clone(),
        PickerMsg::Choose(Binary),
    )));
    let id = running(&mut bench, &item);
    progress(
        &mut bench,
        &id,
        AurProgress::ConfirmBuild {
            ask: AskId(1),
            plan: Box::new(plan(&[(0, 0)])),
        },
    );
    let en = en();
    assert!(!window_shows(
        &bench,
        &en.t(keys::AUR_CONFIRM_BUILD_BINARY_UNCHECKED)
    ));
    assert!(window_shows(
        &bench,
        &en.t(keys::AUR_CONFIRM_BUILD_PREBUILT)
    ));
    bench.send(aur(AurFlowMsg::Answer(
        id.clone(),
        AurAnswer::Confirm(AskId(1)),
    )));
    assert_eq!(answers(&bench), [(id, AurAnswer::Confirm(AskId(1)))]);
}

/// A prepare that failed offers the app's other versions too: never a dead
/// end. A version the app does not have is nothing.
#[test]
fn a_failed_prepare_offers_the_other_versions() {
    let (mut bench, _script, item) = variants_window(&["aurpaint", "aurpaint-bin"]);
    bench.send(install(&item));
    answer_prepare(&mut bench, Err(PrepareFailure::NoNetwork));
    let build = en().t(keys::VARIANT_KIND_BUILD);
    assert!(window_shows(&bench, &build), "{build}");
    bench.send(aur(AurFlowMsg::Variant(Nightly)));
    assert!(matches!(stage(&bench), Stage::Failed(_)));
    bench.send(aur(AurFlowMsg::Variant(Build)));
    assert!(matches!(stage(&bench), Stage::Preparing { .. }));
    assert_eq!(
        variant(&bench),
        ("aurpaint", &choice(Build, true, &[Binary]))
    );
}

/// The AUR commit the built app's snapshot was.
pub(super) const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

/// What a local run asks of the window about one built app.
pub(super) fn package_ask(has_install: bool, node: usize, of: usize) -> PackageAsk {
    PackageAsk {
        name: name("aurpaint"),
        version: "1.0-1".parse().unwrap(),
        sha256: SHA.parse().unwrap(),
        size: 4096,
        has_install,
        base: AurBase::new("aurpaint".parse().unwrap()),
        commit: Some(COMMIT.parse().unwrap()),
        node,
        of,
        makepkg: "cd /home/me/.cache/hyprnux-store/aur/build/aurpaint && \
                  PKGDEST=/home/me/.cache/hyprnux-store/aur/pkg/r/0 \
                  /usr/bin/makepkg --noconfirm --noprogressbar --nocheck --cleanbuild -f"
            .to_string(),
        install: "/usr/bin/pacman --noprogressbar -U -- \
                  /var/cache/hyprnux-store/built/0123/package.pkg.tar.zst"
            .to_string(),
    }
}

fn ask_package(bench: &mut Bench, id: &ActionId, package: PackageAsk) {
    bench.feed(
        id,
        Event::Progress(Progress::Local(LocalProgress::ConfirmPackage {
            ask: AskId(3),
            package: Box::new(package),
        })),
    );
}

/// With `sources.aur.confirmEachInstall` on (its default), Install shows
/// the warning first and downloads nothing until Continue; Cancel leaves
/// with nothing prepared.
#[test]
fn the_warning_comes_before_the_download_when_the_setting_is_on() {
    let (mut bench, _script, item) = window(None, true);
    bench.app.sources = sources_asking(true, true);
    let en = en();
    bench.send(install(&item));
    assert!(matches!(stage(&bench), Stage::Warning));
    assert!(is_open(&bench));
    assert_eq!(bench.app.aur_epoch, 0, "no prepare was started");
    assert!(window_shows(&bench, &en.t(keys::AUR_FLOW_WARNING_BASIC)));
    assert!(window_shows(&bench, &en.t(keys::AUR_FLOW_WARNING_CONTINUE)));

    // Continue starts the prepare.
    bench.send(aur(AurFlowMsg::Proceed));
    assert!(matches!(stage(&bench), Stage::Preparing { epoch: 1, .. }));
    assert!(window_shows(&bench, &en.t(keys::AUR_FLOW_PREPARING)));
    // Proceeding again, or from another stage, does nothing.
    bench.send(aur(AurFlowMsg::Proceed));
    assert!(matches!(stage(&bench), Stage::Preparing { epoch: 1, .. }));
    bench.send(aur(AurFlowMsg::Close));
    bench.send(aur(AurFlowMsg::Closed));

    // Cancel on the warning: nothing was prepared, the flow goes.
    bench.send(install(&item));
    assert!(matches!(stage(&bench), Stage::Warning));
    bench.send(aur(AurFlowMsg::Close));
    bench.send(aur(AurFlowMsg::Closed));
    assert!(bench.app.aur_flow.is_none());
    assert_eq!(bench.app.aur_epoch, 1);
}

/// The warning is off with the setting off, and on until the settings are
/// read.
#[test]
fn the_warning_follows_the_setting() {
    let (mut bench, _script, item) = window(None, true);
    assert!(!bench.app.aur_confirm_each_install());
    bench.send(install(&item));
    assert!(matches!(stage(&bench), Stage::Preparing { .. }));

    bench.app.sources = SourcesState::Detecting;
    assert!(bench.app.aur_confirm_each_install(), "on by default");
    bench.app.sources = sources_asking(true, true);
    assert!(bench.app.aur_confirm_each_install());
}

/// « Réessayer » after a prepare that failed does not warn again: it was
/// read when Install was pressed.
#[test]
fn a_retry_does_not_show_the_warning_again() {
    let (mut bench, _script, item) = window(None, true);
    bench.app.sources = sources_asking(true, true);
    bench.send(install(&item));
    bench.send(aur(AurFlowMsg::Proceed));
    answer_prepare(&mut bench, Err(PrepareFailure::NoIndex));
    bench.send(aur(AurFlowMsg::Retry));
    assert!(matches!(stage(&bench), Stage::Preparing { epoch: 2, .. }));
}

/// What was built is shown before any password: its name, version and
/// fingerprint, the warning in plain words, and (with an install script)
/// the line about the program root runs. Advanced adds the maintainer's
/// sentence and both exact commands. The action is not at a password.
#[test]
fn the_built_app_is_confirmed_before_any_authentication() {
    let (mut bench, _script, item) = window(None, true);
    let en = en();
    let id = running(&mut bench, &item);
    ask_package(&mut bench, &id, package_ask(true, 0, 1));
    assert!(is_open(&bench));
    assert!(matches!(ask(&bench), Some(Ask::Package { .. })));
    for text in [
        en.t_with(keys::AUR_CONFIRM_INSTALL_TITLE, &[("name", "aurpaint")]),
        en.t(keys::AUR_CONFIRM_LOCAL_WARNING),
        en.t(keys::AUR_CONFIRM_LOCAL_ROOT_SCRIPTS),
        en.t(keys::AUR_CONFIRM_LOCAL_FINGERPRINT),
        SHA.to_string(),
    ] {
        assert!(window_shows(&bench, &text), "{text}");
    }
    // Nothing asked root yet: the action waits on the person, not on a
    // password.
    let state = bench.app.actions.get(&id).unwrap().action.state().clone();
    assert!(!matches!(
        state,
        crate::planner::action::ActionState::WaitingForPassword
    ));
    // Only a Confirm reaches the runner.
    assert!(answers(&bench).is_empty());
    bench.send(aur(AurFlowMsg::Answer(
        id.clone(),
        AurAnswer::Confirm(AskId(3)),
    )));
    assert_eq!(answers(&bench), [(id, AurAnswer::Confirm(AskId(3)))]);
    assert!(!is_open(&bench));
}

#[test]
fn the_root_scripts_line_shows_only_for_a_package_with_an_install_script() {
    let (mut bench, _script, item) = window(None, true);
    let id = running(&mut bench, &item);
    ask_package(&mut bench, &id, package_ask(false, 0, 1));
    assert!(window_shows(
        &bench,
        &en().t(keys::AUR_CONFIRM_LOCAL_WARNING)
    ));
    assert!(!window_shows(
        &bench,
        &en().t(keys::AUR_CONFIRM_LOCAL_ROOT_SCRIPTS)
    ));
}

/// Details show both exact commands, and the sentence of the recipe's
/// maintainer with the fingerprint.
#[test]
fn the_details_show_both_exact_commands() {
    let (mut bench, _script, item) = window(None, true);
    let id = running(&mut bench, &item);
    bench.app.aur_flow.as_mut().unwrap().maintainer = Some("someone".to_string());
    ask_package(&mut bench, &id, package_ask(false, 0, 1));
    let en = en();
    let package = package_ask(false, 0, 1);
    assert!(!window_shows(&bench, &package.install));
    bench.send(aur(AurFlowMsg::ToggleDetails));
    assert!(
        window_shows(&bench, &package.makepkg),
        "{}",
        package.makepkg
    );
    assert!(
        window_shows(&bench, &package.install),
        "{}",
        package.install
    );
    let sentence = en.t_with(
        keys::AUR_CONFIRM_ADVANCED_LOCAL_RECIPE,
        &[("maintainer", "someone"), ("sha256", SHA)],
    );
    assert!(window_shows(&bench, &sentence), "{sentence}");
    for key in [
        keys::AUR_CONFIRM_ADVANCED_LOCAL_UNCHECKED,
        keys::AUR_CONFIRM_ADVANCED_LOCAL_STAYS,
    ] {
        assert!(window_shows(&bench, &en.t(key)), "{}", en.t(key));
    }
}

/// Details state two limits, in both languages; the Basic view never has
/// them.
#[test]
fn the_details_state_the_two_limits_and_basic_does_not() {
    use crate::ui::review::aur_confirm::local::PackageFacts;
    let package = package_ask(true, 0, 1);
    for language in ["en", "fr"] {
        let i18n = I18n::builtin_for(language);
        let closed = PackageFacts::of("aurpaint", None, &package, false, &i18n);
        assert!(closed.details.is_none(), "{language}");
        let open = PackageFacts::of("aurpaint", None, &package, true, &i18n);
        let details = open.details.expect("details are open");
        let texts = details.texts();
        for key in [
            keys::AUR_CONFIRM_ADVANCED_LOCAL_UNCHECKED,
            keys::AUR_CONFIRM_ADVANCED_LOCAL_STAYS,
        ] {
            let line = i18n.t(key);
            assert!(texts.contains(&line.as_str()), "{language}: {line}");
        }
    }
    // The window before Details are opened does not show them.
    let (mut bench, _script, item) = window(None, true);
    let id = running(&mut bench, &item);
    ask_package(&mut bench, &id, package);
    for key in [
        keys::AUR_CONFIRM_ADVANCED_LOCAL_UNCHECKED,
        keys::AUR_CONFIRM_ADVANCED_LOCAL_STAYS,
    ] {
        assert!(!window_shows(&bench, &en().t(key)), "{}", en().t(key));
    }
}

/// A dependency the build needs says which app needs it; the repository
/// items come as their own question, with the updates that come along.
#[test]
fn a_dependency_and_the_repository_items_are_asked_in_plain_words() {
    let (mut bench, _script, item) = window(None, true);
    let en = en();
    let id = running(&mut bench, &item);
    bench.feed(
        &id,
        Event::Progress(Progress::Local(LocalProgress::ConfirmDeps {
            ask: AskId(1),
            deps: Box::new(DepsAsk {
                added: vec![name("base-devel"), name("cmake")],
                updated: 2,
                download_bytes: Some(1_048_576),
                commands: vec!["/usr/bin/pacman -S --needed base-devel cmake".into()],
            }),
        })),
    );
    assert!(is_open(&bench));
    for text in [
        en.t_with(keys::AUR_CONFIRM_DEPS_TITLE, &[("name", "aurpaint")]),
        "cmake".to_string(),
        en.t_count(keys::AUR_CONFIRM_DEPS_UPDATES, 2),
        en.t(keys::AUR_CONFIRM_DEPS_PASSWORD),
    ] {
        assert!(window_shows(&bench, &text), "{text}");
    }
    bench.send(aur(AurFlowMsg::Answer(
        id.clone(),
        AurAnswer::Confirm(AskId(1)),
    )));
    assert_eq!(
        answers(&bench),
        [(id.clone(), AurAnswer::Confirm(AskId(1)))]
    );

    // Then a dependency of the app, built first.
    ask_package(&mut bench, &id, package_ask(false, 0, 2));
    let needed = en.t_with(keys::AUR_CONFIRM_LOCAL_NEEDED, &[("name", "aurpaint")]);
    assert!(window_shows(&bench, &needed), "{needed}");
    ask_package(&mut bench, &id, package_ask(false, 1, 2));
    assert!(!window_shows(&bench, &needed));
}

/// The AUR's recipes made for another computer cannot be built here:
/// `makepkg` runs with its fixed arguments. The press says so, and queues
/// nothing.
#[test]
fn a_recipe_for_another_computer_is_refused() {
    let (mut bench, _script, item) = window(None, true);
    bench.send(install(&item));
    let mut node = AurNode::new(
        "aurpaint",
        "1.0-1",
        vec![RecipeFile::text("PKGBUILD", "pkgname=aurpaint\n")],
    );
    node.other_arch = true;
    let other = PreparedRef(Arc::new(Fake {
        review: AurReview::new(node).unwrap(),
        bases: vec![AurBase::new("aurpaint".parse().unwrap())],
        changed: AtomicBool::new(false),
    }));
    answer_prepare(&mut bench, Ok(other));
    for msg in [
        AurMsg::Read(NodeId(0), 0),
        AurMsg::Trust(NodeId(0), true),
        AurMsg::TryAnyway(NodeId(0), true),
        AurMsg::Build,
    ] {
        bench.send(aur(AurFlowMsg::Review(msg)));
    }
    assert_eq!(bench.count(), 0);
    let Stage::Reviewing(reviewing) = stage(&bench) else {
        panic!("the review stays");
    };
    assert!(matches!(
        reviewing.refused,
        Some(StartRefusal::NotForThisComputer)
    ));
    assert!(window_shows(
        &bench,
        &en().t(keys::AUR_FLOW_NOT_FOR_THIS_COMPUTER)
    ));
}

/// The AUR is off in every edition until the person turns it on.
#[test]
fn the_aur_is_off_by_default_for_the_window() {
    let mut bench = Bench::scripted().0;
    assert!(!bench.app.aur_enabled(), "no settings read yet");
    bench.app.sources = sources_asking(false, true);
    assert!(!bench.app.aur_installable());
}

// « Changer de version » to the community's: the AUR flow as for an
// install, whose one action removes the app only once the community
// version is built and confirmed (`planner::local_runner`), and every end
// said over the page.

mod switch {
    use super::*;
    use crate::catalog::link::tests::{telegram, TELEGRAM};
    use crate::planner::local_runner::{LocalPhase, RemoveAsk};
    use crate::planner::HelperFailure;
    use crate::ui::switch::{EndKind, Removal, Stage as SwitchStage, SwitchMsg, Then};

    fn app() -> ItemId {
        DocId::App(TELEGRAM.parse().unwrap())
    }

    /// A window on the official Telegram installed, with the AUR on.
    fn window() -> Bench {
        let (mut bench, _script) = Bench::scripted();
        bench.app.catalog = CatalogState::Ready(Arc::new(telegram(Some("telegram-desktop"))));
        bench.app.sources = sources(true);
        bench
    }

    fn ended(bench: &Bench) -> Option<EndKind> {
        bench.app.switch_end.as_ref().map(|end| end.kind)
    }

    fn local(bench: &mut Bench, id: &ActionId, progress: LocalProgress) {
        bench.feed(id, Event::Progress(Progress::Local(progress)));
    }

    /// The question asked and continued: the AUR flow's review prepared.
    fn reviewing(bench: &mut Bench) {
        bench.send(Message::Switch(SwitchMsg::Ask(app(), SourceId::Aur)));
        assert!(bench.app.switch_asking(), "the question shows first");
        bench.send(Message::Switch(SwitchMsg::Proceed));
        assert!(matches!(
            bench.app.switch.as_ref().map(|switch| &switch.stage),
            Some(SwitchStage::Community {
                action: None,
                removal: Removal::NotYet
            })
        ));
        answer_prepare(bench, Ok(prepared(false)));
        assert!(matches!(stage(bench), Stage::Reviewing(_)));
    }

    /// The review read and built: the one action queued, and started.
    fn building(bench: &mut Bench) -> ActionId {
        reviewing(bench);
        read_and_build(bench);
        let id = bench
            .app
            .aur_flow
            .as_ref()
            .and_then(|flow| flow.action())
            .cloned()
            .expect("the action queued");
        bench.feed(&id, Event::Progress(Progress::Step { done: 0, total: 1 }));
        id
    }

    fn remove_ask() -> RemoveAsk {
        RemoveAsk {
            targets: vec![name("telegram-desktop")],
            removed: vec![name("telegram-desktop")],
            commands: vec!["/usr/bin/pacman --noprogressbar -R -- telegram-desktop".into()],
        }
    }

    fn ask_remove(bench: &mut Bench, id: &ActionId) {
        local(
            bench,
            id,
            LocalProgress::ConfirmRemove {
                ask: AskId(4),
                remove: Box::new(remove_ask()),
            },
        );
    }

    /// The removal asked, confirmed and ended well.
    fn removed(bench: &mut Bench, id: &ActionId) {
        ask_remove(bench, id);
        bench.send(aur(AurFlowMsg::Answer(
            id.clone(),
            AurAnswer::Confirm(AskId(4)),
        )));
        local(bench, id, LocalProgress::Phase(LocalPhase::Removing));
        local(bench, id, LocalProgress::Removed);
    }

    /// The build press hands the run what it removes: the app's installed
    /// packages, through the local runner's job (the path a release takes;
    /// the sandboxed runner's job has no removal to carry).
    #[test]
    fn the_build_press_queues_the_local_run_with_what_it_replaces() {
        let mut bench = window();
        let id = building(&mut bench);
        let jobs = &bench.app.actions.local_jobs;
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].replaces(), [name("telegram-desktop")]);
        assert!(matches!(
            bench.app.switch.as_ref().map(|switch| &switch.stage),
            Some(SwitchStage::Community { action: Some(followed), removal: Removal::NotYet })
                if *followed == id
        ));
        // A plain install of an AUR app still replaces nothing.
        let (mut plain, _script, item) = super::window(None, true);
        running(&mut plain, &item);
        assert_eq!(plain.app.actions.local_jobs.len(), 1);
        assert!(plain.app.actions.local_jobs[0].replaces().is_empty());
        assert!(plain.app.switch.is_none());
    }

    /// The removal is asked only once all is built, and says the truth:
    /// the community version is ready, the app goes, then is replaced.
    #[test]
    fn the_removal_question_comes_after_the_build_and_says_what_goes() {
        let mut bench = window();
        let en = en();
        let id = building(&mut bench);
        ask_remove(&mut bench, &id);
        assert!(is_open(&bench));
        assert!(matches!(ask(&bench), Some(Ask::Remove { .. })));
        for text in [
            en.t_with(
                keys::AUR_CONFIRM_REMOVE_HEADLINE,
                &[("name", "telegram-desktop")],
            ),
            en.t(keys::AUR_CONFIRM_REMOVE_TARGET),
            en.t(keys::AUR_CONFIRM_REMOVE_KEPT),
            en.t(keys::AUR_CONFIRM_REMOVE_THEN),
            en.t(keys::AUR_CONFIRM_REMOVE_PASSWORD),
            en.t(keys::AUR_CONFIRM_REMOVE_CONFIRM),
        ] {
            assert!(window_shows(&bench, &text), "{text}");
        }
        // Only a Confirm reaches the runner.
        assert!(answers(&bench).is_empty());
        bench.send(aur(AurFlowMsg::Answer(
            id.clone(),
            AurAnswer::Confirm(AskId(4)),
        )));
        assert_eq!(answers(&bench), [(id, AurAnswer::Confirm(AskId(4)))]);
    }

    #[test]
    fn the_community_version_installed_ends_the_change_with_nothing_to_say() {
        let mut bench = window();
        let id = building(&mut bench);
        removed(&mut bench, &id);
        bench.feed(&id, Event::Done(Ok(Ended::default())));
        assert!(bench.app.switch.is_none());
        assert_eq!(ended(&bench), None);
    }

    /// Before the removal, every end leaves the official version installed
    /// and says so: the flow closed (the recipe refused), the build failed,
    /// a refusal before the removal, the removal's question cancelled.
    #[test]
    fn every_end_before_the_removal_says_the_app_is_still_installed() {
        // The review closed, nothing built.
        let mut bench = window();
        reviewing(&mut bench);
        bench.send(aur(AurFlowMsg::Close));
        assert!(bench.app.switch.is_none());
        assert_eq!(ended(&bench), Some(EndKind::Kept));
        assert!(bench.app.actions.local_jobs.is_empty());

        for end in [
            StoreError::Helper(HelperFailure::BuildFailed),
            StoreError::Helper(HelperFailure::Protected),
            StoreError::Helper(HelperFailure::BuildStopped(
                crate::planner::pacman_runner::BuildStop::SystemOutdated,
            )),
        ] {
            let mut bench = window();
            let id = building(&mut bench);
            bench.feed(&id, Event::Done(Err(end)));
            assert!(bench.app.switch.is_none());
            assert_eq!(ended(&bench), Some(EndKind::Kept));
        }

        // The removal's question answered Cancel.
        let mut bench = window();
        let id = building(&mut bench);
        ask_remove(&mut bench, &id);
        bench.send(aur(AurFlowMsg::Close));
        assert_eq!(answers(&bench), [(id.clone(), AurAnswer::Cancel(AskId(4)))]);
        bench.feed(&id, Event::Done(Err(StoreError::Cancelled)));
        assert!(bench.app.switch.is_none());
        assert_eq!(ended(&bench), Some(EndKind::Kept));
    }

    /// Another installed app needs the official one: pacman's plan refuses
    /// it before the removal's question. Nothing was removed, and the line
    /// says the app is still installed.
    #[test]
    fn a_removal_another_app_needs_keeps_the_app_and_says_so() {
        use crate::backend::pacman::questions::{BrokenDep, Refusal, ShownText};
        use crate::backend::types::BackendError;
        let mut bench = window();
        let id = building(&mut bench);
        let needed = Refusal::Needed {
            breaks: vec![BrokenDep {
                removing: name("telegram-desktop"),
                dependency: ShownText::new("telegram-desktop"),
                required_by: name("telegram-plugin"),
            }],
        };
        bench.feed(
            &id,
            Event::Done(Err(StoreError::Backend(BackendError::PlanRefused(
                Box::new(needed),
            )))),
        );
        assert!(bench.app.switch.is_none());
        assert_eq!(ended(&bench), Some(EndKind::Kept));
        let text = bench.app.switch_end.as_ref().unwrap().text(&en());
        assert!(text.contains("still installed"), "{text}");
        assert!(window_shows(&bench, &text), "{text}");
        // The helper's own refusal, once the removal started: not said
        // untouched.
        let mut bench = window();
        let id = building(&mut bench);
        ask_remove(&mut bench, &id);
        bench.send(aur(AurFlowMsg::Answer(
            id.clone(),
            AurAnswer::Confirm(AskId(4)),
        )));
        local(&mut bench, &id, LocalProgress::Phase(LocalPhase::Removing));
        bench.feed(
            &id,
            Event::Done(Err(StoreError::Helper(HelperFailure::Request))),
        );
        assert_eq!(ended(&bench), Some(EndKind::Stopped));
    }

    #[test]
    fn a_removal_that_did_not_finish_says_so() {
        let mut bench = window();
        let id = building(&mut bench);
        ask_remove(&mut bench, &id);
        bench.send(aur(AurFlowMsg::Answer(
            id.clone(),
            AurAnswer::Confirm(AskId(4)),
        )));
        local(&mut bench, &id, LocalProgress::Phase(LocalPhase::Removing));
        bench.feed(
            &id,
            Event::Done(Err(StoreError::Helper(HelperFailure::Busy))),
        );
        assert!(bench.app.switch.is_none());
        assert_eq!(ended(&bench), Some(EndKind::Stopped));
    }

    /// After the removal, an install that failed or a Cancel honoured
    /// before it: the app is no longer installed, and the line says so and
    /// how to install it again (the version is prepared again).
    #[test]
    fn after_the_removal_an_end_short_of_the_install_says_the_app_is_not_installed() {
        for end in [StoreError::JobLost, StoreError::Cancelled] {
            let mut bench = window();
            let id = building(&mut bench);
            removed(&mut bench, &id);
            bench.feed(&id, Event::Done(Err(end)));
            assert!(bench.app.switch.is_none());
            assert_eq!(ended(&bench), Some(EndKind::NotReplacedCommunity));
            let text = bench.app.switch_end.as_ref().unwrap().text(&en());
            assert!(window_shows(&bench, &text), "{text}");
        }
    }

    /// A community change queued behind another action and cancelled
    /// before it started: the change ends there, and a new one is taken.
    #[test]
    fn cancelling_a_queued_community_change_ends_it() {
        let mut bench = window();
        // Another action first, on the same lane.
        let subject = Subject {
            origin: Origin::System,
            intent: Intent::Install(vec![name("vlc")]),
            planner: bench.app.planner.clone().unwrap(),
        };
        let plan = bench.plan();
        let review = bench
            .app
            .reviews
            .start_ready("VLC".into(), Level::Basic, subject, plan);
        bench.send(Message::Action(ActionMsg::Confirm(review)));
        bench.send(Message::Action(ActionMsg::CloseReview));
        reviewing(&mut bench);
        read_and_build(&mut bench);
        let id = bench
            .app
            .aur_flow
            .as_ref()
            .and_then(|flow| flow.action())
            .cloned()
            .expect("the action queued");
        assert!(matches!(
            bench.app.actions.get(&id).map(|shown| shown.action.state()),
            Some(crate::planner::action::ActionState::Queued)
        ));
        bench.send(Message::Action(ActionMsg::Cancel(id)));
        assert!(bench.app.switch.is_none());
        assert_eq!(ended(&bench), Some(EndKind::Kept));
        bench.send(Message::Switch(SwitchMsg::Ask(app(), SourceId::Aur)));
        assert!(bench.app.switch_asking());
    }

    /// The names a change removes are the app's installed packages: a list
    /// that is not (here, forged) is refused at the build press, and
    /// nothing is queued.
    #[test]
    fn what_is_not_the_app_s_installed_package_is_never_handed_to_the_run() {
        let mut bench = window();
        reviewing(&mut bench);
        if let Some(switch) = bench.app.switch.as_mut() {
            switch.to = Then::Community(vec![name("gimp")]);
        }
        read_and_build(&mut bench);
        assert!(bench.app.actions.local_jobs.is_empty());
        assert!(matches!(
            stage(&bench),
            Stage::Reviewing(reviewing)
                if matches!(reviewing.refused, Some(StartRefusal::Refused(_)))
        ));
    }

    /// The question says what is kept, the risk and the passwords: the
    /// files stay, an install that fails leaves the app removed, several
    /// passwords; the official direction keeps « twice ». The order
    /// (prepared and checked first) is the confirmation's headline.
    #[test]
    fn the_question_says_the_risk_and_the_passwords() {
        let fr = I18n::builtin_for("fr");
        assert_eq!(
            fr.t_with(keys::SWITCH_BODY_COMMUNITY, &[("name", "Telegram")]),
            "Fichiers gardés. Si l’installation échoue, Telegram reste retiré. Mot de passe \
             demandé plusieurs fois."
        );
        assert!(fr
            .t(keys::SWITCH_BODY_OFFICIAL)
            .ends_with("Mot de passe demandé deux fois."));
        assert_eq!(
            fr.t_with(keys::AUR_CONFIRM_REMOVE_HEADLINE, &[("name", "Telegram")]),
            "La version de la communauté est prête. Telegram sera retiré puis remplacé."
        );
        let en = en();
        assert!(en
            .t(keys::SWITCH_BODY_COMMUNITY)
            .ends_with("Password asked several times."));
        assert!(en
            .t(keys::SWITCH_BODY_OFFICIAL)
            .ends_with("Password asked twice."));
        // Plain words: no package, repository, AUR or terminal.
        for text in [
            fr.t_with(keys::SWITCH_BODY_COMMUNITY, &[("name", "Telegram")]),
            fr.t_with(keys::AUR_CONFIRM_REMOVE_HEADLINE, &[("name", "Telegram")]),
            fr.t(keys::AUR_CONFIRM_REMOVE_THEN),
            fr.t_with(
                keys::SWITCH_END_NOT_REPLACED_COMMUNITY,
                &[("name", "Telegram")],
            ),
        ] {
            for word in ["paquet", "dépôt", "AUR", "terminal"] {
                assert!(!text.contains(word), "{word} in {text}");
            }
        }
    }
}
