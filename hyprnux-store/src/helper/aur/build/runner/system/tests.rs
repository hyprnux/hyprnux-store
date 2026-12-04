//! The system's runner on a sandbox: the committed stand-ins for
//! `systemd-run --scope` and nspawn (each argv checked to its shape), or a
//! stand-in `systemd-run` of the test's own for the console, the cancels
//! and the deadlines. Nothing real is started: a missing stand-in refuses.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use super::*;
use crate::helper::aur::build::container::{self, SignedStep};
use crate::helper::aur::build::export::RANGE_FIRST;
use crate::helper::aur::build::step::BuildId;
use crate::helper::aur::build::verb::testing::{limits, plenty, sandbox};
use crate::helper::aur::net::token::NetworkCut;
use crate::helper::aur::protocol::NodeIndex;
use crate::helper::aur::stage::plan::{EvaluatePlan, NetRule, PlanFile, PrepPlan};
use crate::helper::root::HelperRoot;
use crate::test_support::Scratch;

const ID: &str = "0123456789abcdef0123456789abcdef";

fn id() -> BuildId {
    BuildId::new(ID.parse().unwrap()).unwrap()
}

fn n0() -> NodeIndex {
    NodeIndex::new(0).unwrap()
}

/// A sandbox with the build's folders, its `fake/` scenario folder and
/// the committed `systemctl` stand-in.
fn bench(label: &str) -> (Scratch, HelperRoot, Folders) {
    let (scratch, root) = sandbox(label, true);
    let folders = Folders::make_with(&root, &id(), plenty).unwrap();
    std::fs::create_dir(scratch.path().join("fake")).unwrap();
    fixture(scratch.path(), "systemctl");
    (scratch, root, folders)
}

/// `tests/fixtures/fake-<name>` as the sandbox's `/usr/bin/<name>`.
fn fixture(base: &Path, name: &str) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("fake-{name}"));
    executable(
        &base.join("usr/bin").join(name),
        &std::fs::read(fixture).unwrap(),
    );
}

