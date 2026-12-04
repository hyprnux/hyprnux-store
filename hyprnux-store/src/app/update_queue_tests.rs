//! The Updates screen's queue through `update`: the system's review first,
//! then, once its action ended well and the list read again says so, each
//! community app the store installed through its own AUR flow, one at a
//! time; every end said. The queue only opens: every confirm, build press
//! and answer here is the test's, standing for the person. Nothing runs:
//! plans are a sim's, the runner a scripted one, the prepares fakes and
//! the events fed by hand.

use super::action_tests::Bench;
use super::aur_flow_tests::{
    answer_prepare, package_ask, prepared, read_and_build, sources_asking, stage, window_shows,
    COMMIT,
};
use super::*;
use crate::backend::sim::fixtures::name;
use crate::backend::traits::{Installer, Listing, UpdateScope};
use crate::backend::types::{
    AvailableUpdate, CancelToken, InstallReason, InstalledPackage, Origin as UpdateOrigin,
    PackageKind,
};
use crate::bus::polkit::fake::{Failing, FakeAuthority, Login, SESSION};
use crate::bus::polkit::RevokeError;
use crate::catalog::community::Community;
use crate::ident::PackageName;
use crate::planner::aur_runner::AskId;
use crate::planner::engine::Ended;
use crate::planner::local_runner::LocalProgress;
use crate::planner::pacman_runner::{BuildStop, HelperFailure};
use crate::planner::test_runner::Script;
use crate::planner::{Progress, StoreError};
use crate::sources::updates::community::{self, CommunityLine, Provenance};
use crate::sources::updates::store_installs::{Change, Install, StoreInstalls};
use crate::state_dir::StateDir;
use crate::test_support::Scratch;
use crate::ui::review::aur_confirm::prepare::{
    HandCheck, HandRefusal, PrepareFailure, PrepareInputs, PreparedRef, Preparer,
};
use crate::ui::review::aur_confirm::state::Stage as FlowStage;
use crate::ui::updates::queue::{
    EndKind, Queue, QueueApp, QueueMsg, Revoke, RowEnd, Scope, Stage as QueueStage, Updated,
};
use crate::ui::updates::{Listed, Pending};

/// A community app with a newer version, installed by the store or not.
fn line(name: &str, from_store: bool) -> CommunityLine {
    CommunityLine {
        update: AvailableUpdate {
            name: name.parse().unwrap(),
            source: SourceId::Aur,
            from: "1.0-1".into(),
            to: "1.2.3-1".into(),
            kind: PackageKind::Unknown,
            origin: UpdateOrigin::Local,
        },
        provenance: crate::sources::updates::community::Provenance::of_store(from_store),
        local_base: None,
        install_date: None,
    }
}

/// A community app installed outside the store from the recipe the AUR
/// holds under its name: the group's button takes it, never « Tout ».
fn by_hand(name: &str) -> CommunityLine {
    CommunityLine {
        provenance: Provenance::Elsewhere,
        local_base: Some(name.parse().unwrap()),
        install_date: Some(1_000),
        ..line(name, false)
    }
}

/// What waits: the system up to date, and community `lines`.
fn pending_of(lines: Vec<CommunityLine>) -> Pending {
    Pending {
        community: lines,
        ..Pending::default()
    }
}

/// What waits: a system update when `system`, and community `lines`.
fn pending(system: bool, lines: &[(&str, bool)]) -> Pending {
    let lib = AvailableUpdate {
        name: "zqxlib".parse().unwrap(),
        source: SourceId::Pacman,
        from: "1-1".into(),
        to: "2-1".into(),
        kind: PackageKind::Unknown,
        origin: UpdateOrigin::Repo("core".parse().unwrap()),
    };
    Pending {
        system: if system { vec![lib] } else { Vec::new() },
        community: lines.iter().map(|(name, ours)| line(name, *ours)).collect(),
        ..Pending::default()
    }
}

/// A window on the Updates screen's list `listed`, whose catalog holds the
/// community apps `zqxpaint`, `zqxtool` and `zqxother`, with the AUR on and
/// the warning before each download off (it has its own test).
fn window(listed: Pending) -> (Bench, Script) {
    let (mut bench, script) = Bench::scripted();
    bench.app.catalog = CatalogState::Ready(snapshot(0));
    bench.app.sources = sources_asking(true, false);
    bench.app.updates = Listed::Read(Arc::new(listed));
    (bench, script)
}

/// The window's catalog, built from the pacman index of `generation`.
fn snapshot(generation: u64) -> Arc<Snapshot> {
    let entries = [
        crate::aur::fixture::entry("zqxpaint", "Paint program"),
        crate::aur::fixture::entry("zqxtool", "A tool"),
        crate::aur::fixture::entry("zqxother", "Another app"),
    ];
    let community = Community::build(
        crate::aur::archive::read(&crate::aur::fixture::archive(&entries)).unwrap(),
        &"en".parse().unwrap(),
    );
    let mut snapshot = crate::ui::test_snapshot("en").with_community(Some(Arc::new(community)));
    snapshot.generation = generation;
    Arc::new(snapshot)
}

fn start(bench: &mut Bench, scope: Scope) {
    bench.send(Message::Queue(QueueMsg::Start(scope)));
}

fn queue(bench: &Bench) -> &Queue {
    bench.app.queue.as_ref().expect("a queue under way")
}

fn ended(bench: &Bench) -> Option<EndKind> {
    bench.app.queue_end.as_ref().map(|end| end.kind)
}

fn done() -> Event<Ended> {
    Event::Done(Ok(Ended::default()))
}

/// Plans and confirms the system's review on screen, as the person does:
/// its action, which the queue follows.
fn confirm_system(bench: &mut Bench) -> ActionId {
    let open = bench.app.reviews.open().expect("the system's review");
    assert_eq!(open.intent(), &Intent::Update(UpdateScope::All));
    let review = open.id();
    let plan = bench
        .backend
        .plan_install(&[name("vlc")], &CancelToken::new())
        .unwrap();
    bench.send(Message::Action(ActionMsg::Planned(
        review,
        Arc::new(Ok(plan)),
    )));
    bench.send(Message::Action(ActionMsg::Confirm(review)));
    let id = queue(bench)
        .action()
        .cloned()
        .expect("the queue follows it");
    bench.feed(&id, Event::Progress(Progress::Step { done: 0, total: 1 }));
    id
}

/// A catalog built, as the builder hands it to the window: the list is read
/// again. The bench runs no builder, so the build is not taken; one taken
/// is the catalog set by hand before.
fn catalog_built(bench: &mut Bench) {
    let CatalogState::Ready(shown) = &bench.app.catalog else {
        panic!("the window's catalog is ready");
    };
    let shown = Arc::clone(shown);
    bench.send(Message::CatalogBuilt(1, shown));
}

/// The list read again after the system's update, answered with `listed`.
fn read_again(bench: &mut Bench, listed: Option<Pending>) {
    let read = bench.app.updates_read;
    bench.send(Message::UpdatesRead(read, listed.map(Arc::new)));
}

/// The flow on screen is `package`'s, open, offering no other variant;
/// its review read and ticked and its build pressed, as the person does:
/// its action, which the queue follows, started.
fn build_app(bench: &mut Bench, package: &str) -> ActionId {
    let flow = bench.app.aur_flow.as_ref().expect("the app's flow");
    assert_eq!(flow.name, package);
    assert!(flow.open);
    assert!(flow.variant.others.is_empty(), "no other variant offered");
    assert!(matches!(stage(bench), FlowStage::Preparing { .. }));
    answer_prepare(bench, Ok(prepared(false)));
    read_and_build(bench);
    let id = queue(bench)
        .action()
        .cloned()
        .expect("the queue follows it");
    bench.feed(&id, Event::Progress(Progress::Step { done: 0, total: 1 }));
    id
}

fn waiting(bench: &Bench) -> Vec<String> {
    queue(bench)
        .waiting
        .iter()
        .map(|app| app.name.to_string())
        .collect()
}

