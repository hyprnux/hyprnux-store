//! The window's refresh of the private copy
//! ([`PacmanBackend::refresh_copy`], [`DbRefresh`]): before a plan, at the
//! window's start and on the Updates page. The mirrors are a fixture
//! network and `pacman` a fixture runner: nothing reaches the real system
//! or the network.

use std::sync::mpsc;
use std::time::SystemTime;

use super::*;
use crate::backend::pacman::refresh::RepoOutcome;
use crate::net::error::FetchError;
use crate::net::fixture::{FixtureNet, Reply};
use crate::net::request::CallKind;
use crate::net::status::{Connectivity, Metered};
use crate::net::validators::HttpDate;
use crate::net::Net;
use crate::planner::action::Intent;
use crate::sources::updates::db_refresh::fixture::FixtureNetwork;
use crate::sources::updates::db_refresh::DbRefresh;
use crate::test_support::sync_db_bytes;
use crate::ui::review::planning;
use crate::ui::updates::Listed;

const ADDRESS: &str = "93.184.215.14";

fn mirror(repo: &str) -> String {
    format!("https://mirror.example.org/{repo}/os/x86_64/{repo}.db")
}

fn http_date(time: SystemTime) -> String {
    HttpDate::from_system_time(time).unwrap().to_header()
}

/// The system's lists of `repos` made two hours old: the date the copy
/// asks the mirrors about.
fn age(sandbox: &PacmanSandbox, repos: &[&str]) -> String {
    let two_hours_ago = SystemTime::now() - Duration::from_secs(2 * 3600);
    for repo in repos {
        let path = sandbox.root.pacman_sync_dir().join(format!("{repo}.db"));
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(two_hours_ago).unwrap();
    }
    http_date(two_hours_ago)
}

/// An hour ago: when the mirrors' newer lists were made.
fn an_hour_ago() -> String {
    http_date(SystemTime::now() - Duration::from_secs(3600))
}

/// The mirror of `conf_dump`, asked about lists as of `since`: `newer`
/// for these repositories, each with no signature (a 404, as Arch's lists:
/// `conf_dump`'s databases take an optional one), "not modified" for the
/// others of `repos`.
fn mirror_net(since: &str, repos: &[&str], newer: &[(&str, &[u8])]) -> Arc<FixtureNet> {
    let mut net = FixtureNet::new().resolve("mirror.example.org", &[ADDRESS]);
    for repo in repos {
        let reply = match newer.iter().find(|(name, _)| name == repo) {
            Some((_, bytes)) => Reply::ok(bytes).header("last-modified", &an_hour_ago()),
            None => Reply::status(304),
        };
        net = net.reply_when(CallKind::MirrorDb, &mirror(repo), None, Some(since), reply);
    }
    for (repo, _) in newer {
        let sig = format!("{}.sig", mirror(repo));
        net = net.reply(CallKind::MirrorSig, &sig, Reply::status(404));
    }
    Arc::new(net)
}

fn copied_db(sandbox: &PacmanSandbox, repo: &str) -> Vec<u8> {
    fs::read(copy_path(sandbox).join(format!("sync/{repo}.db"))).unwrap()
}

/// The next index the backend publishes after generation `seen`, waited
/// for on a thread of its own: the event, never a poll.
fn next_index(backend: &PacmanBackend, seen: u64) -> mpsc::Receiver<Option<u64>> {
    let changes = backend.catalog_changes();
    let (sent, got) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sent.send(changes.wait(seen));
    });
    got
}

fn waiting(backend: &PacmanBackend) -> Vec<String> {
    backend
        .check_updates(&CancelToken::new())
        .unwrap()
        .iter()
        .map(|update| format!("{} {} -> {}", update.name, update.from, update.to))
        .collect()
}

fn tool_sandbox(label: &str, repos: &[(&str, &[TestPkg])]) -> PacmanSandbox {
    pacman_sandbox(
        label,
        repos,
        &[TestPkg::local(
            "tool",
            "1-1",
            "A public test package",
            Some("0"),
        )],
    )
}

/// What pacman found when it planned: how many requests the mirrors had
/// had by then, and the copy's `extra.db`.
type AtPlan = (usize, Vec<u8>);