/// The `systemctl` calls so far, one argv a line.
fn scope_calls(base: &Path) -> Vec<String> {
    std::fs::read_to_string(base.join("fake/systemctl.log"))
        .map(|log| {
            log.lines()
                .map(|line| line.trim_end().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// What the runner asks `systemctl` once a `step` ended.
fn scope_stopped(step: &str) -> Vec<String> {
    let scope = format!("hyprnux-store-build-{ID}-{step}.scope");
    vec![
        format!("--no-ask-password stop -- {scope}"),
        format!("is-active -- {scope}"),
    ]
}

fn executable(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    crate::test_support::write_executable(path, bytes, 0o755);
}

/// The committed stand-ins, the stage program's exit `exit`.
fn fixtures(base: &Path, exit: u8) {
    for name in ["systemd-run", "systemd-nspawn"] {
        fixture(base, name);
    }
    std::fs::write(base.join("fake/stage.exit"), exit.to_string()).unwrap();
}

/// A `systemd-run` stand-in of the test's own: `body` after a line that
/// logs its start to `fake/started`.
fn stand_in(base: &Path, body: &str) {
    let script = format!(
        "#!/bin/sh\necho started >> '{}'\n{body}\n",
        base.join("fake/started").display()
    );
    executable(&base.join("usr/bin/systemd-run"), script.as_bytes());
}

fn starts(base: &Path) -> usize {
    std::fs::read_to_string(base.join("fake/started"))
        .map(|log| log.lines().count())
        .unwrap_or(0)
}

/// The build's side: a cancel the test arms on a relayed line, and the
/// lines relayed.
struct FakeIo {
    cancel: (OwnedFd, OwnedFd),
    idle: (OwnedFd, OwnedFd),
    cancel_on: Option<&'static str>,
    lines: Vec<RelayedLine>,
    gone: bool,
}

impl FakeIo {
    fn new() -> Self {
        Self {
            cancel: rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap(),
            idle: rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap(),
            cancel_on: None,
            lines: Vec::new(),
            gone: false,
        }
    }

    fn texts(&self) -> Vec<&str> {
        self.lines.iter().map(|line| line.text.as_str()).collect()
    }
}

impl StepIo for FakeIo {
    fn watched(&self) -> [BorrowedFd<'_>; 2] {
        [self.cancel.0.as_fd(), self.idle.0.as_fd()]
    }

    fn cancelled(&mut self) -> Result<(), Stop> {
        let mut byte = [0u8; 1];
        match rustix::io::read(&self.cancel.0, &mut byte) {
            Ok(1) => Err(Stop::Cancelled),
            other => panic!("ready with nothing to read: {other:?}"),
        }
    }

    fn relay(&mut self, line: RelayedLine) -> Result<(), Stop> {
        if self.cancel_on == Some(line.text.as_str()) {
            rustix::io::write(&self.cancel.1, b"x").unwrap();
        }
        self.lines.push(line);
        if self.gone {
            return Err(Stop::Cancelled);
        }
        Ok(())
    }
}

fn runner(exec: &Exec) -> SystemContainers<'_> {
    SystemContainers::new(exec)
}

/// A runner whose steps may run `max` each and whose stops wait 200 ms.
fn quick(exec: &Exec, max: fn(Step) -> Duration) -> SystemContainers<'_> {
    let mut runner = runner(exec);
    runner.timing = Timing {
        step_max: max,
        grace: Duration::from_millis(200),
        ..TIMING
    };
    runner
}

fn init() -> StepRun<'static> {
    StepRun {
        argv: container::signed(&id(), SignedStep::Init, limits()),
        plan: StagePlan::Init,
        export: Export::Nothing,
    }
}

fn prep() -> StepRun<'static> {
    StepRun {
        argv: container::signed(&id(), SignedStep::Prep(n0()), limits()),
        plan: StagePlan::Prep(PrepPlan {
            packages: vec!["gcc".parse().unwrap()],
        }),
        export: Export::Nothing,
    }
}

fn evaluate() -> StepRun<'static> {
    StepRun {
        argv: container::evaluate(&NetworkCut::never_made(id()), n0(), limits()),
        plan: StagePlan::Evaluate(EvaluatePlan {
            recipe: vec![PlanFile {
                name: "PKGBUILD".parse().unwrap(),
                sha256: crate::ident::Sha256Hex::from_bytes([1; 32]),
            }],
            network: NetRule {
                fetch_cookie: None,
                optin_cookie: None,
            },
        }),
        export: Export::Evaluate,
    }
}

fn refusal(ended: Result<Option<Collected>, Stop>) -> AurRefusal {
    match ended {
        Err(Stop::Refused(refusal)) => *refusal,
        other => panic!("{other:?}"),
    }
}

fn tree(folders: &Folders, name: &str) -> std::path::PathBuf {
    let tree = folders.trees().path().join(name);
    std::fs::create_dir(&tree).unwrap();
    tree
}

#[test]
fn a_step_runs_its_argv_on_its_plan_written_for_the_container() {
    let (scratch, _root, folders) = bench("aur-runner-init");
    fixtures(scratch.path(), 0);
    let exec = Exec::stand_in(scratch.path());
    let mut io = FakeIo::new();
    assert_eq!(runner(&exec).run(&folders, &mut io, init()), Ok(None));
    // nspawn got the argv's rest, the scope stand-in having checked its
    // part.
    let logged = std::fs::read_to_string(scratch.path().join("fake/nspawn.log")).unwrap();
    assert_eq!(logged.lines().count(), 1);
    // Then its scope, by the build's id and the step's name.
    assert_eq!(scope_calls(scratch.path()), scope_stopped("init"));
    let stage = folders.run().path().join(STAGE_DIR);
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(&stage), 0o755);
    let plan = stage.join("init.json");
    assert_eq!(mode(&plan), 0o644);
    assert_eq!(
        StagePlan::parse(&std::fs::read(&plan).unwrap()),
        Ok(StagePlan::Init)
    );
    // Each step's plan is written once: a second run of it never starts.
    let again = runner(&exec).run(&folders, &mut io, init());
    assert!(matches!(again, Err(Stop::Internal(_))), "{again:?}");
    let logged = std::fs::read_to_string(scratch.path().join("fake/nspawn.log")).unwrap();
    assert_eq!(logged.lines().count(), 1);
    drop(folders);
}

