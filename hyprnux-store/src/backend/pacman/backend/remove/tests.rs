//! A removal's plan: pacman's `-Rsp` on the private copy, answered by a
//! fixture, read whole, held to the protected list, and carried to the
//! helper's `remove` entry point.

use std::ffi::OsString;

use super::*;
use crate::backend::pacman::conf::PACMAN_CONF_DUMP;
use crate::backend::pacman::questions::Refusal;
use crate::helper::protocol::{PlanRemoval, Route};
use crate::helper::transaction::argv_strings;
use crate::process::{FixtureAnswer, FixtureExec};
use crate::test_support::{conf_dump, pacman_sandbox, PacmanSandbox, TestPkg};

fn sandbox(label: &str) -> PacmanSandbox {
    let pkg = |name, version| TestPkg::sync(name, version, "A public test package");
    pacman_sandbox(
        label,
        &[
            ("core", &[pkg("glibc", "2.40-1")]),
            (
                "extra",
                &[pkg("vlc", "3.0.21-8"), pkg("libvlc", "3.0.21-8")],
            ),
        ],
        &[
            TestPkg::local("vlc", "3.0.21-8", "A player", Some("0")),
            TestPkg::local("libvlc", "3.0.21-8", "Its library", Some("1")),
            TestPkg::local("glibc", "2.40-1", "The C library", Some("1")),
        ],
    )
}

/// `pacman --dbpath <copy> --logfile /dev/null -Rsp --print-format %n --
/// <names>` on the sandbox's copy.
fn remove_argv(sandbox: &PacmanSandbox, names: &[&str]) -> Vec<OsString> {
    let copy = sandbox.scratch.path().join("run/hyprnux-store/pacman");
    let mut argv: Vec<OsString> = [
        "/usr/bin/pacman",
        "--dbpath",
        copy.to_str().unwrap(),
        "--logfile",
        "/dev/null",
        "-Rsp",
        "--print-format",
        "%n",
        "--",
    ]
    .iter()
    .map(Into::into)
    .collect();
    argv.extend(names.iter().map(Into::into));
    argv
}

