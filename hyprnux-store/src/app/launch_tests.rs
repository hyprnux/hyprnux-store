//! « Ouvrir » through `update`: a press starts the app once, a second press
//! while its call runs starts nothing more, an app with nothing to start
//! starts nothing, and a failure is one line over the page (the reason only
//! in Advanced). A fixture runner records each start; nothing runs.

use super::action_tests::Bench;
use super::launch_flow::{notice_text, Launches};
use super::*;
use crate::process::{Exec, ExecError, FixtureExec, LaunchError, LaunchTarget, Program};

const COMPONENTS: &str = "\
    <component type=\"desktop-application\"><id>org.example.demo</id>\
    <name>Demo</name><summary>A public test app</summary><pkgname>demo</pkgname></component>\
    <component type=\"desktop-application\"><id>org.example.other</id>\
    <name>Other</name><summary>A public test app</summary><pkgname>other</pkgname></component>";

fn target(name: &str) -> LaunchTarget {
    LaunchTarget::Desktop(name.parse().unwrap())
}

fn os(argv: &[String]) -> Vec<std::ffi::OsString> {
    argv.iter().map(std::ffi::OsString::from).collect()
}

/// A window over a catalog of two installed apps, « Demo » and « Other »,
/// each with the launcher given (`None`: nothing to start), and the fixture
/// that records the starts.
fn window(
    demo: Option<LaunchTarget>,
    other: Option<LaunchTarget>,
    fixture: FixtureExec,
) -> (Bench, Arc<FixtureExec>, ItemId, ItemId) {
    let (mut bench, _script) = Bench::scripted();
    let mut snapshot = crate::ui::test_snapshot_of(
        COMPONENTS,
        &[("demo".to_string(), true), ("other".to_string(), true)],
    );
    let mut ids = Vec::new();
    for (name, launch) in [("Demo", demo), ("Other", other)] {
        let item = snapshot
            .items
            .iter_mut()
            .find(|item| item.name == name)
            .unwrap();
        item.launch = launch;
        ids.push(item.id.clone());
    }
    bench.app.catalog = CatalogState::Ready(Arc::new(snapshot));
    let fixture = fixture.into_shared();
    bench.app.launches = Launches::new(Exec::Fixture(Arc::clone(&fixture)));
    let other = ids.pop().unwrap();
    let demo = ids.pop().unwrap();
    (bench, fixture, demo, other)
}

fn start(bench: &mut Bench, id: &ItemId) {
    bench.send(Message::Launch(LaunchMsg::Start(id.clone())));
}

/// The answers the calls gave, fed back as the runtime would.
fn answer(bench: &mut Bench) -> usize {
    let answers = bench.app.launches.take_answers();
    let count = answers.len();
    for ended in answers {
        bench.send(Message::Launch(ended));
    }
    count
}

#[test]
fn a_press_starts_the_app_with_its_exact_argv_and_nothing_else() {
    let (mut bench, fixture, demo, _) =
        window(Some(target("demo.desktop")), None, FixtureExec::new());
    start(&mut bench, &demo);
    assert_eq!(fixture.launched(), vec![os(&target("demo.desktop").argv())]);
    assert_eq!(bench.app.launches.running(), std::slice::from_ref(&demo));
    // It opened no page and queued no action.
    assert!(matches!(bench.app.browsing.route(), Route::Discover));
    assert_eq!(bench.count(), 0);
    assert_eq!(fixture.runs(), 0, "no call ran");

    assert_eq!(answer(&mut bench), 1);
    assert!(bench.app.launches.running().is_empty());
    assert!(bench.app.launches.notice().is_none());
}

#[test]
fn a_second_press_while_the_call_runs_starts_nothing_more() {
    let (mut bench, fixture, demo, _) =
        window(Some(target("demo.desktop")), None, FixtureExec::new());
    start(&mut bench, &demo);
    start(&mut bench, &demo);
    start(&mut bench, &demo);
    assert_eq!(fixture.launched().len(), 1);
    assert_eq!(answer(&mut bench), 1, "one call, one answer");
    // Once it answered, the next press starts the app again.
    start(&mut bench, &demo);
    assert_eq!(fixture.launched().len(), 2);
}

#[test]
fn another_app_is_its_own_call() {
    let (mut bench, fixture, demo, other) = window(
        Some(target("demo.desktop")),
        Some(target("other.desktop")),
        FixtureExec::new(),
    );
    start(&mut bench, &demo);
    start(&mut bench, &other);
    assert_eq!(
        fixture.launched(),
        vec![
            os(&target("demo.desktop").argv()),
            os(&target("other.desktop").argv())
        ]
    );
    assert_eq!(bench.app.launches.running().len(), 2);
}

