//! The AUR runner's client, its answers and its requests, with no process:
//! each client test plays the helper's lines in order and reads back what
//! the client does. The runs through `fake-pkexec` are `e2e_tests.rs`.

use std::fs;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use super::answers::{Answers, Reply};
use super::client::{Action, Client, Event, Run, RunEnd};
use super::*;
use crate::helper::aur::protocol::{AurHelperMessage, Bounded, RequestNode, RequestRecipeFile};
use crate::hex::hex;
use crate::planner::pacman_runner::BuildStop;
use crate::planner::{PasswordStep, Progress};
use crate::process::ExitKind;
use crate::test_support::fixtures_dir;

const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const HELLO: &str = r#"{"t":"hello","protocol":"aur.1","helper":"test"}"#;

/// A fixture of `tests/fixtures/aur/`, as the fake sends it: one line, `t`
/// first.
fn fixture_line(t: &str, path: &str) -> String {
    let body = fs::read_to_string(fixtures_dir().join("aur").join(path)).unwrap();
    let body = body.replace('\n', "");
    format!(r#"{{"t":"{t}",{}"#, body.strip_prefix('{').unwrap())
}

fn plan_line() -> String {
    fixture_line("build_plan", "build/plan.json")
}

fn built_line() -> String {
    fixture_line("built", "build/built.json")
}

fn outcome_line() -> String {
    fixture_line("outcome", "install/outcome.json")
}

fn built() -> Built {
    serde_json::from_str(&fs::read_to_string(fixtures_dir().join("aur/build/built.json")).unwrap())
        .unwrap()
}

/// The request the plan fixture answers: `foo` (with the network) needs
/// `libbar`, each with one recipe file of `sizes`.
fn request_build(sizes: [u64; 2]) -> RequestBuild {
    let node = |base: &str, aur_deps: Vec<u64>, network, size| RequestNode {
        base: base.into(),
        aur_deps,
        network,
        ignore_arch: false,
        files: vec![RequestRecipeFile {
            name: "PKGBUILD".into(),
            size,
            sha256: SHA.into(),
        }],
    };
    RequestBuild {
        nodes: vec![
            node("foo", vec![1], true, sizes[0]),
            node("libbar", Vec::new(), false, sizes[1]),
        ],
    }
}

/// The job of `foo`, its recipe bytes `foo!!` and `bar`.
fn job() -> AurJob {
    AurJob::new(
        request_build([5, 3]),
        b"foo!!bar".to_vec(),
        vec!["foo".parse().unwrap()],
        true,
        AurAssumed {
            pacman_enabled: Some(true),
            aur_enabled: Some(true),
            aur_build_network: Some(true),
        },
    )
}

fn files() -> Vec<String> {
    vec![
        "foo-1.0-1-x86_64.pkg.tar.zst".into(),
        "libbar-2.0-1-x86_64.pkg.tar.zst".into(),
    ]
}

/// Each action in a few words, to compare a batch at a glance.
fn show(actions: Vec<Action>) -> Vec<String> {
    let text = |line: &[u8]| String::from_utf8_lossy(line).trim_end().to_string();
    actions
        .into_iter()
        .map(|action| match action {
            Action::Write(line) => format!("write {}", text(&line)),
            Action::WriteRecipe => "recipe".into(),
            Action::WritePackage => "package".into(),
            Action::Confirm(line) => format!("confirm {}", text(&line)),
            Action::Report(Progress::Aur(AurProgress::Phase(phase))) => {
                format!("phase {:?} {:?}", phase.phase, phase.node.map(|n| n.get()))
            }
            Action::Report(Progress::Aur(AurProgress::Built(built))) => {
                format!("built {}", built.packages.as_slice().len())
            }
            Action::Report(progress) => format!("report {progress:?}"),
            Action::Authorized => "authorized".into(),
            Action::Interrupt => "interrupt".into(),
            Action::CloseStdin => "close".into(),
            Action::CheckCancel => "check".into(),
            Action::Ask {
                ask,
                report: Progress::Aur(AurProgress::ConfirmBuild { ask: asked, .. }),
            } => {
                assert_eq!(ask, asked);
                format!("ask {} build", ask.0)
            }
            Action::Ask {
                ask,
                report: Progress::Aur(AurProgress::ConfirmInstall { ask: asked, .. }),
            } => {
                assert_eq!(ask, asked);
                format!("ask {} install", ask.0)
            }
            Action::Ask { report, .. } => panic!("not a question: {report:?}"),
            Action::Finish(end) => format!("finish {end:?}"),
        })
        .collect()
}

fn line(client: &mut Client, text: &str) -> Vec<String> {
    show(client.on(Event::Line(text.as_bytes().to_vec())))
}

fn exited(client: &mut Client, code: i32) -> Vec<String> {
    show(client.on(Event::Exited(ExitKind::Code(code))))
}

fn sha256(line: &str) -> String {
    hex(&Sha256::digest(line.as_bytes()))
}

fn confirm(line: &str) -> String {
    format!(r#"{{"t":"confirm","hash":"{}"}}"#, sha256(line))
}

const CANCEL: &str = r#"write {"t":"cancel"}"#;

fn build_client() -> Client {
    Client::new(
        Run::Build(request_build([5, 3])),
        b"REQ\n".to_vec(),
        AskId(0),
    )
}

fn install_client() -> Client {
    Client::new(Run::Install { files: files() }, b"REQ\n".to_vec(), AskId(1))
}

fn accepted(id: &str) -> String {
    format!(r#"{{"t":"accepted","id":"{id}"}}"#)
}

const BUILD_ID: &str = "5b0f1e2d3c4a59687a8b9cadbecfd0e1";
const INSTALL_ID: &str = "6c1f2e3d4b5a69788b9cadbecfd0e1f2";

/// A build client up to its question.
fn build_at_question() -> Client {
    let mut client = build_client();
    client.on(Event::Started);
    line(&mut client, HELLO);
    line(&mut client, &accepted(BUILD_ID));
    let asked = line(&mut client, &plan_line());
    assert_eq!(asked.last().unwrap(), "ask 0 build", "{asked:?}");
    client
}

/// An install client up to its question.
fn install_at_question() -> Client {
    let mut client = install_client();
    client.on(Event::Started);
    line(&mut client, HELLO);
    line(&mut client, &accepted(INSTALL_ID));
    let asked = line(&mut client, &outcome_line());
    assert_eq!(asked.last().unwrap(), "ask 1 install", "{asked:?}");
    client
}

// ---------------------------------------------------------------------------
// The fixtures

/// The fixtures the fake sends read as the protocol's messages, and agree
/// with each other: the plan answers the request, `built` is the plan's
/// build, and the outcome names what the install asks for.
#[test]
fn the_aur_fixtures_are_the_protocols_messages() {
    let Ok(AurHelperMessage::BuildPlan(plan)) = protocol::parse(plan_line().as_bytes()) else {
        panic!("not a build_plan")
    };
    let Ok(AurHelperMessage::Built(built)) = protocol::parse(built_line().as_bytes()) else {
        panic!("not a built")
    };
    let Ok(AurHelperMessage::Outcome(outcome)) = protocol::parse(outcome_line().as_bytes()) else {
        panic!("not an outcome")
    };
    assert_eq!(plan.id.as_str(), BUILD_ID);
    assert_eq!(built.id, plan.id);
    assert_eq!(outcome.id.as_str(), INSTALL_ID);
    let (names, _) = install_request(&job(), &built).unwrap();
    assert_eq!(names, files());
    let shown: Vec<&str> = outcome
        .files
        .as_slice()
        .iter()
        .map(|f| f.as_str())
        .collect();
    assert_eq!(shown, files());
}

// ---------------------------------------------------------------------------
// The build's client

#[test]
fn a_build_writes_its_request_and_recipe_after_hello_then_asks_at_its_plan() {
    let mut client = build_client();
    assert_eq!(
        show(client.on(Event::Started)),
        [format!(
            "report {:?}",
            Progress::Password(PasswordStep::Asked)
        )]
    );
    assert_eq!(
        line(&mut client, HELLO),
        [
            "authorized".to_string(),
            format!("report {:?}", Progress::Password(PasswordStep::Given)),
            r#"write {"t":"hello","protocol":"aur.1"}"#.into(),
            "write REQ".into(),
            "recipe".into(),
        ]
    );
    assert_eq!(
        line(&mut client, &accepted(BUILD_ID)),
        [format!(
            "report {:?}",
            Progress::Accepted(BUILD_ID.parse().unwrap())
        )]
    );
    assert_eq!(
        line(
            &mut client,
            r#"{"t":"phase","phase":"evaluating","node":1}"#
        ),
        ["phase Evaluating Some(1)"]
    );
    assert!(client.wants_cancel());
    let plan = plan_line();
    assert_eq!(
        line(&mut client, &plan),
        [
            format!("report Line(\"plan sha256 {}\")", sha256(&plan)),
            "ask 0 build".into(),
        ]
    );
    // The question watches the cancel itself.
    assert!(!client.wants_cancel());
    assert_eq!(
        show(client.on(Event::Answered(Reply::Confirm))),
        [format!("write {}", confirm(&plan))]
    );
    // A build changes nothing: still cancellable after its `confirm`.
    assert!(client.wants_cancel());
    assert!(!client.settled_unknown());
    assert_eq!(
        line(&mut client, r#"{"t":"phase","phase":"building","node":0}"#),
        ["phase Building Some(0)"]
    );
    assert_eq!(line(&mut client, &built_line()), ["built 3"]);
    let end = exited(&mut client, 0);
    assert_eq!(
        end,
        [format!(
            "finish {:?}",
            Ok::<_, StoreError>(RunEnd::Built(Box::new(built())))
        )]
    );
}

#[test]
fn a_cancel_at_the_build_question_cancels_the_helper() {
    for reply in [Reply::Cancel, Reply::Cancelled] {
        let mut client = build_at_question();
        assert_eq!(show(client.on(Event::Answered(reply))), [CANCEL, "close"]);
        assert_eq!(exited(&mut client, 8), ["finish Err(Cancelled)"]);
    }
}

#[test]
fn a_cancel_during_the_phases_cancels_the_helper() {
    let mut client = build_client();
    client.on(Event::Started);
    line(&mut client, HELLO);
    line(&mut client, &accepted(BUILD_ID));
    line(&mut client, r#"{"t":"phase","phase":"fetching"}"#);
    assert_eq!(show(client.on(Event::CancelRequested)), [CANCEL, "close"]);
    // What comes after is dropped; any exit ends it as cancelled.
    assert!(line(&mut client, &plan_line()).is_empty());
    assert_eq!(exited(&mut client, 8), ["finish Err(Cancelled)"]);
}

#[test]
fn a_cancel_while_the_build_runs_cancels_the_helper() {
    let mut client = build_at_question();
    client.on(Event::Answered(Reply::Confirm));
    assert_eq!(show(client.on(Event::CancelRequested)), [CANCEL, "close"]);
    assert_eq!(exited(&mut client, 8), ["finish Err(Cancelled)"]);
}

/// The helper is still read while the person reads its question: when it
/// stops first (its deadline, its `cancelled`, its end), the run ends as
/// [`HelperFailure::Stopped`] at once, with nothing written.
#[test]
fn a_helper_that_stops_during_the_question_ends_the_run_unanswered() {
    let timeout = r#"{"t":"refused","code":"timeout","detail":{}}"#;
    let cancelled = r#"{"t":"cancelled"}"#;
    for at_question in [build_at_question, install_at_question] {
        for (said, code) in [(Some(timeout), 8), (Some(cancelled), 8), (None, 1)] {
            let mut client = at_question();
            assert!(client.asking());
            // What it relays meanwhile is shown; the question stays.
            assert_eq!(
                show(client.on(Event::Stderr("still here".into()))),
                [r#"report Line("still here")"#]
            );
            assert!(client.asking());
            if let Some(said) = said {
                let shown = line(&mut client, said);
                assert!(
                    shown.iter().all(|action| action.starts_with("report ")),
                    "{shown:?}"
                );
                assert!(!client.asking());
            }
            assert_eq!(
                exited(&mut client, code),
                ["finish Err(Helper(Stopped))"],
                "{said:?}"
            );
        }
        // Any other message is out of its turn.
        let mut client = at_question();
        assert_eq!(line(&mut client, HELLO), [CANCEL, "close"]);
        assert_eq!(exited(&mut client, 8), ["finish Err(Helper(Protocol))"]);
    }
}

/// A plan that is not the request's (another network, another arch choice,
/// another id, a node short) is never asked: cancelled as a protocol failure.
#[test]
fn a_plan_that_is_not_the_requests_is_refused() {
    let plan = plan_line();
    let other_network = plan.replacen(r#""network": true"#, r#""network": false"#, 1);
    let other_arch = plan.replacen(r#""ignore_arch": false"#, r#""ignore_arch": true"#, 1);
    let other_id = plan.replacen(BUILD_ID, "00000000000000000000000000000000", 1);
    assert_ne!(other_network, plan);
    assert_ne!(other_arch, plan);
    for changed in [other_network, other_arch, other_id] {
        let mut client = build_client();
        client.on(Event::Started);
        line(&mut client, HELLO);
        line(&mut client, &accepted(BUILD_ID));
        assert_eq!(line(&mut client, &changed), [CANCEL, "close"]);
        assert_eq!(exited(&mut client, 8), ["finish Err(Helper(Protocol))"]);
    }
    let mut client = Client::new(
        Run::Build(RequestBuild {
            nodes: request_build([5, 3]).nodes[..1].to_vec(),
        }),
        b"REQ\n".to_vec(),
        AskId(0),
    );
    client.on(Event::Started);
    line(&mut client, HELLO);
    line(&mut client, &accepted(BUILD_ID));
    assert_eq!(line(&mut client, &plan), [CANCEL, "close"]);
}

#[test]
fn a_plan_before_accepted_or_built_of_another_id_is_refused() {
    let mut client = build_client();
    client.on(Event::Started);
    line(&mut client, HELLO);
    assert_eq!(line(&mut client, &plan_line()), [CANCEL, "close"]);

    let mut client = build_at_question();
    client.on(Event::Answered(Reply::Confirm));
    let other = built_line().replacen(BUILD_ID, "00000000000000000000000000000000", 1);
    assert_eq!(line(&mut client, &other), [CANCEL, "close"]);
}

/// The refusals end with their own failure, at their own exit: a stopped
/// build by its group, a failed one, a wrong hash a protocol failure.
#[test]
fn the_builds_refusals_end_as_their_codes_say() {
    for (refusal, exit, end) in [
        (
            r#"{"t":"refused","code":"build_check","detail":{"reason":"system_outdated"}}"#,
            6,
            StoreError::Helper(HelperFailure::BuildStopped(BuildStop::SystemOutdated)),
        ),
        (
            r#"{"t":"refused","code":"build_failed","detail":{"reason":"fetch_failed","node":0}}"#,
            12,
            StoreError::Helper(HelperFailure::BuildFailed),
        ),
        (
            r#"{"t":"refused","code":"hash","detail":{}}"#,
            6,
            StoreError::Helper(HelperFailure::Protocol),
        ),
    ] {
        let finish = format!("finish {:?}", Err::<RunEnd, _>(end));
        // Before the plan, and after the confirm.
        let mut client = build_client();
        client.on(Event::Started);
        line(&mut client, HELLO);
        line(&mut client, &accepted(BUILD_ID));
        let shown = line(&mut client, refusal);
        assert!(shown[0].starts_with("report Line("), "{shown:?}");
        assert_eq!(exited(&mut client, exit), std::slice::from_ref(&finish));

        let mut client = build_at_question();
        client.on(Event::Answered(Reply::Confirm));
        line(&mut client, refusal);
        assert_eq!(exited(&mut client, exit), [finish]);
    }
    // The wrong exit for the code: the protocol broke.
    let mut client = build_at_question();
    client.on(Event::Answered(Reply::Confirm));
    line(
        &mut client,
        r#"{"t":"refused","code":"build_failed","detail":{}}"#,
    );
    assert_eq!(exited(&mut client, 6), ["finish Err(Helper(Protocol))"]);
}

#[test]
fn pkexecs_own_codes_and_another_protocol_end_before_any_request() {
    for (code, end) in [
        (126, "finish Err(PasswordDismissed)"),
        (127, "finish Err(Helper(AuthFailed))"),
        (1, "finish Err(Helper(Launch))"),
    ] {
        let mut client = build_client();
        client.on(Event::Started);
        assert_eq!(exited(&mut client, code), [end]);
    }
    let mut client = build_client();
    client.on(Event::Started);
    assert_eq!(
        line(&mut client, r#"{"t":"hello","protocol":1,"helper":"x"}"#),
        ["authorized", "close"]
    );
    assert_eq!(
        exited(&mut client, 3),
        ["finish Err(Helper(VersionMismatch))"]
    );
}

#[test]
fn a_cancel_at_the_password_prompt_interrupts_pkexec() {
    let mut client = build_client();
    client.on(Event::Started);
    assert_eq!(show(client.on(Event::CancelRequested)), ["interrupt"]);
    assert!(show(client.on(Event::Interrupted(crate::process::Interrupt::Sent))).is_empty());
    assert_eq!(exited(&mut client, 126), ["finish Err(Cancelled)"]);
}

// ---------------------------------------------------------------------------
// The install's client

#[test]
fn an_install_checks_the_cancel_then_crosses_and_confirms_in_one_batch() {
    let mut client = install_client();
    client.on(Event::Started);
    // No recipe after an install's request.
    assert_eq!(line(&mut client, HELLO).last().unwrap(), "write REQ");
    line(&mut client, &accepted(INSTALL_ID));
    assert_eq!(
        line(&mut client, r#"{"t":"cancellable","value":true}"#),
        ["report Cancellable(true)"]
    );
    let outcome = outcome_line();
    assert_eq!(
        line(&mut client, &outcome),
        [
            format!("report Line(\"plan sha256 {}\")", sha256(&outcome)),
            "ask 1 install".into(),
        ]
    );
    assert_eq!(show(client.on(Event::Answered(Reply::Confirm))), ["check"]);
    assert_eq!(
        show(client.on(Event::CancelChecked { cancelled: false })),
        [
            "report Cancellable(false)".to_string(),
            format!("confirm {}", confirm(&outcome)),
        ]
    );
    assert!(show(client.on(Event::Confirmed)).is_empty());
    assert!(client.settled_unknown());
    assert!(!client.wants_cancel());
    line(&mut client, r#"{"t":"cancellable","value":false}"#);
    assert_eq!(
        line(&mut client, r#"{"t":"phase","phase":"committing"}"#),
        ["phase Committing None"]
    );
    assert!(line(
        &mut client,
        r#"{"t":"result","status":"done","changed":["foo","libbar"],"pacnew":[],"hook_failures":[],"store_updated":false}"#
    )
    .is_empty());
    let [end] = &exited(&mut client, 0)[..] else {
        panic!()
    };
    assert!(
        end.starts_with("finish Ok(Installed(StepEnd { problems: None"),
        "{end}"
    );
}

#[test]
fn a_cancel_at_the_install_question_or_its_check_cancels_the_helper() {
    for reply in [Reply::Cancel, Reply::Cancelled] {
        let mut client = install_at_question();
        assert_eq!(show(client.on(Event::Answered(reply))), [CANCEL, "close"]);
        assert!(!client.settled_unknown());
        assert_eq!(exited(&mut client, 8), ["finish Err(Cancelled)"]);
    }
    let mut client = install_at_question();
    client.on(Event::Answered(Reply::Confirm));
    assert_eq!(
        show(client.on(Event::CancelChecked { cancelled: true })),
        [CANCEL, "close"]
    );
    assert_eq!(exited(&mut client, 8), ["finish Err(Cancelled)"]);
}

#[test]
fn an_outcome_that_is_not_the_requests_is_refused() {
    let outcome = outcome_line();
    let other_files = outcome.replacen(
        r#""files": ["foo-1.0-1-x86_64.pkg.tar.zst", "libbar-2.0-1-x86_64.pkg.tar.zst"]"#,
        r#""files": ["libbar-2.0-1-x86_64.pkg.tar.zst", "foo-1.0-1-x86_64.pkg.tar.zst"]"#,
        1,
    );
    let other_verb = outcome.replacen(r#""verb": "install_aur""#, r#""verb": "install""#, 1);
    assert_ne!(other_files, outcome);
    assert_ne!(other_verb, outcome);
    for changed in [other_files, other_verb, plan_line()] {
        let mut client = install_client();
        client.on(Event::Started);
        line(&mut client, HELLO);
        line(&mut client, &accepted(INSTALL_ID));
        assert_eq!(line(&mut client, &changed), [CANCEL, "close"]);
    }
}

/// A broken line after the install's `confirm`: nobody can say what was
/// done.
#[test]
fn a_broken_line_after_the_install_confirm_is_unsettled() {
    let mut client = install_at_question();
    client.on(Event::Answered(Reply::Confirm));
    client.on(Event::CancelChecked { cancelled: false });
    client.on(Event::Confirmed);
    assert!(line(&mut client, "not json").is_empty());
    assert_eq!(exited(&mut client, 0), ["finish Err(Helper(Unsettled))"]);
}

// ---------------------------------------------------------------------------
// The answers

#[test]
fn an_answer_is_taken_only_for_the_open_question_and_only_once() {
    let answers = Answers::new().unwrap();
    assert!(answers.give(AurAnswer::Confirm(AskId(0))).is_err());
    answers.open(AskId(1));
    assert!(answers.give(AurAnswer::Confirm(AskId(0))).is_err());
    assert_eq!(answers.take(), None);
    answers.give(AurAnswer::Confirm(AskId(1))).unwrap();
    assert!(answers.give(AurAnswer::Cancel(AskId(1))).is_err());
    assert_eq!(answers.take(), Some(Reply::Confirm));
    // Closed by the take.
    assert!(answers.give(AurAnswer::Confirm(AskId(1))).is_err());
    assert_eq!(answers.take(), None);

    answers.open(AskId(2));
    answers.give(AurAnswer::Cancel(AskId(2))).unwrap();
    assert_eq!(answers.take(), Some(Reply::Cancel));
    // Closed without an answer (the helper stopped first): refused.
    answers.open(AskId(3));
    answers.close();
    assert!(answers.give(AurAnswer::Confirm(AskId(3))).is_err());
}

#[test]
fn the_wake_descriptor_is_readable_from_an_answer_to_its_take() {
    let answers = Arc::new(Answers::new().unwrap());
    let readable = |answers: &Answers| {
        let mut fds = [rustix::event::PollFd::from_borrowed_fd(
            answers.wake(),
            rustix::event::PollFlags::IN,
        )];
        rustix::event::poll(&mut fds, Some(&rustix::time::Timespec::default())).unwrap() == 1
    };
    answers.open(AskId(0));
    assert!(!readable(&answers));
    let giver = {
        let answers = Arc::clone(&answers);
        std::thread::spawn(move || answers.give(AurAnswer::Confirm(AskId(0))).unwrap())
    };
    giver.join().unwrap();
    assert!(readable(&answers));
    assert_eq!(answers.take(), Some(Reply::Confirm));
    assert!(!readable(&answers));
}

// ---------------------------------------------------------------------------
// The requests

#[test]
fn a_build_request_is_refused_unless_the_recipe_is_its_files() {
    let line = build_request(&job()).unwrap();
    let text = String::from_utf8(line).unwrap();
    assert!(
        text.starts_with(r#"{"t":"request","verb":"build","scope":"system","build":"#),
        "{text}"
    );
    assert!(text.ends_with('\n'));

    let mut short = job();
    short.recipe.pop();
    assert!(matches!(build_request(&short), Err(StoreError::Refused(_))));

    let size = HELPER_BYTES_MAX + 1;
    let mut flood = job();
    flood.build = request_build([size - 3, 3]);
    flood.recipe = vec![b'x'; size as usize];
    assert!(matches!(build_request(&flood), Err(StoreError::Refused(_))));
}

#[test]
fn an_install_asks_for_node_0s_packages_and_every_dependencys() {
    let (names, line) = install_request(&job(), &built()).unwrap();
    // `foo-docs` is node 0's, and not the action's.
    assert_eq!(names, files());
    let text = String::from_utf8(line).unwrap();
    assert!(text.contains(r#""verb":"install_aur""#), "{text}");
    assert!(text.contains(&format!(r#""build":"{BUILD_ID}""#)), "{text}");
    assert!(!text.contains("foo-docs"), "{text}");

    // None to install: refused before any password.
    let mut none = job();
    none.packages = vec!["other".parse().unwrap()];
    let mut built = built();
    let only_node_0: Vec<_> = built
        .packages
        .as_slice()
        .iter()
        .filter(|package| package.node.get() == 0)
        .cloned()
        .collect();
    built.packages = Bounded::new(only_node_0).unwrap();
    assert!(matches!(
        install_request(&none, &built),
        Err(StoreError::Refused(_))
    ));
}
