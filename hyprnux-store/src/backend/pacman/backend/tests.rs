//! Tests of the pacman backend: detection, the pairing of root and runner,
//! and the reads served through the `Backend` and `LocalCatalog` traits. The
//! only process is `pacman-conf`, answered by a fixture runner.

use std::fs;
use std::time::Duration;

use super::*;
use crate::backend::pacman::conf::PACMAN_CONF_DUMP as CONF_DUMP;
use crate::backend::traits::{Listing, UpdateScope, Updater};
use crate::backend::types::{InstallReason, Origin};
use crate::helper::protocol::Action;
use crate::process::{ExecError, ExitKind, FixtureAnswer, FixtureExec};
use crate::test_support::{conf_dump, conf_dump_all, pacman_sandbox, PacmanSandbox, TestPkg};

#[cfg(feature = "net")]
mod refresh;

const GUARD: Duration = Duration::from_secs(20);

fn pkg(name: &str, version: &str) -> TestPkg {
    TestPkg::sync(name, version, "A public test package")
}

fn sandbox() -> PacmanSandbox {
    pacman_sandbox(
        "pacman-backend",
        &[
            ("core", &[pkg("glibc", "2.40-1")]),
            ("extra", &[pkg("vlc", "3.0-1"), pkg("tools", "1.0-1")]),
            ("hyprnux-core", &[pkg("hyprnux-shell", "0.1.0-1")]),
        ],
        &[
            TestPkg::local("vlc", "3.0-1", "A player", None),
            TestPkg::local("glibc", "2.40-1", "The C library", Some("1")),
            TestPkg::local("hyprnux-shell", "0.1.0-1", "The shell", Some("0")),
            TestPkg::local("mine", "9-1", "Built by hand", Some("0")),
        ],
    )
}

fn order() -> Exec {
    conf_dump_all(&["core", "extra", "hyprnux-core"])
}

fn detect_in(sandbox: &PacmanSandbox, exec: Exec) -> Detection {
    detect(sandbox.root.clone(), Ok(sandbox.runtime()), exec)
}

fn present(sandbox: &PacmanSandbox, exec: Exec) -> Arc<dyn Backend> {
    match detect_in(sandbox, exec) {
        Detection::Present(backend) => backend,
        other => panic!("expected a present backend, got {other:?}"),
    }
}

#[test]
fn detection_names_what_is_missing() {
    // Everything there.
    let sandbox = sandbox();
    assert!(matches!(
        detect_in(&sandbox, order()),
        Detection::Present(_)
    ));

    // No pacman: not on this system.
    let no_pacman = sandbox_without_program();
    match detect_in(&no_pacman, order()) {
        Detection::Absent(info) => assert_eq!(info.how_to_add, HowToAdd::NotOnThisSystem),
        other => panic!("{other:?}"),
    }

    // pacman-conf missing.
    let missing = FixtureExec::new()
        .answering(
            CONF_DUMP,
            FixtureAnswer::Error(ExecError::Missing(Program::PacmanConf)),
        )
        .into_exec();
    assert!(matches!(
        detect_in(&sandbox, missing),
        Detection::Broken(Missing::Program(path)) if path == "/usr/bin/pacman-conf"
    ));

    // No installed-package database.
    fs::remove_dir_all(sandbox.root.pacman_local_dir()).unwrap();
    assert!(matches!(
        detect_in(&sandbox, order()),
        Detection::Broken(Missing::Path(path)) if path == sandbox.root.pacman_local_dir()
    ));

    // No usable runtime folder.
    let healthy = pacman_sandbox("pacman-backend-runtime", &[], &[]);
    assert!(matches!(
        detect(healthy.root.clone(), Err(RuntimeDirError::Unset), order()),
        Detection::Broken(Missing::RuntimeDir)
    ));
}

fn sandbox_without_program() -> PacmanSandbox {
    let sandbox = pacman_sandbox("pacman-backend-none", &[], &[]);
    fs::remove_file(sandbox.root.pacman_program()).unwrap();
    sandbox
}

#[test]
fn a_root_and_a_runner_go_together_or_not_at_all() {
    // The real system is read with the real runner only; a sandbox with a
    // fixture or a refusing runner only.
    assert!(pairing_allowed(true, ExecKind::Real));
    assert!(!pairing_allowed(true, ExecKind::Fixture));
    assert!(!pairing_allowed(true, ExecKind::Refuse));
    assert!(!pairing_allowed(false, ExecKind::Real));
    assert!(pairing_allowed(false, ExecKind::Fixture));
    assert!(pairing_allowed(false, ExecKind::Refuse));
    assert!(!pairing_allowed(true, ExecKind::StandIn));
    assert!(pairing_allowed(false, ExecKind::StandIn));
}

#[test]
fn the_catalog_is_served_through_the_traits() {
    let sandbox = sandbox();
    let backend = present(&sandbox, order());
    assert_eq!(backend.source(), SourceId::Pacman);
    let catalog = backend.require_local_catalog().unwrap();

    let found = catalog.search(&SearchQuery::new("vlc").unwrap()).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name.as_str(), "vlc");
    assert_eq!(found[0].origin, Origin::Repo("extra".parse().unwrap()));

    let info = catalog
        .info(&"vlc".parse().unwrap())
        .unwrap()
        .expect("vlc is known");
    assert_eq!(info.download_bytes, Some(1003));
    assert!(catalog
        .info(&"nothing-here".parse().unwrap())
        .unwrap()
        .is_none());
}