#[test]
fn a_plan_link_is_never_followed() {
    let (scratch, _root, folders) = bench("aur-runner-link");
    fixtures(scratch.path(), 0);
    let stage = folders.run().path().join(STAGE_DIR);
    std::fs::create_dir(&stage).unwrap();
    let target = scratch.path().join("fake/target");
    std::os::unix::fs::symlink(&target, stage.join("init.json")).unwrap();
    let exec = Exec::stand_in(scratch.path());
    let ended = runner(&exec).run(&folders, &mut FakeIo::new(), init());
    assert!(matches!(ended, Err(Stop::Internal(_))), "{ended:?}");
    assert!(!target.exists());
    assert!(!scratch.path().join("fake/nspawn.log").exists());
}

#[test]
fn a_run_that_does_not_fit_its_step_or_build_never_starts() {
    let (scratch, root, folders) = bench("aur-runner-shapes");
    fixtures(scratch.path(), 0);
    let exec = Exec::stand_in(scratch.path());
    let other_plan = StepRun {
        plan: StagePlan::Init,
        ..prep()
    };
    let other_export = StepRun {
        export: Export::Nothing,
        ..evaluate()
    };
    let other_id = BuildId::new("fedcba9876543210fedcba9876543210".parse().unwrap()).unwrap();
    let other_build = StepRun {
        argv: container::signed(&other_id, SignedStep::Init, limits()),
        ..init()
    };
    for run in [other_plan, other_export, other_build] {
        let ended = runner(&exec).run(&folders, &mut FakeIo::new(), run);
        assert!(matches!(ended, Err(Stop::Internal(_))), "{ended:?}");
    }
    assert!(!folders.run().path().join(STAGE_DIR).exists());
    assert!(!scratch.path().join("fake/nspawn.log").exists());
    drop((folders, root));
}

#[test]
fn a_runner_that_cannot_start_the_container_refuses() {
    let (scratch, _root, folders) = bench("aur-runner-refuse");
    for exec in [Exec::Refuse, Exec::stand_in(scratch.path())] {
        let ended = runner(&exec).run(&folders, &mut FakeIo::new(), evaluate());
        assert!(matches!(ended, Err(Stop::Internal(_))), "{ended:?}");
        std::fs::remove_file(folders.run().path().join("stage/evaluate-0.json")).unwrap();
    }
    // No container, no scope to stop.
    assert_eq!(scope_calls(scratch.path()), Vec::<String>::new());
}