/// The system, then each app the store installed, one at a time: the next
/// flow opens only once the action before ended well, and the end names
/// everything updated. The queue confirms nothing and answers nothing.
#[test]
fn everything_runs_the_system_then_each_store_app_one_at_a_time() {
    let listed = pending(true, &[("zqxpaint", true), ("zqxtool", true)]);
    let (mut bench, _script) = window(listed);
    start(&mut bench, Scope::Everything);
    assert!(matches!(
        queue(&bench).stage,
        QueueStage::System { action: None, .. }
    ));
    assert!(bench.app.aur_flow.is_none(), "no app before the system");
    assert_eq!(bench.count(), 0, "the queue confirms nothing");
    let system = confirm_system(&mut bench);
    assert_eq!(bench.count(), 1);
    bench.feed(&system, done());
    assert_eq!(queue(&bench).stage, QueueStage::AwaitList { behind: None });
    assert!(
        bench.app.aur_flow.is_none(),
        "no app before the list says so"
    );
    read_again(
        &mut bench,
        Some(pending(false, &[("zqxpaint", true), ("zqxtool", true)])),
    );
    let paint = build_app(&mut bench, "zqxpaint");
    assert_eq!(waiting(&bench), ["zqxtool"]);
    assert_eq!(bench.count(), 2);
    // While it runs, the next app does not open.
    bench.feed(
        &paint,
        Event::Progress(Progress::Step { done: 0, total: 1 }),
    );
    assert_eq!(bench.app.aur_flow.as_ref().unwrap().name, "zqxpaint");
    bench.feed(&paint, done());
    let tool = build_app(&mut bench, "zqxtool");
    assert_ne!(tool, paint);
    bench.feed(&tool, done());
    assert!(bench.app.queue.is_none());
    assert_eq!(ended(&bench), Some(EndKind::Finished));
    let end = bench.app.queue_end.as_ref().unwrap();
    assert_eq!(end.updated.len(), 3);
    assert_eq!(end.updated[0], Updated::System);
    assert!(end.not_updated.is_empty());
    assert!(bench.app.actions.aur_answers.is_empty(), "nothing answered");
}

/// The system up to date: the community queue starts with the first app.
#[test]
fn the_community_button_starts_with_the_first_app() {
    let (mut bench, _script) = window(pending(false, &[("zqxpaint", true)]));
    start(&mut bench, Scope::Community);
    assert!(bench.app.reviews.open().is_none());
    let id = build_app(&mut bench, "zqxpaint");
    bench.feed(&id, done());
    assert_eq!(ended(&bench), Some(EndKind::Finished));
}

/// A queue of many takes only what the store installed: an app installed
/// some other way never enters it, but its own line still updates it.
#[test]
fn an_app_the_store_did_not_install_never_enters_a_queue() {
    let lines = [("zqxpaint", true), ("zqxother", false)];
    for scope in [Scope::Everything, Scope::Store, Scope::Community] {
        let (mut bench, _script) = window(pending(false, &lines));
        start(&mut bench, scope.clone());
        assert_eq!(queue(&bench).total, 1, "{scope:?}");
        assert_eq!(bench.app.aur_flow.as_ref().unwrap().name, "zqxpaint");
        assert!(waiting(&bench).is_empty());
    }
    let (mut bench, _script) = window(pending(false, &lines));
    start(&mut bench, Scope::One(name("zqxother")));
    revoke_answers(&mut bench);
    assert_eq!(bench.app.aur_flow.as_ref().unwrap().name, "zqxother");
    // Read again after the system, the list keeps only the store's too.
    let (mut bench, _script) = window(pending(true, &lines));
    start(&mut bench, Scope::Everything);
    let system = confirm_system(&mut bench);
    bench.feed(&system, done());
    read_again(
        &mut bench,
        Some(pending(false, &[("zqxother", false), ("zqxpaint", true)])),
    );
    assert_eq!(bench.app.aur_flow.as_ref().unwrap().name, "zqxpaint");
    assert!(waiting(&bench).is_empty());
}

/// The apps a queue holds, in order: the row it is at, if any, then the
/// ones waiting. Nothing once it ended.
fn taken(bench: &Bench) -> Vec<String> {
    let Some(queue) = bench.app.queue.as_ref() else {
        return Vec::new();
    };
    let at = match &queue.stage {
        QueueStage::App { app, .. } | QueueStage::Revoking { app, .. } => Some(app),
        _ => None,
    };
    at.into_iter()
        .chain(&queue.waiting)
        .map(|app| app.name.to_string())
        .collect()
}

/// `line` as a queue's row.
fn row_of(line: &CommunityLine) -> QueueApp {
    QueueApp {
        name: line.update.name.clone(),
        label: line.update.name.to_string(),
        caution: line.provenance.caution(),
        local_base: line.local_base.clone(),
        install_date: line.install_date,
    }
}

/// Which rows a scope takes is one rule, told at the queue's start and
/// again when the list is read after the system. Three rows, one of each
/// kind (the store's own, installed outside it from the AUR's recipe,
/// one the group leaves out), each scope started over them and, on a
/// queue holding all three (the one app only, for a queue of one), taken
/// through the read: both must hold the rows said here. Fails on a change
/// of the rule in one of the two places only, such as the group's button
/// also taking the row it leaves out, or « Tout » also taking the one
/// installed outside the store.
#[test]
fn a_scope_takes_the_same_rows_at_the_start_and_at_the_read() {
    let rows = || {
        pending_of(vec![
            line("zqxother", false),
            by_hand("zqxtool"),
            line("zqxpaint", true),
        ])
    };
    let cases: [(Scope, &[&str]); 7] = [
        (Scope::Everything, &["zqxpaint"]),
        (Scope::Store, &["zqxpaint"]),
        (Scope::Community, &["zqxtool", "zqxpaint"]),
        (Scope::One(name("zqxother")), &["zqxother"]),
        (Scope::One(name("zqxtool")), &["zqxtool"]),
        (Scope::One(name("zqxpaint")), &["zqxpaint"]),
        (Scope::One(name("zqxabsent")), &[]),
    ];
    for (scope, expected) in cases {
        let (mut bench, _script) = window(rows());
        start(&mut bench, scope.clone());
        assert_eq!(taken(&bench), expected, "at the start, {scope:?}");

        let (mut bench, _script) = window(rows());
        // The rows such a queue holds: a queue of one app holds that one.
        let all: Vec<QueueApp> = rows()
            .community
            .iter()
            .filter(|line| match &scope {
                Scope::One(only) => &line.update.name == only,
                _ => true,
            })
            .map(row_of)
            .collect();
        bench.app.queue = Some(Queue {
            scope: scope.clone(),
            stage: QueueStage::AwaitList { behind: None },
            total: all.len(),
            waiting: all.into_iter().collect(),
            updated: Vec::new(),
            stop_asked: false,
            excluded: Vec::new(),
        });
        read_again(&mut bench, Some(rows()));
        assert_eq!(taken(&bench), expected, "at the read, {scope:?}");
    }
}

fn installed(name: &str, version: &str) -> InstalledPackage {
    InstalledPackage {
        name: name.parse().unwrap(),
        version: version.to_string(),
        source: SourceId::Pacman,
        kind: PackageKind::Unknown,
        reason: InstallReason::Explicit,
        origin: UpdateOrigin::Local,
    }
}

/// The lines as the window reads them, with the store's list of `state`.
fn found(state: &StateDir) -> Pending {
    let foreign = [
        installed("zqxpaint", "1.0-1"),
        installed("zqxtool", "1.0-1"),
    ]
    .map(crate::backend::pacman::index::ForeignPackage::bare);
    let published = |name: &PackageName| {
        Some(community::Published {
            version: "1.2.3-1".to_string(),
            base: name.clone(),
            first_submitted: 0,
        })
    };
    let found = community::find(&foreign, published, &StoreInstalls::read(state));
    Pending {
        community: found.updates,
        ..Pending::default()
    }
}

