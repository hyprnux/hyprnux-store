//! The runner's loop and its client, against a scripted helper: no
//! process. Each test plays the helper's events in order and reads back,
//! in one journal, what the runner wrote to the helper and reported to the
//! job, and how the step ended.

use std::collections::VecDeque;
use std::fs;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

use super::*;
use crate::backend::pacman::argv::{PackageRemove, SyncInstall};
use crate::backend::pacman::helper_run::{ExpectedOutcome, HelperRun};
use crate::backend::pacman::index::InstallTarget;
use crate::backend::pacman::keyring::repair::KeyringName;
use crate::backend::transaction::{ChangeAction, PackageChange};
use crate::backend::transaction::{Step as PlanStep, StepCommand};
use crate::helper::exit::Exit;
use crate::helper::protocol::RemoveMode;
use crate::helper::protocol::{
    self, Accepted, Action as PlanAction, Cancellable, CommitResult, Detail, HelperHello,
    HelperMessage, KeyringOffer, KeyringRepairOffer, LineStream, NoFields, OfferedKey,
    OfferedKeyFiles, OfferedKeyring, OfferedPackage, Outcome, PacnewPath, Phase as HelperPhase,
    PhaseMessage, PlanRemoval, PlanReplacement, Reason, Refusal, RefusalCode, RelayedLine,
    ResultStatus,
};
use crate::helper::root::HelperRoot;
use crate::helper::third_party::ThirdParty;
use crate::hex::hex;
use crate::i18n::french_typography;
use crate::ident::TransactionId;
use crate::planner::aur_runner::AurAnswer;
use crate::planner::helper_client::hello_line;
use crate::planner::job::{Cancel, Recorder};
use crate::planner::{Problems, Progress, StepNote};
use crate::process::{Broken, Exec, ExitKind};
use crate::test_support::{fixtures_dir, keyring, pacman_sandbox, PacmanSandbox, Scratch};

// ---------------------------------------------------------------------------
// The scripted helper

/// One thing the helper (or the person) does, in order.
enum Step {
    /// The helper's next event.
    Event(HelperEvent),
    /// The person clicks Cancel: the event comes only while the runner
    /// watches the cancel descriptor, as the real `poll` gives it.
    Cancel,
    /// This stdout line, and the person's Cancel right after it was read.
    LineThenCancel(Vec<u8>),
    /// The person answers the keyring question last reported: « Update
    /// keys » (`true`) or Cancel (`false`). The event comes only while the
    /// runner watches the answers, as the real `poll` gives it.
    Click(bool),
    /// An answer to another question than the one reported (an old
    /// window's click): refused by the answers, so no event.
    ClickOther,
    /// The descriptors fail: `next` errors.
    Fail,
}

fn line(message: &HelperMessage) -> Step {
    Step::Event(HelperEvent::Line(bytes(message)))
}

fn raw(text: &[u8]) -> Step {
    Step::Event(HelperEvent::Line(text.to_vec()))
}

fn exit(code: i32) -> Step {
    Step::Event(HelperEvent::Exited(ExitKind::Code(code)))
}

/// A message's line, without its newline.
fn bytes(message: &HelperMessage) -> Vec<u8> {
    let mut line = protocol::to_line(message);
    line.pop();
    line
}

struct Scripted {
    steps: VecDeque<Step>,
    journal: Arc<Mutex<Vec<String>>>,
    cancel: Cancel,
    /// The cancel descriptor, as the runner watches it.
    cancel_fd: RawFd,
    /// The run's answers, when it can ask.
    answers: Option<Arc<Answers>>,
    /// The last keyring question reported.
    asked: Arc<Mutex<Option<AskId>>>,
    interrupt: Interrupt,
    /// Writes of lines that start with this fail.
    fail_writes: Option<&'static str>,
}

impl Scripted {
    fn note(&self, entry: String) {
        self.journal.lock().unwrap().push(entry);
    }
}

impl Helper for Scripted {
    fn authorized(&mut self) {
        self.note("authorized".into());
    }

    fn interrupt(&mut self) -> Interrupt {
        self.note("interrupt".into());
        self.interrupt
    }

    fn write_line(&mut self, line: &[u8]) -> Result<Written, ExecError> {
        assert_eq!(
            line.last(),
            Some(&b'\n'),
            "a written line ends with its newline"
        );
        self.note(format!(
            "write {}",
            String::from_utf8_lossy(&line[..line.len() - 1])
        ));
        if self
            .fail_writes
            .is_some_and(|start| line.starts_with(start.as_bytes()))
        {
            Err(ExecError::Io(std::io::ErrorKind::BrokenPipe))
        } else {
            Ok(Written::Sent)
        }
    }

    fn close_stdin(&mut self) {
        self.note("close".into());
    }

    fn next(&mut self, watch: &[BorrowedFd<'_>]) -> Result<HelperEvent, ExecError> {
        let watched = |fd: RawFd| watch.iter().any(|seen| seen.as_raw_fd() == fd);
        loop {
            match self
                .steps
                .pop_front()
                .expect("the runner read past the script")
            {
                Step::Event(event) => return Ok(event),
                Step::Cancel => {
                    self.cancel.cancel();
                    if watched(self.cancel_fd) {
                        return Ok(HelperEvent::CancelRequested);
                    }
                }
                Step::Click(update) => {
                    let answers = self.answers.clone().expect("a run that can ask");
                    let ask = self.asked.lock().unwrap().expect("a question reported");
                    let answer = if update {
                        AurAnswer::Confirm(ask)
                    } else {
                        AurAnswer::Cancel(ask)
                    };
                    let given = answers.give(answer);
                    self.note(format!("click {update} given {}", given.is_ok()));
                    if given.is_ok() && watched(answers.wake().as_raw_fd()) {
                        return Ok(HelperEvent::CancelRequested);
                    }
                }
                Step::ClickOther => {
                    let answers = self.answers.clone().expect("a run that can ask");
                    let ask = self.asked.lock().unwrap().expect("a question reported");
                    let given = answers.give(AurAnswer::Confirm(AskId(ask.0 ^ 1)));
                    self.note(format!("click other given {}", given.is_ok()));
                }
                Step::LineThenCancel(line) => {
                    self.cancel.cancel();
                    return Ok(HelperEvent::Line(line));
                }
                Step::Fail => return Err(ExecError::Io(std::io::ErrorKind::BrokenPipe)),
            }
        }
    }

    fn end(self) {
        self.note("end".into());
    }
}

struct FakeSides {
    wheel: Wheel,
    #[cfg(feature = "window-gate")]
    gate: gate::GateAnswer,
    #[cfg(feature = "window-gate")]
    journal: Arc<Mutex<Vec<String>>>,
}

impl Sides for FakeSides {
    fn wheel(&self) -> Wheel {
        self.wheel
    }

    #[cfg(feature = "window-gate")]
    fn gate(&self, outcome: &[u8], hash: &str, cancel: Option<BorrowedFd<'_>>) -> gate::GateAnswer {
        assert_eq!(hash, sha256(outcome));
        assert!(
            cancel.is_some(),
            "the gate waits with the cancel descriptor"
        );
        self.journal.lock().unwrap().push(format!("gate {hash}"));
        self.gate.clone()
    }
}

/// Refuses to record one report, as the journal does when it cannot write
/// a milestone.
struct FailOn(Progress);

impl Recorder for FailOn {
    fn record(&self, report: &Progress) -> Result<(), StoreError> {
        if *report == self.0 {
            Err(StoreError::NotRecorded)
        } else {
            Ok(())
        }
    }
}

struct NoFailure;

impl Recorder for NoFailure {
    fn record(&self, _: &Progress) -> Result<(), StoreError> {
        Ok(())
    }
}

struct Fixed(Vec<PlanProvider>);

impl Providers for Fixed {
    fn providers(&self, _: &[PlanPackage]) -> Vec<PlanProvider> {
        self.0.clone()
    }
}

/// One scripted run.
struct Case {
    steps: Vec<Step>,
    expected: ExpectedOutcome,
    wheel: Wheel,
    fail_on: Option<Progress>,
    /// Writes of lines that start with this fail.
    fail_writes: Option<&'static str>,
    interrupt: Interrupt,
    providers: Vec<PlanProvider>,
    /// The run is the window's, which can ask about a keyring offer.
    can_ask: bool,
    /// The request's family.
    family: Family,
    #[cfg(feature = "window-gate")]
    gate: gate::GateAnswer,
}

impl Case {
    fn new(steps: Vec<Step>) -> Self {
        Self {
            steps,
            can_ask: false,
            family: Family::Install,
            expected: expected(),
            wheel: Wheel::Unknown,
            fail_on: None,
            fail_writes: None,
            interrupt: Interrupt::Sent,
            providers: Vec::new(),
            #[cfg(feature = "window-gate")]
            gate: gate::GateAnswer::Go,
        }
    }

    fn run(self) -> Ran {
        let journal = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&journal);
        let recorder: Arc<dyn Recorder> = match self.fail_on {
            Some(progress) => Arc::new(FailOn(progress)),
            None => Arc::new(NoFailure),
        };
        let asked = Arc::new(Mutex::new(None));
        let last_ask = Arc::clone(&asked);
        let context = JobContext::with_recorder(
            Arc::new(move |progress| {
                if let Progress::KeyringOffer { ask, .. } = progress {
                    *last_ask.lock().unwrap() = Some(ask);
                }
                sink.lock().unwrap().push(format!("report {progress:?}"));
            }),
            recorder,
        );
        let answers = self.can_ask.then(|| Arc::new(Answers::new().unwrap()));
        let context = match &answers {
            Some(answers) => context.with_answers(Arc::clone(answers)),
            None => context,
        };
        let helper = Scripted {
            steps: self.steps.into(),
            journal: Arc::clone(&journal),
            cancel_fd: context.cancel_fd().unwrap().as_raw_fd(),
            answers,
            asked,
            cancel: context.canceller().clone(),
            interrupt: self.interrupt,
            fail_writes: self.fail_writes,
        };
        let client = Client::new(
            request_of(self.family, &self.expected),
            self.expected,
            Arc::new(Fixed(self.providers)),
        );
        let client = if self.can_ask {
            client.with_keyring_ask()
        } else {
            client
        };
        let sides = FakeSides {
            wheel: self.wheel,
            #[cfg(feature = "window-gate")]
            gate: self.gate,
            #[cfg(feature = "window-gate")]
            journal: Arc::clone(&journal),
        };
        let end = drive(helper, client, &context, &sides);
        let journal = journal.lock().unwrap().clone();
        Ran { end, journal }
    }
}

struct Ran {
    end: Result<StepEnd, StoreError>,
    journal: Vec<String>,
}