/// T2. A plan is made on lists refreshed first, on the plan's thread: the
/// mirrors are asked before pacman plans, and pacman reads the mirror's
/// newer list. Fails while the plan reads the copy as the last timer left
/// it.
#[test]
fn a_plan_is_made_on_the_lists_refreshed_first() {
    let sandbox = planning_sandbox("refresh-plan");
    let since = age(&sandbox, &["core", "extra", "vendor"]);
    let newer = sync_db_bytes(&[pkg("tree", "2.3.2-1"), pkg("vlc", "3.0-2")]);
    let net = mirror_net(&since, &["core", "extra", "vendor"], &[("extra", &newer)]);
    let at_plan: Arc<Mutex<Vec<AtPlan>>> = Arc::default();
    let look = {
        let (at_plan, net, extra) = (
            Arc::clone(&at_plan),
            Arc::clone(&net),
            copy_path(&sandbox).join("sync/extra.db"),
        );
        move |_: &[std::ffi::OsString]| {
            at_plan
                .lock()
                .unwrap()
                .push((net.calls(), fs::read(&extra).unwrap()));
        }
    };
    let (_fixture, concrete) = planner(
        &sandbox,
        FixtureExec::new()
            .answering_query(
                plan_argv(&sandbox, &["extra/tree"]),
                print_answer(recorded_print("clean")),
            )
            .on_query(look),
    );
    let pacman = Arc::new(concrete);
    let network = Arc::new(FixtureNetwork::online(Arc::clone(&net)));
    let reply = planning::spawn(
        Arc::clone(&pacman) as Arc<dyn Backend>,
        Intent::Install(names(&["tree"])),
        CancelToken::new(),
        Some(DbRefresh::new(Arc::clone(&pacman), network.clone(), false)),
    )
    .unwrap();
    let plan = iced_test::futures::futures::executor::block_on(reply).expect("an answer");
    assert!(plan.is_ok(), "{plan:?}");
    let at_plan = at_plan.lock().unwrap();
    assert_eq!(at_plan.len(), 1, "one plan query");
    assert_eq!(
        at_plan[0].0, 4,
        "the three lists and the new one's signature were asked before pacman"
    );
    assert!(at_plan[0].1 == newer, "pacman read the mirror's newer list");
    assert_eq!(network.reads(), 1, "NetworkManager read once");
    assert_eq!(copied_db(&sandbox, "extra"), newer);
}

/// T3. A window open on the store (its index followed) sees the refreshed
/// copy: the refresh asks the index to be built again, the new index is
/// published (the event the catalog builder waits on), and the system
/// update is offered. Fails while the open window's index follows the
/// system's files alone.
#[test]
fn an_open_window_follows_the_refreshed_copy() {
    let sandbox = tool_sandbox("refresh-live", &[("extra", &[pkg("tool", "1-1")])]);
    let since = age(&sandbox, &["extra"]);
    let newer = sync_db_bytes(&[pkg("tool", "2-1")]);
    let net = mirror_net(&since, &["extra"], &[("extra", &newer)]);
    let backend = probe(
        sandbox.root.clone(),
        Ok(sandbox.runtime()),
        conf_dump_all(&["extra"]),
    )
    .expect("pacman is detected");
    // The window: its catalog follows the index.
    let (seen, _) = backend.catalog_rows().unwrap();
    assert!(waiting(&backend).is_empty());
    let changed = next_index(&backend, seen);

    let refreshed = backend.refresh_copy(&Net::Fixture(Arc::clone(&net)), &CancelToken::new());
    let published = changed.recv_timeout(GUARD).expect("a new index");
    assert!(published.is_some_and(|now| now > seen));
    assert!(
        matches!(refreshed, CopyRefresh::Done { rebuild: true, .. }),
        "{refreshed:?}"
    );
    assert_eq!(waiting(&backend), ["tool 1-1 -> 2-1"]);
    // What the Updates page and Installées read from it.
    let pending =
        crate::ui::updates::model::read(&*backend, None, None, &CancelToken::new()).unwrap();
    assert!(pending.pacman_behind());
    assert!(crate::ui::installed::shows_system_update(
        true,
        &Listed::Read(Arc::new(pending))
    ));
}