/// The list of what the store installed decides: a missing or corrupt
/// file makes an empty queue, a registered app goes in.
#[test]
fn a_missing_or_corrupt_list_makes_an_empty_queue_and_a_registered_app_goes_in() {
    let scratch = Scratch::new("queue-store-installs");
    let state = StateDir::Sandbox(scratch.path().join("state"));
    // Missing.
    let listed = found(&state);
    assert_eq!(listed.community.len(), 2);
    assert_eq!(listed.queueable().count(), 0);
    let (mut bench, _script) = window(listed);
    start(&mut bench, Scope::Community);
    assert!(bench.app.aur_flow.is_none());
    assert!(bench.app.queue.is_none());
    // Corrupt.
    let folder = state.open().unwrap().unwrap();
    drop(folder);
    let path = scratch
        .path()
        .join("state/hyprnux-store/community-installs.json");
    std::fs::write(&path, "{ not json").unwrap();
    assert_eq!(found(&state).queueable().count(), 0);
    // Registered at the installed version: in the queue, alone.
    StoreInstalls::record(
        &state,
        &Change::Installed(vec![Install::for_test("zqxpaint", "1.0-1")]),
    )
    .unwrap();
    let listed = found(&state);
    let ours: Vec<&str> = listed
        .queueable()
        .map(|line| line.update.name.as_str())
        .collect();
    assert_eq!(ours, ["zqxpaint"]);
    let (mut bench, _script) = window(listed);
    start(&mut bench, Scope::Community);
    assert_eq!(bench.app.aur_flow.as_ref().unwrap().name, "zqxpaint");
    assert_eq!(queue(&bench).total, 1);
}

/// The queue is the window's alone: a window starts with none and no end,
/// and nothing a startup brings (a catalog, a list) starts one.
#[test]
fn at_startup_no_queue_runs() {
    let (mut bench, _script) = window(pending(true, &[("zqxpaint", true)]));
    assert!(bench.app.queue.is_none());
    assert!(bench.app.queue_end.is_none());
    bench.send(Message::CatalogBuilt(
        1,
        Arc::new(crate::ui::test_snapshot("en")),
    ));
    read_again(&mut bench, Some(pending(true, &[("zqxpaint", true)])));
    assert!(bench.app.queue.is_none());
    assert!(bench.app.reviews.open().is_none());
    assert!(bench.app.aur_flow.is_none());
    assert_eq!(bench.count(), 0);
}

/// One queue at a time, and while it runs the other buttons do nothing:
/// another queue, another app's flow, a change of version.
#[test]
fn while_a_queue_runs_nothing_else_starts() {
    let (mut bench, _script) = window(pending(false, &[("zqxpaint", true), ("zqxtool", true)]));
    start(&mut bench, Scope::Community);
    let before = bench.app.queue.clone();
    start(&mut bench, Scope::One(name("zqxtool")));
    start(&mut bench, Scope::Everything);
    assert_eq!(bench.app.queue, before);
    let other = DocId::Package(crate::catalog::PackageKey::Aur {
        name: name("zqxtool"),
    });
    bench.send(Message::Aur(AurFlowMsg::Picker(
        other.clone(),
        crate::ui::variant_picker::PickerMsg::Install,
    )));
    assert_eq!(bench.app.aur_flow.as_ref().unwrap().name, "zqxpaint");
    bench.send(Message::Switch(crate::ui::switch::SwitchMsg::Ask(
        other,
        SourceId::Aur,
    )));
    assert!(bench.app.switch.is_none());
}

/// How a queue over `listed` ends after `steps`, from `scope`.
fn ends(listed: Pending, scope: Scope, steps: impl FnOnce(&mut Bench)) -> (EndKind, Bench) {
    let (mut bench, _script) = window(listed);
    start(&mut bench, scope);
    steps(&mut bench);
    assert!(bench.app.queue.is_none(), "the queue ended");
    (ended(&bench).expect("the end is said"), bench)
}

fn with_paint(system: bool) -> Pending {
    pending(system, &[("zqxpaint", true), ("zqxtool", true)])
}

/// Past the system to the first app's flow.
fn to_first_app(bench: &mut Bench) {
    let system = confirm_system(bench);
    bench.feed(&system, done());
    read_again(bench, Some(with_paint(false)));
}

/// Every end, reached and said: none silent, none leaving a queue behind.
#[test]
fn every_end_is_reached_and_said() {
    let every = Scope::Everything;
    let mut reached = Vec::new();
    // The system's review could not open.
    let (mut bench, _script) = window(pending(true, &[]));
    bench.app.planner = None;
    start(&mut bench, every.clone());
    assert_eq!(ended(&bench), Some(EndKind::SystemNotOpened));
    reached.push(EndKind::SystemNotOpened);
    let mut check = |(kind, bench): (EndKind, Bench), expected: EndKind| {
        assert_eq!(kind, expected);
        let text = bench.app.queue_end.as_ref().unwrap().text(&bench.app.i18n);
        assert!(!text.is_empty());
        reached.push(kind);
        bench
    };
    // Finished.
    check(
        ends(with_paint(false), Scope::Community, |bench| {
            for package in ["zqxpaint", "zqxtool"] {
                let id = build_app(bench, package);
                bench.feed(&id, done());
            }
        }),
        EndKind::Finished,
    );
    // The system's review closed; its action cancelled before any change.
    check(
        ends(with_paint(true), every.clone(), |bench| {
            bench.send(Message::Action(ActionMsg::CloseReview));
        }),
        EndKind::SystemNotConfirmed,
    );
    check(
        ends(with_paint(true), every.clone(), |bench| {
            let id = confirm_system(bench);
            bench.feed(&id, Event::Done(Err(StoreError::Cancelled)));
        }),
        EndKind::SystemNotConfirmed,
    );
    // An app's queue with the system behind.
    let bench = check(
        ends(with_paint(true), Scope::Community, |_| {}),
        EndKind::SystemFirst,
    );
    assert!(bench.app.reviews.open().is_none());
    assert!(bench.app.aur_flow.is_none());
    // The system's update failed.
    check(
        ends(with_paint(true), every.clone(), |bench| {
            let id = confirm_system(bench);
            bench.feed(&id, Event::Done(Err(StoreError::JobLost)));
        }),
        EndKind::SystemFailed,
    );
    // The list could not be read again; it still has system updates.
    check(
        ends(with_paint(true), every.clone(), |bench| {
            let id = confirm_system(bench);
            bench.feed(&id, done());
            read_again(bench, None);
        }),
        EndKind::ListUnknown,
    );
    let bench = check(
        ends(with_paint(true), every.clone(), |bench| {
            let id = confirm_system(bench);
            bench.feed(&id, done());
            read_again(bench, Some(with_paint(true)));
        }),
        EndKind::SystemStillBehind,
    );
    assert!(bench.app.aur_flow.is_none(), "no app after it");
    // An app the catalog does not know.
    check(
        ends(
            pending(false, &[("zqxgone", true)]),
            Scope::Community,
            |_| {},
        ),
        EndKind::AppNotOpened,
    );
    // An app's flow closed; its question answered Cancel.
    check(
        ends(with_paint(false), Scope::Community, |bench| {
            answer_prepare(bench, Ok(prepared(false)));
            bench.send(Message::Aur(AurFlowMsg::Close));
        }),
        EndKind::AppNotConfirmed,
    );
    check(
        ends(with_paint(false), Scope::Community, |bench| {
            let id = build_app(bench, "zqxpaint");
            bench.feed(&id, Event::Done(Err(StoreError::Cancelled)));
        }),
        EndKind::AppNotConfirmed,
    );
    // An app's prepare or build failed.
    check(
        ends(with_paint(false), Scope::Community, |bench| {
            answer_prepare(bench, Err(PrepareFailure::NoNetwork));
            bench.send(Message::Aur(AurFlowMsg::Close));
        }),
        EndKind::AppFailed,
    );
    let bench = check(
        ends(with_paint(false), Scope::Community, |bench| {
            let id = build_app(bench, "zqxpaint");
            bench.feed(&id, Event::Done(Err(StoreError::JobLost)));
        }),
        EndKind::AppFailed,
    );
    let end = bench.app.queue_end.as_ref().unwrap();
    assert_eq!(end.not_updated.len(), 2, "that app and the next");
    // The install refused a system that moved meanwhile: Réessayer runs
    // the system first.
    let mut bench = check(
        ends(with_paint(true), every.clone(), |bench| {
            to_first_app(bench);
            let id = build_app(bench, "zqxpaint");
            bench.feed(
                &id,
                Event::Done(Err(StoreError::Helper(HelperFailure::BuildStopped(
                    BuildStop::SystemOutdated,
                )))),
            );
        }),
        EndKind::SystemMoved,
    );
    assert_eq!(
        bench.app.queue_end.as_ref().unwrap().updated,
        [Updated::System]
    );
    bench.app.updates = Listed::Read(Arc::new(with_paint(true)));
    bench.send(Message::Queue(QueueMsg::Retry));
    assert!(matches!(
        queue(&bench).stage,
        QueueStage::System { action: None, .. }
    ));
    // « Arrêter »: at a review, at a flow, and while an action runs.
    check(
        ends(with_paint(true), every.clone(), |bench| {
            bench.send(Message::Queue(QueueMsg::Stop));
            assert!(bench.app.reviews.open().is_none());
        }),
        EndKind::StopPressed,
    );
    check(
        ends(with_paint(false), Scope::Community, |bench| {
            bench.send(Message::Queue(QueueMsg::Stop));
            assert!(!bench.app.aur_flow.as_ref().is_some_and(|flow| flow.open));
        }),
        EndKind::StopPressed,
    );
    let bench = check(
        ends(with_paint(false), Scope::Community, |bench| {
            let id = build_app(bench, "zqxpaint");
            bench.send(Message::Queue(QueueMsg::Stop));
            assert!(bench.app.queue.is_some(), "it waits for the action's end");
            bench.feed(&id, Event::Done(Err(StoreError::Cancelled)));
        }),
        EndKind::StopPressed,
    );
    assert!(bench.app.aur_flow.as_ref().is_none_or(|flow| !flow.open));
    // The planner gone.
    check(
        ends(with_paint(false), Scope::Community, |bench| {
            bench.app.planner = None;
            bench.send(Message::Done);
        }),
        EndKind::Interrupted,
    );
    // The password polkit keeps could not be revoked before a row
    // installed outside the store: nothing opens.
    let bench = check(
        ends(
            pending_of(vec![by_hand("zqxpaint")]),
            Scope::Community,
            |bench| {
                let (ticket, _) = bench.app.revoke_answer.take().expect("a revoke ran");
                bench.send(Message::Queue(QueueMsg::Revoked(
                    ticket,
                    Err(RevokeError::Lost),
                )));
            },
        ),
        EndKind::PasswordKept,
    );
    assert!(bench.app.aur_flow.is_none());
    for kind in EndKind::ALL {
        assert!(reached.contains(&kind), "{kind:?} never reached");
    }
}