#[test]
fn installed_packages_carry_their_reason_and_origin_repo() {
    let sandbox = sandbox();
    let backend = present(&sandbox, order());
    let installed = backend.installed().unwrap();
    let by_name = |name: &str| {
        installed
            .iter()
            .find(|package| package.name.as_str() == name)
            .unwrap_or_else(|| panic!("{name} is installed"))
    };
    assert_eq!(by_name("vlc").reason, InstallReason::Explicit);
    assert_eq!(by_name("glibc").reason, InstallReason::Dependency);
    assert_eq!(
        by_name("hyprnux-shell").origin,
        Origin::Repo("hyprnux-core".parse().unwrap())
    );
    assert_eq!(by_name("mine").origin, Origin::Local);
    assert!(installed
        .iter()
        .all(|package| package.source == SourceId::Pacman));
}

#[test]
fn the_first_repo_in_pacman_conf_order_qualifies_the_target() {
    // Two repos, one package, two versions: `zeta` is first in the order,
    // so it is the one named, though `alpha` sorts first.
    let sandbox = pacman_sandbox(
        "pacman-backend-order",
        &[
            ("core", &[]),
            ("zeta", &[pkg("shared", "2.0-1")]),
            ("alpha", &[pkg("shared", "1.0-1")]),
        ],
        &[],
    );
    let concrete = PacmanBackend::new(
        sandbox.root.clone(),
        sandbox.runtime(),
        conf_dump_all(&["zeta", "alpha", "core"]),
    );
    let qualified = concrete.install_target(&"shared".parse().unwrap()).unwrap();
    assert_eq!(qualified.target.to_arg(), "zeta/shared");
    assert!(qualified.unpinned.is_none());
}

#[test]
fn an_order_that_cannot_be_read_leaves_targets_bare_and_says_why() {
    let sandbox = sandbox();
    let failing = FixtureExec::new()
        .answering(
            CONF_DUMP,
            FixtureAnswer::Output {
                status: ExitKind::Code(1),
                stdout: Vec::new(),
                stderr: b"error: config file is broken\n".to_vec(),
            },
        )
        .into_exec();
    let concrete = PacmanBackend::new(sandbox.root.clone(), sandbox.runtime(), failing);
    let qualified = concrete.install_target(&"vlc".parse().unwrap()).unwrap();
    assert_eq!(qualified.target.to_arg(), "vlc");
    assert!(matches!(qualified.unpinned, Some(UnpinnedReason::Order(_))));
    let status = concrete.status().unwrap();
    assert!(status.order.is_err());
    // What is installed is still listed, and nothing claims a repository.
    let installed = concrete.installed().unwrap();
    assert!(installed
        .iter()
        .all(|package| !matches!(package.origin, Origin::Repo(_) | Origin::Local)));
}

#[test]
fn a_database_replaced_under_pacmans_lock_unpins_targets_until_the_rebuild() {
    // `hyprnux-pro` is listed before `extra` and holds vlc back: it has no
    // vlc yet, so extra's is the first at the first build.
    let sandbox = pacman_sandbox(
        "pacman-backend-lock",
        &[
            ("hyprnux-pro", &[pkg("other", "1-1")]),
            ("extra", &[pkg("vlc", "3.0.23-1")]),
        ],
        &[],
    );
    let concrete = PacmanBackend::new(
        sandbox.root.clone(),
        sandbox.runtime(),
        conf_dump_all(&["hyprnux-pro", "extra"]),
    );
    let vlc: PackageName = "vlc".parse().unwrap();
    let before = concrete.install_target(&vlc).unwrap();
    assert_eq!(before.target.to_arg(), "extra/vlc");
    // A plan is stamped with what the target came from, which is what the
    // files are now.
    assert_eq!(before.fingerprint, concrete.fingerprint().unwrap());

    // `pacman -Syu` takes its lock, renames a new hyprnux-pro.db into place
    // (vlc, held back at 3.0.20) and waits at its prompt.
    let lock = sandbox.root.pacman_lock();
    let seen = concrete.cell().deferred();
    fs::write(&lock, b"").unwrap();
    concrete
        .cell()
        .wait_deferred_beyond(seen, GUARD)
        .expect("the lock was noticed");
    let seen = concrete.cell().deferred();
    sandbox.replace_db(
        "hyprnux-pro",
        &[pkg("vlc", "3.0.20-1"), pkg("other", "1-1")],
    );
    concrete
        .cell()
        .wait_deferred_beyond(seen, GUARD)
        .expect("the change was put off");

    // The index is still the old one, and not marked behind...
    let query = SearchQuery::new("vlc").unwrap();
    assert!(!concrete.cell().current().unwrap().is_stale());
    assert_eq!(concrete.search(&query).unwrap()[0].version, "3.0.23-1");
    // ...yet nothing is qualified from it: extra/vlc would install what the
    // edition holds back.
    let held = concrete.install_target(&vlc).unwrap();
    assert_eq!(held.target, InstallTarget::ByName(vlc.clone()));
    assert_eq!(held.unpinned, Some(UnpinnedReason::StaleIndex));
    // And a plan made from it is refused once it is confirmed: the files are
    // not the ones it was stamped with.
    assert_ne!(held.fingerprint, concrete.fingerprint().unwrap());

    // The lock goes away: the rebuild runs and the right repository is first.
    let generation = concrete.cell().generation();
    fs::remove_file(&lock).unwrap();
    concrete
        .cell()
        .wait_beyond(generation, GUARD)
        .expect("the rebuild ran once the lock was gone");
    let after = concrete.install_target(&vlc).unwrap();
    assert_eq!(after.target.to_arg(), "hyprnux-pro/vlc");
    assert!(after.unpinned.is_none());
    assert_eq!(after.fingerprint, concrete.fingerprint().unwrap());
    assert_eq!(concrete.search(&query).unwrap()[0].version, "3.0.20-1");
}