/// T3, the timer's case: the daily check refreshed the copy while the
/// window was open (its index did not see it), then the window's refresh
/// finds the mirror unchanged. The index still follows the copy. Fails on
/// a refresh that rebuilds only when it replaced a list itself.
#[test]
fn an_open_window_follows_a_copy_the_timer_refreshed() {
    let sandbox = tool_sandbox("refresh-timer", &[("extra", &[pkg("tool", "1-1")])]);
    let since = age(&sandbox, &["extra"]);
    let newer = sync_db_bytes(&[pkg("tool", "2-1")]);
    let later = an_hour_ago();
    let net = Arc::new(
        FixtureNet::new()
            .resolve("mirror.example.org", &[ADDRESS])
            .reply_when(
                CallKind::MirrorDb,
                &mirror("extra"),
                None,
                Some(&since),
                Reply::ok(&newer).header("last-modified", &later),
            )
            .reply(
                CallKind::MirrorSig,
                &format!("{}.sig", mirror("extra")),
                Reply::status(404),
            )
            .reply_when(
                CallKind::MirrorDb,
                &mirror("extra"),
                None,
                Some(&later),
                Reply::status(304),
            ),
    );
    let net_ref = Net::Fixture(Arc::clone(&net));
    let open = |exec| {
        probe(sandbox.root.clone(), Ok(sandbox.runtime()), exec).expect("pacman is detected")
    };
    let window = open(conf_dump_all(&["extra"]));
    let timer = open(conf_dump_all(&["extra"]));
    let (seen, _) = window.catalog_rows().unwrap();

    // The timer's check refreshes the copy; the window's watcher follows
    // the system's files, which did not change.
    match timer.check_once(Some(&net_ref), &CancelToken::new(), None) {
        Ok(CheckOutcome::Done(check)) => assert_eq!(check.updates.unwrap().len(), 1),
        other => panic!("{other:?}"),
    }
    assert!(waiting(&window).is_empty(), "not seen yet");

    let changed = next_index(&window, seen);
    let refreshed = window.refresh_copy(&net_ref, &CancelToken::new());
    assert!(changed.recv_timeout(GUARD).expect("a new index").is_some());
    let CopyRefresh::Done {
        refresh: Some(report),
        rebuild: true,
    } = refreshed
    else {
        panic!("{refreshed:?}");
    };
    assert_eq!(report.repos[0].outcome, RepoOutcome::NotModified);
    assert_eq!(waiting(&window), ["tool 1-1 -> 2-1"]);
    // The timer's list and its signature (a 404), then the window's 304.
    assert_eq!(net.calls(), 3);
}

/// (a) The refresh asks the mirrors `pacman-conf` prints for this machine:
/// an edition's own repository and the gated snapshot its
/// `/etc/pacman.d/hyprnux-gated` names, as the timer does, and nothing
/// else.
#[test]
fn the_refresh_asks_the_mirrors_of_the_edition() {
    let sandbox = tool_sandbox(
        "refresh-edition",
        &[
            ("hyprnux-pro", &[pkg("hyprnux-edition-pro", "0.1.0-1")]),
            ("extra", &[pkg("tool", "1-1")]),
        ],
    );
    let since = age(&sandbox, &["hyprnux-pro", "extra"]);
    let edition = "https://repo.example.org/hyprnux-pro/os/x86_64";
    let gated = "https://gate.example.org/pro/2026-11-06/extra/os/x86_64";
    let dump = conf_dump(&[("hyprnux-pro", &["All"]), ("extra", &["All"])])
        .replace("https://mirror.example.org/hyprnux-pro/os/x86_64", edition)
        .replace("https://mirror.example.org/extra/os/x86_64", gated);
    let newer = sync_db_bytes(&[pkg("tool", "2-1")]);
    let net = Arc::new(
        FixtureNet::new()
            .resolve("repo.example.org", &[ADDRESS])
            .resolve("gate.example.org", &[ADDRESS])
            .reply_when(
                CallKind::MirrorDb,
                &format!("{edition}/hyprnux-pro.db"),
                None,
                Some(&since),
                Reply::status(304),
            )
            .reply_when(
                CallKind::MirrorDb,
                &format!("{gated}/extra.db"),
                None,
                Some(&since),
                Reply::ok(&newer).header("last-modified", &an_hour_ago()),
            )
            .reply(
                CallKind::MirrorSig,
                &format!("{gated}/extra.db.sig"),
                Reply::status(404),
            ),
    );
    let backend = probe(
        sandbox.root.clone(),
        Ok(sandbox.runtime()),
        crate::test_support::conf_dump_exec(dump),
    )
    .expect("pacman is detected");
    let refreshed = backend.refresh_copy(&Net::Fixture(Arc::clone(&net)), &CancelToken::new());
    assert!(
        matches!(
            refreshed,
            CopyRefresh::Done {
                refresh: Some(_),
                ..
            }
        ),
        "{refreshed:?}"
    );
    let asked: Vec<String> = net.seen().into_iter().map(|hop| hop.url).collect();
    assert_eq!(
        asked,
        [
            format!("{edition}/hyprnux-pro.db"),
            format!("{gated}/extra.db"),
            format!("{gated}/extra.db.sig")
        ]
    );
    assert_eq!(copied_db(&sandbox, "extra"), newer);
}