/// What the list read after the system says of the files.
fn listed(listing: Listing, system: bool) -> Pending {
    Pending {
        listing,
        ..with_paint(system)
    }
}

/// Past the system's update, the list to be read again.
fn past_the_system(bench: &mut Bench) {
    let id = confirm_system(bench);
    bench.feed(&id, done());
    assert!(matches!(queue(bench).stage, QueueStage::AwaitList { .. }));
}

/// After the system, the queue takes the latest read answered, whatever
/// started it: a catalog built while the read the system's end started
/// is under way (the rebuild once pacman's lock is gone), another built
/// for a change of the sources, or one after a read behind the files.
/// Through `update`, in the order the messages come.
#[test]
fn a_catalog_built_while_the_list_is_read_hands_the_queue_its_read() {
    type Steps = fn(&mut Bench);
    let cases: [(&str, Steps); 3] = [
        ("one catalog during the read", |bench| catalog_built(bench)),
        ("two catalogs, the first answer late", |bench| {
            catalog_built(bench);
            let first = bench.app.updates_read;
            catalog_built(bench);
            bench.send(Message::UpdatesRead(
                first,
                Some(Arc::new(with_paint(false))),
            ));
            assert!(
                bench.app.aur_flow.is_none(),
                "an answer replaced is dropped"
            );
        }),
        ("a read behind, then a catalog", |bench| {
            read_again(bench, Some(listed(Listing::Behind, true)));
            assert!(bench.app.aur_flow.is_none());
            catalog_built(bench);
        }),
    ];
    for (case, steps) in cases {
        let (mut bench, _script) = window(with_paint(true));
        start(&mut bench, Scope::Everything);
        past_the_system(&mut bench);
        let started = bench.app.updates_read;
        steps(&mut bench);
        assert!(
            bench.app.updates_read > started,
            "{case}: a read was started"
        );
        // The answer of the read the system's end started is dropped.
        bench.send(Message::UpdatesRead(
            started,
            Some(Arc::new(with_paint(false))),
        ));
        assert!(bench.app.aur_flow.is_none(), "{case}");
        read_again(&mut bench, Some(with_paint(false)));
        assert_eq!(
            bench.app.aur_flow.as_ref().map(|flow| flow.name.as_str()),
            Some("zqxpaint"),
            "{case}"
        );
    }
}

/// A list behind the files waits only while a rebuild is to come: none
/// will (a failed rebuild, `pacman-conf` failing), or the index was built
/// again and the list is behind still, and the queue ends, with a retry.
/// A catalog built for another reason (the same index) is no rebuild.
#[test]
fn a_list_that_stays_behind_ends_as_unknown() {
    // Nothing will rebuild it.
    let (mut bench, _script) = window(with_paint(true));
    start(&mut bench, Scope::Everything);
    past_the_system(&mut bench);
    read_again(&mut bench, Some(listed(Listing::Stuck, true)));
    assert_eq!(ended(&bench), Some(EndKind::ListUnknown));
    assert!(bench.app.queue_end.as_ref().unwrap().retry.is_some());

    // Behind twice, the index rebuilt in between.
    let (mut bench, _script) = window(with_paint(true));
    start(&mut bench, Scope::Everything);
    past_the_system(&mut bench);
    read_again(&mut bench, Some(listed(Listing::Behind, true)));
    assert_eq!(
        queue(&bench).stage,
        QueueStage::AwaitList { behind: Some(0) }
    );
    // A catalog of the same index: still waiting.
    catalog_built(&mut bench);
    read_again(&mut bench, Some(listed(Listing::Behind, true)));
    assert!(bench.app.queue.is_some());
    // The index rebuilt, and the list behind still.
    bench.app.catalog = CatalogState::Ready(snapshot(1));
    catalog_built(&mut bench);
    read_again(&mut bench, Some(listed(Listing::Behind, true)));
    assert!(bench.app.queue.is_none());
    assert_eq!(ended(&bench), Some(EndKind::ListUnknown));
    assert!(bench.app.aur_flow.is_none());

    // Behind once, then the rebuild's list: the apps go on.
    let (mut bench, _script) = window(with_paint(true));
    start(&mut bench, Scope::Everything);
    past_the_system(&mut bench);
    read_again(&mut bench, Some(listed(Listing::Behind, true)));
    bench.app.catalog = CatalogState::Ready(snapshot(1));
    catalog_built(&mut bench);
    read_again(&mut bench, Some(with_paint(false)));
    assert_eq!(bench.app.aur_flow.as_ref().unwrap().name, "zqxpaint");
}