#[test]
fn advanced_status_says_which_lock_the_rebuild_is_waiting_for() {
    let sandbox = sandbox();
    let concrete = PacmanBackend::new(sandbox.root.clone(), sandbox.runtime(), order());
    assert_eq!(concrete.status().unwrap().lock, None);

    let lock = sandbox.root.pacman_lock();
    let seen = concrete.cell().deferred();
    fs::write(&lock, b"").unwrap();
    concrete
        .cell()
        .wait_deferred_beyond(seen, GUARD)
        .expect("the lock was noticed");
    let held = concrete.status().unwrap().lock.expect("the lock is shown");
    let i18n = crate::i18n::I18n::builtin_for("en");
    let now = std::time::SystemTime::now();
    assert!(!held.text(&i18n, now).contains("db.lck"));
    // The store only tells: the lock is never touched.
    assert!(lock.exists());

    let generation = concrete.cell().generation();
    fs::remove_file(&lock).unwrap();
    concrete
        .cell()
        .wait_beyond(generation, GUARD)
        .expect("the rebuild ran once the lock was gone");
    assert_eq!(concrete.status().unwrap().lock, None);
}

#[test]
fn a_plan_stamped_with_a_target_s_fingerprint_is_refused_after_a_change() {
    let sandbox = sandbox();
    let concrete = PacmanBackend::new(sandbox.root.clone(), sandbox.runtime(), order());
    let qualified = concrete.install_target(&"vlc".parse().unwrap()).unwrap();
    assert_eq!(qualified.target.to_arg(), "extra/vlc");
    assert_eq!(qualified.fingerprint, concrete.fingerprint().unwrap());
    // Whatever changes the files, in the window before or after the rebuild.
    sandbox.replace_db("extra", &[pkg("vlc", "3.0-2")]);
    assert_ne!(qualified.fingerprint, concrete.fingerprint().unwrap());
}

#[test]
fn an_order_that_became_readable_is_picked_up_by_one_rebuild() {
    let sandbox = sandbox();
    let failing = FixtureExec::new()
        .answering(
            CONF_DUMP,
            FixtureAnswer::Error(ExecError::TimedOut(Program::PacmanConf)),
        )
        .into_shared();
    let concrete = PacmanBackend::new(
        sandbox.root.clone(),
        sandbox.runtime(),
        Exec::Fixture(Arc::clone(&failing)),
    );
    let vlc: PackageName = "vlc".parse().unwrap();
    let first = concrete.install_target(&vlc).unwrap();
    assert!(matches!(first.unpinned, Some(UnpinnedReason::Order(_))));
    assert!(concrete.status().unwrap().order.is_err());

    // pacman-conf answers again. No watched file changed, yet the next
    // reader that sees it triggers one rebuild: no timer, nothing waited on
    // but the cell.
    let answer = FixtureAnswer::Output {
        status: ExitKind::Code(0),
        stdout: conf_dump(&[
            ("core", &["All"]),
            ("extra", &["All"]),
            ("hyprnux-core", &["All"]),
        ])
        .into_bytes(),
        stderr: Vec::new(),
    };
    failing.set_answer(CONF_DUMP, answer);
    let seen = concrete.cell().generation();
    concrete.fingerprint().unwrap();
    concrete
        .cell()
        .wait_beyond(seen, GUARD)
        .expect("a rebuild was asked for");
    assert!(concrete.status().unwrap().order.is_ok());
    let after = concrete.install_target(&vlc).unwrap();
    assert_eq!(after.target.to_arg(), "extra/vlc");
    assert!(after.unpinned.is_none());
}

/// The updates are read from the files as they are now; behind while a
/// rebuild is to come (the lock puts it off); stuck when `pacman-conf`
/// fails, which nothing reads again by itself.
#[test]
fn the_listing_says_whether_a_rebuild_is_to_come() {
    let sandbox = sandbox();
    let exec = FixtureExec::new()
        .answering(CONF_DUMP, conf_answer())
        .into_shared();
    let concrete = PacmanBackend::new(
        sandbox.root.clone(),
        sandbox.runtime(),
        Exec::Fixture(Arc::clone(&exec)),
    );
    assert_eq!(concrete.listing(), Listing::Current);

    exec.set_answer(
        CONF_DUMP,
        FixtureAnswer::Error(ExecError::TimedOut(Program::PacmanConf)),
    );
    assert_eq!(concrete.listing(), Listing::Stuck);
    exec.set_answer(CONF_DUMP, conf_answer());
    assert_eq!(concrete.listing(), Listing::Current);

    let lock = sandbox.root.pacman_lock();
    let seen = concrete.cell().deferred();
    fs::write(&lock, b"").unwrap();
    concrete
        .cell()
        .wait_deferred_beyond(seen, GUARD)
        .expect("the lock was noticed");
    let seen = concrete.cell().deferred();
    sandbox.replace_db("extra", &[pkg("vlc", "3.0-2")]);
    concrete
        .cell()
        .wait_deferred_beyond(seen, GUARD)
        .expect("the change was put off");
    assert_eq!(concrete.listing(), Listing::Behind);

    let generation = concrete.cell().generation();
    fs::remove_file(&lock).unwrap();
    concrete
        .cell()
        .wait_beyond(generation, GUARD)
        .expect("the rebuild ran once the lock was gone");
    assert_eq!(concrete.listing(), Listing::Current);
}