/// A step leaves nothing running: a scope still there after it is
/// `Internal`, over its own end, and so is a `systemctl` that cannot run.
#[test]
fn a_scope_that_outlives_its_step_is_internal() {
    let (scratch, _root, folders) = bench("aur-runner-scope");
    fixtures(scratch.path(), 0);
    let fake = scratch.path().join("fake");
    let plan = folders.run().path().join("stage/init.json");
    let exec = Exec::stand_in(scratch.path());
    let run = |state: &str, stop_exit: &str| {
        let _ = std::fs::remove_file(&plan);
        let _ = std::fs::remove_file(fake.join("systemctl.log"));
        std::fs::write(fake.join("scope.state"), state).unwrap();
        std::fs::write(fake.join("systemctl.stop-exit"), stop_exit).unwrap();
        runner(&exec).run(&folders, &mut FakeIo::new(), init())
    };
    for state in ["active", "deactivating", "activating", "garbage", ""] {
        let ended = run(state, "0");
        assert!(
            matches!(ended, Err(Stop::Internal(_))),
            "{state}: {ended:?}"
        );
        assert_eq!(scope_calls(scratch.path()), scope_stopped("init"));
    }
    // A scope systemd no longer knows (exit 5) is gone; so is a failed one.
    assert_eq!(run("inactive", "5"), Ok(None));
    assert_eq!(run("failed", "0"), Ok(None));
    // A failed step with its scope still there: the scope wins.
    std::fs::write(fake.join("stage.exit"), "89").unwrap();
    let ended = run("active", "1");
    assert!(matches!(ended, Err(Stop::Internal(_))), "{ended:?}");
    // No stand-in: the real systemctl is never run.
    std::fs::remove_file(scratch.path().join("usr/bin/systemctl")).unwrap();
    let ended = run("inactive", "0");
    assert!(matches!(ended, Err(Stop::Internal(_))), "{ended:?}");
    assert_eq!(scope_calls(scratch.path()), Vec::<String>::new());
}

/// A tree is read only once its step left nothing running: with the scope
/// still active, a successful step with a ready export collects nothing
/// (a collect would refuse `export` here, this tree not being a range's).
#[test]
fn a_busy_scope_collects_nothing() {
    let (scratch, _root, folders) = bench("aur-runner-busy");
    fixtures(scratch.path(), 0);
    let fake = scratch.path().join("fake");
    std::fs::write(fake.join("scope.state"), "active").unwrap();
    let tree = tree(&folders, "evaluate-0");
    std::fs::create_dir_all(tree.join("hyprnux/export")).unwrap();
    std::fs::write(tree.join("hyprnux/export/srcinfo"), b"pkgbase = foo\n").unwrap();
    let exec = Exec::stand_in(scratch.path());
    let ended = runner(&exec).run(&folders, &mut FakeIo::new(), evaluate());
    let Err(Stop::Internal(why)) = ended else {
        panic!("{ended:?}");
    };
    assert!(why.contains("still active"), "{why}");
    assert_eq!(scope_calls(scratch.path()), scope_stopped("evaluate-0"));
    assert_eq!(
        std::fs::read(tree.join("hyprnux/export/srcinfo")).unwrap(),
        b"pkgbase = foo\n"
    );
}

/// The stand-in takes the runner's two calls on a build's scope only.
#[test]
fn fake_systemctl_takes_a_builds_scope_only() {
    let (scratch, _root, _folders) = bench("aur-runner-fake-systemctl");
    #[allow(clippy::disallowed_methods)] // the stand-in itself, run directly
    let run = |args: &[&str]| {
        std::process::Command::new(scratch.path().join("usr/bin/systemctl"))
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .code()
    };
    let scope = format!("hyprnux-store-build-{ID}-build-0.scope");
    let scope = scope.as_str();
    let service = scope.replace(".scope", ".service");
    assert_eq!(run(&["--no-ask-password", "stop", "--", scope]), Some(0));
    assert_eq!(run(&["is-active", "--", scope]), Some(3));
    for args in [
        &["stop", "--", scope][..],
        &["--no-ask-password", "stop", "--", "sshd.service"],
        &["--no-ask-password", "stop", "--", service.as_str()],
        &["--no-ask-password", "kill", "--", scope],
        &["is-active", scope],
    ] {
        assert_eq!(run(args), Some(64), "{args:?}");
    }
}

#[test]
fn the_stage_programs_refusal_keeps_its_reason() {
    let (scratch, _root, folders) = bench("aur-runner-exit");
    fixtures(scratch.path(), StageExit::RecipeChanged as u8);
    let exec = Exec::stand_in(scratch.path());
    let refusal = refusal(runner(&exec).run(&folders, &mut FakeIo::new(), evaluate()));
    assert_eq!(refusal.code, AurRefusalCode::BuildCheck);
    assert_eq!(refusal.detail.reason, Some(AurReason::RecipeChanged));
    assert_eq!(refusal.detail.step, Some(BuildStep::Evaluate));
    assert_eq!(refusal.detail.node, Some(0));
}