/// The rule of a change of version too: a password refused before any
/// point of no return is not confirmed, for the system and for an app;
/// after one, it may have changed something, and is a failure.
#[test]
fn a_password_refused_is_untouched_only_before_any_change() {
    let refused = || Event::Done(Err(StoreError::Helper(HelperFailure::AuthFailed)));
    let crossed = || Event::Progress(Progress::Cancellable(false));
    for (cross, expected) in [
        (false, EndKind::SystemNotConfirmed),
        (true, EndKind::SystemFailed),
    ] {
        let (kind, _) = ends(with_paint(true), Scope::Everything, |bench| {
            let id = confirm_system(bench);
            if cross {
                bench.feed(&id, crossed());
            }
            bench.feed(&id, refused());
        });
        assert_eq!(kind, expected, "system, crossed: {cross}");
    }
    for (cross, expected) in [
        (false, EndKind::AppNotConfirmed),
        (true, EndKind::AppFailed),
    ] {
        let (kind, _) = ends(with_paint(false), Scope::Community, |bench| {
            let id = build_app(bench, "zqxpaint");
            if cross {
                bench.feed(&id, crossed());
            }
            bench.feed(&id, refused());
        });
        assert_eq!(kind, expected, "app, crossed: {cross}");
    }
}

/// An action the queue follows that is no longer listed may have run:
/// only a cancel that took it out of its lane says nothing changed.
#[test]
fn an_action_gone_from_the_list_is_never_said_untouched() {
    let gone: ActionId = "0123456789abcdef0123456789abcdef".parse().unwrap();
    for (listed, scope, expected) in [
        (with_paint(true), Scope::Everything, EndKind::SystemFailed),
        (with_paint(false), Scope::Community, EndKind::AppFailed),
    ] {
        let (mut bench, _script) = window(listed);
        start(&mut bench, scope);
        match &queue(&bench).stage {
            QueueStage::System { .. } => drop(confirm_system(&mut bench)),
            _ => drop(build_app(&mut bench, "zqxpaint")),
        }
        match bench.app.queue.as_mut().map(|queue| &mut queue.stage) {
            Some(QueueStage::System { action, .. } | QueueStage::App { action, .. }) => {
                *action = Some(gone.clone());
            }
            other => panic!("an action runs: {other:?}"),
        }
        // Any message: the queue finds it over.
        bench.send(Message::NoticeClosed);
        assert!(bench.app.queue.is_none());
        assert_eq!(ended(&bench), Some(expected));
    }
}

/// A community app the queue updated arms the badge's rewrite, as a
/// system update does; one that failed arms nothing.
#[test]
fn a_community_app_done_in_the_queue_arms_the_rewrite() {
    use super::badge::Step;
    for (end, armed) in [
        (done(), true),
        (Event::Done(Err(StoreError::JobLost)), false),
    ] {
        let (mut bench, _script) = window(with_paint(false));
        start(&mut bench, Scope::Community);
        let id = build_app(&mut bench, "zqxpaint");
        assert_eq!(bench.app.badge.step(), Step::Idle);
        bench.feed(&id, end);
        assert_eq!(bench.app.badge.step() == Step::AwaitCatalog, armed);
    }
}

/// The warning before each download follows the setting, in a queue too.
#[test]
fn the_warning_follows_the_setting() {
    let (mut bench, _script) = window(with_paint(false));
    bench.app.sources = sources_asking(true, true);
    start(&mut bench, Scope::Community);
    assert!(matches!(stage(&bench), FlowStage::Warning));
    bench.send(Message::Aur(AurFlowMsg::Proceed));
    assert!(matches!(stage(&bench), FlowStage::Preparing { .. }));
    assert!(bench.app.queue.is_some());
}

/// Each package an AUR install confirmed is kept as the store's only once
/// the install ended well; a removal made here takes its names away.
#[test]
fn the_store_keeps_what_its_installs_confirmed_once_they_end_well() {
    let (mut bench, _script) = window(with_paint(false));
    start(&mut bench, Scope::Community);
    let id = build_app(&mut bench, "zqxpaint");
    bench.feed(
        &id,
        Event::Progress(Progress::Local(LocalProgress::ConfirmPackage {
            ask: AskId(1),
            package: Box::new(package_ask(false, 0, 1)),
        })),
    );
    let noted = bench.app.installs.get(&id).cloned().unwrap_or_default();
    assert_eq!(noted_names(&noted), [("aurpaint", "1.0-1")]);
    assert_eq!(noted[0].recipe.base.as_str(), "aurpaint");
    assert_eq!(noted[0].recipe.commit.to_string(), COMMIT);
    bench.feed(&id, done());
    assert!(bench.app.installs.is_empty());
    let install = Intent::Install(vec![name("aurpaint")]);
    assert_eq!(
        update_queue::registry_change(&install, true, noted.clone()),
        Some(Change::Installed(noted.clone()))
    );
    assert_eq!(update_queue::registry_change(&install, false, noted), None);
    assert_eq!(
        update_queue::registry_change(&install, true, Vec::new()),
        None
    );
    let remove = Intent::Remove(vec![name("aurpaint")], RemoveMode::WithOrphans);
    assert_eq!(
        update_queue::registry_change(&remove, true, Vec::new()),
        Some(Change::Removed(vec![name("aurpaint")]))
    );
    assert_eq!(
        update_queue::registry_change(&Intent::Update(UpdateScope::All), true, Vec::new()),
        None
    );
}

/// The names and versions of what an install noted.
fn noted_names(noted: &[Install]) -> Vec<(&str, &str)> {
    noted
        .iter()
        .map(|install| (install.name.as_str(), install.version.as_str()))
        .collect()
}

/// A package whose snapshot did not say its commit is not noted, so it is
/// never recorded as the store's (the registry only narrows a queue): the
/// confirmation is the same, nothing is written for it.
#[test]
fn a_package_without_its_commit_is_not_noted_for_the_store_s_list() {
    let (mut bench, _script) = window(with_paint(false));
    start(&mut bench, Scope::Community);
    let id = build_app(&mut bench, "zqxpaint");
    let mut ask = package_ask(false, 0, 1);
    ask.commit = None;
    bench.feed(
        &id,
        Event::Progress(Progress::Local(LocalProgress::ConfirmPackage {
            ask: AskId(1),
            package: Box::new(ask),
        })),
    );
    assert!(bench.app.installs.get(&id).is_none_or(Vec::is_empty));
    bench.feed(&id, done());
    let install = Intent::Install(vec![name("aurpaint")]);
    assert_eq!(
        update_queue::registry_change(&install, true, Vec::new()),
        None
    );
}

/// An app the store did not install, updated from its own line, enters the
/// store's list once that install ended well: it is then part of « Tout
/// mettre à jour ». The Updates screen's note on such a line says so
/// (`ui::updates::model::tests`).
#[test]
fn a_line_updated_on_its_own_enters_the_store_s_list() {
    let scratch = Scratch::new("queue-hand-installed-enters");
    let state = StateDir::Sandbox(scratch.path().join("state"));
    let (mut bench, _script) = window(pending(false, &[("zqxpaint", false)]));
    start(&mut bench, Scope::One(name("zqxpaint")));
    // Installed outside the store: the kept password is revoked first.
    revoke_answers(&mut bench);
    let id = build_app(&mut bench, "zqxpaint");
    bench.feed(
        &id,
        Event::Progress(Progress::Local(LocalProgress::ConfirmPackage {
            ask: AskId(1),
            package: Box::new(package_ask(false, 0, 1)),
        })),
    );
    let noted = bench.app.installs.get(&id).cloned().unwrap_or_default();
    assert_eq!(noted_names(&noted), [("aurpaint", "1.0-1")]);
    assert_eq!(noted[0].recipe.base.as_str(), "aurpaint");
    assert_eq!(noted[0].recipe.commit.to_string(), COMMIT);
    bench.feed(&id, done());
    let shown = bench.app.actions.get(&id).expect("the action is kept");
    let change = update_queue::registry_change(shown.action.intent(), true, noted)
        .expect("the install of a line is recorded");
    assert!(!StoreInstalls::read(&state).holds(&name("aurpaint"), "1.0-1"));
    StoreInstalls::record(&state, &change).unwrap();
    assert!(StoreInstalls::read(&state).holds(&name("aurpaint"), "1.0-1"));
}

