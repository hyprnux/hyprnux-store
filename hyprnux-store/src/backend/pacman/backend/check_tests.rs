//! Tests of the update check ([`PacmanBackend::check_once`]) and of the list
//! it gives, on sandboxed systems: the databases are built in memory, and the
//! only process, `pacman-conf`, is answered by a fixture runner that counts
//! its runs. Nothing reads the real system or the network.

use std::sync::Arc;

use super::*;
use crate::backend::pacman::conf::PACMAN_CONF_DUMP as CONF_DUMP;
use crate::process::{ExitKind, FixtureAnswer, FixtureExec};
use crate::test_support::{conf_dump, pacman_sandbox, PacmanSandbox, TestPkg};

fn offered(name: &str, version: &str) -> TestPkg {
    TestPkg::sync(name, version, "A public test package")
}

fn installed(name: &str, version: &str) -> TestPkg {
    TestPkg::local(name, version, "A public test package", Some("0"))
}

/// The dump of `repos`, each `Usage = All`, in this order.
fn dump(repos: &[&str]) -> String {
    let each: Vec<(&str, &[&str])> = repos.iter().map(|repo| (*repo, &["All"][..])).collect();
    conf_dump(&each)
}

/// `dump` with these lines first in `[options]`.
fn with_options(dump: String, options: &str) -> String {
    dump.replacen("[options]\n", &format!("[options]\n{options}"), 1)
}

/// A runner that answers the dump, and counts what it was asked to run.
fn counting(answer: FixtureAnswer) -> (Arc<FixtureExec>, Exec) {
    let fixture = FixtureExec::new()
        .answering(CONF_DUMP, answer)
        .into_shared();
    let exec = Exec::Fixture(Arc::clone(&fixture));
    (fixture, exec)
}

fn printing(dump: String) -> FixtureAnswer {
    FixtureAnswer::Output {
        status: ExitKind::Code(0),
        stdout: dump.into_bytes(),
        stderr: Vec::new(),
    }
}

fn backend(sandbox: &PacmanSandbox, exec: Exec) -> Arc<PacmanBackend> {
    probe(sandbox.root.clone(), Ok(sandbox.runtime()), exec).expect("pacman is detected")
}

fn run(backend: &PacmanBackend) -> CheckOutcome {
    #[cfg(feature = "net")]
    let outcome = backend.check_once(None, &CancelToken::new(), None);
    #[cfg(not(feature = "net"))]
    let outcome = backend.check_once();
    outcome.expect("the check ran")
}

fn done(outcome: CheckOutcome) -> UpdateCheck {
    match outcome {
        CheckOutcome::Done(check) => *check,
        other => panic!("expected a finished check, got {other:?}"),
    }
}

/// `name from -> to`, by name.
fn listed(check: &UpdateCheck) -> Vec<String> {
    check
        .updates
        .as_ref()
        .expect("the order is known")
        .iter()
        .map(|update| format!("{} {} -> {}", update.name, update.from, update.to))
        .collect()
}

/// The check of `sandbox` with `dump` as `pacman-conf`'s output.
fn check_with(sandbox: &PacmanSandbox, dump: String) -> UpdateCheck {
    let (_, exec) = counting(printing(dump));
    done(run(&backend(sandbox, exec)))
}

