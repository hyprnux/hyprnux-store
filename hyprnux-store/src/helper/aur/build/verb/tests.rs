//! The verb's lifecycle on a sandbox: B1 and B2 for real, B3 stopped by
//! the refusing runner at its first pacman run, B13 always, so no step can
//! start a process.

use std::os::unix::net::UnixStream;

use super::testing::*;
use super::*;
use crate::helper::aur::build::checks::fake::FakeChecks;
use crate::helper::aur::build::container::{self, SignedStep};
use crate::helper::aur::build::runner::fake::{FakeContainers, Ran as RunAsked, Scripted};
use crate::helper::aur::build::runner::Export;
use crate::helper::aur::build::step::Step;
use crate::helper::aur::protocol::AurDetail;
use crate::helper::aur::stage::plan::StagePlan;
use crate::helper::protocol::{LineStream, NoFields};
use crate::helper::signals::Signals;
use crate::url::PublicUrl;

/// How a run ended: the verb's end, the lines it sent.
struct Ran {
    ended: Result<(), Stop>,
    sent: Vec<AurHelperMessage>,
}

/// `serve_with` on `app` (the recipe bytes, then whatever follows), the
/// app's end left open unless `close`, a signal pending when `signal`.
fn serve_on(root: &HelperRoot, app: &[u8], close: bool, signal: bool) -> Ran {
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    theirs.write_all(app).unwrap();
    if close {
        theirs.shutdown(std::net::Shutdown::Write).unwrap();
    }
    let (signals, mut feed) = Signals::by_hand().unwrap();
    if signal {
        feed.write_all(&[1]).unwrap();
    }
    let mut lines = LineReader::new(ours);
    let mut out = Vec::new();
    let nodes = [node()];
    let ended = serve_with(
        &mut lines,
        &mut out,
        signals.fd(),
        root,
        &Exec::Refuse,
        &nodes,
        1000,
        new_build_id().unwrap(),
        seams(plenty, FakeContainers::default()),
    );
    drop(theirs);
    let sent = out
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| wire::parse::<AurHelperMessage>(line).unwrap())
        .collect();
    Ran { ended, sent }
}

fn preparing() -> AurHelperMessage {
    AurHelperMessage::Phase(AurPhaseMessage {
        phase: AurPhase::Preparing,
        node: None,
    })
}

#[test]
fn b1_and_b2_run_then_the_refusing_runner_stops_b3_and_b13_leaves_nothing() {
    let (scratch, root) = sandbox("aur-verb-b3", true);
    let ran = serve_on(&root, &recipe(), false, false);
    // B3's download is refused, never run for real.
    assert_eq!(
        ran.ended,
        Err(Stop::Internal(
            "pacman did not start: not run: this runner starts nothing (a root run)".to_string()
        ))
    );
    assert_eq!(ran.sent, [preparing()]);
    nothing_left(&scratch);
    // B2 ran: the shared folders and the machine's lock are there.
    assert_eq!(
        entries(&scratch, "var/lib/hyprnux-store/aurbuild"),
        [".lock", "trees"]
    );
}

#[test]
fn a_recipe_that_changed_refuses_before_any_folder() {
    let (scratch, root) = sandbox("aur-verb-recipe", true);
    let mut bytes = recipe();
    bytes[0] ^= 1;
    let ran = serve_on(&root, &bytes, false, false);
    assert_eq!(ran.ended, Err(Stop::check(AurReason::RecipeChanged)));
    assert_eq!(ran.sent, []);
    assert_eq!(entries(&scratch, "var/cache"), Vec::<String>::new());
    assert_eq!(entries(&scratch, "var/lib"), Vec::<String>::new());
    nothing_left(&scratch);
}

#[test]
fn a_signal_or_a_closed_app_cancels_before_b2() {
    for (close, signal) in [(false, true), (true, false)] {
        let (scratch, root) = sandbox("aur-verb-cancel", true);
        let ran = serve_on(&root, &recipe(), close, signal);
        assert_eq!(ran.ended, Err(Stop::Cancelled), "{close} {signal}");
        assert_eq!(ran.sent, []);
        assert_eq!(entries(&scratch, "var/cache"), Vec::<String>::new());
        nothing_left(&scratch);
    }
}

#[test]
fn a_cancel_line_after_the_recipes_cancels() {
    let (scratch, root) = sandbox("aur-verb-cancel-line", true);
    let mut app = recipe();
    app.extend(wire::to_line(&AurClientMessage::Cancel(NoFields {})));
    let ran = serve_on(&root, &app, false, false);
    assert_eq!(ran.ended, Err(Stop::Cancelled));
    assert_eq!(ran.sent, []);
    nothing_left(&scratch);
}

#[test]
fn no_build_account_refuses_and_b13_removes_what_b2_made() {
    let (scratch, root) = sandbox("aur-verb-account", false);
    let ran = serve_on(&root, &recipe(), false, false);
    let Err(Stop::Refused(refusal)) = ran.ended else {
        panic!("{:?}", ran.ended);
    };
    assert_eq!(refusal.code, AurRefusalCode::UnsafeInstall);
    assert_eq!(
        refusal.detail,
        AurDetail {
            reason: Some(AurReason::BuildAccount),
            ..AurDetail::default()
        }
    );
    assert_eq!(ran.sent, [preparing()]);
    nothing_left(&scratch);
}

