use super::*;
use crate::backend::pacman::questions::{GuardRefusal, PkgVersion, Refusal as PlanRefusal};
use crate::helper::protocol::{Action, PlanPackage, PlanRemoval};

fn name(text: &str) -> PackageName {
    text.parse().unwrap()
}

fn id() -> TransactionId {
    "0123456789abcdef0123456789abcdef".parse().unwrap()
}

/// An outcome of `verb` on `targets` whose `commit_argv` is the builders'.
fn outcome(verb: &str, targets: &[&str]) -> Outcome {
    let argv = match verb {
        "remove" => RootRemove::new(
            targets.iter().map(|t| name(t)).collect(),
            RemoveMode::WithOrphans,
        )
        .commit_step(&id()),
        _ => RootSync::new(targets.iter().map(|t| parse_target(t).unwrap()).collect())
            .commit_step(&id()),
    };
    Outcome {
        id: id(),
        verb: verb.into(),
        targets: targets.iter().map(|t| t.to_string()).collect(),
        plan: vec![PlanPackage {
            repo: "extra".parse().unwrap(),
            name: name("tree"),
            version: "2.3.2-1".into(),
            action: Action::Install,
            third_party: None,
        }],
        replacements: Vec::new(),
        removals: vec![PlanRemoval {
            name: name("man"),
            version: "1.6-1".into(),
        }],
        download_bytes: 0,
        commit_argv: vec![argv_strings(&argv)],
    }
}

fn plan_of(outcome: Outcome) -> CommitPlan {
    let hashed = HashedOutcome::seal(outcome);
    CommitPlan {
        outcome: String::from_utf8(hashed.line().to_vec()).unwrap(),
        local: "00".into(),
    }
}

/// The plan's outcome is rebuilt only when it seals to the same bytes for
/// this transaction and its argv is the builders' for its verb.
#[test]
fn rebuild_takes_only_the_sealed_outcome_with_the_builders_argv() {
    let (hashed, stage, argv) =
        rebuild(&plan_of(outcome("install", &["extra/tree"])), &id()).unwrap();
    assert_eq!(stage, Stage::Commit);
    assert_eq!(
        argv_strings(&argv),
        [
            "/usr/bin/pacman",
            "--noprogressbar",
            "-Su",
            "--needed",
            "--",
            "extra/tree"
        ]
    );
    assert_eq!(hashed.outcome().targets, ["extra/tree"]);
    let (_, stage, _) = rebuild(&plan_of(outcome("sysupgrade", &[])), &id()).unwrap();
    assert_eq!(stage, Stage::Commit);
    let (_, stage, _) = rebuild(&plan_of(outcome("remove", &["tree"])), &id()).unwrap();
    assert_eq!(stage, Stage::RemoveCommit);

    // The same outcome spelled otherwise: not the bytes that were hashed.
    let mut spaced = plan_of(outcome("install", &["tree"]));
    spaced.outcome = spaced.outcome.replacen("\"verb\"", " \"verb\"", 1);
    assert!(rebuild(&spaced, &id()).is_err());
    // Another transaction's.
    let other: TransactionId = "fedcba9876543210fedcba9876543210".parse().unwrap();
    assert!(rebuild(&plan_of(outcome("install", &["tree"])), &other).is_err());
    // An argv that is not the builders'.
    let mut forced = outcome("install", &["tree"]);
    forced.commit_argv[0].insert(2, "--overwrite=*".into());
    assert!(rebuild(&plan_of(forced), &id()).is_err());
    let mut two = outcome("install", &["tree"]);
    two.commit_argv.push(two.commit_argv[0].clone());
    assert!(rebuild(&plan_of(two), &id()).is_err());
    // A verb that commits nothing, a target that is no package, not an
    // outcome at all.
    let mut unlock = outcome("install", &["tree"]);
    unlock.verb = "unlock".into();
    assert!(rebuild(&plan_of(unlock), &id()).is_err());
    let mut bad = outcome("install", &["tree"]);
    bad.targets = vec!["-tree".into()];
    assert!(rebuild(&plan_of(bad), &id()).is_err());
    let not_outcome = CommitPlan {
        outcome: "{\"t\":\"cancelled\"}".into(),
        local: "00".into(),
    };
    assert!(rebuild(&not_outcome, &id()).is_err());
}