#[test]
fn a_newer_version_is_listed_and_an_equal_or_older_one_is_not() {
    let sandbox = pacman_sandbox(
        "check-versions",
        &[
            (
                "core",
                &[
                    offered("newer", "1.1-1"),
                    offered("release", "2-2"),
                    offered("epoch", "1:0.9-1"),
                    offered("same", "2-1"),
                    offered("older", "2-1"),
                    offered("not-installed", "1-1"),
                ],
            ),
            ("extra", &[offered("later-repo", "3-1")]),
        ],
        &[
            installed("newer", "1.0-1"),
            installed("release", "2-1"),
            installed("epoch", "1.0-1"),
            installed("same", "2-1"),
            installed("older", "3-1"),
            installed("later-repo", "2-1"),
            // No repository lists it.
            installed("mine", "1-1"),
        ],
    );
    let check = check_with(&sandbox, dump(&["core", "extra"]));
    assert_eq!(
        listed(&check),
        [
            "epoch 1.0-1 -> 1:0.9-1",
            "later-repo 2-1 -> 3-1",
            "newer 1.0-1 -> 1.1-1",
            "release 2-1 -> 2-2",
        ]
    );
    let update = &check.updates.as_ref().unwrap()[0];
    assert_eq!(update.source, SourceId::Pacman);
    assert!(check.complete);
    assert_eq!(check.copy.order_error, None);
}

#[test]
fn the_first_repository_of_the_order_decides_not_a_newer_one_behind_it() {
    // The edition holds back what `hyprnux-pro` has not promoted: it is
    // listed first and offers the older version, `extra` the newer.
    let sandbox = pacman_sandbox(
        "check-gating",
        &[
            (
                "hyprnux-pro",
                &[
                    offered("gated", "1.0-1"),
                    offered("behind", "0.9-1"),
                    offered("promoted", "1.1-1"),
                ],
            ),
            (
                "extra",
                &[
                    offered("gated", "1.1-1"),
                    offered("behind", "1.2-1"),
                    offered("promoted", "1.1-1"),
                ],
            ),
        ],
        &[
            installed("gated", "1.0-1"),
            installed("behind", "1.0-1"),
            installed("promoted", "1.0-1"),
        ],
    );
    let check = check_with(&sandbox, dump(&["hyprnux-pro", "extra"]));
    assert_eq!(listed(&check), ["promoted 1.0-1 -> 1.1-1"]);
    // The other way round, `extra` is first and the newer versions count.
    let check = check_with(&sandbox, dump(&["extra", "hyprnux-pro"]));
    assert_eq!(
        listed(&check),
        [
            "behind 1.0-1 -> 1.2-1",
            "gated 1.0-1 -> 1.1-1",
            "promoted 1.0-1 -> 1.1-1"
        ]
    );
}

#[test]
fn a_first_repository_that_does_not_serve_upgrades_lists_nothing_it_holds() {
    // A documented false negative: the first repository of the order has
    // `Install` but not `Upgrade`, so the package has no origin to update
    // from and is left out, never guessed in.
    let sandbox = pacman_sandbox(
        "check-usage",
        &[
            ("shadow", &[offered("tool", "1.3-1")]),
            ("core", &[offered("tool", "1.1-1"), offered("other", "2-1")]),
        ],
        &[installed("tool", "1.0-1"), installed("other", "1-1")],
    );
    let usages = conf_dump(&[("shadow", &["Install"]), ("core", &["All"])]);
    assert_eq!(listed(&check_with(&sandbox, usages)), ["other 1-1 -> 2-1"]);
    // With `core` first, it is the origin and its newer version counts.
    let all = dump(&["core", "shadow"]);
    assert_eq!(
        listed(&check_with(&sandbox, all)),
        ["other 1-1 -> 2-1", "tool 1.0-1 -> 1.1-1"]
    );
}

fn ignoring_sandbox() -> PacmanSandbox {
    pacman_sandbox(
        "check-ignore",
        &[(
            "core",
            &[
                offered("zqxtool", "1.1-1"),
                offered("zqxlib", "1.1-1"),
                offered("plain", "1.1-1"),
                offered("kdeapp", "1.1-1").with_groups(&["kde-applications"]),
                offered("editor", "1.1-1").with_groups(&["editors", "tools"]),
                offered("odd", "1.1-1").with_groups(&["not a group"]),
            ],
        )],
        &[
            installed("zqxtool", "1.0-1"),
            installed("zqxlib", "1.0-1"),
            installed("plain", "1.0-1"),
            installed("kdeapp", "1.0-1"),
            installed("editor", "1.0-1"),
            installed("odd", "1.0-1"),
        ],
    )
}

