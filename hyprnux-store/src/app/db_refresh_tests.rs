//! The window's own refresh of pacman's lists, as the window
//! asks it: entering the Updates page, and before a plan. pacman is a
//! sandbox with a fixture runner, the mirrors a fixture network.

use std::sync::{mpsc, Mutex};
use std::time::{Duration, SystemTime};

use super::action_tests::Bench;
use super::*;
use crate::backend::pacman::backend::probe;
use crate::backend::pacman::conf::PACMAN_CONF_DUMP;
use crate::backend::sim::fixtures::name;
use crate::backend::types::CancelToken;
use crate::net::fixture::{FixtureNet, Reply};
use crate::net::request::CallKind;
use crate::net::validators::HttpDate;
use crate::process::{Exec, ExitKind, FixtureAnswer, FixtureExec};
use crate::sources::updates::db_refresh::fixture::FixtureNetwork;
use crate::test_support::{conf_dump, pacman_sandbox, sync_db_bytes, PacmanSandbox, TestPkg};
use crate::ui::browsing::Move;

const GUARD: Duration = Duration::from_secs(20);

fn tool(version: &str) -> TestPkg {
    TestPkg::sync("tool", version, "A public test package")
}

/// A system whose `extra` list is two hours old, a mirror with a newer one
/// (tool 2-1), and pacman on it, its runner calling `look` with each
/// query.
fn behind(
    label: &str,
    look: impl Fn(&[std::ffi::OsString]) + Send + Sync + 'static,
) -> (PacmanSandbox, Arc<FixtureNet>, Arc<PacmanBackend>) {
    let sandbox = pacman_sandbox(
        label,
        &[("extra", &[tool("1-1")])],
        &[TestPkg::local(
            "tool",
            "1-1",
            "A public test package",
            Some("0"),
        )],
    );
    let two_hours_ago = SystemTime::now() - Duration::from_secs(2 * 3600);
    let db = sandbox.root.pacman_sync_dir().join("extra.db");
    let file = std::fs::File::options().write(true).open(&db).unwrap();
    file.set_modified(two_hours_ago).unwrap();
    let date = |time| HttpDate::from_system_time(time).unwrap().to_header();
    let net = Arc::new(
        FixtureNet::new()
            .resolve("mirror.example.org", &["93.184.215.14"])
            .reply_when(
                CallKind::MirrorDb,
                "https://mirror.example.org/extra/os/x86_64/extra.db",
                None,
                Some(&date(two_hours_ago)),
                Reply::ok(&sync_db_bytes(&[tool("2-1")])).header(
                    "last-modified",
                    &date(SystemTime::now() - Duration::from_secs(3600)),
                ),
            )
            // No signature beside it (optional for `conf_dump`'s databases).
            .reply(
                CallKind::MirrorSig,
                "https://mirror.example.org/extra/os/x86_64/extra.db.sig",
                Reply::status(404),
            ),
    );
    let exec = FixtureExec::new()
        .answering(
            PACMAN_CONF_DUMP,
            FixtureAnswer::Output {
                status: ExitKind::Code(0),
                stdout: conf_dump(&[("extra", &["All"])]).into_bytes(),
                stderr: Vec::new(),
            },
        )
        .on_query(look)
        .into_shared();
    let pacman = probe(
        sandbox.root.clone(),
        Ok(sandbox.runtime()),
        Exec::Fixture(exec),
    )
    .expect("pacman is detected");
    (sandbox, net, pacman)
}

/// The bench's window planning with `pacman`, online through `net`.
fn window_on(pacman: &Arc<PacmanBackend>, net: &Arc<FixtureNet>) -> (Bench, Arc<FixtureNetwork>) {
    let (mut bench, _script) = Bench::scripted();
    bench.app.planner = Some(Planner {
        backend: Arc::clone(pacman) as Arc<dyn Backend>,
        pacman: Some(Arc::clone(pacman)),
    });
    let network = Arc::new(FixtureNetwork::online(Arc::clone(net)));
    bench.app.network = network.clone();
    (bench, network)
}

fn go(bench: &mut Bench, route: Route) {
    bench.send(Message::Left(Move::To(route, None), None));
}

/// Entering Updates refreshes pacman's lists, and the open window's index
/// follows (the event the catalog builder waits on, then « Mettre à jour
/// le système »). Another page asks nothing, nor a planner that is not
/// pacman's.
#[test]
fn entering_updates_refreshes_the_lists() {
    let (_sandbox, net, pacman) = behind("window-refresh-updates", |_| {});
    // A simulation's planner: nothing to refresh.
    let (mut sim, _script) = Bench::scripted();
    let quiet = Arc::new(FixtureNetwork::online(Arc::clone(&net)));
    sim.app.network = quiet.clone();
    go(&mut sim, Route::Updates);
    assert_eq!(quiet.reads(), 0);

    let (mut bench, network) = window_on(&pacman, &net);
    let (seen, _) = pacman.catalog_rows().unwrap();
    go(&mut bench, Route::Installed);
    assert_eq!(network.reads(), 0, "another page asks nothing");

    let changes = pacman.catalog_changes();
    let (sent, changed) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sent.send(changes.wait(seen));
    });
    go(&mut bench, Route::Updates);
    assert!(changed.recv_timeout(GUARD).expect("a new index").is_some());
    // The list and its signature (a 404).
    assert_eq!((network.reads(), net.calls()), (1, 2));
    let pending = crate::ui::updates::model::read(&*pacman, None, None, &CancelToken::new())
        .expect("the list is read");
    assert!(crate::ui::installed::shows_system_update(
        true,
        &updates::Listed::Read(Arc::new(pending))
    ));
}

/// A review's plan is made on refreshed lists: the mirror was asked when
/// pacman plans. Fails on a review that plans on the copy as it is.
#[test]
fn a_review_plans_on_refreshed_lists() {
    let (sent, asked) = mpsc::channel();
    let sent = Mutex::new(sent);
    let net_at_plan: Arc<std::sync::OnceLock<Arc<FixtureNet>>> = Arc::default();
    let look = {
        let net_at_plan = Arc::clone(&net_at_plan);
        move |_: &[std::ffi::OsString]| {
            let calls = net_at_plan.get().map(|net| net.calls());
            let _ = sent.lock().unwrap().send(calls);
        }
    };
    let (_sandbox, net, pacman) = behind("window-refresh-review", look);
    net_at_plan.set(Arc::clone(&net)).unwrap();
    let (mut bench, network) = window_on(&pacman, &net);
    bench.send(Message::Action(ActionMsg::Review(
        Intent::Install(vec![name("tool")]),
        Origin::System,
    )));
    assert!(bench.app.reviews.is_open());
    let calls = asked.recv_timeout(GUARD).expect("pacman planned");
    assert_eq!(
        calls,
        Some(2),
        "the mirror was asked first: the list and its signature"
    );
    assert_eq!(network.reads(), 1);
}
