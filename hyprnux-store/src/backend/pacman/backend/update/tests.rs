//! The system update's plan: pacman's `-Sup` with no target on the private
//! copy, answered by a fixture, read whole, held to the protected list, and
//! carried to the helper's `update` entry point.

use std::ffi::OsString;

use super::*;
use crate::backend::pacman::conf::PACMAN_CONF_DUMP;
use crate::backend::pacman::helper_run::HelperStep;
use crate::backend::traits::{Capabilities, Installer, Remover};
use crate::helper::protocol::{PlanRemoval, PlanReplacement, Route};
use crate::helper::transaction::argv_strings;
use crate::process::{FixtureAnswer, FixtureExec};
use crate::test_support::{conf_dump, pacman_sandbox, PacmanSandbox, TestPkg};

/// The `%ISIZE%` of the new vlc, where [`TestPkg::sync`] would write the
/// installed one's.
const NEW_VLC_SIZE: u64 = 20_000;

fn sandbox(label: &str) -> PacmanSandbox {
    let pkg = |name, version| TestPkg::sync(name, version, "A public test package");
    let vlc = pkg("vlc", "3.0.21-9");
    let vlc = TestPkg {
        desc: vlc
            .desc
            .replace("%ISIZE%\n10030\n", &format!("%ISIZE%\n{NEW_VLC_SIZE}\n")),
        ..vlc
    };
    pacman_sandbox(
        label,
        &[
            ("core", &[pkg("glibc", "2.41-1")]),
            ("extra", &[vlc, pkg("libplacebo", "7.349-1")]),
            ("vendor", &[pkg("vendor-tool", "1.0-1")]),
        ],
        &[
            TestPkg::local("vlc", "3.0.21-8", "A player", None),
            TestPkg::local("glibc", "2.40-1", "The C library", Some("1")),
        ],
    )
}

/// `pacman --dbpath <copy> --logfile /dev/null -Sup --needed --print-format
/// '%r/%n %v %s'` on the sandbox's copy: no target, no `--`.
fn update_argv(sandbox: &PacmanSandbox) -> Vec<OsString> {
    let copy = sandbox.scratch.path().join("run/hyprnux-store/pacman");
    [
        "/usr/bin/pacman",
        "--dbpath",
        copy.to_str().unwrap(),
        "--logfile",
        "/dev/null",
        "-Sup",
        "--needed",
        "--print-format",
        "%r/%n %v %s",
    ]
    .iter()
    .map(Into::into)
    .collect()
}