fn names(check: &UpdateCheck) -> Vec<String> {
    check
        .updates
        .as_ref()
        .unwrap()
        .iter()
        .map(|update| update.name.to_string())
        .collect()
}

#[test]
fn ignore_pkg_and_ignore_group_hold_an_update_back() {
    let sandbox = ignoring_sandbox();
    let core = || dump(&["core"]);
    // Nothing ignored: everything is listed.
    assert_eq!(
        names(&check_with(&sandbox, core())),
        ["editor", "kdeapp", "odd", "plain", "zqxlib", "zqxtool"]
    );
    // By exact name, and by glob (two entries on a line, the key twice).
    let by_name = with_options(core(), "IgnorePkg = zqxtool\n");
    assert_eq!(
        names(&check_with(&sandbox, by_name)),
        ["editor", "kdeapp", "odd", "plain", "zqxlib"]
    );
    let by_glob = with_options(core(), "IgnorePkg = other zqx*\nIgnorePkg = ed?tor\n");
    assert_eq!(
        names(&check_with(&sandbox, by_glob)),
        ["kdeapp", "odd", "plain"]
    );
    // By group, of the sync entry; one whose groups could not be read is not
    // known to be outside the group, so it is not offered either.
    let by_group = with_options(core(), "IgnoreGroup = kde-*\n");
    assert_eq!(
        names(&check_with(&sandbox, by_group)),
        ["editor", "plain", "zqxlib", "zqxtool"]
    );
    // Without a group pattern the unreadable groups cost nothing.
    let pkg_only = with_options(core(), "IgnorePkg = plain\n");
    assert!(names(&check_with(&sandbox, pkg_only)).contains(&"odd".to_string()));
    // Libalpm's reading of the list: the last entry that matches decides,
    // and `!` is an exception.
    let exception = with_options(core(), "IgnorePkg = zqx* !zqxlib\n");
    assert_eq!(
        names(&check_with(&sandbox, exception)),
        ["editor", "kdeapp", "odd", "plain", "zqxlib"]
    );
    let overruled = with_options(core(), "IgnorePkg = !zqxlib\nIgnorePkg = zqx*\n");
    assert_eq!(
        names(&check_with(&sandbox, overruled)),
        ["editor", "kdeapp", "odd", "plain"]
    );
    let group_exception = with_options(core(), "IgnoreGroup = e* !editors\n");
    assert!(names(&check_with(&sandbox, group_exception)).contains(&"editor".to_string()));
    // Both together.
    let both = with_options(core(), "IgnorePkg = zqx*\nIgnoreGroup = [e]ditors\n");
    assert_eq!(names(&check_with(&sandbox, both)), ["kdeapp", "plain"]);
}

#[test]
fn an_ignore_pkg_from_an_included_file_is_honoured() {
    // The store never reads `pacman.conf` or what it includes: the dump of
    // `pacman-conf` is the only source, and the fixture feeds what that
    // program prints once it has followed the `Include` (the lines of the
    // included file sit in `[options]` like any other).
    let sandbox = ignoring_sandbox();
    sandbox.write_conf("[options]\nInclude = /etc/pacman.d/ignored.conf\n");
    std::fs::write(
        sandbox.root.pacman_d_dir().join("ignored.conf"),
        "[options]\nIgnorePkg = zqxtool\n",
    )
    .unwrap();
    let resolved = with_options(dump(&["core"]), "IgnorePkg = zqxtool\n");
    let check = check_with(&sandbox, resolved);
    assert!(!names(&check).contains(&"zqxtool".to_string()));
    assert!(names(&check).contains(&"zqxlib".to_string()));

    // And the other way: the files say `plain` is ignored, the dump does
    // not, so it is listed. A hand-read of the files would have held it back.
    sandbox.write_conf("[options]\nIgnorePkg = plain\nIgnoreGroup = kde-applications\n");
    let check = check_with(&sandbox, dump(&["core"]));
    assert!(names(&check).contains(&"plain".to_string()));
    assert!(names(&check).contains(&"kdeapp".to_string()));
}