/// `pacman-conf`'s dump of the sandbox's repositories.
fn conf_answer() -> FixtureAnswer {
    FixtureAnswer::Output {
        status: ExitKind::Code(0),
        stdout: conf_dump(&[
            ("core", &["All"]),
            ("extra", &["All"]),
            ("hyprnux-core", &["All"]),
        ])
        .into_bytes(),
        stderr: Vec::new(),
    }
}

#[test]
fn a_replaced_database_shows_in_the_next_search() {
    let sandbox = sandbox();
    let concrete = PacmanBackend::new(sandbox.root.clone(), sandbox.runtime(), order());
    let query = SearchQuery::new("newcomer").unwrap();
    assert!(concrete.search(&query).unwrap().is_empty());
    let seen = concrete.cell().generation();
    sandbox.replace_db("extra", &[pkg("vlc", "3.0-1"), pkg("newcomer", "1-1")]);
    concrete
        .cell()
        .wait_beyond(seen, GUARD)
        .expect("the change was followed");
    assert_eq!(concrete.search(&query).unwrap().len(), 1);
}

#[test]
fn the_fingerprint_follows_the_files_and_the_order() {
    let sandbox = sandbox();
    let concrete = PacmanBackend::new(sandbox.root.clone(), sandbox.runtime(), order());
    let first = concrete.fingerprint().unwrap();
    assert_eq!(first, concrete.fingerprint().unwrap());

    sandbox.replace_db("extra", &[pkg("vlc", "3.0-2")]);
    let after_db = concrete.fingerprint().unwrap();
    assert_ne!(first, after_db);

    sandbox.install(&TestPkg::local("extra-one", "1-1", "New", None));
    let after_install = concrete.fingerprint().unwrap();
    assert_ne!(after_db, after_install);

    let reordered = PacmanBackend::new(
        sandbox.root.clone(),
        sandbox.runtime(),
        conf_dump_all(&["extra", "core", "hyprnux-core"]),
    );
    assert_ne!(after_install, reordered.fingerprint().unwrap());
}

#[test]
fn nothing_starts_before_the_catalog_is_asked_for() {
    let sandbox = sandbox();
    let concrete = PacmanBackend::new(sandbox.root.clone(), sandbox.runtime(), order());
    assert_eq!(concrete.cell().generation(), 0);
    assert!(concrete.watcher.lock().unwrap().is_none());
    concrete.installed().unwrap();
    assert!(concrete.watcher.lock().unwrap().is_some());
    // Asking again starts nothing more.
    concrete.installed().unwrap();
}

#[test]
fn catalog_rows_follow_each_rebuild_and_the_wait_ends_with_the_backend() {
    let sandbox = sandbox();
    let concrete = PacmanBackend::new(sandbox.root.clone(), sandbox.runtime(), order());
    let (seen, rows) = concrete.catalog_rows().unwrap();
    assert!(seen >= 1);
    let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
    assert!(names.contains(&"vlc") && names.contains(&"mine"));
    assert!(!names.contains(&"newcomer"));

    // An untimed wait, watched from here so a broken one fails instead of
    // hanging the run.
    let concrete = Arc::new(concrete);
    let changes = concrete.catalog_changes();
    let (sent, got) = std::sync::mpsc::channel();
    let waiting = Arc::clone(&concrete);
    let waiter = std::thread::spawn(move || {
        let _ = sent.send(waiting.wait_catalog_change(seen));
    });
    sandbox.replace_db("extra", &[pkg("vlc", "3.0-1"), pkg("newcomer", "1-1")]);
    let next = got.recv_timeout(GUARD).expect("the change woke the wait");
    let next = next.expect("still followed");
    assert!(next > seen);
    waiter.join().unwrap();
    let (now, rows) = concrete.catalog_rows().unwrap();
    assert!(now >= next);
    assert!(rows.iter().any(|row| row.name.as_str() == "newcomer"));

    // The wait does not keep the backend alive; once it is gone, nothing
    // more comes and the wait says so.
    drop(concrete);
    let (sent, got) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sent.send(changes.wait(u64::MAX - 1));
    });
    assert_eq!(got.recv_timeout(GUARD).expect("the wait ended"), None);
}

// Planning an install: pacman's `-Sup` on the private copy, answered by a
// fixture with the recorded runs of `tests/fixtures/pacman/questions/real/`.

/// The packages of the recorded `clean` plan of `extra/tree`, the pending
/// updates of the recording machine included.
fn planning_sandbox(label: &str) -> PacmanSandbox {
    pacman_sandbox(
        label,
        &[
            (
                "core",
                &[
                    pkg("tzdata", "2026e-1"),
                    pkg("glibc", "2.44+r50+g1848099f063e-1"),
                    pkg("openssl", "3.6.5-1"),
                    pkg("pam", "1.7.3-1"),
                    pkg("coreutils", "9.12-2"),
                    pkg("pcre2", "10.49-1"),
                ],
            ),
            ("extra", &[pkg("tree", "2.3.2-1"), pkg("vlc", "3.0-1")]),
            ("vendor", &[pkg("vendor-tool", "1.0-1")]),
        ],
        &[
            TestPkg::local("tzdata", "2026d-1", "Time zones", Some("1")),
            TestPkg::local("glibc", "2.43+r1-1", "The C library", Some("1")),
            TestPkg::local("openssl", "3.6.4-1", "TLS", Some("1")),
            TestPkg::local("pam", "1.7.2-1", "Logins", Some("1")),
            TestPkg::local("coreutils", "9.12-1", "Core tools", Some("1")),
            TestPkg::local("pcre2", "10.48-1", "Regular expressions", Some("1")),
        ],
    )
}