fn answer(stdout: &str, stderr: &str, status: i32) -> FixtureAnswer {
    FixtureAnswer::Output {
        status: ExitKind::Code(status),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

/// The backend on `sandbox`, its `pacman-conf` and the update's `-Sup`
/// answered.
fn planner(sandbox: &PacmanSandbox, sup: FixtureAnswer) -> (Arc<FixtureExec>, PacmanBackend) {
    planner_listing(sandbox, &["core", "extra", "vendor"], sup)
}

/// [`planner`] with `pacman-conf` listing `repos`, in this order, each
/// `Usage = All`.
fn planner_listing(
    sandbox: &PacmanSandbox,
    repos: &[&str],
    sup: FixtureAnswer,
) -> (Arc<FixtureExec>, PacmanBackend) {
    let each: Vec<(&str, &[&str])> = repos.iter().map(|repo| (*repo, &["All"][..])).collect();
    let fixture = FixtureExec::new()
        .answering(PACMAN_CONF_DUMP, answer(&conf_dump(&each), "", 0))
        .answering_query(update_argv(sandbox), sup)
        .into_shared();
    let backend = PacmanBackend::new(
        sandbox.root.clone(),
        sandbox.runtime(),
        Exec::Fixture(fixture.clone()),
    );
    (fixture, backend)
}

fn helper_run(plan: &Transaction) -> &HelperRun {
    match plan.steps() {
        [step] => step.helper_run().expect("a helper run"),
        other => panic!("expected one step, got {other:?}"),
    }
}

/// pacman's plan of the update as the recorded `-Sup` prints it: two
/// upgrades and a new dependency.
const PLAN: &str =
    "core/glibc 2.41-1 1005\nextra/vlc 3.0.21-9 1003\nextra/libplacebo 7.349-1 1010\n";

fn update(planner: &PacmanBackend) -> Result<Transaction, BackendError> {
    Updater::plan_update(planner, &UpdateScope::All, &CancelToken::new())
}

#[test]
fn the_update_is_pacmans_sup_on_the_private_copy() {
    let sandbox = sandbox("update-plan");
    let (fixture, backend) = planner(&sandbox, answer(PLAN, "", 0));
    let plan = update(&backend).unwrap();
    assert_eq!(fixture.queries(), [update_argv(&sandbox)]);
    let change = |name: &str, repo: &str, action: ChangeAction, bytes: u64| PackageChange {
        name: name.parse().unwrap(),
        action,
        provides_for: None,
        download_bytes: Some(bytes),
        installed_bytes: None,
        origin: Some(repo.parse().unwrap()),
    };
    let upgrade = |from: &str, to: &str| ChangeAction::Upgrade {
        from: from.into(),
        to: to.into(),
    };
    assert_eq!(
        plan.changes(),
        [
            change("glibc", "core", upgrade("2.40-1", "2.41-1"), 1005),
            change("vlc", "extra", upgrade("3.0.21-8", "3.0.21-9"), 1003),
            change(
                "libplacebo",
                "extra",
                ChangeAction::Add {
                    version: "7.349-1".into()
                },
                1010
            ),
        ]
    );
    assert_eq!(plan.download_bytes(), Some(1005 + 1003 + 1010));
    // glibc the same size, vlc larger, libplacebo new.
    let libplacebo = (1000 + "libplacebo".len() as i64) * 10;
    assert_eq!(
        plan.installed_delta(),
        Some(NEW_VLC_SIZE as i64 - 10030 + libplacebo)
    );
    assert_eq!(plan.fingerprint(), backend.fingerprint().unwrap());
    let run = helper_run(&plan);
    assert_eq!(run.family(), Family::Update);
    let expected = run.expected();
    assert_eq!(expected.verb(), "sysupgrade");
    assert!(expected.targets().is_empty());
    assert_eq!(expected.plan().len(), 3);
    assert_eq!(
        expected.commit_argv(),
        [argv_strings(&SyncInstall::system_update().commit_step())]
    );
    assert_eq!(
        plan.steps()[0].display_for_reading(),
        "/usr/bin/pacman -Syu --needed"
    );
}

#[test]
fn an_up_to_date_system_has_nothing_to_do() {
    let sandbox = sandbox("update-nothing");
    let (_, backend) = planner(&sandbox, answer("", "", 0));
    let plan = update(&backend).unwrap();
    assert!(plan.is_empty());
    assert!(plan.changes().is_empty());
    assert_eq!(plan.installed_delta(), Some(0));
}

/// A repository `pacman-conf` lists and the copy has no database for (the
/// system never synced it): pacman's `-Sup` passes over it, and printing
/// nothing is then not "up to date" but lists to fetch. The plan is the
/// helper's update with no line, the one any update runs: its `-Syuw`
/// fetches every list, and the outcome it then announces is compared with
/// this empty one. Fails if the empty plan stays a plan with no step.
#[test]
fn nothing_planned_with_a_database_missing_fetches_the_lists() {
    let sandbox = sandbox("update-missing-db");
    let (fixture, backend) = planner_listing(
        &sandbox,
        &["core", "extra", "vendor", "multilib"],
        answer("", "", 0),
    );
    let plan = update(&backend).unwrap();
    assert_eq!(fixture.queries(), [update_argv(&sandbox)]);
    assert!(plan.changes().is_empty());
    assert!(!plan.is_empty());
    let run = helper_run(&plan);
    assert_eq!(run.family(), Family::Update);
    let expected = run.expected();
    assert_eq!(expected.verb(), "sysupgrade");
    assert!(expected.targets().is_empty());
    assert!(expected.plan().is_empty());
    assert!(expected.replacements().is_empty());
    assert!(expected.removals().is_empty());
    assert_eq!(
        expected.commit_argv(),
        [argv_strings(&SyncInstall::system_update().commit_step())]
    );
    assert_eq!(
        plan.steps()[0].display_for_reading(),
        "/usr/bin/pacman -Syu --needed"
    );
}

/// With a database missing, a plan that has lines is planned as before:
/// the helper's own `-Syuw` reads every repository.
#[test]
fn a_plan_with_lines_goes_on_with_a_database_missing() {
    let sandbox = sandbox("update-missing-db-lines");
    let (fixture, backend) = planner_listing(
        &sandbox,
        &["core", "extra", "vendor", "multilib"],
        answer(PLAN, "", 0),
    );
    let plan = update(&backend).unwrap();
    assert_eq!(fixture.queries(), [update_argv(&sandbox)]);
    let names: Vec<&str> = plan.changes().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["glibc", "vlc", "libplacebo"]);
    assert_eq!(helper_run(&plan).family(), Family::Update);
}

/// A fresh install has no sync folder at all: the copy is made empty,
/// every repository of the order lacks its database, and pacman's empty
/// plan is the helper's update with no line, which fetches them all;
/// never shown as nothing to do.
#[test]
fn a_system_that_never_synced_fetches_every_list() {
    let sandbox = sandbox("update-never-synced");
    std::fs::remove_dir_all(sandbox.root.pacman_sync_dir()).unwrap();
    let (fixture, backend) = planner(&sandbox, answer("", "", 0));
    let plan = update(&backend).unwrap();
    assert_eq!(fixture.queries(), [update_argv(&sandbox)]);
    assert!(plan.changes().is_empty());
    let run = helper_run(&plan);
    assert_eq!(run.family(), Family::Update);
    assert!(run.expected().plan().is_empty());
}

/// The copy complete after
/// the refresh fetched every list while the system's own are still
/// missing, a system update is still the helper's own sync, `-Syuw`, then
/// `-Su`, before anything is installed: a copy that looks complete is no
/// shortcut.
#[test]
fn a_complete_copy_over_a_never_synced_system_still_goes_through_the_helpers_sync() {
    let sandbox = sandbox("update-copy-complete");
    // The copy holds every list of the order (what the refresh fetches),
    // then the system's lists go: they are the copy's alone.
    RuntimeDbCopy::prepare(&sandbox.runtime(), &sandbox.root).unwrap();
    std::fs::remove_dir_all(sandbox.root.pacman_sync_dir()).unwrap();
    let (fixture, backend) = planner(&sandbox, answer(PLAN, "", 0));
    let plan = update(&backend).unwrap();
    assert_eq!(fixture.queries(), [update_argv(&sandbox)]);
    let copy = sandbox.scratch.path().join("run/hyprnux-store/pacman/sync");
    for db in ["core.db", "extra.db", "vendor.db"] {
        assert!(copy.join(db).is_file(), "{db} is in the copy");
    }
    assert!(!sandbox.root.pacman_sync_dir().exists());
    assert_eq!(plan.changes().len(), 3);

    let run = helper_run(&plan);
    assert_eq!(run.family(), Family::Update);
    let steps = run.steps();
    let lines: Vec<String> = steps.iter().map(HelperStep::display_for_reading).collect();
    match steps.as_slice() {
        [HelperStep::Download(_, None), HelperStep::Commit(_)] => {}
        other => panic!("expected the sync then the commit, got {other:?}"),
    }
    assert!(lines[0].contains(" -Syuw "), "{}", lines[0]);
    assert_eq!(
        steps[1].argv().unwrap(),
        SyncInstall::system_update().commit_step()
    );
    assert!(lines[1].contains(" -Su "), "{}", lines[1]);
}

/// What the helper's sync finds once the lists are fetched is another plan:
/// an outcome with a line no longer matches the reviewed update with no
/// line, so the client cancels before its `confirm`, and the line comes
/// back adopted as a new plan for the person to review. The same outcome
/// with no line matches: nothing to install, the run goes on.
#[test]
fn what_the_sync_finds_once_the_lists_are_fetched_is_a_new_plan_to_review() {
    let sandbox = sandbox("update-missing-db-found");
    let (_, backend) = planner_listing(
        &sandbox,
        &["core", "extra", "vendor", "multilib"],
        answer("", "", 0),
    );
    let reviewed = update(&backend).unwrap();
    let expected = helper_run(&reviewed).expected().clone();
    let nothing_found = Outcome {
        id: crate::test_support::keyring::id(),
        verb: expected.verb().to_string(),
        targets: Vec::new(),
        plan: Vec::new(),
        replacements: Vec::new(),
        removals: Vec::new(),
        download_bytes: 0,
        commit_argv: expected.commit_argv().to_vec(),
    };
    assert!(expected.matches(&nothing_found));
    let mut found = nothing_found.clone();
    found.plan.push(PlanPackage {
        repo: "core".parse().unwrap(),
        name: "glibc".parse().unwrap(),
        version: "2.41-1".into(),
        action: Action::Upgrade,
        third_party: None,
    });
    assert!(!expected.matches(&found));
    let adopted = Updater::adopt_helper_plan(&backend, &reviewed, found).unwrap();
    assert!(!adopted.same_plan(&reviewed));
    assert_eq!(helper_run(&adopted).family(), Family::Update);
    assert_eq!(
        adopted.changes()[0].action,
        ChangeAction::Upgrade {
            from: "2.40-1".into(),
            to: "2.41-1".into()
        }
    );
    assert_eq!(adopted.changes().len(), 1);
}

/// A database the store cannot read is still in the copy, for pacman to
/// read: even pacman's empty plan is planned as before, nothing to do.
/// Only a missing one sends the empty plan to the helper.
#[test]
fn a_database_the_store_cannot_read_still_plans_the_update() {
    let sandbox = sandbox("update-unreadable-db");
    std::fs::write(
        sandbox.root.pacman_sync_dir().join("vendor.db"),
        b"not gzip",
    )
    .unwrap();
    let (fixture, backend) = planner(&sandbox, answer("", "", 0));
    let plan = update(&backend).unwrap();
    assert_eq!(fixture.queries(), [update_argv(&sandbox)]);
    assert!(plan.is_empty());
    assert!(plan.changes().is_empty());
}

/// A partial upgrade is refused before anything runs, whatever it names,
/// and the source says it updates nothing apart.
#[test]
fn a_partial_update_is_refused() {
    let sandbox = sandbox("update-only");
    let (fixture, backend) = planner(&sandbox, answer(PLAN, "", 0));
    for names in [vec![], vec!["vlc".parse().unwrap()]] {
        let refused =
            Updater::plan_update(&backend, &UpdateScope::Only(names), &CancelToken::new());
        assert!(
            matches!(&refused, Err(BackendError::PartialUpdate)),
            "{refused:?}"
        );
    }
    assert!(fixture.queries().is_empty());
    // And the UI is told so: no button offers a part.
    assert!(!Updater::updates_apart(&backend));
}

#[test]
fn a_protected_package_from_another_repository_refuses_the_update() {
    let sandbox = sandbox("update-protected");
    let (_, backend) = planner(&sandbox, answer("vendor/glibc 2.41-1 5\n", "", 0));
    match update(&backend) {
        Err(BackendError::Protected(protected)) => {
            assert_eq!(protected.name, "glibc".parse().unwrap());
            assert_eq!(protected.route, Route::OtherRepository);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn what_pacman_refuses_or_does_not_print_as_a_plan_is_refused() {
    for (at, sup) in [
        answer(
            "",
            "error: failed to prepare transaction (could not satisfy dependencies)\n\
             :: installing vlc (3.0.21-9) breaks dependency 'vlc=3.0.21-8' required by vlc-plugins\n",
            1,
        ),
        answer("core/glibc 2.41-1\n", "", 0),
    ]
    .into_iter()
    .enumerate()
    {
        let system = sandbox(&format!("update-refused-{at}"));
        let (_, backend) = planner(&system, sup);
        let refused = update(&backend);
        assert!(
            matches!(&refused, Err(BackendError::PlanRefused(_))),
            "case {at}: {refused:?}"
        );
    }
    let system = sandbox("update-twice");
    let (_, backend) = planner(
        &system,
        answer("core/glibc 2.41-1 1\ncore/glibc 2.41-1 1\n", "", 0),
    );
    assert!(matches!(
        update(&backend),
        Err(BackendError::Malformed { .. })
    ));
}

#[test]
fn the_backend_offers_its_updater() {
    let sandbox = sandbox("update-offered");
    let (_, backend) = planner(&sandbox, answer("", "", 0));
    assert!(backend.updater().is_some());
    assert!(Capabilities::of(&backend).updates);
}

/// The helper's `outcome` as the update to review: what print mode could
/// not see (a replacement, a conflict's removal) is adopted, then held to
/// the protected list as the plan was; an update is adopted as an update
/// only.
#[test]
fn an_update_adopts_the_helpers_outcome_and_checks_it_again() {
    let sandbox = sandbox("update-adopt");
    let (_, backend) = planner(&sandbox, answer(PLAN, "", 0));
    let reviewed = update(&backend).unwrap();
    let expected = helper_run(&reviewed).expected().clone();
    let outcome = || Outcome {
        id: crate::test_support::keyring::id(),
        verb: expected.verb().to_string(),
        targets: expected.targets().to_vec(),
        plan: expected.plan().to_vec(),
        replacements: Vec::new(),
        removals: Vec::new(),
        download_bytes: 0,
        commit_argv: expected.commit_argv().to_vec(),
    };
    assert!(expected.matches(&outcome()));
    let mut replaced = outcome();
    replaced.replacements.push(PlanReplacement {
        old: "vlc".parse().unwrap(),
        new: "extra/libplacebo".parse().unwrap(),
    });
    replaced.removals.push(PlanRemoval {
        name: "vlc".parse().unwrap(),
        version: "3.0.21-8".into(),
    });
    assert!(!expected.matches(&replaced));
    let adopted = Updater::adopt_helper_plan(&backend, &reviewed, replaced.clone()).unwrap();
    assert_eq!(helper_run(&adopted).family(), Family::Update);
    assert!(helper_run(&adopted).expected().matches(&replaced));
    assert_eq!(adopted.replacements().len(), 1);
    assert!(!adopted.same_plan(&reviewed));
    // A protected package replaced, removed, or brought in from elsewhere.
    let mut protected_old = outcome();
    protected_old.replacements.push(PlanReplacement {
        old: "glibc".parse().unwrap(),
        new: "extra/libplacebo".parse().unwrap(),
    });
    let mut protected_new = outcome();
    protected_new.replacements.push(PlanReplacement {
        old: "vlc".parse().unwrap(),
        new: "vendor/sudo".parse().unwrap(),
    });
    let mut protected_removal = outcome();
    protected_removal.removals.push(PlanRemoval {
        name: "systemd".parse().unwrap(),
        version: "258-1".into(),
    });
    let mut protected_line = outcome();
    protected_line.plan[0].repo = "vendor".parse().unwrap();
    for (case, route) in [
        (protected_old, Route::Replacement),
        (protected_new, Route::OtherRepository),
        (protected_removal, Route::Conflict),
        (protected_line, Route::OtherRepository),
    ] {
        match Updater::adopt_helper_plan(&backend, &reviewed, case) {
            Err(BackendError::Protected(protected)) => assert_eq!(protected.route, route),
            other => panic!("{route:?}: {other:?}"),
        }
    }
    // An update is not adopted as an install or a removal.
    assert!(matches!(
        Installer::adopt_helper_plan(&backend, &reviewed, outcome()),
        Err(BackendError::Refused(_))
    ));
    assert!(matches!(
        Remover::adopt_helper_plan(&backend, &reviewed, outcome()),
        Err(BackendError::Refused(_))
    ));
    // Nor an outcome of another verb, with a target, or another commit.
    let mut install = outcome();
    install.verb = "install".into();
    let mut targeted = outcome();
    targeted.targets.push("extra/vlc".into());
    let mut commit = outcome();
    commit.commit_argv[0].push("--".into());
    for case in [install, targeted, commit] {
        assert!(matches!(
            Updater::adopt_helper_plan(&backend, &reviewed, case),
            Err(BackendError::Refused(_))
        ));
    }
}