/// A sealed removal runs as the builder of its mode gave it: `-R` for the
/// targets alone, `-Rs` otherwise; any other removal is refused.
#[test]
fn a_removal_is_rebuilt_in_the_mode_its_commit_was_sealed_with() {
    let alone = |argv: &[&str]| {
        let mut outcome = outcome("remove", &["tree"]);
        outcome.commit_argv = vec![argv.iter().map(|part| part.to_string()).collect()];
        rebuild(&plan_of(outcome), &id())
    };
    let (_, stage, argv) =
        alone(&["/usr/bin/pacman", "--noprogressbar", "-R", "--", "tree"]).unwrap();
    assert_eq!(stage, Stage::RemoveTargetsCommit);
    assert_eq!(
        argv_strings(&argv),
        ["/usr/bin/pacman", "--noprogressbar", "-R", "--", "tree"]
    );
    let (_, stage, _) =
        alone(&["/usr/bin/pacman", "--noprogressbar", "-Rs", "--", "tree"]).unwrap();
    assert_eq!(stage, Stage::RemoveCommit);
    for forged in [
        ["/usr/bin/pacman", "--noprogressbar", "-Rdd", "--", "tree"],
        ["/usr/bin/pacman", "--noprogressbar", "-Rc", "--", "tree"],
        ["/usr/bin/pacman", "--noprogressbar", "-Rn", "--", "tree"],
        ["/usr/bin/pacman", "--noprogressbar", "-Ru", "--", "tree"],
        ["/usr/bin/pacman", "--noprogressbar", "-Rss", "--", "tree"],
        ["/usr/bin/pacman", "--noprogressbar", "-R", "--", "gimp"],
    ] {
        assert!(alone(&forged).is_err(), "{forged:?}");
    }
}

/// The local database shows the plan: each line at its version, each
/// removal gone.
#[test]
fn shows_plan_needs_every_line_and_every_removal() {
    let plan = outcome("install", &["tree"]);
    assert!(shows_plan(
        &plan,
        &LocalDb::for_tests(&[("tree", "2.3.2-1")])
    ));
    assert!(!shows_plan(
        &plan,
        &LocalDb::for_tests(&[("tree", "2.3.1-1")])
    ));
    assert!(!shows_plan(&plan, &LocalDb::for_tests(&[])));
    assert!(!shows_plan(
        &plan,
        &LocalDb::for_tests(&[("tree", "2.3.2-1"), ("man", "1.6-1")])
    ));
}

fn aftermath(stdout: &str, stderr: &str) -> Aftermath {
    let mut aftermath = Aftermath::default();
    // Byte by byte: lines cut anywhere read the same.
    for byte in stdout.bytes() {
        aftermath.stdout(&[byte]);
    }
    for byte in stderr.bytes() {
        aftermath.stderr(&[byte]);
    }
    aftermath
}

#[test]
fn hook_numbers_are_read_as_pacman_pads_them() {
    for (line, n) in [
        ("(1/2) Arming ConditionNeedsUpdate...", Some(1)),
        ("( 9/10) Updating icon theme caches...", Some(9)),
        ("(10/10) Done", Some(10)),
        ("(0/2) x", None),
        ("(3/2) x", None),
        ("(a/2) x", None),
        ("(+1/2) x", None),
        ("(/2) x", None),
        ("(1/) x", None),
        ("1/2) x", None),
        ("(1 2) x", None),
        ("(99999999999/99999999999) x", None),
    ] {
        assert_eq!(hook_number(line.as_bytes()), n, "{line}");
    }
}