/// Every exit of the stage program, and the others.
#[test]
fn each_end_maps_to_its_refusal() {
    let fetch = Step::Fetch(n0());
    let build = Step::Build(n0());
    let failed = AurRefusalCode::BuildFailed;
    let check = AurRefusalCode::BuildCheck;
    let table = [
        (StageExit::Setup, build, failed, AurReason::StepFailed),
        (
            StageExit::UserNamespace,
            build,
            failed,
            AurReason::StepFailed,
        ),
        (StageExit::Network, build, check, AurReason::NetworkCut),
        (
            StageExit::RecipeChanged,
            build,
            check,
            AurReason::RecipeChanged,
        ),
        (StageExit::GitPin, fetch, failed, AurReason::GitPinMismatch),
        (
            StageExit::MissingSource,
            build,
            failed,
            AurReason::StepFailed,
        ),
        (
            StageExit::FetchFailed,
            fetch,
            failed,
            AurReason::FetchFailed,
        ),
        (
            StageExit::GitFetchFailed,
            fetch,
            failed,
            AurReason::GitFetchFailed,
        ),
        (
            StageExit::TooLarge,
            fetch,
            failed,
            AurReason::SourceTooLarge,
        ),
        (StageExit::TooLarge, build, failed, AurReason::Export),
        (StageExit::StepFailed, build, failed, AurReason::StepFailed),
        (StageExit::Export, build, failed, AurReason::Export),
        (StageExit::Processes, build, failed, AurReason::StepFailed),
        (StageExit::Internal, build, failed, AurReason::StepFailed),
        (
            StageExit::SourceChanged,
            build,
            failed,
            AurReason::SourceChecksum,
        ),
    ];
    for (exit, step, code, reason) in table {
        let status = ExitKind::Code(exit as i32);
        assert_eq!(
            exited(step, status, false),
            Err(refused(code, Some(reason), step)),
            "{exit:?}"
        );
        // Past `RuntimeMaxSec`, systemd ended it.
        assert_eq!(exited(step, status, true), Err(timeout(step)));
    }
    assert_eq!(exited(build, ExitKind::Code(0), true), Ok(()));
    for status in [ExitKind::Code(1), ExitKind::Code(64), ExitKind::Signal(9)] {
        assert_eq!(
            exited(Step::Init, status, false),
            Err(refused(failed, Some(AurReason::StepFailed), Step::Init))
        );
    }
    let Err(Stop::Refused(init)) = exited(Step::Init, ExitKind::Code(89), false) else {
        panic!()
    };
    assert_eq!(
        (init.detail.step, init.detail.node),
        (Some(BuildStep::Init), None)
    );
}

#[test]
fn a_prep_tree_exports_nothing() {
    let (scratch, _root, folders) = bench("aur-runner-prep");
    fixtures(scratch.path(), 0);
    let exec = Exec::stand_in(scratch.path());
    let tree = tree(&folders, "prep-0");
    assert_eq!(
        runner(&exec).run(&folders, &mut FakeIo::new(), prep()),
        Ok(None)
    );
    let plan = folders.run().path().join("stage/prep-0.json");
    for export in ["dir", "file", "link"] {
        std::fs::remove_file(&plan).unwrap();
        let hyprnux = tree.join("hyprnux");
        let _ = std::fs::remove_dir_all(&hyprnux);
        let _ = std::fs::remove_file(&hyprnux);
        match export {
            "dir" => std::fs::create_dir_all(hyprnux.join("export")).unwrap(),
            "file" => {
                std::fs::create_dir(&hyprnux).unwrap();
                std::fs::write(hyprnux.join("export"), b"").unwrap();
            }
            _ => std::os::unix::fs::symlink(scratch.path(), &hyprnux).unwrap(),
        }
        let refusal = refusal(runner(&exec).run(&folders, &mut FakeIo::new(), prep()));
        assert_eq!(refusal.code, AurRefusalCode::BuildFailed, "{export}");
        assert_eq!(refusal.detail.reason, Some(AurReason::Export));
        assert_eq!(refusal.detail.step, Some(BuildStep::Prep));
    }
}