#[test]
fn b2_holds_the_account_to_the_install_s_rule() {
    let line = "hyprnux-aurbuild:x:961:961:Hyprnux Store community builds:/:/usr/bin/nologin";
    for (passwd, group) in [
        // A member of `docker`: the checker unit would run with it.
        (
            PASSWD.to_string(),
            format!("{GROUP}docker:x:970:hyprnux-aurbuild\n"),
        ),
        (
            PASSWD.to_string(),
            format!("{GROUP}wheel:x:998:alice,hyprnux-aurbuild\n"),
        ),
        // The install's other spelling of nologin, which neither takes now.
        (
            PASSWD.replace(line, &line.replace("/usr/bin/nologin", "/usr/sbin/nologin")),
            GROUP.to_string(),
        ),
        // A line elsewhere that does not read as one.
        (format!("{PASSWD}broken line\n"), GROUP.to_string()),
        // pasta's account: missing, in another group, or
        // with a shell.
        (
            PASSWD
                .lines()
                .filter(|line| !line.starts_with("hyprnux-aurnet:"))
                .map(|line| format!("{line}\n"))
                .collect(),
            GROUP.to_string(),
        ),
        (
            PASSWD.to_string(),
            format!("{GROUP}wheel:x:998:alice,hyprnux-aurnet\n"),
        ),
        (
            PASSWD.replace(
                "builds network:/:/usr/bin/nologin",
                "builds network:/:/usr/bin/bash",
            ),
            GROUP.to_string(),
        ),
    ] {
        let (scratch, root) = sandbox("aur-verb-account-rule", true);
        let etc = scratch.path().join("etc");
        std::fs::write(etc.join("passwd"), &passwd).unwrap();
        std::fs::write(etc.join("group"), &group).unwrap();
        let ran = serve_on(&root, &recipe(), false, false);
        let Err(Stop::Refused(refusal)) = ran.ended else {
            panic!("{passwd}{group}: {:?}", ran.ended);
        };
        assert_eq!(refusal.code, AurRefusalCode::UnsafeInstall);
        assert_eq!(refusal.detail.reason, Some(AurReason::BuildAccount));
        assert_eq!(ran.sent, [preparing()]);
        nothing_left(&scratch);
    }
}

#[test]
fn too_little_space_refuses_and_leaves_nothing() {
    let (scratch, root) = sandbox("aur-verb-space", true);
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    theirs.write_all(&recipe()).unwrap();
    let (signals, _feed) = Signals::by_hand().unwrap();
    let mut lines = LineReader::new(ours);
    let mut out = Vec::new();
    let ended = serve_with(
        &mut lines,
        &mut out,
        signals.fd(),
        &root,
        &Exec::Refuse,
        &[node()],
        1000,
        new_build_id().unwrap(),
        seams(|_, _| Ok(folders::SPACE_MIN - 1), FakeContainers::default()),
    );
    let Err(Stop::Refused(refusal)) = ended else {
        panic!("{ended:?}");
    };
    assert_eq!(refusal.detail.reason, Some(AurReason::DiskSpace));
    nothing_left(&scratch);
    drop(theirs);
}

/// A step runs through the build's runner: its lines are relayed as
/// `line`, its argv and plan reach the runner, and a step the runner was
/// not scripted for refuses instead of running; an unscripted check
/// refuses too.
#[test]
fn a_step_runs_through_the_runner_and_relays_its_lines() {
    let init = Scripted {
        lines: vec!["base ready".into()],
        ..Scripted::ends(Step::Init, Ok(None))
    };
    let containers = FakeContainers::new([init]);
    let log = containers.log();
    let ((want, ran, again, checked), sent) = with_host(
        "aur-verb-runner",
        &[node()],
        b"",
        containers,
        FakeChecks::default(),
        |host| {
            assert!(host.steps.snapshot.is_none());
            let argv = container::signed(&host.id, SignedStep::Init, host.limits);
            let want = argv.to_vec();
            let ran = host.run_step(StepRun {
                argv: argv.clone(),
                plan: StagePlan::Init,
                export: Export::Nothing,
            });
            let again = host.run_step(StepRun {
                argv,
                plan: StagePlan::Init,
                export: Export::Nothing,
            });
            let checked = host
                .checks
                .srcinfo(NodeIndex::new(0).unwrap(), SRCINFO)
                .map(|_| ());
            (want, ran, again, checked)
        },
    );
    assert_eq!(ran, Ok(None));
    assert!(matches!(again, Err(Stop::Internal(_))), "{again:?}");
    assert!(matches!(checked, Err(Stop::Internal(_))), "{checked:?}");
    let asked = RunAsked {
        step: Step::Init,
        argv: want,
        plan: StagePlan::Init,
    };
    assert_eq!(*log.borrow(), [asked.clone(), asked]);
    assert_eq!(
        sent,
        [AurHelperMessage::Line(RelayedLine {
            stream: LineStream::Stdout,
            text: "base ready".into(),
        })]
    );
}

/// What B5 hands on: the remote sources, a local file left out.
#[test]
fn the_announced_sources_say_what_fetches() {
    let local = shared::AnnouncedSource {
        index: 0,
        kind: shared::AnnouncedKind::Local {
            name: "foo.patch".parse().unwrap(),
        },
    };
    let remote = shared::AnnouncedSource {
        index: 1,
        kind: shared::AnnouncedKind::File {
            name: "foo-1.tar.gz".parse().unwrap(),
            url: PublicUrl::try_from("https://example.org/foo-1.tar.gz".to_string()).unwrap(),
            sum: None,
        },
    };
    let mut announced = shared::Announced {
        base: "foo".parse().unwrap(),
        version: "1-1".parse().unwrap(),
        pkgnames: vec!["foo".parse().unwrap()],
        sources: vec![local.clone(), remote.clone()],
        needs: vec![],
        fetchers: vec![],
        builds_here: true,
        installs: vec![],
    };
    assert!(announced.fetches());
    assert_eq!(announced.remote().collect::<Vec<_>>(), [&remote]);
    announced.sources = vec![local];
    assert!(!announced.fetches());
}