#[test]
fn an_app_with_nothing_to_start_starts_nothing() {
    let (mut bench, fixture, demo, _) = window(None, None, FixtureExec::new());
    start(&mut bench, &demo);
    // And an id the catalog does not have.
    let unknown = DocId::App("org.example.unknown".parse().unwrap());
    start(&mut bench, &unknown);
    assert!(fixture.launched().is_empty());
    assert!(bench.app.launches.running().is_empty());
    assert!(bench.app.launches.notice().is_none());
    assert_eq!(answer(&mut bench), 0);
}

#[test]
fn a_failure_says_so_in_one_line_and_the_reason_only_in_advanced() {
    let fixture = FixtureExec::new().without_program(Program::Gio);
    let (mut bench, fixture, demo, _) = window(Some(target("demo.desktop")), None, fixture);
    start(&mut bench, &demo);
    assert!(fixture.launched().is_empty());
    assert_eq!(answer(&mut bench), 1);
    assert!(bench.app.launches.running().is_empty());

    let notice = bench.app.launches.notice().expect("a line over the page");
    let basic = notice_text(&bench.app.i18n, Level::Basic, notice);
    assert_eq!(basic, "Demo couldn’t be opened.");
    assert!(!basic.contains('\n') && !basic.contains("gio"), "{basic}");
    let advanced = notice_text(&bench.app.i18n, Level::Advanced, notice);
    let (first, reason) = advanced.split_once('\n').expect("a reason");
    assert_eq!(first, basic);
    assert!(reason.contains("/usr/bin/gio"), "{reason}");

    // The line is drawn over the page, in Basic as in Advanced, and closes.
    let shows = |bench: &Bench, text: &str| {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1200.0, 800.0),
            bench.app.view(bench.app.window_id),
        );
        ui.find(text).is_ok()
    };
    assert!(shows(&bench, &basic));
    bench.send(Message::NoticeClosed);
    assert!(bench.app.launches.notice().is_none());
    assert!(!shows(&bench, &basic));
}

#[test]
fn each_failure_has_its_own_reason_in_advanced_and_none_in_basic() {
    let (bench, _fixture, _, _) = window(None, None, FixtureExec::new());
    let i18n = &bench.app.i18n;
    let failures = [
        LaunchError::NotAnApp,
        LaunchError::NotAShape,
        LaunchError::NoLauncherFile,
        LaunchError::Missing(Program::SystemdRun),
        LaunchError::NoSession,
        LaunchError::Failed {
            status: crate::process::ExitKind::Code(1),
            detail: "no bus".into(),
        },
        LaunchError::NotStarted(ExecError::Refused("nothing".into())),
    ];
    let mut reasons = Vec::new();
    for why in failures {
        let (mut bench, _fixture, demo, _) = window(None, None, FixtureExec::new());
        bench.send(Message::Launch(LaunchMsg::Ended(
            demo,
            "Demo".into(),
            Err(why.clone()),
        )));
        let notice = bench.app.launches.notice().unwrap();
        let basic = notice_text(i18n, Level::Basic, notice);
        assert_eq!(basic, "Demo couldn’t be opened.", "{why:?}");
        let advanced = notice_text(i18n, Level::Advanced, notice);
        let reason = advanced.strip_prefix(&format!("{basic}\n")).unwrap();
        assert!(!reason.is_empty());
        reasons.push(reason.to_string());
    }
    let distinct: std::collections::BTreeSet<&String> = reasons.iter().collect();
    // The two refusals of the argv share their words; the rest are apart.
    assert_eq!(distinct.len(), reasons.len() - 1, "{reasons:?}");
    assert!(reasons.iter().any(|reason| reason.contains("no bus")));
}

#[test]
fn a_new_start_and_leaving_the_screen_clear_the_line() {
    let fixture = FixtureExec::new().without_program(Program::Gio);
    let (mut bench, _fixture, demo, _) = window(Some(target("demo.desktop")), None, fixture);
    start(&mut bench, &demo);
    answer(&mut bench);
    assert!(bench.app.launches.notice().is_some());
    start(&mut bench, &demo);
    assert!(
        bench.app.launches.notice().is_none(),
        "a new press clears it"
    );
    answer(&mut bench);
    assert!(bench.app.launches.notice().is_some());
    bench.send(Message::Left(Move::To(Route::Installed, None), None));
    assert!(bench.app.launches.notice().is_none());
}