#[test]
fn a_pacnew_is_the_original_path_plus_its_suffix() {
    let ok = "warning: /etc/pacman.conf installed as /etc/pacman.conf.pacnew";
    assert_eq!(
        pacnew_path(ok.as_bytes()).unwrap().as_str(),
        "/etc/pacman.conf.pacnew"
    );
    for bad in [
        "warning: /etc/a.conf installed as /etc/b.conf.pacnew",
        "warning: etc/a installed as etc/a.pacnew",
        "warning: /etc/a saved as /etc/a.pacsave",
        "error: /etc/a installed as /etc/a.pacnew",
        "warning: /etc/a b installed as /etc/a b.pacnew",
    ] {
        assert_eq!(pacnew_path(bad.as_bytes()), None, "{bad}");
    }
}

/// A failure after the hooks start goes to the last hook number read; one
/// before them is an install script's. `.pacnew` files are collected once
/// each; a line longer than pacman's is skipped whole.
#[test]
fn the_aftermath_places_each_failure() {
    let failed = "error: command failed to execute correctly\n";
    let hooks = ":: Running post-transaction hooks...\n(1/3) a\n(2/3) b\n";

    let after = aftermath(hooks, failed);
    assert_eq!(after.hook_failures.iter().copied().collect::<Vec<_>>(), [2]);
    assert!(after.has_problems());

    // A numbered line before the hooks is not a hook.
    let after = aftermath("(2/3) installing tree\n", failed);
    assert!(after.hook_failures.is_empty());
    assert!(after.has_problems(), "an install script failed");

    let after = aftermath(":: Running post-transaction hooks...\n", failed);
    assert!(after.hook_failures.is_empty());
    assert!(after.has_problems(), "no hook number read yet");

    let pacnew = "warning: /etc/x.conf installed as /etc/x.conf.pacnew\n";
    let after = aftermath(hooks, &format!("{pacnew}{pacnew}"));
    assert_eq!(
        after
            .pacnew
            .iter()
            .map(PacnewPath::as_str)
            .collect::<Vec<_>>(),
        ["/etc/x.conf.pacnew"]
    );
    assert!(!after.has_problems(), "a .pacnew is no problem");

    let long = format!("{}{failed}", "x".repeat(MAX_LINE_BYTES));
    let after = aftermath(hooks, &long);
    assert!(!after.has_problems(), "the long line is skipped whole");
    let after = aftermath(hooks, &format!("{long}{failed}"));
    assert_eq!(after.hook_failures.iter().copied().collect::<Vec<_>>(), [2]);
}

fn committed() -> CommitOutcome {
    CommitOutcome::Committed {
        chosen: Vec::new(),
        ignored_lines: 0,
        output_problem: None,
    }
}

fn unproven() -> CommitOutcome {
    CommitOutcome::Unproven {
        chosen: Vec::new(),
        output_problem: None,
        guard: None,
    }
}

fn status(ended: Ended) -> Option<ResultStatus> {
    match ended {
        Ended::Result(result) => Some(result.status),
        _ => None,
    }
}

fn refusal_code(ended: Ended) -> Option<RefusalCode> {
    match ended {
        Ended::Refused(refusal) => Some(refusal.code),
        _ => None,
    }
}

fn failed() -> PlanRefusal {
    PlanRefusal::Failed {
        errors: Vec::new(),
        exit: RunExit::Code(1),
    }
}

fn conflict() -> PlanRefusal {
    PlanRefusal::Conflict {
        a: PkgVersion {
            name: name("tree"),
            version: ShownText::new("2.3.2-1"),
        },
        b: PkgVersion {
            name: name("vlc"),
            version: ShownText::new("3.0-1"),
        },
        reason: None,
    }
}

fn refused_by_guard() -> CommitOutcome {
    CommitOutcome::Refused {
        guard: GuardRefusal::PlanDiffers,
        pacman: None,
    }
}