/// A recorded print-mode run: stdout, stderr, status.
fn recorded_print(case: &str) -> (Vec<u8>, Vec<u8>, i32) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/pacman/questions/real");
    let read = |ext: &str| fs::read(dir.join(format!("{case}.print.{ext}"))).unwrap();
    let status = String::from_utf8(read("status")).unwrap();
    (
        read("stdout.txt"),
        read("stderr.txt"),
        status.trim().parse().unwrap(),
    )
}

fn print_answer((stdout, stderr, status): (Vec<u8>, Vec<u8>, i32)) -> FixtureAnswer {
    FixtureAnswer::Output {
        status: ExitKind::Code(status),
        stdout,
        stderr,
    }
}

/// The copy the plan reads: `<runtime>/hyprnux-store/pacman`.
fn copy_path(sandbox: &PacmanSandbox) -> std::path::PathBuf {
    sandbox.scratch.path().join("run/hyprnux-store/pacman")
}

/// The `-Sup` argv of `targets` on the sandbox's copy, program first.
fn plan_argv(sandbox: &PacmanSandbox, targets: &[&str]) -> Vec<std::ffi::OsString> {
    let mut argv: Vec<std::ffi::OsString> = [
        "/usr/bin/pacman",
        "--dbpath",
        copy_path(sandbox).to_str().unwrap(),
        "--logfile",
        "/dev/null",
        "-Sup",
        "--needed",
        "--print-format",
        "%r/%n %v %s",
    ]
    .iter()
    .map(Into::into)
    .collect();
    if !targets.is_empty() {
        argv.push("--".into());
        argv.extend(targets.iter().map(Into::into));
    }
    argv
}

/// A runner with the `pacman-conf` dump of the sandbox's repositories and
/// `queries`' answers, and the backend on it.
fn planner(sandbox: &PacmanSandbox, fixture: FixtureExec) -> (Arc<FixtureExec>, PacmanBackend) {
    let fixture = fixture
        .answering(
            CONF_DUMP,
            FixtureAnswer::Output {
                status: ExitKind::Code(0),
                stdout: conf_dump(&[
                    ("core", &["All"]),
                    ("extra", &["All"]),
                    ("vendor", &["All"]),
                ])
                .into_bytes(),
                stderr: Vec::new(),
            },
        )
        .into_shared();
    let concrete = PacmanBackend::new(
        sandbox.root.clone(),
        sandbox.runtime(),
        Exec::Fixture(fixture.clone()),
    );
    (fixture, concrete)
}

fn names(list: &[&str]) -> Vec<PackageName> {
    list.iter().map(|name| name.parse().unwrap()).collect()
}

fn helper_run(plan: &Transaction) -> &HelperRun {
    match plan.steps() {
        [step] => match step.command() {
            StepCommand::PacmanHelper(run) => run,
            #[allow(unreachable_patterns)]
            other => panic!("not a helper run: {other:?}"),
        },
        other => panic!("expected one step, got {other:?}"),
    }
}

#[test]
fn pending_updates_make_the_install_a_syu() {
    let sandbox = planning_sandbox("plan-syu");
    let (fixture, concrete) = planner(
        &sandbox,
        FixtureExec::new().answering_query(
            plan_argv(&sandbox, &["extra/tree"]),
            print_answer(recorded_print("clean")),
        ),
    );
    let plan = concrete
        .plan_install(&names(&["tree"]), &CancelToken::new())
        .unwrap();
    assert_eq!(
        fixture.queries(),
        vec![plan_argv(&sandbox, &["extra/tree"])]
    );
    let upgrade = |name: &str, from: &str, to: &str, bytes: u64| PackageChange {
        name: name.parse().unwrap(),
        action: ChangeAction::Upgrade {
            from: from.to_string(),
            to: to.to_string(),
        },
        provides_for: None,
        download_bytes: Some(bytes),
        installed_bytes: None,
        origin: Some("core".parse().unwrap()),
    };
    // pacman's order, the target among the pending updates.
    assert_eq!(
        plan.changes(),
        [
            upgrade("tzdata", "2026d-1", "2026e-1", 312965),
            upgrade("glibc", "2.43+r1-1", "2.44+r50+g1848099f063e-1", 10879104),
            PackageChange {
                name: "tree".parse().unwrap(),
                action: ChangeAction::Add {
                    version: "2.3.2-1".to_string()
                },
                provides_for: None,
                download_bytes: Some(44562),
                installed_bytes: None,
                origin: Some("extra".parse().unwrap()),
            },
            upgrade("openssl", "3.6.4-1", "3.6.5-1", 5783344),
            upgrade("pam", "1.7.2-1", "1.7.3-1", 621467),
            upgrade("coreutils", "9.12-1", "9.12-2", 3075958),
            upgrade("pcre2", "10.48-1", "10.49-1", 1781740),
        ]
    );
    assert!(plan.replacements().is_empty());
    assert_eq!(plan.source(), SourceId::Pacman);
    assert_eq!(plan.fingerprint(), concrete.fingerprint().unwrap());
    // One root step: the `-Syu` a person could copy, run as the helper's
    // download then commit.
    let [step] = plan.steps() else {
        panic!("{:?}", plan.steps())
    };
    assert_eq!(
        step.display_for_reading(),
        "/usr/bin/pacman -Syu --needed -- extra/tree"
    );
    assert_eq!(
        step.details(),
        [
            "/usr/bin/pacman --dbpath '/run/hyprnux-store/<id>/db' -Syuw --needed --noconfirm \
             --ask 64 -- extra/tree",
            "/usr/bin/pacman --noprogressbar -Su --needed -- extra/tree",
        ]
    );
    // The outcome the helper must announce: the same plan, line by line.
    let expected = helper_run(&plan).expected();
    assert_eq!(expected.verb(), "install");
    assert_eq!(expected.targets(), ["extra/tree"]);
    assert_eq!(
        expected.commit_argv(),
        [[
            "/usr/bin/pacman",
            "--noprogressbar",
            "-Su",
            "--needed",
            "--",
            "extra/tree"
        ]]
    );
    let lines: Vec<(String, String, String, Action)> = expected
        .plan()
        .iter()
        .map(|line| {
            (
                line.repo.to_string(),
                line.name.to_string(),
                line.version.clone(),
                line.action,
            )
        })
        .collect();
    let line = |repo: &str, name: &str, version: &str, action| {
        (
            repo.to_string(),
            name.to_string(),
            version.to_string(),
            action,
        )
    };
    assert_eq!(
        lines,
        [
            line("core", "tzdata", "2026e-1", Action::Upgrade),
            line("core", "glibc", "2.44+r50+g1848099f063e-1", Action::Upgrade),
            line("extra", "tree", "2.3.2-1", Action::Install),
            line("core", "openssl", "3.6.5-1", Action::Upgrade),
            line("core", "pam", "1.7.3-1", Action::Upgrade),
            line("core", "coreutils", "9.12-2", Action::Upgrade),
            line("core", "pcre2", "10.49-1", Action::Upgrade),
        ]
    );
    assert!(expected
        .plan()
        .iter()
        .all(|line| line.third_party.is_none()));
    assert!(expected.replacements().is_empty() && expected.removals().is_empty());
}