/// (b) Two refreshes asked while one runs are one round: the second waits
/// for the first and answers what it found. Fails on a second round on the
/// mirrors.
#[test]
fn a_refresh_asked_while_one_runs_joins_it() {
    let sandbox = tool_sandbox("refresh-once", &[("extra", &[pkg("tool", "1-1")])]);
    let since = age(&sandbox, &["extra"]);
    let newer = sync_db_bytes(&[pkg("tool", "2-1")]);
    let net = mirror_net(&since, &["extra"], &[("extra", &newer)]);
    let backend = probe(
        sandbox.root.clone(),
        Ok(sandbox.runtime()),
        conf_dump_all(&["extra"]),
    )
    .expect("pacman is detected");
    // The first round waits on the copy lock, held here.
    let held = backend.copy_lock.lock().unwrap();
    let ask = || {
        let (backend, net) = (Arc::clone(&backend), Net::Fixture(Arc::clone(&net)));
        std::thread::spawn(move || backend.refresh_copy(&net, &CancelToken::new()))
    };
    let first = ask();
    assert!(
        backend.refresh_gate.wait_until(|running, _| running, GUARD),
        "the first round runs"
    );
    let second = ask();
    assert!(
        backend
            .refresh_gate
            .wait_until(|_, joiners| joiners == 1, GUARD),
        "the second waits for it"
    );
    drop(held);
    let (first, second) = (first.join().unwrap(), second.join().unwrap());
    assert!(matches!(first, CopyRefresh::Done { .. }), "{first:?}");
    assert_eq!(first, second);
    assert_eq!(
        net.calls(),
        2,
        "one round on the mirrors: the list and its signature"
    );
}