/// Something changed: `done` only for a committed run that shows the plan
/// (`done_with_problems` with a failed hook), `incomplete` otherwise.
#[test]
fn settle_with_a_change() {
    let tree = || vec![name("tree")];
    let quiet = Aftermath::default;
    assert_eq!(
        status(settle(committed(), tree(), true, quiet(), None)),
        Some(ResultStatus::Done)
    );
    let problems = aftermath(
        ":: Running post-transaction hooks...\n(1/1) a\n",
        "error: command failed to execute correctly\n",
    );
    let Ended::Result(result) = settle(committed(), tree(), true, problems, None) else {
        panic!("a result")
    };
    assert_eq!(result.status, ResultStatus::DoneWithProblems);
    assert_eq!(result.hook_failures, [1]);
    for (report, shown) in [
        (committed(), false),
        (unproven(), true),
        (refused_by_guard(), true),
        (CommitOutcome::Aborted(failed()), true),
        (CommitOutcome::NothingToDo, true),
    ] {
        let label = format!("{report:?}");
        let ended = settle(report, tree(), shown, quiet(), None);
        assert_eq!(status(ended), Some(ResultStatus::Incomplete), "{label}");
    }
}

/// Nothing changed: `done` for nothing to do; `changed` for a refusal, an
/// unproven run or a plan not shown; a stop of pacman's own is its refusal
/// when it leaves the system unchanged, `incomplete` otherwise; so is the
/// stop that follows the guard's no to a question.
#[test]
fn settle_without_a_change() {
    let quiet = Aftermath::default;
    assert_eq!(
        status(settle(
            CommitOutcome::NothingToDo,
            Vec::new(),
            true,
            quiet(),
            None
        )),
        Some(ResultStatus::Done)
    );
    for (report, shown) in [
        (CommitOutcome::NothingToDo, false),
        (refused_by_guard(), true),
        (unproven(), true),
    ] {
        let label = format!("{report:?}");
        let ended = settle(report, Vec::new(), shown, quiet(), None);
        assert_eq!(refusal_code(ended), Some(RefusalCode::Changed), "{label}");
    }
    // The guard's no to a question only the commit could see, and pacman
    // stopped on it: that question's refusal. Anything else stays `changed`.
    let by_question = |pacman| CommitOutcome::Refused {
        guard: GuardRefusal::Question {
            line: ShownText::new(":: Remove vlc? [y/N] "),
        },
        pacman,
    };
    let plan_differs = |pacman| CommitOutcome::Refused {
        guard: GuardRefusal::PlanDiffers,
        pacman,
    };
    for (report, code) in [
        (by_question(Some(conflict())), RefusalCode::Question),
        (by_question(Some(failed())), RefusalCode::Changed),
        (by_question(None), RefusalCode::Changed),
        (plan_differs(Some(conflict())), RefusalCode::Changed),
        (plan_differs(Some(failed())), RefusalCode::Changed),
    ] {
        let label = format!("{report:?}");
        let ended = settle(report, Vec::new(), true, quiet(), None);
        assert_eq!(refusal_code(ended), Some(code), "{label}");
    }
    assert_eq!(
        refusal_code(settle(
            CommitOutcome::Aborted(conflict()),
            Vec::new(),
            false,
            quiet(),
            None
        )),
        Some(RefusalCode::Question)
    );
    for report in [CommitOutcome::Aborted(failed()), committed()] {
        let label = format!("{report:?}");
        let ended = settle(report, Vec::new(), false, quiet(), None);
        assert_eq!(status(ended), Some(ResultStatus::Incomplete), "{label}");
    }
}

/// `store_updated` says the store itself changed.
#[test]
fn the_store_updating_itself_is_said() {
    let result = |changed: Vec<PackageName>| match settle(
        committed(),
        changed,
        true,
        Aftermath::default(),
        None,
    ) {
        Ended::Result(result) => result,
        other => panic!("{other:?}"),
    };
    assert!(result(vec![name(STORE_PACKAGE), name("tree")]).store_updated);
    assert!(!result(vec![name("tree")]).store_updated);
}