/// `--qa-queue`: once the list and the catalog are there the queue starts,
/// once, and the confirm of the system's review it opens is armed; in a
/// simulation only. Anything else refuses: no queue, no review, nothing
/// queued, the flag spent. Fails without the check of the runners.
#[cfg(debug_assertions)]
#[test]
fn the_qa_queue_starts_only_in_a_simulation() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sim/stale.json");
    let simulation = Runners::Sim(
        crate::runners::sim_script::SimKit::load(&path, crate::private_dir::RuntimeDir::from_env)
            .expect("a usable fixture"),
    );
    let others = [
        Runners::Refuse,
        Runners::Real(crate::elevation::Elevation::Helper {
            program: "/nonexistent/fake-pkexec".into(),
            sandbox: "/nonexistent/root".into(),
        }),
        Bench::scripted().0.app.runners.clone(),
    ];
    let listed = || pending(true, &[("zqxpaint", true)]);
    for (runners, starts) in std::iter::once((simulation, true)).chain(others.map(|r| (r, false))) {
        let (mut bench, _script) = window(listed());
        bench.app.runners = runners;
        bench.app.qa_queue = Some(Scope::Everything);
        bench.app.updates = Listed::Reading;
        // Not before the list is read.
        let _ = bench.app.qa_queue_start();
        assert!(bench.app.qa_queue.is_some());
        read_again(&mut bench, Some(listed()));
        assert!(bench.app.qa_queue.is_none());
        assert_eq!(bench.count(), 0);
        assert!(bench.app.queue_end.is_none());
        if starts {
            let review = bench.app.reviews.open().expect("the system's review").id();
            assert!(matches!(
                queue(&bench).stage,
                QueueStage::System { review: ours, .. } if ours == review
            ));
            assert_eq!(bench.app.qa_confirm_for, Some(review));
        } else {
            assert!(bench.app.queue.is_none());
            assert!(bench.app.reviews.open().is_none());
            assert!(bench.app.qa_confirm_for.is_none());
        }
        // Spent: a later list starts nothing more.
        let before = bench.app.queue.clone();
        read_again(&mut bench, Some(listed()));
        assert_eq!(bench.app.queue, before);
    }
}
// ------------------------------------------------ installed outside the store

/// The bench's polkit, keeping the grants `kept` of the store's AUR
/// install: what each revoke finds, and every call it was asked.
fn polkit(bench: &mut Bench, kept: &[&str]) -> Arc<FakeAuthority> {
    let fake = Arc::new(FakeAuthority::default());
    for id in kept {
        fake.keep_ours(id);
    }
    bench.app.authority = fake.clone();
    fake
}

/// The revoke under way answers, as its thread would.
fn revoke_answers(bench: &mut Bench) {
    let (ticket, result) = bench.app.revoke_answer.take().expect("a revoke ran");
    bench.send(Message::Queue(QueueMsg::Revoked(ticket, result)));
}

fn revoking(bench: &Bench) -> Option<Revoke> {
    match &bench.app.queue.as_ref()?.stage {
        QueueStage::Revoking { when, .. } => Some(*when),
        _ => None,
    }
}

/// One revoke: logind's session, polkit's grants of it, each of the
/// store's AUR install revoked by its id.
fn one_revoke(ids: &[&str]) -> Vec<String> {
    ["session".to_string(), format!("enumerate {SESSION}")]
        .into_iter()
        .chain(ids.iter().map(|id| format!("revoke {id}")))
        .collect()
}

/// 25 apps installed outside the store from the AUR's recipe, none in the
/// store's list: « Tout », with or without the system, takes none of them;
/// the group's button takes the 25, never one it excludes. Fails on a
/// queue of many that takes what the store did not install.
#[test]
fn only_the_group_takes_the_apps_installed_outside_the_store() {
    let names: Vec<String> = (1..=25).map(|n| format!("zqxhand{n:02}")).collect();
    let excluded = ["zqxedit", "zqxview"];
    let lines = || {
        let mut lines: Vec<CommunityLine> = names.iter().map(|name| by_hand(name)).collect();
        lines.extend(excluded.iter().map(|name| line(name, false)));
        lines
    };
    for scope in [Scope::Everything, Scope::Store] {
        let (mut bench, _script) = window(pending_of(lines()));
        let fake = polkit(&mut bench, &[]);
        start(&mut bench, scope.clone());
        assert!(bench.app.queue.is_none(), "{scope:?}");
        assert_eq!(ended(&bench), Some(EndKind::Finished), "{scope:?}");
        let end = bench.app.queue_end.as_ref().unwrap();
        assert!(end.updated.is_empty() && end.not_updated.is_empty());
        assert!(bench.app.aur_flow.is_none());
        assert_eq!(fake.runs(), 0, "no revoke without a row outside the store");
    }
    // With the system behind, « Tout » takes the system alone.
    let mut with_system = pending_of(lines());
    with_system.system = pending(true, &[]).system;
    let (mut bench, _script) = window(with_system);
    start(&mut bench, Scope::Everything);
    assert_eq!(queue(&bench).total, 0);
    assert!(waiting(&bench).is_empty());
    // The group's button: the 25, each revoked around, the two excluded
    // said at its end.
    let (mut bench, _script) = window(pending_of(lines()));
    let fake = polkit(&mut bench, &[]);
    start(&mut bench, Scope::Community);
    assert_eq!(queue(&bench).total, 25);
    assert_eq!(revoking(&bench), Some(Revoke::Before));
    assert_eq!(waiting(&bench), names[1..]);
    assert_eq!(queue(&bench).excluded.len(), 2);
    assert_eq!(fake.runs(), 1);
    // The catalog does not know zqxhand01: its row ends unopened, the
    // revoke after it runs, then the end.
    revoke_answers(&mut bench);
    assert_eq!(
        revoking(&bench),
        Some(Revoke::After(RowEnd::Stopped(EndKind::AppNotOpened)))
    );
    revoke_answers(&mut bench);
    assert_eq!(ended(&bench), Some(EndKind::AppNotOpened));
    let end = bench.app.queue_end.as_ref().unwrap();
    assert_eq!(end.excluded.len(), 2);
    assert_eq!(end.not_updated.len(), 25);
    assert!(!end.password_kept);
    assert_eq!(fake.runs(), 2);
}

/// A row installed outside the store: the password polkit keeps is revoked
/// before its flow opens, its prepare checks it again, and the password
/// given for its install is revoked once it ended, before anything else
/// opens. A row of the store's own asks polkit nothing.
#[test]
fn a_row_installed_outside_the_store_is_revoked_before_and_after() {
    let (mut bench, _script) = window(pending_of(vec![by_hand("zqxpaint")]));
    let fake = polkit(&mut bench, &["g1"]);
    start(&mut bench, Scope::Community);
    assert_eq!(revoking(&bench), Some(Revoke::Before));
    assert!(
        bench.app.aur_flow.is_none(),
        "nothing opens before the revoke"
    );
    assert_eq!(fake.calls(), one_revoke(&["g1"]));
    assert!(fake.kept().is_empty());
    revoke_answers(&mut bench);
    let item = queue(&bench).app_item().cloned().expect("its flow");
    assert_eq!(
        bench.app.queue_hand(&item),
        Some(HandCheck {
            name: name("zqxpaint"),
            local_base: Some(name("zqxpaint")),
            install_date: Some(1_000),
            group: true,
        })
    );
    // The password given for its install.
    fake.keep_ours("g2");
    let id = build_app(&mut bench, "zqxpaint");
    bench.feed(&id, done());
    assert_eq!(revoking(&bench), Some(Revoke::After(RowEnd::Done)));
    assert!(fake.kept().is_empty());
    assert_eq!(fake.runs(), 2);
    revoke_answers(&mut bench);
    assert_eq!(ended(&bench), Some(EndKind::Finished));
    let end = bench.app.queue_end.as_ref().unwrap();
    assert_eq!(end.updated.len(), 1);
    assert!(!end.password_kept);

    // Its own line: revoked around too, its prepare's check not the
    // group's.
    let (mut bench, _script) = window(pending_of(vec![by_hand("zqxpaint")]));
    let fake = polkit(&mut bench, &[]);
    start(&mut bench, Scope::One(name("zqxpaint")));
    revoke_answers(&mut bench);
    let item = queue(&bench).app_item().cloned().expect("its flow");
    assert!(!bench.app.queue_hand(&item).unwrap().group);
    assert_eq!(fake.runs(), 1);

    // The store's own: no revoke, no check.
    let (mut bench, _script) = window(pending(false, &[("zqxpaint", true)]));
    let fake = polkit(&mut bench, &["g1"]);
    start(&mut bench, Scope::Community);
    let item = queue(&bench).app_item().cloned().expect("its flow");
    assert_eq!(bench.app.queue_hand(&item), None);
    let id = build_app(&mut bench, "zqxpaint");
    bench.feed(&id, done());
    assert_eq!(ended(&bench), Some(EndKind::Finished));
    assert!(fake.calls().is_empty());
    assert_eq!(bench.app.revoke_answer, None);
}