#[test]
fn a_held_lock_is_busy_and_nothing_runs() {
    let sandbox = pacman_sandbox(
        "check-busy",
        &[("core", &[offered("tool", "2-1")])],
        &[installed("tool", "1-1")],
    );
    let (runner, exec) = counting(printing(dump(&["core"])));
    let backend = backend(&sandbox, exec);
    std::fs::write(sandbox.root.pacman_lock(), b"").unwrap();
    assert!(matches!(run(&backend), CheckOutcome::Busy));
    // Not even `pacman-conf`: the check stopped before it read anything.
    assert_eq!(runner.runs(), 0);
    // The lock gone, the same backend checks.
    std::fs::remove_file(sandbox.root.pacman_lock()).unwrap();
    assert_eq!(listed(&done(run(&backend))), ["tool 1-1 -> 2-1"]);
    assert_eq!(runner.runs(), 1);
}

#[test]
fn one_pacman_conf_run_serves_a_whole_check() {
    let sandbox = pacman_sandbox(
        "check-one-run",
        &[("core", &[offered("tool", "2-1")])],
        &[installed("tool", "1-1")],
    );
    let (runner, exec) = counting(printing(dump(&["core"])));
    let backend = backend(&sandbox, exec);
    // The copy, the refresh's order and the index's: one run each check.
    assert_eq!(listed(&done(run(&backend))), ["tool 1-1 -> 2-1"]);
    assert_eq!(runner.runs(), 1);
    assert_eq!(listed(&done(run(&backend))), ["tool 1-1 -> 2-1"]);
    assert_eq!(runner.runs(), 2);
    // No watcher, no index shared with the app: only the check built one.
    assert!(backend.cell().current().is_none());
    assert!(backend
        .watcher
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_none());
    assert!(backend
        .pending
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some());
}

#[test]
fn an_unknown_order_gives_no_list_and_says_why() {
    let sandbox = pacman_sandbox(
        "check-no-order",
        &[("core", &[offered("tool", "2-1")])],
        &[installed("tool", "1-1")],
    );
    let failing = FixtureAnswer::Output {
        status: ExitKind::Code(1),
        stdout: Vec::new(),
        stderr: b"error: cannot open pacman.conf\n".to_vec(),
    };
    let (runner, exec) = counting(failing);
    let check = done(run(&backend(&sandbox, exec)));
    // Not an empty list, which would read as "nothing to update".
    assert!(check.updates.is_none());
    assert!(!check.complete);
    assert_eq!(check.copy.order_error, Some("failed"));
    assert_eq!(runner.runs(), 1);
}

#[test]
fn a_repository_that_cannot_be_read_makes_the_list_incomplete() {
    let sandbox = pacman_sandbox(
        "check-incomplete",
        &[
            ("core", &[offered("tool", "2-1")]),
            ("extra", &[offered("app", "2-1")]),
        ],
        &[installed("tool", "1-1"), installed("app", "1-1")],
    );
    // `core` is listed first and its database is damaged: what it would
    // offer is unknown, so nothing behind it is claimed first either.
    std::fs::write(sandbox.root.pacman_sync_dir().join("core.db"), b"not gzip").unwrap();
    let check = check_with(&sandbox, dump(&["core", "extra"]));
    assert!(!check.complete);
    assert!(check.updates.as_ref().unwrap().is_empty());
}