impl Ran {
    fn error(&self) -> String {
        match &self.end {
            Ok(end) => panic!("the run succeeded: {end:?}\n{:#?}", self.journal),
            Err(error) => format!("{error:?}"),
        }
    }

    fn writes(&self) -> Vec<&str> {
        self.journal
            .iter()
            .filter_map(|entry| entry.strip_prefix("write "))
            .collect()
    }

    fn consents(&self) -> usize {
        self.writes()
            .iter()
            .filter(|line| line.contains("keyring_consent"))
            .count()
    }

    fn consented(&self) -> bool {
        self.consents() > 0
    }

    fn confirmed(&self) -> bool {
        self.writes()
            .iter()
            .any(|line| line.starts_with(r#"{"t":"confirm""#))
    }

    fn position(&self, entry: &str) -> usize {
        self.journal
            .iter()
            .position(|seen| seen == entry)
            .unwrap_or_else(|| panic!("no `{entry}` in {:#?}", self.journal))
    }
}

// ---------------------------------------------------------------------------
// The plan and the helper's messages

fn expected() -> ExpectedOutcome {
    let install = SyncInstall::new(vec![InstallTarget::pinned_for_test(
        "extra/tree".parse().unwrap(),
    )]);
    let change = PackageChange {
        name: "tree".parse().unwrap(),
        action: ChangeAction::Add {
            version: "2.3.2-1".into(),
        },
        provides_for: None,
        download_bytes: Some(44562),
        installed_bytes: None,
        origin: Some("extra".parse().unwrap()),
    };
    HelperRun::new(install, &[change], &ThirdParty::default())
        .unwrap()
        .expected()
        .clone()
}

fn request(expected: &ExpectedOutcome) -> Vec<u8> {
    request_of(Family::Install, expected)
}

fn request_of(family: Family, expected: &ExpectedOutcome) -> Vec<u8> {
    request_line(
        family,
        expected.targets().to_vec(),
        Assumed {
            pacman_enabled: Some(true),
        },
        RemoveMode::default(),
    )
    .unwrap()
}

fn id() -> TransactionId {
    keyring::id()
}

fn hello() -> HelperMessage {
    HelperMessage::Hello(HelperHello::current())
}

fn accepted() -> HelperMessage {
    HelperMessage::Accepted(Accepted { id: id() })
}

fn the_outcome() -> Outcome {
    let expected = expected();
    Outcome {
        id: id(),
        verb: expected.verb().to_string(),
        targets: expected.targets().to_vec(),
        plan: expected.plan().to_vec(),
        replacements: Vec::new(),
        removals: Vec::new(),
        download_bytes: 44562,
        commit_argv: expected.commit_argv().to_vec(),
    }
}

fn outcome(outcome: Outcome) -> HelperMessage {
    HelperMessage::Outcome(outcome)
}

fn cancellable(value: bool) -> HelperMessage {
    HelperMessage::Cancellable(Cancellable { value })
}

fn phase(phase: HelperPhase) -> HelperMessage {
    HelperMessage::Phase(PhaseMessage { phase })
}

fn relayed(stream: LineStream, text: &str) -> HelperMessage {
    HelperMessage::Line(RelayedLine {
        stream,
        text: text.into(),
    })
}

fn result(status: ResultStatus) -> HelperMessage {
    HelperMessage::Result(CommitResult {
        status,
        changed: vec!["tree".parse().unwrap()],
        pacnew: Vec::new(),
        hook_failures: Vec::new(),
        store_updated: false,
    })
}

fn refused(code: RefusalCode) -> HelperMessage {
    HelperMessage::Refused(Refusal {
        code,
        detail: Detail::default(),
    })
}

fn keyring_offer() -> HelperMessage {
    HelperMessage::KeyringOffer(KeyringOffer {
        id: id(),
        key: OfferedKey {
            id: "0123456789ABCDEF0123456789ABCDEF01234567".into(),
            uid: Some("Packager <packager@example.org>".into()),
        },
        commands: vec![vec!["/usr/bin/pacman".into(), "-U".into()]],
        package: OfferedPackage {
            version: "20260901-1".into(),
            sha256: "ab".repeat(32),
        },
    })
}

fn sha256(line: &[u8]) -> String {
    hex(&Sha256::digest(line))
}

fn confirm_of(line: &[u8]) -> String {
    format!(r#"{{"t":"confirm","hash":"{}"}}"#, sha256(line))
}

const CANCEL: &str = r#"{"t":"cancel"}"#;

/// Up to the outcome: the helper says hello, accepts and downloads.
fn before_the_outcome() -> Vec<Step> {
    vec![
        line(&hello()),
        line(&accepted()),
        line(&phase(HelperPhase::Downloading)),
    ]
}

/// The whole run of a plan that matched, ending with `status` and `code`.
fn whole_run(status: ResultStatus, code: i32) -> Vec<Step> {
    let mut steps = before_the_outcome();
    steps.extend([
        line(&outcome(the_outcome())),
        line(&cancellable(false)),
        line(&phase(HelperPhase::Committing)),
        line(&result(status)),
        exit(code),
    ]);
    steps
}

// ---------------------------------------------------------------------------
// The password and the start

#[test]
fn request_is_written_only_after_the_helpers_hello() {
    let ran = Case::new(whole_run(ResultStatus::Done, 0)).run();
    let expected = expected();
    let hello_line = String::from_utf8(hello_line()).unwrap();
    let request_line = String::from_utf8(request(&expected)).unwrap();
    assert_eq!(ran.journal[0], "report Password(Asked)");
    assert_eq!(ran.journal[1], "authorized");
    // Nothing was written before the helper's hello came.
    assert_eq!(
        &ran.journal[1..6],
        [
            "authorized".to_string(),
            "report Password(Given)".into(),
            "report Phase(Preparing)".into(),
            format!("write {}", hello_line.trim_end()),
            format!("write {}", request_line.trim_end()),
        ]
    );
    assert!(
        request_line.contains(r#""targets":["extra/tree"]"#),
        "{request_line}"
    );
    assert!(
        request_line.contains(r#""sources.pacman.enabled":true"#),
        "{request_line}"
    );
}

#[test]
fn password_given_on_hello() {
    let ran = Case::new(vec![line(&hello()), exit(3)]).run();
    assert!(ran.position("report Password(Asked)") < ran.position("report Password(Given)"));
    // A run with no hello asks and is never given.
    let ran = Case::new(vec![exit(126)]).run();
    assert!(!ran.journal.iter().any(|entry| entry.contains("Given")));
}

#[test]
fn exit_126_before_hello_is_password_dismissed() {
    let ran = Case::new(vec![exit(126)]).run();
    assert_eq!(ran.error(), "PasswordDismissed");
    assert!(ran.writes().is_empty());
}

#[test]
fn exit_127_member_is_auth_failed() {
    let mut case = Case::new(vec![exit(127)]);
    case.wheel = Wheel::Member;
    let ran = case.run();
    assert_eq!(ran.error(), "Helper(AuthFailed)");
    assert!(HelperFailure::AuthFailed.offers_retry());
}

#[test]
fn exit_127_not_member_is_not_admin() {
    let mut case = Case::new(vec![exit(127)]);
    case.wheel = Wheel::NotMember;
    assert_eq!(case.run().error(), "Helper(NotAdmin)");
    assert!(!HelperFailure::NotAdmin.offers_retry());
}

#[test]
fn exit_127_unknown_is_auth_failed() {
    let mut case = Case::new(vec![exit(127)]);
    case.wheel = Wheel::Unknown;
    assert_eq!(case.run().error(), "Helper(AuthFailed)");
}

#[test]
fn another_end_before_hello_is_a_launch_failure() {
    for end in [
        ExitKind::Code(1),
        ExitKind::Code(125),
        ExitKind::Code(0),
        ExitKind::Signal(9),
    ] {
        let ran = Case::new(vec![Step::Event(HelperEvent::Exited(end))]).run();
        assert_eq!(ran.error(), "Helper(Launch)", "{end:?}");
    }
}

#[test]
fn exit_126_after_hello_is_protocol_and_unsettled() {
    for code in [126, 127] {
        let ran = Case::new(vec![line(&hello()), line(&accepted()), exit(code)]).run();
        assert_eq!(ran.error(), "Helper(Protocol)", "{code}");
        let mut steps = before_the_outcome();
        steps.extend([
            line(&outcome(the_outcome())),
            line(&cancellable(false)),
            exit(code),
        ]);
        assert_eq!(
            Case::new(steps).run().error(),
            "Helper(Unsettled)",
            "{code}"
        );
    }
}

#[test]
fn another_protocol_major_asks_for_a_restart() {
    let other = HelperMessage::Hello(HelperHello {
        protocol: protocol::PROTOCOL_MAJOR + 1,
        helper: "hyprnux-store-helper".into(),
    });
    let ran = Case::new(vec![line(&other), exit(3)]).run();
    assert_eq!(ran.error(), "Helper(VersionMismatch)");
    assert!(ran.writes().is_empty(), "{:?}", ran.journal);
    let ran = Case::new(vec![line(&refused(RefusalCode::Protocol)), exit(3)]).run();
    assert_eq!(ran.error(), "Helper(VersionMismatch)");
}

// ---------------------------------------------------------------------------
// What the helper says

#[test]
fn accepted_id_is_parsed_before_it_is_reported() {
    let ran = Case::new(whole_run(ResultStatus::Done, 0)).run();
    assert!(ran.end.is_ok());
    ran.position(&format!("report Accepted({:?})", id()));
    // An id that is not one ends the run, and is never reported.
    let bad = br#"{"t":"accepted","id":"../etc"}"#;
    let ran = Case::new(vec![line(&hello()), raw(bad), exit(8)]).run();
    assert_eq!(ran.error(), "Helper(Protocol)");
    assert!(!ran.journal.iter().any(|entry| entry.contains("Accepted")));
    assert_eq!(ran.writes().last(), Some(&CANCEL));
}

#[test]
fn unknown_field_ends_the_run() {
    let mut accepted = String::from_utf8(bytes(&accepted())).unwrap();
    accepted.insert_str(accepted.len() - 1, r#","more":1"#);
    let ran = Case::new(vec![line(&hello()), raw(accepted.as_bytes()), exit(8)]).run();
    assert_eq!(ran.error(), "Helper(Protocol)");
    assert_eq!(ran.writes().last(), Some(&CANCEL));
    assert!(ran.journal.iter().any(|entry| entry == "close"));
}

#[test]
fn invalid_utf8_ends_the_run() {
    let ran = Case::new(vec![
        line(&hello()),
        raw(b"{\"t\":\"phase\",\"phase\":\"\xff\"}"),
        exit(8),
    ])
    .run();
    assert_eq!(ran.error(), "Helper(Protocol)");
    assert_eq!(ran.writes().last(), Some(&CANCEL));
}

#[test]
fn unknown_message_ends_the_run() {
    for text in [
        &br#"{"t":"surprise"}"#[..],
        br#"{"t":"keyring_consent","hash":"00"}"#,
        b"not json",
        b"",
    ] {
        let ran = Case::new(vec![line(&hello()), line(&accepted()), raw(text), exit(8)]).run();
        assert_eq!(ran.error(), "Helper(Protocol)", "{text:?}");
        assert!(!ran.confirmed());
    }
}

#[test]
fn a_broken_stdout_ends_the_run() {
    for broken in [
        Broken::LineTooLong,
        Broken::TooMuchOutput,
        Broken::UnfinishedLine,
    ] {
        let mut steps = before_the_outcome();
        steps.extend([Step::Event(HelperEvent::Broken(broken)), exit(8)]);
        let ran = Case::new(steps).run();
        assert_eq!(ran.error(), "Helper(Protocol)", "{broken:?}");
        assert_eq!(ran.writes().last(), Some(&CANCEL));
    }
}

#[test]
fn phases_map() {
    let mut steps = vec![line(&hello()), line(&accepted())];
    for each in [
        HelperPhase::Syncing,
        HelperPhase::Downloading,
        HelperPhase::Checking,
    ] {
        steps.push(line(&phase(each)));
    }
    steps.extend([
        line(&outcome(the_outcome())),
        line(&cancellable(false)),
        line(&phase(HelperPhase::Committing)),
        line(&phase(HelperPhase::Finishing)),
        line(&result(ResultStatus::Done)),
        exit(0),
    ]);
    let ran = Case::new(steps).run();
    let phases: Vec<&String> = ran
        .journal
        .iter()
        .filter(|entry| entry.starts_with("report Phase("))
        .collect();
    assert_eq!(
        phases,
        [
            "report Phase(Preparing)",
            "report Phase(Preparing)",
            "report Phase(Downloading)",
            "report Phase(Preparing)",
            "report Phase(Applying)",
            "report Phase(Finishing)",
        ]
    );
}

#[test]
fn lines_are_cleaned() {
    let mut steps = vec![
        line(&hello()),
        Step::Event(HelperEvent::Stderr("polkit said".into())),
        line(&accepted()),
        line(&relayed(
            LineStream::Stdout,
            "downloading \u{1b}[1mtree\u{1b}[0m\r",
        )),
        line(&relayed(LineStream::Stderr, "warning: \u{7}bell")),
    ];
    steps.extend([line(&refused(RefusalCode::Failed)), exit(6)]);
    let ran = Case::new(steps).run();
    let lines: Vec<&String> = ran
        .journal
        .iter()
        .filter(|entry| entry.starts_with("report Line("))
        .collect();
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert_eq!(lines[0], "report Line(\"polkit said\")");
    for line in &lines {
        assert!(
            !line.contains('\u{1b}') && !line.contains('\u{7}'),
            "{line}"
        );
        assert!(
            !line.contains("\\u{1b}") && !line.contains("\\u{7}"),
            "{line}"
        );
    }
    assert_eq!(
        *lines[1],
        format!(
            "report Line({:?})",
            clean_line_of("downloading \u{1b}[1mtree\u{1b}[0m\r")
        )
    );
    // The refusal's detail goes to Advanced, cleaned.
    assert!(lines[3].contains("refused"), "{}", lines[3]);
}

fn clean_line_of(text: &str) -> String {
    crate::process::clean_line(text.as_bytes())
}

// ---------------------------------------------------------------------------
// The outcome and the confirm

#[test]
fn same_outcome_is_confirmed_with_the_hash_of_its_exact_bytes() {
    // The same outcome with JSON whitespace the helper may print: the hash
    // is the one of these exact bytes, not of the message written again.
    let canonical = bytes(&outcome(the_outcome()));
    let spaced = String::from_utf8(canonical.clone())
        .unwrap()
        .replace("\":", "\": ")
        .replace(",\"", ", \"")
        .into_bytes();
    assert_ne!(spaced, canonical);
    let mut steps = before_the_outcome();
    steps.extend([
        raw(&spaced),
        line(&cancellable(false)),
        line(&result(ResultStatus::Done)),
        exit(0),
    ]);
    let ran = Case::new(steps).run();
    assert!(ran.end.is_ok(), "{:?}", ran.end);
    let writes = ran.writes();
    let confirms: Vec<&&str> = writes
        .iter()
        .filter(|line| line.starts_with(r#"{"t":"confirm""#))
        .collect();
    assert_eq!(confirms.len(), 1);
    assert_eq!(*confirms[0], confirm_of(&spaced));
    assert_ne!(*confirms[0], confirm_of(&canonical));
    let mut with_newline = spaced.clone();
    with_newline.push(b'\n');
    assert_ne!(*confirms[0], confirm_of(&with_newline));
    // Advanced and the journal's output keep the hash, before the confirm.
    ran.position(&format!(
        "report Line(\"outcome sha256 {}\")",
        sha256(&spaced)
    ));
}

#[test]
fn confirm_follows_cancellable_false() {
    let ran = Case::new(whole_run(ResultStatus::Done, 0)).run();
    let crossing = ran.position("report Cancellable(false)");
    let confirm = ran.position(&format!(
        "write {}",
        confirm_of(&bytes(&outcome(the_outcome())))
    ));
    assert_eq!(confirm, crossing + 1, "{:#?}", ran.journal);
    let hash_line = ran
        .journal
        .iter()
        .position(|entry| entry.starts_with("report Line(\"outcome sha256 "))
        .unwrap();
    assert!(hash_line < crossing);
}

#[test]
fn failed_committing_milestone_never_writes_confirm() {
    let mut case = Case::new(whole_run(ResultStatus::Done, 0));
    // The helper, cancelled, says so and exits 8 instead.
    case.steps = before_the_outcome();
    case.steps.extend([
        line(&outcome(the_outcome())),
        line(&HelperMessage::Cancelled(NoFields {})),
        exit(8),
    ]);
    case.fail_on = Some(Progress::Cancellable(false));
    let ran = case.run();
    assert_eq!(ran.error(), "NotRecorded");
    assert!(!ran.confirmed(), "{:#?}", ran.journal);
    assert_eq!(ran.writes().last(), Some(&CANCEL));
    // The app never saw the crossing.
    assert!(!ran
        .journal
        .iter()
        .any(|entry| entry == "report Cancellable(false)"));
}

#[test]
fn pending_cancel_at_the_outcome_cancels() {
    let mut steps = before_the_outcome();
    steps.extend([
        Step::LineThenCancel(bytes(&outcome(the_outcome()))),
        line(&HelperMessage::Cancelled(NoFields {})),
        exit(8),
    ]);
    let ran = Case::new(steps).run();
    assert_eq!(ran.error(), "Cancelled");
    assert!(!ran.confirmed(), "{:#?}", ran.journal);
    assert!(!ran
        .journal
        .iter()
        .any(|entry| entry == "report Cancellable(false)"));
    assert_eq!(ran.writes().last(), Some(&CANCEL));
}

/// Each way an outcome can differ from the reviewed plan.
fn differences() -> Vec<(&'static str, Outcome)> {
    let base = the_outcome();
    let tree = base.plan[0].clone();
    let other_package = PlanPackage {
        repo: "extra".parse().unwrap(),
        name: "vlc".parse().unwrap(),
        version: "3.0.21-1".into(),
        action: PlanAction::Install,
        third_party: None,
    };
    let with = |change: &dyn Fn(&mut Outcome)| {
        let mut outcome = base.clone();
        change(&mut outcome);
        outcome
    };
    vec![
        (
            "id",
            with(&|o| o.id = "0f0e0d0c0b0a09080706050403020100".parse().unwrap()),
        ),
        ("verb", with(&|o| o.verb = "remove".into())),
        ("targets", with(&|o| o.targets = vec!["extra/vlc".into()])),
        ("no targets", with(&|o| o.targets.clear())),
        ("version", with(&|o| o.plan[0].version = "2.3.3-1".into())),
        ("repo", with(&|o| o.plan[0].repo = "core".parse().unwrap())),
        ("action", with(&|o| o.plan[0].action = PlanAction::Upgrade)),
        (
            "third party",
            with(&|o| o.plan[0].third_party = Some("extra".parse().unwrap())),
        ),
        (
            "extra package",
            with(&|o| o.plan.push(other_package.clone())),
        ),
        ("missing package", with(&|o| o.plan.clear())),
        (
            "replacement",
            with(&|o| {
                o.replacements.push(PlanReplacement {
                    old: "tree-old".parse().unwrap(),
                    new: "extra/tree".parse().unwrap(),
                })
            }),
        ),
        (
            "removal",
            with(&|o| {
                o.removals.push(PlanRemoval {
                    name: "jack2".parse().unwrap(),
                    version: "1.9.22-1".into(),
                })
            }),
        ),
        (
            "commit argv",
            with(&|o| o.commit_argv[0].push("--overwrite".into())),
        ),
        ("no commit", with(&|o| o.commit_argv.clear())),
        (
            "order",
            with(&|o| o.plan = vec![other_package.clone(), tree.clone()]),
        ),
    ]
}

#[test]
fn each_outcome_difference_is_plan_changed() {
    // Order matters: the reviewed plan has two packages here, so the
    // swapped outcome holds the same ones.
    let base = the_outcome();
    for (what, differing) in differences() {
        let mut expected_outcome = base.clone();
        let mut case = Case::new(Vec::new());
        if what == "order" {
            let mut two = base.clone();
            two.plan = vec![differing.plan[1].clone(), differing.plan[0].clone()];
            expected_outcome = two;
            case.expected = expected_of(&expected_outcome);
        }
        assert!(case.expected.matches(&expected_outcome), "{what}");
        let mut steps = before_the_outcome();
        steps.extend([
            line(&outcome(differing.clone())),
            line(&HelperMessage::Cancelled(NoFields {})),
            exit(8),
        ]);
        case.steps = steps;
        let ran = case.run();
        assert!(
            matches!(&ran.end, Err(StoreError::HelperPlanDiffers(got)) if **got == differing),
            "{what}: {:?}",
            ran.end
        );
        assert!(!ran.confirmed(), "{what}");
        assert_eq!(ran.writes().last(), Some(&CANCEL), "{what}");
    }
    // The download total and the id are not part of the plan compared.
    let mut same = base.clone();
    same.download_bytes = 1;
    assert!(expected().matches(&same));
    same.id = "0f0e0d0c0b0a09080706050403020100".parse().unwrap();
    assert!(expected().matches(&same));
}

/// The expected outcome of `outcome`, through the adoption the engine does.
fn expected_of(outcome: &Outcome) -> ExpectedOutcome {
    let install = SyncInstall::new(vec![InstallTarget::pinned_for_test(
        "extra/tree".parse().unwrap(),
    )]);
    let change = PackageChange {
        name: "tree".parse().unwrap(),
        action: ChangeAction::Add {
            version: "2.3.2-1".into(),
        },
        provides_for: None,
        download_bytes: None,
        installed_bytes: None,
        origin: Some("extra".parse().unwrap()),
    };
    HelperRun::new(install, &[change], &ThirdParty::default())
        .unwrap()
        .adopt(outcome)
        .unwrap()
        .expected()
        .clone()
}

/// A run nobody can answer (headless) ends on the offer: never a consent,
/// a cancel, and in Advanced only the offer's hash, nothing it names.
#[test]
fn a_run_that_cannot_ask_never_consents_a_keyring_offer() {
    let mut steps = before_the_outcome();
    steps.extend([
        line(&keyring_offer()),
        line(&HelperMessage::Cancelled(NoFields {})),
        exit(8),
    ]);
    let ran = Case::new(steps).run();
    assert_eq!(ran.error(), "Helper(KeyringNeeded)");
    assert!(!ran.consented(), "{:#?}", ran.journal);
    assert!(!ran.confirmed());
    assert_eq!(ran.writes().last(), Some(&CANCEL));
    assert!(!ran
        .journal
        .iter()
        .any(|entry| entry.contains("KeyringOffer")));
    ran.position(&format!(
        "report Line(\"keyring offer sha256 {}\")",
        sha256(&bytes(&keyring_offer()))
    ));
    for named in ["20260901-1", "0123456789ABCDEF", "packager", "/usr/bin"] {
        assert!(
            !ran.journal.iter().any(|entry| entry.contains(named)),
            "{named}: {:#?}",
            ran.journal
        );
    }
}

fn consent_of(line: &[u8]) -> String {
    format!(r#"{{"t":"keyring_consent","hash":"{}"}}"#, sha256(line))
}

/// A run of the window's, the offer `offer` its exact line, `then` what
/// follows the offer.
fn asked(offer: &[u8], then: Vec<Step>) -> Case {
    let mut steps = before_the_outcome();
    steps.push(raw(offer));
    steps.extend(then);
    let mut case = Case::new(steps);
    case.can_ask = true;
    case
}

/// The keyring's install, consented and released, then the helper's plan
/// again: the plan reviewed, run to its end.
fn after_the_keys() -> Vec<Step> {
    vec![
        line(&cancellable(false)),
        line(&cancellable(true)),
        line(&phase(HelperPhase::Downloading)),
        line(&outcome(the_outcome())),
        line(&cancellable(false)),
        line(&phase(HelperPhase::Committing)),
        line(&result(ResultStatus::Done)),
        exit(0),
    ]
}

/// The offer is asked ([`Progress::KeyringOffer`]) and nothing is written
/// until the click; the click writes `keyring_consent` with the sha256 of
/// the offer's exact line, once, and the run goes on to the plan reviewed.
/// An update's run and an install's ask alike. Fails if the offer still
/// ends the run, if the consent is written before the click, or if its
/// hash is not the line's.
#[test]
fn the_click_consents_with_the_offers_exact_hash() {
    let offer = bytes(&keyring_offer());
    // The same message, spelled otherwise: the hash is the line's, never
    // a message written again.
    let mut spaced = b"{ ".to_vec();
    spaced.extend_from_slice(&offer[1..]);
    assert_ne!(sha256(&spaced), sha256(&offer));
    for family in [Family::Update, Family::Install] {
        for line in [&offer, &spaced] {
            let mut then = vec![Step::Click(true)];
            then.extend(after_the_keys());
            let mut case = asked(line, then);
            case.family = family;
            let ran = case.run();
            assert!(ran.end.is_ok(), "{family:?}: {:?}", ran.end);
            let asked = ran
                .journal
                .iter()
                .position(|entry| entry.starts_with("report KeyringOffer"))
                .expect("the offer is asked");
            let click = ran.position("click true given true");
            let consent = ran.position(&format!("write {}", consent_of(line)));
            assert!(asked < click && click < consent, "{:#?}", ran.journal);
            assert_eq!(ran.consents(), 1, "{family:?}");
            assert!(ran.position("report KeyringInstall") > consent);
            assert!(ran.confirmed());
        }
    }
}

/// No click: the helper's own deadline ends the run, nothing written but
/// what came before. Cancel, or the window closed (the action's cancel),
/// writes `cancel` and nothing else. Fails if any of them consents.
#[test]
fn without_the_click_the_offer_is_never_consented() {
    let offer = bytes(&keyring_offer());
    let helper_cancelled = || vec![line(&HelperMessage::Cancelled(NoFields {})), exit(8)];
    let timeout = vec![
        line(&refused(RefusalCode::Timeout)),
        exit(i32::from(Exit::for_refusal(RefusalCode::Timeout).code())),
    ];
    let person = |cancel: Step| {
        let mut then = vec![cancel];
        then.extend(helper_cancelled());
        then
    };
    // What follows the offer, the end, and what is written after the
    // request: nothing, or `cancel` alone.
    let cases: [(Vec<Step>, &str, &[&str]); 4] = [
        (timeout, "Helper(Stopped)", &[]),
        (helper_cancelled(), "Helper(Stopped)", &[]),
        (person(Step::Click(false)), "Cancelled", &[CANCEL]),
        (person(Step::Cancel), "Cancelled", &[CANCEL]),
    ];
    for (then, end, written) in cases {
        let ran = asked(&offer, then).run();
        assert_eq!(ran.error(), end);
        assert_eq!(ran.consents(), 0, "{:#?}", ran.journal);
        assert!(!ran.confirmed());
        let after = ran
            .writes()
            .iter()
            .skip_while(|line| !line.starts_with(r#"{"t":"request""#))
            .skip(1)
            .copied()
            .collect::<Vec<_>>();
        assert_eq!(after, written, "{end}");
    }
}

/// The consent is written once: a second click is refused by the closed
/// question, and a second offer breaks the protocol. An answer to another
/// question, and an offer for another transaction, are never answered.
#[test]
fn the_consent_is_never_written_twice_nor_for_another_offer() {
    let offer = bytes(&keyring_offer());
    // A second click after the consent.
    let mut then = vec![Step::Click(true), Step::Click(true)];
    then.extend(after_the_keys());
    let ran = asked(&offer, then).run();
    assert!(ran.end.is_ok(), "{:?}", ran.end);
    ran.position("click true given false");
    assert_eq!(ran.consents(), 1);
    // A second offer after the consent.
    let ran = asked(&offer, vec![Step::Click(true), raw(&offer), exit(8)]).run();
    assert_eq!(ran.error(), "Helper(Protocol)");
    assert_eq!(ran.writes().last(), Some(&CANCEL));
    assert_eq!(ran.consents(), 1);
    // An answer to another question: refused, the run waits on.
    let ran = asked(
        &offer,
        vec![
            Step::ClickOther,
            line(&HelperMessage::Cancelled(NoFields {})),
            exit(8),
        ],
    )
    .run();
    ran.position("click other given false");
    assert_eq!(ran.error(), "Helper(Stopped)");
    assert!(!ran.consented());
    // An offer for another transaction than the one accepted: never asked.
    let mut other = keyring_offer();
    if let HelperMessage::KeyringOffer(offer) = &mut other {
        offer.id = "ffeeddccbbaa99887766554433221100".parse().unwrap();
    }
    let ran = asked(&bytes(&other), vec![exit(8)]).run();
    assert_eq!(ran.error(), "Helper(Protocol)");
    assert!(!ran.consented());
    assert!(!ran
        .journal
        .iter()
        .any(|entry| entry.contains("KeyringOffer")));
    assert_eq!(ran.writes().last(), Some(&CANCEL));
}

/// After the keys, a plan that differs from the reviewed one is never
/// confirmed: the run ends with it, for the person to review it again (the
/// engine's « Voir le nouveau plan », see the action table's tests).
#[test]
fn after_the_keys_a_plan_that_changed_is_not_confirmed() {
    let mut moved = the_outcome();
    moved.plan[0].version = "2.3.3-1".into();
    let ran = asked(
        &bytes(&keyring_offer()),
        vec![
            Step::Click(true),
            line(&cancellable(false)),
            line(&cancellable(true)),
            line(&outcome(moved)),
            line(&HelperMessage::Cancelled(NoFields {})),
            exit(8),
        ],
    )
    .run();
    assert!(
        ran.error().starts_with("HelperPlanDiffers("),
        "{}",
        ran.error()
    );
    assert!(ran.consented() && !ran.confirmed());
    assert_eq!(ran.writes().last(), Some(&CANCEL));
}

/// What the keys became, at each end after the consent: the download's
/// failure changed nothing, an end past the install says the keys changed
/// or that it is not known. A cancel the helper went on past says so too.
#[test]
fn each_end_after_the_consent_says_what_the_keys_became() {
    let refusal = |code| {
        vec![
            line(&refused(code)),
            exit(i32::from(Exit::for_refusal(code).code())),
        ]
    };
    let crossed = |mut end: Vec<Step>| {
        let mut steps = vec![line(&cancellable(false))];
        steps.append(&mut end);
        steps
    };
    let released = |mut end: Vec<Step>| {
        let mut steps = vec![line(&cancellable(false)), line(&cancellable(true))];
        steps.append(&mut end);
        steps
    };
    let cases = [
        (
            refusal(RefusalCode::KeyringFallback),
            "Helper(KeyringNeeded)",
        ),
        (
            crossed(refusal(RefusalCode::KeyringFallback)),
            "Helper(KeyringNeeded)",
        ),
        (
            crossed(refusal(RefusalCode::KeyringChanged)),
            "Helper(KeyringUpdated)",
        ),
        (
            crossed(refusal(RefusalCode::KeyringUncertain)),
            "Helper(KeyringUncertain)",
        ),
        // The second offer is refused by the helper itself.
        (
            released(refusal(RefusalCode::KeyringFallback)),
            "Helper(KeyringUpdated)",
        ),
        (
            released(vec![line(&HelperMessage::Cancelled(NoFields {})), exit(8)]),
            "Helper(KeyringUpdated)",
        ),
        // Cancelled during the keyring's download, which the helper
        // crossed meanwhile and released.
        (
            vec![
                Step::Cancel,
                line(&cancellable(false)),
                line(&cancellable(true)),
                line(&HelperMessage::Cancelled(NoFields {})),
                exit(8),
            ],
            "Helper(KeyringUpdated)",
        ),
        // Cancelled during the download, stopped there.
        (
            vec![
                Step::Cancel,
                line(&HelperMessage::Cancelled(NoFields {})),
                exit(8),
            ],
            "Cancelled",
        ),
    ];
    for (end, failure) in cases {
        let mut then = vec![Step::Click(true)];
        then.extend(end);
        let ran = asked(&bytes(&keyring_offer()), then).run();
        assert_eq!(ran.error(), failure, "{:#?}", ran.journal);
        assert!(ran.consented() && !ran.confirmed());
    }
}

fn keyring_repair_offer() -> HelperMessage {
    HelperMessage::KeyringRepairOffer(KeyringRepairOffer {
        id: id(),
        key: OfferedKey {
            id: "3DA59F85B9821E2C".into(),
            uid: Some("Packager <packager@example.org>".into()),
        },
        keyrings: vec![OfferedKeyring {
            name: KeyringName::Archlinux,
            package: "archlinux-keyring".into(),
            version: "20260901-1".into(),
            files: OfferedKeyFiles {
                gpg: "ab".repeat(32),
                trusted: "cd".repeat(32),
                revoked: "ef".repeat(32),
            },
            trusted: vec!["BF3FA18AE63F226028A83A2E3DA59F85B9821E2C".into()],
        }],
        commands: vec![vec![
            "/usr/bin/pacman-key".into(),
            "--populate".into(),
            "archlinux".into(),
            "hyprnux".into(),
        ]],
    })
}

/// A repair offer is asked like the keyring's (`repair` set, for the
/// Advanced sentence), with the same button: the click writes
/// `keyring_consent` with the sha256 of its exact line, once, and after
/// the repair the run goes on to the plan reviewed. Without a way to ask
/// it ends on the offer, `cancel` written and nothing it names reported.
/// Fails if the repair offer still breaks the protocol, or if anything
/// but its hash is used.
#[test]
fn a_repair_offer_is_consented_like_the_keyrings() {
    let offer = bytes(&keyring_repair_offer());
    let mut then = vec![Step::Click(true)];
    then.extend(after_the_keys());
    let ran = asked(&offer, then).run();
    assert!(ran.end.is_ok(), "{:?}", ran.end);
    let asked_at = ran
        .journal
        .iter()
        .position(|entry| {
            entry.starts_with("report KeyringOffer") && entry.contains("repair: true")
        })
        .expect("the repair is asked");
    let consent = ran.position(&format!("write {}", consent_of(&offer)));
    assert!(asked_at < consent);
    assert_eq!(ran.consents(), 1);
    assert!(ran.confirmed());
    ran.position(&format!(
        "report Line(\"keyring repair offer sha256 {}\")",
        sha256(&offer)
    ));
    // Nobody to ask: the run ends on it.
    let mut steps = before_the_outcome();
    steps.extend([
        raw(&offer),
        line(&HelperMessage::Cancelled(NoFields {})),
        exit(8),
    ]);
    let ran = Case::new(steps).run();
    assert_eq!(ran.error(), "Helper(KeyringNeeded)");
    assert!(!ran.consented());
    assert_eq!(ran.writes().last(), Some(&CANCEL));
    for named in ["20260901-1", "3DA59F85B9821E2C", "packager", "pacman-key"] {
        assert!(
            !ran.journal.iter().any(|entry| entry.contains(named)),
            "{named}: {:#?}",
            ran.journal
        );
    }
}

/// One offer of either kind per run: a repair offer after a keyring
/// offer's consent breaks the protocol, `cancel` written.
#[test]
fn a_repair_offer_after_a_keyring_offer_is_protocol() {
    let ran = asked(
        &bytes(&keyring_offer()),
        vec![
            Step::Click(true),
            raw(&bytes(&keyring_repair_offer())),
            exit(8),
        ],
    )
    .run();
    assert_eq!(ran.error(), "Helper(Protocol)");
    assert_eq!(ran.writes().last(), Some(&CANCEL));
    assert_eq!(ran.consents(), 1);
}

/// What each end of the repair says. `changed`, `locked`,
/// `unsafe_install` and `keyring_files` from the repair's runner were found
/// before it touched the keys: they end as anywhere else (a plan to review
/// again, pacman busy, an unsafe install, changed key files), never « keys
/// updated ». `keyring_uncertain`
/// after the populate is the uncertain keys; `keyring_fallback` the plain
/// one. After the repair, the second key refusal says the keys changed.
#[test]
fn each_end_of_the_repair_says_what_the_keys_became() {
    let refusal = |code| {
        vec![
            line(&refused(code)),
            exit(i32::from(Exit::for_refusal(code).code())),
        ]
    };
    let crossed = |mut end: Vec<Step>| {
        let mut steps = vec![line(&cancellable(false))];
        steps.append(&mut end);
        steps
    };
    let released = |mut end: Vec<Step>| {
        let mut steps = vec![line(&cancellable(false)), line(&cancellable(true))];
        steps.append(&mut end);
        steps
    };
    let cases = [
        (crossed(refusal(RefusalCode::Changed)), "StalePlan"),
        (crossed(refusal(RefusalCode::Locked)), "Helper(Busy)"),
        (
            crossed(refusal(RefusalCode::UnsafeInstall)),
            "Helper(UnsafeInstall)",
        ),
        (
            crossed(refusal(RefusalCode::KeyringFiles)),
            "Helper(KeyringFiles)",
        ),
        (
            crossed(refusal(RefusalCode::KeyringUncertain)),
            "Helper(KeyringUncertain)",
        ),
        (
            crossed(refusal(RefusalCode::KeyringFallback)),
            "Helper(KeyringNeeded)",
        ),
        (
            released(refusal(RefusalCode::KeyringFallback)),
            "Helper(KeyringUpdated)",
        ),
    ];
    for (end, failure) in cases {
        let mut then = vec![Step::Click(true)];
        then.extend(end);
        let ran = asked(&bytes(&keyring_repair_offer()), then).run();
        assert_eq!(ran.error(), failure, "{:#?}", ran.journal);
        assert!(ran.consented() && !ran.confirmed());
    }
    // After a plain keyring offer's crossing the same `locked` is past the
    // point of no return: « incomplete », as before.
    let mut then = vec![Step::Click(true)];
    then.extend(crossed(refusal(RefusalCode::Locked)));
    let ran = asked(&bytes(&keyring_offer()), then).run();
    assert_eq!(ran.error(), "Helper(Incomplete)", "{:#?}", ran.journal);
}

/// A client that does not know `keyring_repair_offer` (protocol 1's) reads
/// it as a message off its protocol: it writes `cancel` and the run ends,
/// nothing consented. Played here with a type this client does not know
/// either, the line an old client sees.
#[test]
fn an_unknown_offer_is_cancelled_never_consented() {
    let unknown = String::from_utf8(bytes(&keyring_repair_offer()))
        .unwrap()
        .replacen("keyring_repair_offer", "keyring_repair_offer_v9", 1);
    let mut steps = before_the_outcome();
    steps.extend([
        raw(unknown.as_bytes()),
        line(&HelperMessage::Cancelled(NoFields {})),
        exit(8),
    ]);
    let mut case = Case::new(steps);
    case.can_ask = true;
    let ran = case.run();
    assert_eq!(ran.error(), "Helper(Protocol)");
    assert!(!ran.consented());
    assert_eq!(ran.writes().last(), Some(&CANCEL));
}

#[test]
fn second_outcome_is_protocol_and_unsettled() {
    let mut steps = before_the_outcome();
    steps.extend([
        line(&outcome(the_outcome())),
        line(&cancellable(false)),
        line(&outcome(the_outcome())),
        line(&result(ResultStatus::Done)),
        exit(0),
    ]);
    let ran = Case::new(steps).run();
    assert_eq!(ran.error(), "Helper(Unsettled)");
    // One confirm, never a second.
    let confirms = ran
        .writes()
        .iter()
        .filter(|line| line.contains("confirm"))
        .count();
    assert_eq!(confirms, 1);
}

#[test]
fn an_outcome_before_accepted_is_protocol() {
    let ran = Case::new(vec![line(&hello()), line(&outcome(the_outcome())), exit(8)]).run();
    assert_eq!(ran.error(), "Helper(Protocol)");
    assert!(!ran.confirmed());
}

#[test]
fn result_before_confirm_is_protocol() {
    let mut steps = before_the_outcome();
    steps.extend([line(&result(ResultStatus::Done)), exit(0)]);
    let ran = Case::new(steps).run();
    assert_eq!(ran.error(), "Helper(Protocol)");
    assert!(!ran.confirmed());
    assert_eq!(ran.writes().last(), Some(&CANCEL));
}

#[test]
fn unsolicited_cancelled_is_stopped() {
    let mut steps = before_the_outcome();
    steps.extend([line(&HelperMessage::Cancelled(NoFields {})), exit(8)]);
    assert_eq!(Case::new(steps).run().error(), "Helper(Stopped)");
    // With another exit than the cancel's, the helper broke the protocol.
    let mut steps = before_the_outcome();
    steps.extend([line(&HelperMessage::Cancelled(NoFields {})), exit(0)]);
    assert_eq!(Case::new(steps).run().error(), "Helper(Protocol)");
}

#[test]
fn failing_descriptors_after_the_helpers_own_point_of_no_return_are_unsettled() {
    // No `confirm` was written: the helper crossed its own point of no
    // return, so the change cannot be told.
    let mut steps = before_the_outcome();
    steps.extend([line(&cancellable(false)), Step::Fail]);
    let ran = Case::new(steps).run();
    assert_eq!(ran.error(), "Helper(Unsettled)");
    assert!(!ran.confirmed());
    ran.position("end");
}

#[test]
fn failing_descriptors_before_any_crossing_are_protocol() {
    let mut steps = before_the_outcome();
    steps.push(Step::Fail);
    let ran = Case::new(steps).run();
    assert_eq!(ran.error(), "Helper(Protocol)");
    ran.position("end");
}

#[test]
fn an_unsolicited_point_of_no_return_is_passed_on_and_unsettled() {
    let mut steps = before_the_outcome();
    steps.extend([line(&cancellable(false)), exit(1)]);
    let ran = Case::new(steps).run();
    // The only crossing the helper makes before the confirm is the
    // keyring's install, and the window's question says so.
    assert!(ran.position("report KeyringInstall") < ran.position("report Cancellable(false)"));
    assert_eq!(ran.error(), "Helper(Unsettled)");
    assert!(!ran.confirmed());
}

// ---------------------------------------------------------------------------
// Refusals and results

fn failure_of(code: RefusalCode) -> &'static str {
    match code {
        RefusalCode::Protocol | RefusalCode::Hash => "Helper(Protocol)",
        RefusalCode::Request | RefusalCode::Scope => "Helper(Request)",
        RefusalCode::Policy => "Helper(Policy)",
        RefusalCode::LocksUnusable => "Helper(LocksUnusable)",
        RefusalCode::Protected => "Helper(Protected)",
        RefusalCode::Locked => "Helper(Busy)",
        RefusalCode::Question => "Helper(Question)",
        RefusalCode::Key => "Helper(KeyNeeded)",
        RefusalCode::KeyringFallback => "Helper(KeyringNeeded)",
        RefusalCode::KeyringChanged => "Helper(KeyringUpdated)",
        RefusalCode::KeyringUncertain => "Helper(KeyringUncertain)",
        RefusalCode::KeyringFiles => "Helper(KeyringFiles)",
        RefusalCode::Changed => "StalePlan",
        RefusalCode::Timeout => "Helper(Stopped)",
        RefusalCode::UnsafeInstall => "Helper(UnsafeInstall)",
        RefusalCode::BuildCheck => "Helper(BuildStopped(Other))",
        RefusalCode::Failed => "Helper(Failed)",
    }
}

#[test]
fn every_refusal_code_has_its_failure() {
    for code in RefusalCode::ALL {
        let exit_code = i32::from(Exit::for_refusal(code).code());
        let mut steps = before_the_outcome();
        steps.extend([line(&refused(code)), exit(exit_code)]);
        let ran = Case::new(steps).run();
        assert_eq!(ran.error(), failure_of(code), "{code:?}");
        assert!(!ran.confirmed(), "{code:?}");
        // Its exit is checked.
        let mut steps = before_the_outcome();
        steps.extend([line(&refused(code)), exit(exit_code + 1)]);
        assert_eq!(
            Case::new(steps).run().error(),
            "Helper(Protocol)",
            "{code:?}"
        );
    }
}

/// An unsafe install whose reason is a source that is not signed is its own
/// failure; any other unsafe install keeps the assistant's. Fails on the old
/// mapping, which read the code alone.
#[test]
fn an_unsigned_source_is_told_apart_from_an_unsafe_assistant() {
    let unsafe_install = |reason: Option<Reason>| {
        let mut steps = before_the_outcome();
        steps.extend([
            line(&HelperMessage::Refused(Refusal {
                code: RefusalCode::UnsafeInstall,
                detail: Detail {
                    reason,
                    repo: Some("vendor".parse().unwrap()),
                    ..Detail::default()
                },
            })),
            exit(i32::from(
                Exit::for_refusal(RefusalCode::UnsafeInstall).code(),
            )),
        ]);
        Case::new(steps).run().error()
    };
    assert_eq!(
        unsafe_install(Some(Reason::UnsignedRepository)),
        "Helper(UnsignedSource)"
    );
    for other in [
        Some(Reason::ThirdPartyRepositories),
        Some(Reason::ProtectedList),
        None,
    ] {
        assert_eq!(unsafe_install(other), "Helper(UnsafeInstall)", "{other:?}");
    }
}

/// A `question` whose reason is output the helper could not read is its
/// own failure, which says no choice is asked for; a `question` without
/// it keeps « a choice the Store can’t make alone ». Fails on the old mapping,
/// which read the code alone (a full upgrade's long package
/// list read as a choice).
#[test]
fn unreadable_output_is_told_apart_from_a_question() {
    use crate::i18n::I18n;
    let question = |reason: Option<Reason>| {
        let mut steps = before_the_outcome();
        steps.extend([
            line(&HelperMessage::Refused(Refusal {
                code: RefusalCode::Question,
                detail: Detail {
                    reason,
                    ..Detail::default()
                },
            })),
            exit(i32::from(Exit::for_refusal(RefusalCode::Question).code())),
        ]);
        Case::new(steps).run().error()
    };
    assert_eq!(
        question(Some(Reason::Unreadable)),
        "Helper(UnreadableOutput)"
    );
    assert_eq!(question(None), "Helper(Question)");
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        assert_ne!(
            i18n.t(HelperFailure::UnreadableOutput.text_key()),
            i18n.t(HelperFailure::Question.text_key()),
            "{tag}"
        );
    }
}

#[test]
fn refused_before_helper_critical_changed_nothing() {
    // After confirm, before the helper's own point of no return: the
    // refusal's own failure. After it: part of it was done.
    let mut steps = before_the_outcome();
    steps.extend([
        line(&outcome(the_outcome())),
        line(&refused(RefusalCode::Failed)),
        exit(6),
    ]);
    assert_eq!(Case::new(steps).run().error(), "Helper(Failed)");
    let mut steps = before_the_outcome();
    steps.extend([
        line(&outcome(the_outcome())),
        line(&cancellable(false)),
        line(&refused(RefusalCode::Failed)),
        exit(6),
    ]);
    assert_eq!(Case::new(steps).run().error(), "Helper(Incomplete)");
}

#[test]
fn done_reaches_its_end() {
    let ran = Case::new(whole_run(ResultStatus::Done, 0)).run();
    let end = ran.end.unwrap();
    assert_eq!(end.problems, None);
    assert_eq!(end.changed, vec!["tree".parse().unwrap()]);
    assert!(!end.store_updated);
}

#[test]
fn done_with_problems_reaches_ended() {
    let mut steps = before_the_outcome();
    steps.extend([
        line(&outcome(the_outcome())),
        line(&cancellable(false)),
        line(&HelperMessage::Result(CommitResult {
            status: ResultStatus::DoneWithProblems,
            changed: vec!["tree".parse().unwrap()],
            pacnew: vec![PacnewPath::new("/etc/tree.conf.pacnew").unwrap()],
            hook_failures: vec![2],
            store_updated: true,
        })),
        exit(7),
    ]);
    let end = Case::new(steps).run().end.unwrap();
    assert_eq!(
        end.problems,
        Some(Problems {
            hook_failures: vec![2],
            pacnew: vec![PacnewPath::new("/etc/tree.conf.pacnew").unwrap()],
        })
    );
    assert!(end.store_updated);
}

#[test]
fn incomplete_is_partial() {
    let ran = Case::new(whole_run(ResultStatus::Incomplete, 11)).run();
    assert_eq!(ran.error(), "Helper(Incomplete)");
}

#[test]
fn result_exit_mismatch_is_unsettled() {
    for (status, code) in [
        (ResultStatus::Done, 7),
        (ResultStatus::Done, 1),
        (ResultStatus::DoneWithProblems, 0),
        (ResultStatus::Incomplete, 0),
    ] {
        let ran = Case::new(whole_run(status, code)).run();
        assert_eq!(ran.error(), "Helper(Unsettled)", "{status:?} {code}");
    }
    let mut steps = whole_run(ResultStatus::Done, 0);
    steps.pop();
    steps.push(Step::Event(HelperEvent::Exited(ExitKind::Signal(9))));
    assert_eq!(Case::new(steps).run().error(), "Helper(Unsettled)");
}

#[test]
fn an_end_without_a_result_after_confirm_is_unsettled() {
    let mut steps = before_the_outcome();
    steps.extend([
        line(&outcome(the_outcome())),
        line(&cancellable(false)),
        exit(0),
    ]);
    assert_eq!(Case::new(steps).run().error(), "Helper(Unsettled)");
    let mut steps = before_the_outcome();
    steps.extend([
        line(&outcome(the_outcome())),
        line(&cancellable(false)),
        raw(b"garbage"),
        line(&result(ResultStatus::Done)),
        exit(0),
    ]);
    assert_eq!(Case::new(steps).run().error(), "Helper(Unsettled)");
}

#[test]
fn a_failed_write_before_confirm_is_protocol() {
    let mut case = Case::new(whole_run(ResultStatus::Done, 0));
    case.fail_writes = Some("{");
    // The hello's write fails: nothing was confirmed, stdin is closed.
    let ran = case.run();
    assert_eq!(ran.error(), "Helper(Protocol)");
    assert!(!ran.confirmed());
    ran.position("close");
}

#[test]
fn a_failed_confirm_write_is_unsettled() {
    // The confirm may have reached the helper: nobody knows what it did.
    let mut steps = before_the_outcome();
    steps.extend([line(&outcome(the_outcome())), exit(8)]);
    let mut case = Case::new(steps);
    case.fail_writes = Some(r#"{"t":"confirm""#);
    let ran = case.run();
    assert_eq!(ran.error(), "Helper(Unsettled)");
    ran.position("report Cancellable(false)");
}

// ---------------------------------------------------------------------------
// Cancel

#[test]
fn cancel_in_each_state() {
    // Waiting for the password: pkexec is interrupted.
    let ran = Case::new(vec![
        Step::Cancel,
        Step::Event(HelperEvent::Exited(ExitKind::Signal(2))),
    ])
    .run();
    assert_eq!(ran.error(), "Cancelled");
    ran.position("interrupt");
    assert!(ran.writes().is_empty());
    // pkexec is root already: stdin closed, and the helper says hello and
    // reads the end before any request.
    let mut case = Case::new(vec![Step::Cancel, line(&hello()), exit(8)]);
    case.interrupt = Interrupt::TooLate;
    let ran = case.run();
    assert_eq!(ran.error(), "Cancelled");
    assert!(ran.writes().is_empty(), "{:#?}", ran.journal);
    ran.position("close");
    // pkexec dismissed meanwhile: its own end.
    let ran = Case::new(vec![Step::Cancel, exit(126)]).run();
    assert_eq!(ran.error(), "Cancelled");
    // Planning: cancel, then the helper's cancelled.
    let mut steps = before_the_outcome();
    steps.extend([
        Step::Cancel,
        line(&HelperMessage::Cancelled(NoFields {})),
        exit(8),
    ]);
    let ran = Case::new(steps).run();
    assert_eq!(ran.error(), "Cancelled");
    assert_eq!(ran.writes().last(), Some(&CANCEL));
    // Between the outcome and the confirm: see
    // `pending_cancel_at_the_outcome_cancels`. After the confirm: below.
}

#[test]
fn cancel_while_critical_is_not_acted_on() {
    let mut steps = before_the_outcome();
    steps.extend([
        line(&outcome(the_outcome())),
        line(&cancellable(false)),
        Step::Cancel,
        line(&phase(HelperPhase::Committing)),
        line(&result(ResultStatus::Done)),
        exit(0),
    ]);
    let ran = Case::new(steps).run();
    assert!(ran.end.is_ok(), "{:?}", ran.end);
    assert_eq!(
        ran.writes().last().unwrap(),
        &confirm_of(&bytes(&outcome(the_outcome())))
    );
    // And the client itself neither watches nor acts on it.
    let mut client = Client::new(
        request(&expected()),
        expected(),
        Arc::new(Fixed(Vec::new())),
    );
    let events = [
        Event::Started,
        Event::Line(bytes(&hello())),
        Event::Line(bytes(&accepted())),
        Event::Line(bytes(&outcome(the_outcome()))),
        #[cfg(feature = "window-gate")]
        Event::Gate(gate::GateAnswer::Go),
        Event::CancelChecked { cancelled: false },
        Event::Confirmed,
    ];
    for event in events {
        client.on(event);
    }
    assert!(client.settled_unknown());
    assert!(!client.wants_cancel());
    assert!(client.on(Event::CancelRequested).is_empty());
    assert!(!client.wants_cancel());
}

#[test]
fn the_cancel_descriptor_is_watched_only_while_a_cancel_can_act() {
    let mut client = Client::new(
        request(&expected()),
        expected(),
        Arc::new(Fixed(Vec::new())),
    );
    assert!(!client.wants_cancel());
    client.on(Event::Started);
    assert!(client.wants_cancel());
    client.on(Event::Line(bytes(&hello())));
    assert!(client.wants_cancel());
    client.on(Event::Line(bytes(&accepted())));
    assert!(client.wants_cancel());
    client.on(Event::CancelRequested);
    assert!(!client.wants_cancel());
}

// ---------------------------------------------------------------------------
// Providers

#[test]
fn ignored_replaced_from_download_stderr() {
    let jack = PlanProvider {
        name: "tree".parse().unwrap(),
        provides: vec!["jack2".parse().unwrap()],
    };
    let mut steps = vec![line(&hello()), line(&accepted())];
    steps.extend([
        line(&relayed(
            LineStream::Stderr,
            "warning: ignoring package jack2-1.9.22-1",
        )),
        line(&outcome(the_outcome())),
        line(&cancellable(false)),
        line(&result(ResultStatus::Done)),
        exit(0),
    ]);
    let mut case = Case::new(steps);
    case.providers = vec![jack.clone()];
    let end = case.run().end.unwrap();
    assert_eq!(end.notes.len(), 1, "{:?}", end.notes);
    // `StepNote` has one more variant under the `net` feature.
    #[allow(irrefutable_let_patterns)]
    let StepNote::IgnoredReplaced(note) = &end.notes[0] else {
        panic!("{:?}", end.notes)
    };
    assert_eq!(note.ignored, "jack2".parse().unwrap());
    assert_eq!(note.provider, "tree".parse().unwrap());
    // Without the warning, no note (and the providers are not read).
    let mut case = Case::new(whole_run(ResultStatus::Done, 0));
    case.providers = vec![jack];
    assert!(case.run().end.unwrap().notes.is_empty());
}

// ---------------------------------------------------------------------------
// Failures

#[test]
fn every_failure_has_a_text_in_both_languages() {
    use crate::i18n::I18n;
    let fr = I18n::builtin_for("fr");
    let en = I18n::builtin_for("en");
    for failure in HelperFailure::ALL {
        let key = failure.text_key();
        assert_ne!(fr.t(key), key.path(), "{failure:?}");
        assert_ne!(en.t(key), key.path(), "{failure:?}");
    }
    assert_eq!(
        fr.t(HelperFailure::AuthFailed.text_key()),
        "L’authentification n’a pas abouti."
    );
    assert_eq!(
        fr.t(HelperFailure::NotAdmin.text_key()),
        "Votre compte ne semble pas pouvoir installer de logiciels."
    );
    assert_eq!(
        fr.t(HelperFailure::KeyringNeeded.text_key()),
        "Les clés de sécurité n’ont pas été actualisées. Rien n’a été modifié."
    );
    assert_eq!(fr.t(crate::i18n::keys::ACTION_RETRY), "Réessayer");
}

/// A build a check stopped, a build that failed and a plain failure each
/// read their own words, in both languages: a refused build never reads as
/// a crash. Each group of a stopped build has its own sentence too.
#[test]
fn a_stopped_build_a_failed_build_and_a_failure_read_apart() {
    use crate::i18n::I18n;
    use std::collections::HashSet;
    for tag in ["fr", "en"] {
        let i18n = I18n::builtin_for(tag);
        let mut texts = vec![
            i18n.t(HelperFailure::Failed.text_key()),
            i18n.t(HelperFailure::BuildFailed.text_key()),
        ];
        texts.extend(
            HelperFailure::ALL
                .iter()
                .filter(|failure| matches!(failure, HelperFailure::BuildStopped(_)))
                .map(|failure| i18n.t(failure.text_key())),
        );
        assert_eq!(texts.len(), 9, "{tag}");
        let distinct: HashSet<&String> = texts.iter().collect();
        assert_eq!(distinct.len(), texts.len(), "{tag}: {texts:#?}");
    }
    let fr = I18n::builtin_for("fr");
    assert_eq!(
        fr.t(HelperFailure::BuildStopped(BuildStop::Other).text_key()),
        french_typography(
            "Une vérification a arrêté la construction avant l’installation. Rien n’a changé."
        )
    );
    assert_eq!(
        fr.t(HelperFailure::Failed.text_key()),
        "L’opération a échoué. Rien n’a été modifié."
    );
}

/// An AUR entry point's refusal: `build_check` reads by its reason's
/// group, `build_failed` as its own, and every code protocol 1 shares as
/// there.
#[test]
fn an_aur_refusal_reads_by_its_code_and_its_reasons_group() {
    use crate::helper::aur::protocol::{AurDetail, AurReason, AurRefusal, AurRefusalCode};
    let failure = |code, reason| {
        let refusal = AurRefusal {
            code,
            detail: AurDetail {
                reason,
                ..AurDetail::default()
            },
        };
        format!("{:?}", client::aur_refusal_error(&refusal))
    };
    for (reason, stop) in [
        (Some(AurReason::RecipeChanged), "Mismatch"),
        (Some(AurReason::UnreviewedDependency), "Mismatch"),
        (Some(AurReason::GitFragment), "Unsafe"),
        (Some(AurReason::DiskSpace), "Machine"),
        (Some(AurReason::Busy), "Machine"),
        (Some(AurReason::SystemOutdated), "SystemOutdated"),
        (Some(AurReason::NetworkCut), "Network"),
        (Some(AurReason::Checker), "Other"),
        (Some(AurReason::CheckerSandbox), "Sandbox"),
        (Some(AurReason::Expired), "Other"),
        (None, "Other"),
    ] {
        assert_eq!(
            failure(AurRefusalCode::BuildCheck, reason),
            format!("Helper(BuildStopped({stop}))"),
            "{reason:?}"
        );
    }
    assert_eq!(
        failure(AurRefusalCode::BuildFailed, Some(AurReason::StepFailed)),
        "Helper(BuildFailed)"
    );
    for code in AurRefusalCode::ALL {
        if code == AurRefusalCode::BuildCheck {
            continue;
        }
        if let Some(shared) = code.shared() {
            assert_eq!(failure(code, None), failure_of(shared), "{code:?}");
        }
    }
}

/// A helper that is not installed says so, in both languages; one that is
/// there but cannot be trusted stays `unsafe_install`; a refusing
/// elevation is a plain refusal. Fails while a missing helper is told as
/// an unsafe installation.
#[test]
fn a_missing_helper_says_it_is_not_installed() {
    use crate::helper::root::DirRefused;
    use crate::i18n::I18n;
    use std::path::PathBuf;

    let entry = PathBuf::from("/usr/lib/hyprnux-store/hyprnux-store-helper-install");
    let folder = PathBuf::from("/usr/lib/hyprnux-store");
    for missing in [
        ElevationError::Missing(entry.clone()),
        ElevationError::Folder(DirRefused::Missing(folder.clone())),
    ] {
        let said = launch_refused(missing.clone());
        assert!(
            matches!(said, StoreError::Helper(HelperFailure::NotInstalled)),
            "{missing:?}: {said:?}"
        );
    }
    for broken in [
        ElevationError::Symlink(entry.clone()),
        ElevationError::NotARegularFile(entry.clone()),
        ElevationError::Untrusted(entry.clone(), hyprnux_policy::Untrusted::Writable),
        ElevationError::Io(entry, 5),
        ElevationError::Folder(DirRefused::Symlink(folder)),
    ] {
        let said = launch_refused(broken.clone());
        assert!(
            matches!(said, StoreError::Helper(HelperFailure::UnsafeInstall)),
            "{broken:?}: {said:?}"
        );
    }
    assert!(matches!(
        launch_refused(ElevationError::Refused),
        StoreError::Refused(_)
    ));

    let key = HelperFailure::NotInstalled.text_key();
    assert_eq!(key, crate::i18n::keys::ACTION_FAILURE_NOT_INSTALLED);
    assert_eq!(
        I18n::builtin_for("en").t(key),
        "The install assistant is not installed. Nothing was changed."
    );
    assert_eq!(
        I18n::builtin_for("fr").t(key),
        "L’assistant d’installation n’est pas installé. Rien n’a été modifié."
    );
    assert!(!HelperFailure::NotInstalled.offers_retry());
}

// ---------------------------------------------------------------------------
// pacman's lock, before anything starts

/// A runner whose backend's system holds pacman's lock, and that starts
/// nothing ([`Elevation::Refuse`]); the step of [`expected`]'s install.
fn locked_runner(label: &str) -> (PacmanSandbox, PacmanRunner, PlanStep) {
    let sandbox = pacman_sandbox(label, &[], &[]);
    std::fs::write(sandbox.root.pacman_lock(), b"").unwrap();
    let backend = Arc::new(PacmanBackend::new(
        sandbox.root.clone(),
        sandbox.runtime(),
        Exec::Refuse,
    ));
    let install = SyncInstall::new(vec![InstallTarget::pinned_for_test(
        "extra/tree".parse().unwrap(),
    )]);
    let run = HelperRun::new(install, &[], &ThirdParty::default()).unwrap();
    let step = PlanStep::for_runner_tests(StepCommand::PacmanHelper(run));
    (sandbox, PacmanRunner::new(backend, Elevation::Refuse), step)
}

/// Runs `step`, `on_report` seeing each report with the job's canceller.
fn run_step(
    runner: &PacmanRunner,
    step: &PlanStep,
    on_report: impl Fn(&Progress, &Cancel) + Send + Sync + 'static,
) -> (Result<StepEnd, StoreError>, Vec<Progress>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let canceller: Arc<std::sync::OnceLock<Cancel>> = Arc::new(std::sync::OnceLock::new());
    let sink = {
        let seen = Arc::clone(&seen);
        let canceller = Arc::clone(&canceller);
        Arc::new(move |progress: Progress| {
            on_report(&progress, canceller.get().unwrap());
            seen.lock().unwrap().push(progress);
        })
    };
    let context = JobContext::with_sink(sink);
    canceller.set(context.canceller().clone()).ok().unwrap();
    let end = runner.run(step, &context);
    let seen = seen.lock().unwrap().clone();
    (end, seen)
}

#[test]
fn a_held_lock_is_waited_for_before_the_helper_starts() {
    // Cancelled during the wait: nothing was started.
    let (sandbox, runner, step) = locked_runner("runner-lock-cancel");
    let (end, seen) = run_step(&runner, &step, |progress, cancel| {
        if *progress == Progress::WaitingForLock {
            cancel.cancel();
        }
    });
    assert!(matches!(end, Err(StoreError::Cancelled)), "{end:?}");
    assert_eq!(seen, [Progress::WaitingForLock]);
    // The lock goes: the run goes on to the launch (refused here, as the
    // runner starts nothing), never before.
    let lock = sandbox.root.pacman_lock();
    let (end, seen) = run_step(&runner, &step, move |progress, _| {
        if *progress == Progress::WaitingForLock {
            std::fs::remove_file(&lock).unwrap();
        }
    });
    assert!(matches!(end, Err(StoreError::Refused(_))), "{end:?}");
    assert_eq!(seen, [Progress::WaitingForLock]);
    // No lock: no wait.
    let (end, seen) = run_step(&runner, &step, |_, _| {});
    assert!(matches!(end, Err(StoreError::Refused(_))), "{end:?}");
    assert!(seen.is_empty(), "{seen:?}");
}

// ---------------------------------------------------------------------------
// A removal: its own entry point, through the same seam

/// The step of the removal of `vlc`.
fn removal_step() -> PlanStep {
    let change = PackageChange {
        name: "vlc".parse().unwrap(),
        action: ChangeAction::Remove {
            version: "3.0.21-8".into(),
        },
        provides_for: None,
        download_bytes: None,
        installed_bytes: None,
        origin: None,
    };
    let run = HelperRun::remove(
        PackageRemove::new(vec!["vlc".parse().unwrap()], RemoveMode::WithOrphans),
        &[change],
    )
    .unwrap();
    assert_eq!(run.family(), Family::Remove);
    PlanStep::for_runner_tests(StepCommand::PacmanHelper(run))
}

/// A backend on an empty system that starts nothing, and the step of the
/// removal of `vlc`.
fn removal(label: &str) -> (PacmanSandbox, Arc<PacmanBackend>, PlanStep) {
    let sandbox = pacman_sandbox(label, &[], &[]);
    let backend = Arc::new(PacmanBackend::new(
        sandbox.root.clone(),
        sandbox.runtime(),
        Exec::Refuse,
    ));
    (sandbox, backend, removal_step())
}

/// The runner launches the entry point of the run's own family: a removal
/// starts `hyprnux-store-helper-remove`, never the install one. Fails if
/// the family is hardcoded.
#[test]
fn a_removal_launches_the_remove_entry_point() {
    let (_sandbox, backend, step) = removal("runner-remove-route");
    // Nothing is started: the launch is only built.
    let elevation = Elevation::stand_in(
        fixtures_dir().join("fake-pkexec"),
        "/nonexistent/root".into(),
    )
    .unwrap();
    let runner = PacmanRunner::new(backend, elevation);
    let family = step.helper_run().unwrap().family();
    let launch = runner.launch(family).unwrap();
    assert_eq!(
        launch.argv()[1..],
        [OsString::from(crate::elevation::entry_point(
            Family::Remove
        ))]
    );
    assert_ne!(
        crate::elevation::entry_point(Family::Remove),
        crate::elevation::entry_point(Family::Install)
    );
}

/// No way to elevate: the removal is refused before anything starts, as an
/// install is. A test build has none.
#[test]
fn a_removal_without_a_way_to_elevate_is_refused() {
    assert_eq!(Elevation::from_env(), Elevation::Refuse);
    let (_sandbox, backend, step) = removal("runner-remove-refuse");
    let runner = PacmanRunner::new(backend, Elevation::Refuse);
    let (end, seen) = run_step(&runner, &step, |_, _| {});
    assert!(matches!(end, Err(StoreError::Refused(_))), "{end:?}");
    assert!(seen.is_empty(), "{seen:?}");
}

// ---------------------------------------------------------------------------
// The real pkexec without its helper

/// The real pkexec ([`Elevation::Pkexec`]) with its entry point looked up
/// in a sandbox root (`root/` of the returned scratch) holding `/usr/lib`
/// and, with `folder`, an empty `/usr/lib/hyprnux-store`; the step of
/// `family`'s run: [`expected`]'s install, or [`removal_step`]'s removal.
/// No stand-in: whatever reached the start would be the real pkexec, which
/// a test build refuses.
fn pkexec_runner(
    label: &str,
    folder: bool,
    family: Family,
) -> (PacmanSandbox, Scratch, PacmanRunner, PlanStep) {
    let sandbox = pacman_sandbox(label, &[], &[]);
    let backend = Arc::new(PacmanBackend::new(
        sandbox.root.clone(),
        sandbox.runtime(),
        Exec::Refuse,
    ));
    let step = match family {
        Family::Install => {
            let install = SyncInstall::new(vec![InstallTarget::pinned_for_test(
                "extra/tree".parse().unwrap(),
            )]);
            let run = HelperRun::new(install, &[], &ThirdParty::default()).unwrap();
            PlanStep::for_runner_tests(StepCommand::PacmanHelper(run))
        }
        Family::Remove => removal_step(),
        other => panic!("the runner never starts {other:?}"),
    };
    let scratch = Scratch::new(&format!("{label}-root"));
    let base = scratch.path().join("root");
    let mut dirs = vec!["", "usr", "usr/lib"];
    if folder {
        dirs.push("usr/lib/hyprnux-store");
    }
    for dir in dirs {
        fs::create_dir_all(base.join(dir)).unwrap();
        fs::set_permissions(base.join(dir), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let root = HelperRoot::sandbox(&base, rustix::process::geteuid().as_raw()).unwrap();
    let runner = PacmanRunner::new(backend, Elevation::Pkexec).with_pkexec_under(root, None);
    (sandbox, scratch, runner, step)
}

/// With pkexec on and the helper's entry point missing (or its folder),
/// the run, an install or a removal, ends « not installed » before anything
/// starts: no report, no prompt, and not the execution seam's refusal of
/// the real pkexec, which a launch that passed its check reaches. Fails if
/// the check is skipped or comes after the start.
#[test]
fn the_real_pkexec_without_its_entry_point_refuses_before_starting() {
    for family in [Family::Install, Family::Remove] {
        for folder in [false, true] {
            let (_sandbox, _scratch, runner, step) =
                pkexec_runner("runner-pkexec-missing", folder, family);
            let (end, seen) = run_step(&runner, &step, |_, _| {});
            assert!(
                matches!(end, Err(StoreError::Helper(HelperFailure::NotInstalled))),
                "{family:?} {folder}: {end:?}"
            );
            assert!(seen.is_empty(), "{family:?} {folder}: {seen:?}");
        }
        // The control: the family's own entry point installed, the same
        // launch passes its check and reaches the start, where a test build
        // refuses the real pkexec.
        let (_sandbox, scratch, runner, step) =
            pkexec_runner("runner-pkexec-present", true, family);
        let entry = scratch
            .path()
            .join("root/usr/lib/hyprnux-store")
            .join(family.program());
        fs::write(&entry, b"").unwrap();
        fs::set_permissions(&entry, fs::Permissions::from_mode(0o755)).unwrap();
        let (end, _) = run_step(&runner, &step, |_, _| {});
        assert!(
            matches!(&end, Err(StoreError::Refused(why)) if why == "a test never starts the real pkexec"),
            "{family:?}: {end:?}"
        );
    }
    // Another family's entry point does not stand in for a removal's.
    let (_sandbox, scratch, runner, step) =
        pkexec_runner("runner-pkexec-other", true, Family::Remove);
    let entry = scratch
        .path()
        .join("root/usr/lib/hyprnux-store")
        .join(Family::Install.program());
    fs::write(&entry, b"").unwrap();
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o755)).unwrap();
    let (end, seen) = run_step(&runner, &step, |_, _| {});
    assert!(
        matches!(end, Err(StoreError::Helper(HelperFailure::NotInstalled))),
        "{end:?}"
    );
    assert!(seen.is_empty(), "{seen:?}");
}

// ---------------------------------------------------------------------------
// The window gate (its feature only)

#[cfg(feature = "window-gate")]
mod window_gate {
    use super::*;

    fn gated(answer: gate::GateAnswer) -> Ran {
        let mut steps = before_the_outcome();
        steps.push(line(&outcome(the_outcome())));
        if answer == gate::GateAnswer::Go {
            steps.extend([
                line(&cancellable(false)),
                line(&result(ResultStatus::Done)),
                exit(0),
            ]);
        } else {
            steps.extend([line(&HelperMessage::Cancelled(NoFields {})), exit(8)]);
        }
        let mut case = Case::new(steps);
        case.gate = answer;
        case.run()
    }

    #[test]
    fn the_go_comes_after_the_outcome_and_before_the_confirm() {
        let ran = gated(gate::GateAnswer::Go);
        assert!(ran.end.is_ok(), "{:?}", ran.end);
        let hash = sha256(&bytes(&outcome(the_outcome())));
        let shown = ran.position(&format!("report Line(\"outcome sha256 {hash}\")"));
        let gate = ran.position(&format!("gate {hash}"));
        let crossing = ran.position("report Cancellable(false)");
        assert!(shown < gate && gate < crossing, "{:#?}", ran.journal);
        assert!(ran.confirmed());
    }

    #[test]
    fn anything_but_the_go_never_confirms() {
        for (answer, end) in [
            (gate::GateAnswer::Stop, "Cancelled"),
            (gate::GateAnswer::Cancelled, "Cancelled"),
            (
                gate::GateAnswer::Refused("is not mode 0600".into()),
                "Refused(\"the window gate: is not mode 0600\")",
            ),
        ] {
            let ran = gated(answer.clone());
            assert_eq!(ran.error(), end, "{answer:?}");
            assert!(!ran.confirmed(), "{answer:?}");
            assert_eq!(ran.writes().last(), Some(&CANCEL), "{answer:?}");
            assert!(!ran
                .journal
                .iter()
                .any(|entry| entry == "report Cancellable(false)"));
        }
    }
}