/// A prepare that sends on a channel what it was given of the check of the
/// moment: the prepare runs on its own thread.
struct Recording(std::sync::Mutex<std::sync::mpsc::Sender<Option<HandCheck>>>);

impl Recording {
    fn new() -> (Arc<Self>, std::sync::mpsc::Receiver<Option<HandCheck>>) {
        let (sender, seen) = std::sync::mpsc::channel();
        (Arc::new(Self(std::sync::Mutex::new(sender))), seen)
    }
}

impl Preparer for Recording {
    fn prepare(&self, inputs: PrepareInputs) -> Result<PreparedRef, PrepareFailure> {
        let sender = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = sender.send(inputs.hand);
        Err(PrepareFailure::NoNetwork)
    }
}

/// The check of a row installed outside the store reaches the queue's
/// prepare, in the inputs the review's prepare is run with (where the AUR's
/// answer of the moment is read again): the group's check for the group's
/// button, its own for the line's, none for a row of the store's own.
/// Fails on a queue that prepares without the check.
#[test]
fn the_prepare_of_a_row_installed_outside_the_store_is_given_its_check() {
    let seen_by = |bench: &mut Bench| {
        let (preparer, seen) = Recording::new();
        bench.app.aur_preparer = preparer;
        seen
    };
    let next = |seen: &std::sync::mpsc::Receiver<Option<HandCheck>>| {
        seen.recv_timeout(std::time::Duration::from_secs(20))
            .expect("the prepare ran")
    };
    let hand = |group| HandCheck {
        name: name("zqxpaint"),
        local_base: Some(name("zqxpaint")),
        install_date: Some(1_000),
        group,
    };

    let (mut bench, _script) = window(pending_of(vec![by_hand("zqxpaint")]));
    polkit(&mut bench, &[]);
    let seen = seen_by(&mut bench);
    start(&mut bench, Scope::Community);
    revoke_answers(&mut bench);
    assert_eq!(next(&seen), Some(hand(true)));

    let (mut bench, _script) = window(pending_of(vec![by_hand("zqxpaint")]));
    polkit(&mut bench, &[]);
    let seen = seen_by(&mut bench);
    start(&mut bench, Scope::One(name("zqxpaint")));
    revoke_answers(&mut bench);
    assert_eq!(next(&seen), Some(hand(false)));

    let (mut bench, _script) = window(pending(false, &[("zqxpaint", true)]));
    polkit(&mut bench, &[]);
    let seen = seen_by(&mut bench);
    start(&mut bench, Scope::Community);
    assert_eq!(next(&seen), None);
}

/// Whatever ends a row installed outside the store (« Arrêter » at its
/// flow or while it builds, a prepare refused, the planner gone), the
/// revoke after it runs before the end is said.
#[test]
fn a_revoke_follows_every_end_of_a_row_installed_outside_the_store() {
    type Steps = fn(&mut Bench);
    let cases: [(EndKind, Steps); 4] = [
        (EndKind::StopPressed, |bench| {
            bench.send(Message::Queue(QueueMsg::Stop));
        }),
        (EndKind::StopPressed, |bench| {
            let id = build_app(bench, "zqxpaint");
            bench.send(Message::Queue(QueueMsg::Stop));
            assert!(revoking(bench).is_none(), "it waits for the action's end");
            bench.feed(&id, Event::Done(Err(StoreError::Cancelled)));
        }),
        (EndKind::AppFailed, |bench| {
            let refused = HandRefusal::NotListed(name("zqxpaint"));
            answer_prepare(bench, Err(PrepareFailure::Hand(refused)));
            bench.send(Message::Aur(AurFlowMsg::Close));
        }),
        (EndKind::Interrupted, |bench| {
            bench.app.planner = None;
            bench.send(Message::Done);
        }),
    ];
    for (kind, steps) in cases {
        let listed = pending_of(vec![by_hand("zqxpaint"), by_hand("zqxtool")]);
        let (mut bench, _script) = window(listed);
        let fake = polkit(&mut bench, &[]);
        start(&mut bench, Scope::Community);
        revoke_answers(&mut bench);
        fake.keep_ours("g2");
        steps(&mut bench);
        assert_eq!(
            revoking(&bench),
            Some(Revoke::After(RowEnd::Stopped(kind))),
            "{kind:?}"
        );
        assert!(fake.kept().is_empty(), "{kind:?}");
        // Nothing answers meanwhile: the queue waits for its revoke.
        bench.send(Message::Done);
        assert!(bench.app.queue.is_some(), "{kind:?}");
        revoke_answers(&mut bench);
        assert_eq!(ended(&bench), Some(kind));
        let end = bench.app.queue_end.as_ref().unwrap();
        assert_eq!(end.not_updated.len(), 2, "{kind:?}");
        assert_eq!(fake.runs(), 2, "{kind:?}");
    }
}

/// Fail closed: a revoke that fails before a row stops the queue there,
/// its flow never opened; one that fails after a row stops the queue
/// before the next, and its end says a password may still be kept.
#[test]
fn a_revoke_that_fails_stops_the_queue() {
    let two = || pending_of(vec![by_hand("zqxpaint"), by_hand("zqxtool")]);
    // Before: each call that fails.
    for failing in [Failing::Session, Failing::Enumerate, Failing::Revoke] {
        let (mut bench, _script) = window(two());
        let fake = polkit(&mut bench, &["g1"]);
        fake.fail(Some(failing));
        start(&mut bench, Scope::Community);
        revoke_answers(&mut bench);
        assert_eq!(ended(&bench), Some(EndKind::PasswordKept), "{failing:?}");
        assert!(bench.app.aur_flow.is_none(), "{failing:?}");
        let end = bench.app.queue_end.as_ref().unwrap();
        assert!(end.app.is_some() && end.updated.is_empty());
        assert_eq!(end.not_updated.len(), 2);
    }
    // After a row updated, with another to come: the next never opens.
    let (mut bench, _script) = window(two());
    let fake = polkit(&mut bench, &[]);
    start(&mut bench, Scope::Community);
    revoke_answers(&mut bench);
    let id = build_app(&mut bench, "zqxpaint");
    fake.keep_ours("g2");
    fake.fail(Some(Failing::Revoke));
    bench.feed(&id, done());
    revoke_answers(&mut bench);
    assert_eq!(ended(&bench), Some(EndKind::PasswordKept));
    assert_eq!(bench.app.aur_flow.as_ref().unwrap().name, "zqxpaint");
    let end = bench.app.queue_end.as_ref().unwrap();
    assert!(end.password_kept);
    assert_eq!(end.updated.len(), 1);
    assert_eq!(end.not_updated.len(), 1);
    assert_eq!(fake.kept(), ["g2"]);
    // After the last row updated: finished, the password said kept.
    let (mut bench, _script) = window(pending_of(vec![by_hand("zqxpaint")]));
    let fake = polkit(&mut bench, &[]);
    start(&mut bench, Scope::Community);
    revoke_answers(&mut bench);
    let id = build_app(&mut bench, "zqxpaint");
    fake.fail(Some(Failing::Enumerate));
    bench.feed(&id, done());
    revoke_answers(&mut bench);
    assert_eq!(ended(&bench), Some(EndKind::Finished));
    assert!(bench.app.queue_end.as_ref().unwrap().password_kept);
    // After a row stopped: its own end, the password said kept.
    let (mut bench, _script) = window(two());
    let fake = polkit(&mut bench, &[]);
    start(&mut bench, Scope::Community);
    revoke_answers(&mut bench);
    fake.fail(Some(Failing::Session));
    bench.send(Message::Queue(QueueMsg::Stop));
    revoke_answers(&mut bench);
    assert_eq!(ended(&bench), Some(EndKind::StopPressed));
    assert!(bench.app.queue_end.as_ref().unwrap().password_kept);
}