#[test]
fn plan_carries_the_origin_repo() {
    let sandbox = planning_sandbox("plan-origin");
    // The vendor's repository is a third-party one.
    let dir = sandbox.root.base().join("etc/pacman.d/hyprnux-repos.d");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("vendor.conf"), "[vendor]\nServer = https://x\n").unwrap();
    let (_fixture, concrete) = planner(
        &sandbox,
        FixtureExec::new().answering_query(
            plan_argv(&sandbox, &["extra/tree", "vendor/vendor-tool"]),
            print_answer((
                b"extra/tree 2.3.2-1 44562\nvendor/vendor-tool 1.0-1 900\nextra/vlc 3.0-1 12\n"
                    .to_vec(),
                Vec::new(),
                0,
            )),
        ),
    );
    let plan = concrete
        .plan_install(&names(&["tree", "vendor-tool"]), &CancelToken::new())
        .unwrap();
    let origins: Vec<(String, String)> = plan
        .changes()
        .iter()
        .map(|change| {
            (
                change.name.to_string(),
                change.origin.as_ref().unwrap().to_string(),
            )
        })
        .collect();
    let pair = |name: &str, repo: &str| (name.to_string(), repo.to_string());
    assert_eq!(
        origins,
        [
            pair("tree", "extra"),
            pair("vendor-tool", "vendor"),
            pair("vlc", "extra")
        ]
    );
    // The outcome names the same repositories, the third-party one marked
    // as the helper marks it.
    let marks: Vec<(String, Option<String>)> = helper_run(&plan)
        .expected()
        .plan()
        .iter()
        .map(|line| {
            (
                line.repo.to_string(),
                line.third_party.as_ref().map(ToString::to_string),
            )
        })
        .collect();
    assert_eq!(
        marks,
        [
            ("extra".to_string(), None),
            ("vendor".to_string(), Some("vendor".to_string())),
            ("extra".to_string(), None),
        ]
    );
}

/// AUR building is an optional package the app never asks for: with the
/// store and its helper installed and `hyprnux-store-aurbuild` available
/// beside them, an install and the system update ask pacman for their own
/// targets only, and no change, line, target or commit of either plan
/// names it.
#[test]
fn a_plan_never_adds_aur_building() {
    let aurbuild = concat!("hyprnux-store-", "aurbuild");
    let sandbox = pacman_sandbox(
        "plan-no-aurbuild",
        &[
            ("core", &[pkg("glibc", "2.40-1")]),
            ("extra", &[pkg("tree", "2.3.2-1")]),
            (
                "hyprnux-core",
                &[
                    pkg("hyprnux-store", "0.1.0-2"),
                    pkg("hyprnux-store-helper", "0.1.0-2"),
                    pkg(aurbuild, "0.1.0-2"),
                ],
            ),
        ],
        &[
            TestPkg::local("glibc", "2.40-1", "The C library", Some("1")),
            TestPkg::local("hyprnux-store", "0.1.0-1", "The store", Some("0")),
            TestPkg::local("hyprnux-store-helper", "0.1.0-1", "Its helper", Some("1")),
        ],
    );
    // pacman's answer: the store and its helper's upgrades (pending), and
    // the install's own target.
    let pending = "hyprnux-core/hyprnux-store-helper 0.1.0-2 10\n\
                   hyprnux-core/hyprnux-store 0.1.0-2 20\n";
    let install = format!("{pending}extra/tree 2.3.2-1 30\n");
    let fixture = FixtureExec::new()
        .answering(
            CONF_DUMP,
            FixtureAnswer::Output {
                status: ExitKind::Code(0),
                stdout: conf_dump(&[
                    ("core", &["All"]),
                    ("extra", &["All"]),
                    ("hyprnux-core", &["All"]),
                ])
                .into_bytes(),
                stderr: Vec::new(),
            },
        )
        .answering_query(
            plan_argv(&sandbox, &["extra/tree"]),
            print_answer((install.into_bytes(), Vec::new(), 0)),
        )
        .answering_query(
            plan_argv(&sandbox, &[]),
            print_answer((pending.as_bytes().to_vec(), Vec::new(), 0)),
        )
        .into_shared();
    let concrete = PacmanBackend::new(
        sandbox.root.clone(),
        sandbox.runtime(),
        Exec::Fixture(fixture.clone()),
    );
    let installed = concrete
        .plan_install(&names(&["tree"]), &CancelToken::new())
        .unwrap();
    let updated = Updater::plan_update(&concrete, &UpdateScope::All, &CancelToken::new()).unwrap();
    assert_eq!(
        fixture.queries(),
        [
            plan_argv(&sandbox, &["extra/tree"]),
            plan_argv(&sandbox, &[])
        ]
    );
    assert_eq!(helper_run(&installed).expected().targets(), ["extra/tree"]);
    for plan in [&installed, &updated] {
        let changes: Vec<String> = plan.changes().iter().map(|c| c.name.to_string()).collect();
        assert!(
            changes.starts_with(&["hyprnux-store-helper".into(), "hyprnux-store".into()]),
            "{changes:?}"
        );
        let expected = helper_run(plan).expected();
        let named = changes
            .iter()
            .cloned()
            .chain(expected.plan().iter().map(|line| line.name.to_string()))
            .chain(expected.targets().iter().map(ToString::to_string))
            .chain(
                expected
                    .commit_argv()
                    .iter()
                    .flatten()
                    .map(ToString::to_string),
            )
            .chain(plan.steps().iter().map(|step| step.display_for_reading()));
        for name in named {
            assert!(!name.contains(aurbuild), "{name}");
        }
    }
}