fn answer(stdout: &str, stderr: &str, status: i32) -> FixtureAnswer {
    FixtureAnswer::Output {
        status: ExitKind::Code(status),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

/// The backend on `sandbox`, its `pacman-conf` and `-Rsp of targets`
/// answered.
fn planner(
    sandbox: &PacmanSandbox,
    targets: &[&str],
    rsp: FixtureAnswer,
) -> (Arc<FixtureExec>, PacmanBackend) {
    let fixture = FixtureExec::new()
        .answering(
            PACMAN_CONF_DUMP,
            answer(
                &conf_dump(&[("core", &["All"]), ("extra", &["All"])]),
                "",
                0,
            ),
        )
        .answering_query(remove_argv(sandbox, targets), rsp)
        .into_shared();
    let backend = PacmanBackend::new(
        sandbox.root.clone(),
        sandbox.runtime(),
        Exec::Fixture(fixture.clone()),
    );
    (fixture, backend)
}

fn names(list: &[&str]) -> Vec<PackageName> {
    list.iter().map(|name| name.parse().unwrap()).collect()
}

fn helper_run(plan: &Transaction) -> &HelperRun {
    match plan.steps() {
        [step] => step.helper_run().expect("a helper run"),
        other => panic!("expected one step, got {other:?}"),
    }
}

/// The `%SIZE%` [`TestPkg::local`] writes for `name`.
fn size_of(name: &str) -> u64 {
    ((1000 + name.len()) * 10) as u64
}

#[test]
fn a_removal_is_pacmans_rsp_on_the_private_copy() {
    let sandbox = sandbox("remove-plan");
    let (fixture, backend) = planner(&sandbox, &["vlc"], answer("vlc\nlibvlc\n", "", 0));
    let plan = backend
        .plan_remove(
            &names(&["vlc"]),
            RemoveMode::WithOrphans,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(fixture.queries(), [remove_argv(&sandbox, &["vlc"])]);
    let gone = |name: &str| PackageChange {
        name: name.parse().unwrap(),
        action: ChangeAction::Remove {
            version: "3.0.21-8".into(),
        },
        provides_for: None,
        download_bytes: None,
        installed_bytes: Some(size_of(name)),
        origin: None,
    };
    assert_eq!(plan.changes(), [gone("vlc"), gone("libvlc")]);
    assert_eq!(plan.source(), SourceId::Pacman);
    assert_eq!(plan.fingerprint(), backend.fingerprint().unwrap());
    let run = helper_run(&plan);
    assert_eq!(run.family(), Family::Remove);
    let expected = run.expected();
    assert_eq!(expected.verb(), "remove");
    assert_eq!(expected.targets(), ["vlc"]);
    assert_eq!(
        expected.removals(),
        [
            PlanRemoval {
                name: "vlc".parse().unwrap(),
                version: "3.0.21-8".into(),
            },
            PlanRemoval {
                name: "libvlc".parse().unwrap(),
                version: "3.0.21-8".into(),
            },
        ]
    );
    assert_eq!(
        expected.commit_argv(),
        [argv_strings(
            &PackageRemove::new(names(&["vlc"]), RemoveMode::WithOrphans).commit_step()
        )]
    );
    assert_eq!(
        plan.steps()[0].display_for_reading(),
        "/usr/bin/pacman --noprogressbar -Rs -- vlc"
    );
}

/// The version switch: `-Rp` on the copy, what only the targets needed is
/// left out, and the helper is asked for `targets_only`, sealed as `-R`.
#[test]
fn a_targets_only_removal_is_pacmans_rp_and_takes_nothing_else() {
    let sandbox = sandbox("remove-targets-only");
    let argv: Vec<OsString> = remove_argv(&sandbox, &["vlc"])
        .into_iter()
        .map(|part| if part == "-Rsp" { "-Rp".into() } else { part })
        .collect();
    let fixture = FixtureExec::new()
        .answering(
            PACMAN_CONF_DUMP,
            answer(
                &conf_dump(&[("core", &["All"]), ("extra", &["All"])]),
                "",
                0,
            ),
        )
        .answering_query(argv.clone(), answer("vlc\n", "", 0))
        .into_shared();
    let backend = PacmanBackend::new(
        sandbox.root.clone(),
        sandbox.runtime(),
        Exec::Fixture(fixture.clone()),
    );
    let plan = backend
        .plan_remove(
            &names(&["vlc"]),
            RemoveMode::TargetsOnly,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(fixture.queries(), [argv]);
    let removed: Vec<&str> = plan.changes().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(removed, ["vlc"], "libvlc stays");
    let run = helper_run(&plan);
    assert_eq!(run.remove_mode(), RemoveMode::TargetsOnly);
    assert_eq!(
        run.expected().commit_argv(),
        [vec![
            "/usr/bin/pacman".to_string(),
            "--noprogressbar".to_string(),
            "-R".to_string(),
            "--".to_string(),
            "vlc".to_string()
        ]]
    );
    assert_eq!(
        plan.steps()[0].display_for_reading(),
        "/usr/bin/pacman --noprogressbar -R -- vlc"
    );
    // An ordinary removal is asked for as before.
    let (_, backend) = planner(&sandbox, &["vlc"], answer("vlc\nlibvlc\n", "", 0));
    let plan = backend
        .plan_remove(
            &names(&["vlc"]),
            RemoveMode::WithOrphans,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(helper_run(&plan).remove_mode(), RemoveMode::WithOrphans);
}

#[test]
fn a_protected_package_in_the_resolved_plan_refuses_it() {
    // Taken with the target, as `-Rsp` resolved it; asked for by name.
    for (target, stdout, route) in [
        ("vlc", "vlc\nglibc\n", Route::Dependency),
        ("glibc", "glibc\n", Route::Direct),
    ] {
        let system = sandbox(&format!("remove-protected-{target}"));
        let (fixture, backend) = planner(&system, &[target], answer(stdout, "", 0));
        match backend.plan_remove(
            &names(&[target]),
            RemoveMode::WithOrphans,
            &CancelToken::new(),
        ) {
            Err(BackendError::Protected(protected)) => {
                assert_eq!(protected.name, "glibc".parse().unwrap());
                assert_eq!(protected.route, route);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(fixture.queries().len(), 1);
    }
}

#[test]
fn targets_are_checked_before_pacman_runs() {
    let sandbox = sandbox("remove-targets");
    let (fixture, backend) = planner(&sandbox, &["vlc"], answer("vlc\n", "", 0));
    let cancel = CancelToken::new();
    assert!(matches!(
        backend.plan_remove(&[], RemoveMode::WithOrphans, &cancel),
        Err(BackendError::Refused(why)) if why == "no package to remove"
    ));
    assert!(matches!(
        backend.plan_remove(&names(&["vlc", "vlc"]), RemoveMode::WithOrphans, &cancel),
        Err(BackendError::Refused(why)) if why == "vlc is named twice"
    ));
    let many: Vec<PackageName> = (0..=TARGETS_MAX)
        .map(|at| format!("p{at}").parse().unwrap())
        .collect();
    assert!(matches!(
        backend.plan_remove(&many, RemoveMode::WithOrphans, &cancel),
        Err(BackendError::Refused(_))
    ));
    // Offered but not installed: nothing to remove.
    assert!(matches!(
        backend.plan_remove(&names(&["mpv"]), RemoveMode::WithOrphans, &cancel),
        Err(BackendError::NotFound(name)) if name == "mpv".parse().unwrap()
    ));
    assert!(fixture.queries().is_empty());
}

#[test]
fn what_pacman_refuses_or_does_not_print_as_a_plan_is_refused() {
    let cases = [
        // pacman's own refusal, as it prints it: something needs the target.
        answer(
            ":: removing vlc breaks dependency 'vlc' required by vlc-plugins\n",
            "error: failed to prepare transaction (could not satisfy dependencies)\n",
            1,
        ),
        // A question in print mode (a HoldPkg).
        answer(
            "",
            ":: HoldPkg was found in target list. Do you want to continue? [y/N] ",
            1,
        ),
        // A line that is not a name, a name twice.
        answer("vlc 3.0.21-8\n", "", 0),
        answer("vlc\nvlc\n", "", 0),
    ];
    for (at, rsp) in cases.into_iter().enumerate() {
        let system = sandbox(&format!("remove-refused-{at}"));
        let (_, backend) = planner(&system, &["vlc"], rsp);
        let refused = backend.plan_remove(
            &names(&["vlc"]),
            RemoveMode::WithOrphans,
            &CancelToken::new(),
        );
        assert!(
            matches!(&refused, Err(BackendError::PlanRefused(_))),
            "case {at}: {refused:?}"
        );
        if at == 0 {
            let Err(BackendError::PlanRefused(refusal)) = refused else {
                unreachable!()
            };
            let Refusal::Needed { breaks } = *refusal else {
                panic!("{refusal:?}")
            };
            assert_eq!(breaks[0].removing.as_str(), "vlc");
            assert_eq!(breaks[0].required_by.as_str(), "vlc-plugins");
        }
    }
    // The question is read as one, never answered.
    let system = sandbox("remove-question");
    let (_, backend) = planner(
        &system,
        &["vlc"],
        answer(
            "",
            ":: HoldPkg was found in target list. Do you want to continue? [y/N] ",
            1,
        ),
    );
    assert!(matches!(
        backend.plan_remove(&names(&["vlc"]), RemoveMode::WithOrphans, &CancelToken::new()),
        Err(BackendError::PlanRefused(refusal)) if matches!(*refusal, Refusal::UnknownQuestion { .. })
    ));
    // A plan without its target, or with a package not installed.
    for stdout in ["libvlc\n", "vlc\nmpv\n"] {
        let system = sandbox("remove-malformed");
        let (_, backend) = planner(&system, &["vlc"], answer(stdout, "", 0));
        assert!(
            matches!(
                backend.plan_remove(
                    &names(&["vlc"]),
                    RemoveMode::WithOrphans,
                    &CancelToken::new()
                ),
                Err(BackendError::Malformed { .. })
            ),
            "{stdout:?}"
        );
    }
}

#[test]
fn the_backend_offers_its_remover() {
    let sandbox = sandbox("remove-offered");
    let (_, backend) = planner(&sandbox, &["vlc"], answer("vlc\n", "", 0));
    assert!(backend.remover().is_some());
    assert!(crate::backend::traits::Capabilities::of(&backend).remove);
}

#[test]
fn a_removal_adopts_the_helpers_outcome_and_checks_it_again() {
    let sandbox = sandbox("remove-adopt");
    let (_, backend) = planner(&sandbox, &["vlc"], answer("vlc\n", "", 0));
    let reviewed = backend
        .plan_remove(
            &names(&["vlc"]),
            RemoveMode::WithOrphans,
            &CancelToken::new(),
        )
        .unwrap();
    let expected = helper_run(&reviewed).expected().clone();
    let outcome = |removals: &[&str]| Outcome {
        id: crate::test_support::keyring::id(),
        verb: expected.verb().to_string(),
        targets: expected.targets().to_vec(),
        plan: Vec::new(),
        replacements: Vec::new(),
        removals: removals
            .iter()
            .map(|name| PlanRemoval {
                name: name.parse().unwrap(),
                version: "3.0.21-8".into(),
            })
            .collect(),
        download_bytes: 0,
        commit_argv: expected.commit_argv().to_vec(),
    };
    let adopted =
        Remover::adopt_helper_plan(&backend, &reviewed, outcome(&["vlc", "libvlc"])).unwrap();
    assert_eq!(adopted.changes().len(), 2);
    assert_eq!(
        adopted.changes()[1].installed_bytes,
        Some(size_of("libvlc"))
    );
    assert_eq!(helper_run(&adopted).family(), Family::Remove);
    // A protected package the helper would take: refused here too.
    assert!(matches!(
        Remover::adopt_helper_plan(&backend, &reviewed, outcome(&["vlc", "glibc"])),
        Err(BackendError::Protected(_))
    ));
    // A removal is not adopted as an install, nor the other way round.
    assert!(matches!(
        Installer::adopt_helper_plan(&backend, &reviewed, outcome(&["vlc"])),
        Err(BackendError::Refused(_))
    ));
}