/// The export is read from the step's tree only after a `0`, and only
/// from a tree owned by a container's range: this sandbox's is not one.
#[test]
fn an_export_is_collected_from_the_steps_tree_after_a_success() {
    let (scratch, _root, folders) = bench("aur-runner-collect");
    fixtures(scratch.path(), 0);
    let exec = Exec::stand_in(scratch.path());
    let plan = folders.run().path().join("stage/evaluate-0.json");
    // No tree: nothing was exported.
    let refusal_of = |io: &mut FakeIo| refusal(runner(&exec).run(&folders, io, evaluate()));
    let missing = refusal_of(&mut FakeIo::new());
    assert_eq!(missing.detail.reason, Some(AurReason::Export));
    assert_eq!(missing.detail.step, Some(BuildStep::Evaluate));
    // A tree that is not a container's.
    std::fs::remove_file(&plan).unwrap();
    let tree = tree(&folders, "evaluate-0");
    std::fs::create_dir_all(tree.join("hyprnux/export")).unwrap();
    std::fs::write(tree.join("hyprnux/export/srcinfo"), b"pkgbase = foo\n").unwrap();
    assert!(rustix::process::geteuid().as_raw() < RANGE_FIRST);
    let unowned = refusal_of(&mut FakeIo::new());
    assert_eq!(unowned.code, AurRefusalCode::BuildFailed);
    assert_eq!(unowned.detail.reason, Some(AurReason::Export));
    // A failed step: its exit, its export never looked at.
    std::fs::remove_file(&plan).unwrap();
    std::fs::write(scratch.path().join("fake/stage.exit"), "89").unwrap();
    let failed = refusal_of(&mut FakeIo::new());
    assert_eq!(failed.detail.reason, Some(AurReason::StepFailed));
}

#[test]
fn the_console_is_relayed_line_by_line_cut_and_cleaned() {
    let (scratch, _root, folders) = bench("aur-runner-relay");
    stand_in(
        scratch.path(),
        "printf 'one\\n\\033[31mred\\033[0m\\n'\nprintf 'warn\\n' >&2\nhead -c 9000 /dev/zero | tr '\\0' x\nprintf '\\nlast'",
    );
    let exec = Exec::stand_in(scratch.path());
    let mut io = FakeIo::new();
    assert_eq!(runner(&exec).run(&folders, &mut io, init()), Ok(None));
    let texts = io.texts();
    assert_eq!(texts.len(), 5, "{texts:?}");
    assert_eq!(&texts[..2], ["one", "red"]);
    assert!(texts.contains(&"warn") && texts.contains(&"last"));
    let warn = io.lines.iter().find(|line| line.text == "warn").unwrap();
    assert_eq!(warn.stream, LineStream::Stderr);
    let long = texts.iter().find(|text| text.starts_with('x')).unwrap();
    assert!(long.len() <= crate::process::RELAY_LINE_MAX);
    assert!(long.ends_with(crate::process::RELAY_CUT_MARK));
}