#[test]
fn plan_query_runs_on_the_private_copy_only() {
    use rustix::fs::FlockOperation::{NonBlockingLockExclusive, NonBlockingLockShared};
    let sandbox = planning_sandbox("plan-copy");
    let copy = copy_path(&sandbox);
    let backend: Arc<std::sync::OnceLock<std::sync::Weak<PacmanBackend>>> = Arc::default();
    let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let look = {
        let backend = Arc::clone(&backend);
        let seen = Arc::clone(&seen);
        let copy = copy.clone();
        move |argv: &[std::ffi::OsString]| {
            // The copy as dbpath, and no other path of the system.
            assert_eq!(argv[1], "--dbpath");
            assert_eq!(std::path::Path::new(&argv[2]), copy);
            assert!(argv
                .iter()
                .all(|arg| !arg.to_str().unwrap().starts_with("/var/lib/pacman")));
            // While it runs: no writer can replace the copy (its `flock` is
            // held shared, readers still welcome), and no other caller of
            // the backend can prepare it again.
            assert!(!crate::flock::can_take(&copy, NonBlockingLockExclusive));
            assert!(crate::flock::can_take(&copy, NonBlockingLockShared));
            let backend = backend.get().unwrap().upgrade().unwrap();
            assert!(matches!(
                backend.copy_lock.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
            seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
    let concrete = Arc::new(concrete);
    backend.set(Arc::downgrade(&concrete)).unwrap();
    concrete
        .plan_install(&names(&["tree"]), &CancelToken::new())
        .unwrap();
    assert_eq!(seen.load(std::sync::atomic::Ordering::Relaxed), 1);
    // Both are let go once the plan is read.
    assert!(crate::flock::can_take(&copy, NonBlockingLockExclusive));
    assert!(concrete.copy_lock.try_lock().is_ok());
}

#[test]
fn plan_failure_fixtures_map() {
    use crate::backend::pacman::questions::{parse_plan_failure, Exit};
    for case in [
        "notfound",
        "notfound-in-repo",
        "notfound-repo",
        "unresolvable",
        "unresolvable-upgrade",
    ] {
        let sandbox = planning_sandbox(&format!("plan-failure-{case}"));
        let recorded = recorded_print(case);
        let want =
            parse_plan_failure(&recorded.0, &recorded.1, Exit::Code(recorded.2)).expect(case);
        let (_fixture, concrete) = planner(
            &sandbox,
            FixtureExec::new()
                .answering_query(plan_argv(&sandbox, &["extra/tree"]), print_answer(recorded)),
        );
        match concrete.plan_install(&names(&["tree"]), &CancelToken::new()) {
            Err(BackendError::PlanRefused(refusal)) => assert_eq!(*refusal, want, "{case}"),
            other => panic!("{case}: {other:?}"),
        }
    }
    // Killed by a signal: no code, refused as such.
    let sandbox = planning_sandbox("plan-failure-signal");
    let (_fixture, concrete) = planner(
        &sandbox,
        FixtureExec::new().answering_query(
            plan_argv(&sandbox, &["extra/tree"]),
            FixtureAnswer::Output {
                status: ExitKind::Signal(9),
                stdout: Vec::new(),
                stderr: Vec::new(),
            },
        ),
    );
    let want = parse_plan_failure(b"", b"", Exit::Signal).unwrap();
    match concrete.plan_install(&names(&["tree"]), &CancelToken::new()) {
        Err(BackendError::PlanRefused(refusal)) => assert_eq!(*refusal, want),
        other => panic!("{other:?}"),
    }
    // A success that is not a plan is refused whole, never half-read.
    let sandbox = planning_sandbox("plan-failure-bad");
    let (_fixture, concrete) = planner(
        &sandbox,
        FixtureExec::new().answering_query(
            plan_argv(&sandbox, &["extra/tree"]),
            print_answer((
                b"extra/tree 2.3.2-1 44562\nnot a line\n".to_vec(),
                Vec::new(),
                0,
            )),
        ),
    );
    assert!(matches!(
        concrete.plan_install(&names(&["tree"]), &CancelToken::new()),
        Err(BackendError::PlanRefused(_))
    ));
}

#[test]
fn a_plan_with_nothing_to_do_has_no_step() {
    let sandbox = planning_sandbox("plan-empty");
    let (_fixture, concrete) = planner(
        &sandbox,
        FixtureExec::new().answering_query(
            plan_argv(&sandbox, &["extra/tree"]),
            print_answer((Vec::new(), Vec::new(), 0)),
        ),
    );
    let plan = concrete
        .plan_install(&names(&["tree"]), &CancelToken::new())
        .unwrap();
    assert!(plan.changes().is_empty());
    assert!(plan.steps().is_empty());
}

#[test]
fn a_package_listed_twice_is_not_a_plan() {
    let sandbox = planning_sandbox("plan-twice");
    let (_fixture, concrete) = planner(
        &sandbox,
        FixtureExec::new().answering_query(
            plan_argv(&sandbox, &["extra/tree"]),
            print_answer((
                b"extra/tree 2.3.2-1 44562\ncore/tree 2.3.2-1 44562\n".to_vec(),
                Vec::new(),
                0,
            )),
        ),
    );
    assert!(matches!(
        concrete.plan_install(&names(&["tree"]), &CancelToken::new()),
        Err(BackendError::Malformed { why, .. }) if why == "tree is listed twice"
    ));
}

#[test]
fn targets_are_checked_before_pacman_runs() {
    let sandbox = planning_sandbox("plan-targets");
    let (fixture, concrete) = planner(&sandbox, FixtureExec::new());
    let cancel = CancelToken::new();
    assert!(matches!(
        concrete.plan_install(&[], &cancel),
        Err(BackendError::Refused(why)) if why == "no package to install"
    ));
    assert!(matches!(
        concrete.plan_install(&names(&["tree", "vlc", "tree"]), &cancel),
        Err(BackendError::Refused(why)) if why == "tree is named twice"
    ));
    // More than the helper takes: refused before the index is asked.
    let many: Vec<PackageName> = (0..=crate::helper::request::TARGETS_MAX)
        .map(|n| format!("nosuchapp{n}").parse().unwrap())
        .collect();
    assert!(matches!(
        concrete.plan_install(&many, &cancel),
        Err(BackendError::Refused(why)) if why == "65 packages at once, more than 64"
    ));
    // Exactly as many go on (here to the index, which knows none of them).
    assert!(matches!(
        concrete.plan_install(&many[1..], &cancel),
        Err(BackendError::NotFound(_))
    ));
    assert!(matches!(
        concrete.plan_install(&names(&["tree", "nosuchapp"]), &cancel),
        Err(BackendError::NotFound(name)) if name.as_str() == "nosuchapp"
    ));
    assert!(fixture.queries().is_empty());
}

#[test]
fn a_third_party_folder_that_cannot_be_read_refuses_before_pacman_runs() {
    let sandbox = planning_sandbox("plan-third-party");
    let etc = sandbox.root.base().join("etc/pacman.d");
    std::os::unix::fs::symlink(&etc, etc.join("hyprnux-repos.d")).unwrap();
    let (fixture, concrete) = planner(
        &sandbox,
        FixtureExec::new().answering_query(
            plan_argv(&sandbox, &["extra/tree"]),
            print_answer(recorded_print("clean")),
        ),
    );
    assert!(matches!(
        concrete.plan_install(&names(&["tree"]), &CancelToken::new()),
        Err(BackendError::Refused(why)) if why == "the third-party repositories cannot be read"
    ));
    assert!(fixture.queries().is_empty());
}

#[test]
fn a_cancelled_plan_stops_before_and_after_pacman() {
    let sandbox = planning_sandbox("plan-cancel");
    let cancel = CancelToken::new();
    let during = cancel.clone();
    let (fixture, concrete) = planner(
        &sandbox,
        FixtureExec::new()
            .answering_query(
                plan_argv(&sandbox, &["extra/tree"]),
                print_answer(recorded_print("clean")),
            )
            .on_query(move |_| during.cancel()),
    );
    // Cancelled while pacman ran: its plan is dropped.
    assert!(matches!(
        concrete.plan_install(&names(&["tree"]), &cancel),
        Err(BackendError::Cancelled)
    ));
    assert_eq!(fixture.queries().len(), 1);
    // Cancelled before: nothing runs.
    assert!(matches!(
        concrete.plan_install(&names(&["tree"]), &cancel),
        Err(BackendError::Cancelled)
    ));
    assert_eq!(fixture.queries().len(), 1);
}

#[test]
fn a_runner_with_no_answer_refuses_the_plan() {
    let sandbox = planning_sandbox("plan-refused");
    let (fixture, concrete) = planner(&sandbox, FixtureExec::new());
    assert!(matches!(
        concrete.plan_install(&names(&["tree"]), &CancelToken::new()),
        Err(BackendError::Refused(why)) if why.starts_with("pacman did not plan: ")
    ));
    assert_eq!(
        fixture.queries(),
        vec![plan_argv(&sandbox, &["extra/tree"])]
    );
}

#[test]
fn the_backend_offers_its_installer() {
    let sandbox = planning_sandbox("plan-offered");
    let (_fixture, concrete) = planner(&sandbox, FixtureExec::new());
    assert!(concrete.installer().is_some());
}