/// The list the Updates screen reads ([`Updater::check_updates`]): with
/// `[core-testing]` between `core` and `extra` and no database for it,
/// what `extra` offers first is unknown, so the list is refused, never an
/// empty one that reads as "up to date". With its database, the update is
/// there.
#[test]
fn the_screen_s_list_is_refused_while_a_repository_of_the_order_is_unread() {
    use crate::backend::traits::Updater;

    let order = || dump(&["core", "core-testing", "extra"]);
    let repos: [(&str, &[TestPkg]); 2] = [("core", &[]), ("extra", &[offered("zqxapp", "2-1")])];
    let local = [installed("zqxapp", "1-1")];
    let unread = pacman_sandbox("check-screen-unread", &repos, &local);
    let (_, exec) = counting(printing(order()));
    let pacman = backend(&unread, exec);
    assert!(matches!(
        pacman.check_updates(&CancelToken::new()),
        Err(BackendError::Refused(_))
    ));
    assert!(pacman.foreign().is_none());

    let read = pacman_sandbox("check-screen-read", &repos, &local);
    read.replace_db("core-testing", &[]);
    let (_, exec) = counting(printing(order()));
    let listed: Vec<String> = backend(&read, exec)
        .check_updates(&CancelToken::new())
        .unwrap()
        .iter()
        .map(|update| update.name.to_string())
        .collect();
    assert_eq!(listed, ["zqxapp"]);
}

#[cfg(feature = "net")]
mod with_net {
    use std::time::{Duration, SystemTime};

    use super::*;
    use crate::net::fixture::{FixtureNet, Reply};
    use crate::net::request::CallKind;
    use crate::net::validators::HttpDate;
    use crate::net::Net;
    use crate::test_support::sync_db_bytes;

    #[test]
    fn the_refreshed_copy_is_what_the_list_is_read_from_with_one_run() {
        let sandbox = pacman_sandbox(
            "check-refreshed",
            &[("extra", &[offered("tool", "1-1")])],
            &[installed("tool", "1-1")],
        );
        // The system's list is two hours old, the mirror's an hour.
        let sync = sandbox.root.pacman_sync_dir().join("extra.db");
        let two_hours_ago = SystemTime::now() - Duration::from_secs(2 * 3600);
        let file = std::fs::File::options().write(true).open(&sync).unwrap();
        file.set_modified(two_hours_ago).unwrap();
        let since = HttpDate::from_system_time(two_hours_ago)
            .unwrap()
            .to_header();
        let later = HttpDate::from_system_time(SystemTime::now() - Duration::from_secs(3600))
            .unwrap()
            .to_header();
        let net = Arc::new(
            FixtureNet::new()
                .resolve("mirror.example.org", &["93.184.215.14"])
                .reply_when(
                    CallKind::MirrorDb,
                    "https://mirror.example.org/extra/os/x86_64/extra.db",
                    None,
                    Some(&since),
                    Reply::ok(&sync_db_bytes(&[offered("tool", "2-1")]))
                        .header("last-modified", &later),
                )
                .reply(
                    CallKind::MirrorSig,
                    "https://mirror.example.org/extra/os/x86_64/extra.db.sig",
                    Reply::status(404),
                ),
        );
        let (runner, exec) = counting(printing(dump(&["extra"])));
        let backend = backend(&sandbox, exec);
        let net_ref = Net::Fixture(Arc::clone(&net));

        // Without the network the system's databases are what there is.
        let local = done(backend.check_once(None, &CancelToken::new(), None).unwrap());
        assert!(listed(&local).is_empty());
        assert_eq!(net.calls(), 0);
        assert!(local.copy.refresh.is_none());

        // With it, the refresh and the index read the same copy.
        let check = done(
            backend
                .check_once(Some(&net_ref), &CancelToken::new(), None)
                .unwrap(),
        );
        assert_eq!(listed(&check), ["tool 1-1 -> 2-1"]);
        // The list and its signature (a 404: optional for a database).
        assert_eq!(net.calls(), 2);
        assert!(check.copy.refresh.is_some());
        assert_eq!(runner.runs(), 2);
    }
}