/// (b) A cancel belongs to its caller: the round of a caller
/// whose cancel fires (a review closed) is not the answer of the one that
/// joined it, which runs its own round. Fails on a joiner that gets the
/// other's cancel.
#[test]
fn a_refresh_joined_is_not_cancelled_by_the_other_caller() {
    let sandbox = tool_sandbox("refresh-cancel", &[("extra", &[pkg("tool", "1-1")])]);
    let since = age(&sandbox, &["extra"]);
    let newer = sync_db_bytes(&[pkg("tool", "2-1")]);
    let net = mirror_net(&since, &["extra"], &[("extra", &newer)]);
    let backend = probe(
        sandbox.root.clone(),
        Ok(sandbox.runtime()),
        conf_dump_all(&["extra"]),
    )
    .expect("pacman is detected");
    // The first round waits on the copy lock, held here.
    let held = backend.copy_lock.lock().unwrap();
    let ask = |cancel: CancelToken| {
        let (backend, net) = (Arc::clone(&backend), Net::Fixture(Arc::clone(&net)));
        std::thread::spawn(move || backend.refresh_copy(&net, &cancel))
    };
    let closed = CancelToken::new();
    let first = ask(closed.clone());
    assert!(backend.refresh_gate.wait_until(|running, _| running, GUARD));
    let second = ask(CancelToken::new());
    assert!(backend
        .refresh_gate
        .wait_until(|_, joiners| joiners == 1, GUARD));
    closed.cancel();
    drop(held);
    let (first, second) = (first.join().unwrap(), second.join().unwrap());
    let stopped = |answer: &CopyRefresh| match answer {
        CopyRefresh::Done {
            refresh: Some(report),
            ..
        } => report.stopped.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(stopped(&first), Some(FetchError::Cancelled));
    assert_eq!(stopped(&second), None, "the joiner was not cancelled");
    assert_eq!(
        net.calls(),
        2,
        "the joiner's own round: the list and its signature"
    );
    assert_eq!(copied_db(&sandbox, "extra"), newer);
}

/// (b) A caller cancelled while it waits for another's round leaves at
/// once, woken by its cancel; the round goes on for the other. Fails on a
/// joiner held until the round ends.
#[test]
fn a_joiner_cancelled_while_it_waits_leaves() {
    let sandbox = tool_sandbox("refresh-leave", &[("extra", &[pkg("tool", "1-1")])]);
    let since = age(&sandbox, &["extra"]);
    let newer = sync_db_bytes(&[pkg("tool", "2-1")]);
    let net = mirror_net(&since, &["extra"], &[("extra", &newer)]);
    let backend = probe(
        sandbox.root.clone(),
        Ok(sandbox.runtime()),
        conf_dump_all(&["extra"]),
    )
    .expect("pacman is detected");
    let held = backend.copy_lock.lock().unwrap();
    let first = {
        let (backend, net) = (Arc::clone(&backend), Net::Fixture(Arc::clone(&net)));
        std::thread::spawn(move || backend.refresh_copy(&net, &CancelToken::new()))
    };
    assert!(backend.refresh_gate.wait_until(|running, _| running, GUARD));
    let closed = CancelToken::new();
    let (sent, left) = mpsc::channel();
    {
        let (backend, net, cancel) = (
            Arc::clone(&backend),
            Net::Fixture(Arc::clone(&net)),
            closed.clone(),
        );
        std::thread::spawn(move || {
            let _ = sent.send(backend.refresh_copy(&net, &cancel));
        });
    }
    assert!(backend
        .refresh_gate
        .wait_until(|_, joiners| joiners == 1, GUARD));
    closed.cancel();
    // The round still runs: the copy lock is held.
    let left = left
        .recv_timeout(GUARD)
        .expect("the cancelled joiner leaves before the round ends");
    assert_eq!(left, CopyRefresh::Cancelled);
    drop(held);
    assert!(matches!(first.join().unwrap(), CopyRefresh::Done { .. }));
    // One round: the list and its signature.
    assert_eq!(net.calls(), 2);
}

/// (c) Offline, behind a captive portal, or on a metered link the settings
/// keep the check off: no request, and the plan is made on the copy as it
/// is, with no error. A metered link the settings allow is used.
#[test]
fn a_plan_offline_is_made_on_the_copy_as_it_is() {
    let sandbox = planning_sandbox("refresh-offline");
    let since = age(&sandbox, &["core", "extra", "vendor"]);
    let net = mirror_net(&since, &["core", "extra", "vendor"], &[]);
    let (_fixture, concrete) = planner(
        &sandbox,
        FixtureExec::new().answering_query(
            plan_argv(&sandbox, &["extra/tree"]),
            print_answer(recorded_print("clean")),
        ),
    );
    let pacman = Arc::new(concrete);
    let network = |connectivity, metered| {
        Arc::new(FixtureNetwork::with(
            connectivity,
            metered,
            Arc::clone(&net),
        ))
    };
    for (network, on_metered) in [
        (network(Connectivity::None, Metered::No), true),
        (network(Connectivity::Portal, Metered::No), true),
        (network(Connectivity::Full, Metered::Yes), false),
    ] {
        let refresh = DbRefresh::new(Arc::clone(&pacman), network.clone(), on_metered);
        assert_eq!(refresh.run(&CancelToken::new()), None);
        let reply = planning::spawn(
            Arc::clone(&pacman) as Arc<dyn Backend>,
            Intent::Install(names(&["tree"])),
            CancelToken::new(),
            Some(refresh),
        )
        .unwrap();
        let plan = iced_test::futures::futures::executor::block_on(reply).expect("an answer");
        assert!(plan.is_ok(), "{plan:?}");
        assert_eq!(network.reads(), 2);
    }
    assert_eq!(net.calls(), 0, "no request");
    let allowed = DbRefresh::new(
        Arc::clone(&pacman),
        network(Connectivity::Full, Metered::Yes),
        true,
    );
    assert!(matches!(
        allowed.run(&CancelToken::new()),
        Some(CopyRefresh::Done { .. })
    ));
    assert_eq!(net.calls(), 3);
}

/// pacman at work (`db.lck`): nothing is fetched, the copy stays.
#[test]
fn a_refresh_while_pacman_works_fetches_nothing() {
    let sandbox = tool_sandbox("refresh-busy", &[("extra", &[pkg("tool", "1-1")])]);
    let since = age(&sandbox, &["extra"]);
    let net = mirror_net(&since, &["extra"], &[]);
    let backend = probe(
        sandbox.root.clone(),
        Ok(sandbox.runtime()),
        conf_dump_all(&["extra"]),
    )
    .expect("pacman is detected");
    fs::write(sandbox.root.pacman_lock(), b"").unwrap();
    assert_eq!(
        backend.refresh_copy(&Net::Fixture(Arc::clone(&net)), &CancelToken::new()),
        CopyRefresh::Busy
    );
    assert_eq!(net.calls(), 0);
}

/// The window's refresh fetches a list the system never
/// synced, as the daily check does, with no `If-Modified-Since`; the next
/// round finds it in the copy and asks as of its date. Fails while such a
/// repository is passed over.
#[test]
fn the_window_refresh_fetches_a_list_the_system_never_synced() {
    let sandbox = tool_sandbox("refresh-fetch-missing", &[("extra", &[pkg("tool", "1-1")])]);
    let since = age(&sandbox, &["extra"]);
    let made = an_hour_ago();
    let multilib = sync_db_bytes(&[pkg("tool", "2-1")]);
    let net = Arc::new(
        FixtureNet::new()
            .resolve("mirror.example.org", &[ADDRESS])
            .reply_when(
                CallKind::MirrorDb,
                &mirror("extra"),
                None,
                Some(&since),
                Reply::status(304),
            )
            .reply(
                CallKind::MirrorDb,
                &mirror("multilib"),
                Reply::ok(&multilib).header("last-modified", &made),
            )
            .reply(
                CallKind::MirrorSig,
                &format!("{}.sig", mirror("multilib")),
                Reply::status(404),
            )
            .reply_when(
                CallKind::MirrorDb,
                &mirror("multilib"),
                None,
                Some(&made),
                Reply::status(304),
            ),
    );
    let backend = probe(
        sandbox.root.clone(),
        Ok(sandbox.runtime()),
        conf_dump_all(&["extra", "multilib"]),
    )
    .expect("pacman is detected");
    let outcomes = |refreshed: CopyRefresh| match refreshed {
        CopyRefresh::Done {
            refresh: Some(report),
            ..
        } => report
            .repos
            .into_iter()
            .map(|repo| (repo.repo.to_string(), repo.outcome))
            .collect::<Vec<_>>(),
        other => panic!("a round, got {other:?}"),
    };
    let first = backend.refresh_copy(&Net::Fixture(Arc::clone(&net)), &CancelToken::new());
    assert_eq!(
        outcomes(first),
        [
            ("extra".to_string(), RepoOutcome::NotModified),
            (
                "multilib".to_string(),
                RepoOutcome::Fetched { signed: false }
            ),
        ]
    );
    assert_eq!(copied_db(&sandbox, "multilib"), multilib);
    assert!(!sandbox.root.pacman_sync_dir().join("multilib.db").exists());
    let again = backend.refresh_copy(&Net::Fixture(Arc::clone(&net)), &CancelToken::new());
    assert_eq!(
        outcomes(again),
        [
            ("extra".to_string(), RepoOutcome::NotModified),
            ("multilib".to_string(), RepoOutcome::NotModified),
        ]
    );
    assert_eq!(net.calls(), 5);
}