/// A container that ends on `SIGTERM`, and one that ignores it.
#[test]
fn a_cancel_stops_the_container_and_kills_it_when_it_stays() {
    for (trap, stopped) in [
        ("trap 'echo term >> {log}; exit 143' TERM", true),
        ("trap '' TERM", false),
    ] {
        let (scratch, _root, folders) = bench("aur-runner-cancel");
        let log = scratch.path().join("fake/term");
        let trap = trap.replace("{log}", &format!("'{}'", log.display()));
        stand_in(
            scratch.path(),
            &format!("{trap}\necho up\nwhile :; do sleep 0.05; done"),
        );
        let exec = Exec::stand_in(scratch.path());
        let mut io = FakeIo::new();
        io.cancel_on = Some("up");
        let started = Instant::now();
        let ended = quick(&exec, Step::runtime_max).run(&folders, &mut io, prep());
        assert_eq!(ended, Err(Stop::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(log.exists(), stopped);
        assert_eq!(io.texts(), ["up"]);
        assert_eq!(scope_calls(scratch.path()), scope_stopped("prep-0"));
    }
}

#[test]
fn an_app_that_no_longer_reads_stops_the_container() {
    let (scratch, _root, folders) = bench("aur-runner-gone");
    stand_in(
        scratch.path(),
        "trap 'exit 143' TERM\necho up\nwhile :; do sleep 0.05; done",
    );
    let exec = Exec::stand_in(scratch.path());
    let mut io = FakeIo::new();
    io.gone = true;
    let started = Instant::now();
    let ended = quick(&exec, Step::runtime_max).run(&folders, &mut io, init());
    assert_eq!(ended, Err(Stop::Cancelled));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_step_past_its_deadline_is_stopped_as_a_timeout() {
    let (scratch, _root, folders) = bench("aur-runner-deadline");
    stand_in(
        scratch.path(),
        "trap 'exit 143' TERM\nwhile :; do sleep 0.05; done",
    );
    let exec = Exec::stand_in(scratch.path());
    let started = Instant::now();
    let ended =
        quick(&exec, |_| Duration::from_millis(300)).run(&folders, &mut FakeIo::new(), evaluate());
    assert!(started.elapsed() >= Duration::from_millis(300));
    assert_eq!(ended, Err(timeout(Step::Evaluate(n0()))));
    let refusal = refusal(ended);
    assert_eq!(refusal.code, AurRefusalCode::Timeout);
    assert_eq!(refusal.detail.step, Some(BuildStep::Evaluate));
}

/// `Prep` and `Build` share the build's total: once spent, the next one
/// never starts. `Init` counts toward none.
#[test]
fn the_builds_total_is_shared_by_its_steps() {
    let (scratch, _root, folders) = bench("aur-runner-total");
    stand_in(
        scratch.path(),
        "trap 'exit 143' TERM\nwhile :; do sleep 0.05; done",
    );
    let exec = Exec::stand_in(scratch.path());
    let mut runner = quick(&exec, Step::runtime_max);
    runner.timing.build_total = Duration::from_millis(300);
    let ended = runner.run(&folders, &mut FakeIo::new(), prep());
    assert_eq!(ended, Err(timeout(Step::Prep(n0()))));
    assert_eq!(starts(scratch.path()), 1);
    let build = Step::Build(n0());
    assert_eq!(runner.allowed(build), Err(timeout(build)));
    assert_eq!(runner.allowed(Step::Init), Ok(Step::Init.runtime_max()));
    assert_eq!(
        runner.allowed(Step::Fetch(n0())),
        Ok(Step::Fetch(n0()).runtime_max())
    );
    // A fresh build's runner: each step's own `RuntimeMaxSec` first.
    let fresh = SystemContainers::new(&exec);
    assert_eq!(fresh.allowed(build), Ok(Duration::from_secs(7200)));
    let mut spent = SystemContainers::new(&exec);
    spent.spend(Step::Fetch(n0()), Duration::from_secs(2 * 3600 - 60));
    assert_eq!(
        spent.allowed(Step::Fetch(n0())),
        Ok(Duration::from_secs(60))
    );
    spent.spend(Step::Build(n0()), Duration::from_secs(4 * 3600));
    assert_eq!(
        spent.allowed(Step::Prep(n0())),
        Err(timeout(Step::Prep(n0())))
    );
}