/// « Arrêter » while a revoke runs: it answers first, then the queue ends,
/// nothing opened after it. An answer of another revoke is dropped.
#[test]
fn a_stop_during_a_revoke_waits_for_its_answer() {
    let (mut bench, _script) = window(pending_of(vec![by_hand("zqxpaint")]));
    polkit(&mut bench, &[]);
    start(&mut bench, Scope::Community);
    let (ticket, result) = bench.app.revoke_answer.take().unwrap();
    bench.send(Message::Queue(QueueMsg::Stop));
    assert!(queue(&bench).stop_asked);
    assert_eq!(revoking(&bench), Some(Revoke::Before));
    bench.send(Message::Queue(QueueMsg::Revoked(ticket + 1, Ok(0))));
    assert_eq!(revoking(&bench), Some(Revoke::Before), "not its answer");
    bench.send(Message::Queue(QueueMsg::Revoked(ticket, result)));
    assert_eq!(ended(&bench), Some(EndKind::StopPressed));
    assert!(bench.app.aur_flow.is_none());
}

/// The window closes at a row installed outside the store: the password
/// polkit keeps is revoked on the way out. Not for the store's own.
#[test]
fn the_window_closing_at_a_row_outside_the_store_revokes() {
    let (mut bench, _script) = window(pending_of(vec![by_hand("zqxpaint")]));
    let fake = polkit(&mut bench, &[]);
    start(&mut bench, Scope::Community);
    revoke_answers(&mut bench);
    fake.keep_ours("g2");
    bench.send(Message::Close(CloseMsg::Request));
    assert_eq!(bench.app.closing, Closing::Gone);
    assert_eq!(fake.runs(), 2);
    assert!(fake.kept().is_empty());

    let (mut bench, _script) = window(pending(false, &[("zqxpaint", true)]));
    let fake = polkit(&mut bench, &["g1"]);
    start(&mut bench, Scope::Community);
    bench.send(Message::Close(CloseMsg::Request));
    assert_eq!(bench.app.closing, Closing::Gone);
    assert!(fake.calls().is_empty());
}

/// A store launched from the desktop is in no logind session: the revoke
/// takes the user's `Display` session, and the row opens. An empty
/// `Display`, or another error of `GetSessionByPID` (no fallback then),
/// stops the queue before the row, nothing opened.
#[test]
fn a_store_in_no_session_revokes_in_the_users_display_session() {
    let (mut bench, _script) = window(pending_of(vec![by_hand("zqxpaint")]));
    let fake = polkit(&mut bench, &[]);
    fake.keep(&[("tmpauthz1", crate::bus::polkit::INSTALL_AUR)]);
    fake.login(Login::NoSession {
        display: "4".into(),
    });
    start(&mut bench, Scope::Community);
    assert_eq!(
        fake.calls(),
        ["session", "display", "enumerate 4", "revoke tmpauthz1"]
    );
    revoke_answers(&mut bench);
    assert_eq!(bench.app.aur_flow.as_ref().unwrap().name, "zqxpaint");
    assert!(queue(&bench).app_item().is_some());

    for (login, calls) in [
        (
            Login::NoSession {
                display: String::new(),
            },
            vec!["session", "display"],
        ),
        (Login::Refused, vec!["session"]),
    ] {
        let (mut bench, _script) = window(pending_of(vec![by_hand("zqxpaint")]));
        let fake = polkit(&mut bench, &["g1"]);
        fake.login(login.clone());
        start(&mut bench, Scope::Community);
        assert_eq!(fake.calls(), calls, "{login:?}");
        revoke_answers(&mut bench);
        assert_eq!(ended(&bench), Some(EndKind::PasswordKept), "{login:?}");
        assert!(bench.app.aur_flow.is_none(), "{login:?}");
        assert_eq!(fake.kept(), ["g1"], "{login:?}");
    }
}

/// The review of a row installed outside the store says above the sheet
/// that its author may have changed; a store's
/// own row says nothing of it. The group's end, drawn over the page, names
/// the rows it left to their lines and, its last revoke failed, that the
/// password may still be kept.
#[test]
fn a_row_outside_the_store_shows_its_caution_and_the_end_what_the_group_left() {
    let (mut bench, _script) = window(pending_of(vec![
        by_hand("zqxpaint"),
        line("zqxedit", false),
    ]));
    let caution = bench.app.i18n.t(keys::AUR_FLOW_ELSEWHERE);
    let fake = polkit(&mut bench, &[]);
    start(&mut bench, Scope::Community);
    revoke_answers(&mut bench);
    answer_prepare(&mut bench, Ok(prepared(false)));
    assert!(matches!(stage(&bench), FlowStage::Reviewing(_)));
    assert!(
        window_shows(&bench, &caution),
        "the caution above its review"
    );
    read_and_build(&mut bench);
    let id = queue(&bench).action().cloned().expect("its build");
    bench.feed(&id, Event::Progress(Progress::Step { done: 0, total: 1 }));
    fake.fail(Some(Failing::Enumerate));
    bench.feed(&id, done());
    revoke_answers(&mut bench);
    assert_eq!(ended(&bench), Some(EndKind::Finished));
    let end = bench.app.queue_end.as_ref().unwrap();
    assert_eq!(end.excluded, ["zqxedit"]);
    let text = end.text(&bench.app.i18n);
    let i18n = &bench.app.i18n;
    let excluded = i18n.t_count_with(keys::UPDATES_QUEUE_END_EXCLUDED, 1, &[("list", "zqxedit")]);
    assert!(text.contains(&excluded), "{text}");
    assert!(
        text.ends_with(&i18n.t(keys::UPDATES_QUEUE_END_KEPT)),
        "{text}"
    );
    assert!(window_shows(&bench, &text), "the end over the page: {text}");

    // A store's own row: no caution.
    let (mut bench, _script) = window(pending(false, &[("zqxpaint", true)]));
    start(&mut bench, Scope::Community);
    answer_prepare(&mut bench, Ok(prepared(false)));
    assert!(matches!(stage(&bench), FlowStage::Reviewing(_)));
    assert_eq!(bench.app.aur_flow.as_ref().unwrap().caution, None);
    assert!(!window_shows(&bench, &caution));
}

/// Its own line, for a row whose recipe was created again after the
/// install (the group's button excludes it): its review says the author
/// may have changed and that it may not be the same app, the same warning
/// as its line.
#[test]
fn a_recreated_row_updated_on_its_own_line_says_it_may_not_be_the_same_app() {
    let recreated = CommunityLine {
        provenance: Provenance::Excluded(community::Exclusion::Recreated),
        ..by_hand("zqxpaint")
    };
    let (mut bench, _script) = window(pending_of(vec![recreated]));
    let _fake = polkit(&mut bench, &[]);
    start(&mut bench, Scope::One(name("zqxpaint")));
    revoke_answers(&mut bench);
    answer_prepare(&mut bench, Ok(prepared(false)));
    assert!(matches!(stage(&bench), FlowStage::Reviewing(_)));
    let caution = community::Caution::Excluded(community::Exclusion::Recreated);
    assert_eq!(bench.app.aur_flow.as_ref().unwrap().caution, Some(caution));
    let said = crate::ui::review::aur_confirm::facts::caution_text(caution, &bench.app.i18n);
    assert!(said.contains(&bench.app.i18n.t(keys::AUR_FLOW_RECREATED)));
    assert!(window_shows(&bench, &said), "{said}");
}
