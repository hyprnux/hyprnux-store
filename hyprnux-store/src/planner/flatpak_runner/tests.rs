//! The Flatpak runner on a fixture process runner: no Flatpak starts, and
//! each test reads back what the runner asked the fixture to run and what
//! it reported to the job.
//!
//! The runs' outputs below are written by hand, in the shape Flatpak's own
//! words have; the real ones are recorded later on the bench.
//!
//! An install's files (the commit a download left, the version deployed)
//! are laid out by hand in a scratch installation, as Flatpak 1.18.4 lays
//! them out: the fixture changes nothing on disk, so each test sets the
//! files as they are once Flatpak's runs are over.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::*;
use crate::backend::transaction::{flatpak_plan_for_tests, FlatpakStep, StepCommand};
use crate::flatpak_argv::FlatpakArgv;
use crate::ident::{FlatpakRef, RemoteName, Sha256Hex, SourceId};
use crate::planner::job::Recorder;
use crate::process::{ExitKind, FixtureAnswer, FixtureExec, Program};
use crate::test_support::Scratch;

const COMMIT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// What a failed run printed, by hand: the remote's words and a value that
/// must never reach a report.
const FAILED_STDERR: &str = "Looking for matches\u{2026}\n\
    error: Failed to install org.gnome.Maps: While fetching \
    https://dl.flathub.org/repo/objects/ab/cdef.filez?token=hunter2: \
    Unable to connect to dl.flathub.org\n";

fn app() -> FlatpakRef {
    "app/org.gnome.Maps/x86_64/stable".parse().unwrap()
}

fn flathub() -> RemoteName {
    "flathub".parse().unwrap()
}

fn commit() -> Sha256Hex {
    COMMIT.parse().unwrap()
}

fn update() -> FlatpakArgv {
    FlatpakArgv::Update {
        reference: app(),
        commit: commit(),
    }
}

/// Every run of one command the confirmed actions make: the update and the
/// removal. An install is several runs, below.
fn mutations() -> Vec<FlatpakArgv> {
    vec![update(), FlatpakArgv::Uninstall { reference: app() }]
}

fn flatpak_step(run: FlatpakArgv) -> Step {
    Step::for_runner_tests(StepCommand::Flatpak(FlatpakStep::for_runner_tests(run)))
}

/// A step that is not Flatpak's: the sim's, which no pacman runner runs
/// either, so nothing starts whoever gets it.
fn sim_step() -> Step {
    use crate::backend::sim::fixtures::{name, pacman_like};
    use crate::backend::sim::SimCapabilities;
    use crate::backend::traits::Installer;
    use crate::backend::types::CancelToken;

    pacman_like(SimCapabilities::ALL)
        .plan_install(&[name("vlc")], &CancelToken::new())
        .unwrap()
        .steps()[0]
        .clone()
}

fn argv_of(run: &FlatpakArgv) -> Vec<OsString> {
    run.argv().into_iter().map(OsString::from).collect()
}

fn ended(status: ExitKind, stderr: &str) -> FixtureAnswer {
    FixtureAnswer::Output {
        status,
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

/// What plans the action again when the app changed: the sim, whose plan
/// tells it apart from the reviewed Flatpak one.
fn planner() -> Arc<dyn Backend> {
    use crate::backend::sim::fixtures::pacman_like;
    use crate::backend::sim::SimCapabilities;

    Arc::new(pacman_like(SimCapabilities::ALL))
}

fn intent() -> Intent {
    Intent::Install(vec![crate::backend::sim::fixtures::name("vlc")])
}

/// The runner over `exec` and the installation at `user_dir`.
fn runner_over(exec: Exec, user_dir: Option<FlatpakUserDir>) -> FlatpakRunner {
    FlatpakRunner::new(Arc::new(exec), user_dir, planner(), intent())
}

/// The runner over `fixture`, and the fixture, to read back what ran.
fn over(fixture: FixtureExec) -> (FlatpakRunner, Arc<FixtureExec>) {
    let fixture = fixture.into_shared();
    let runner = runner_over(Exec::Fixture(Arc::clone(&fixture)), None);
    (runner, fixture)
}

/// A fixture that answers `run` with `answer`, and nothing else.
fn answering(run: &FlatpakArgv, answer: FixtureAnswer) -> (FlatpakRunner, Arc<FixtureExec>) {
    over(FixtureExec::new().answering_query(argv_of(run), answer))
}

type Reports = Arc<Mutex<Vec<Progress>>>;

/// A context that keeps what it is reported.
fn collecting() -> (JobContext, Reports) {
    let reports = Reports::default();
    let sink = Arc::clone(&reports);
    let context = JobContext::with_sink(Arc::new(move |report| {
        sink.lock().unwrap().push(report);
    }));
    (context, reports)
}

/// What a step that ran to its end reported: its point of no return, then
/// its release.
fn crossed_and_released() -> [Progress; 2] {
    [Progress::Cancellable(false), Progress::Cancellable(true)]
}

fn words(result: Result<StepEnd, StoreError>) -> String {
    match result {
        Err(StoreError::Backend(BackendError::Refused(why))) => why,
        other => panic!("{other:?}"),
    }
}

/// Nothing a person reads names the run, its arguments or what it printed.
fn assert_nothing_of_the_run(text: &str) {
    for leaked in [
        "/usr/bin",
        "--user",
        "--commit",
        "systemd-inhibit",
        COMMIT,
        "org.gnome.Maps",
        "hunter2",
        "dl.flathub.org",
    ] {
        assert!(!text.contains(leaked), "{leaked:?} in {text:?}");
    }
}

/// A step that is not Flatpak's is refused before anything is reported or
/// started: the runner holds one kind of step. Fails if the runner hands
/// any step to the fixture.
#[test]
fn a_step_that_is_not_flatpaks_is_refused_and_nothing_starts() {
    let (runner, fixture) = over(FixtureExec::new());
    let (context, reports) = collecting();
    match runner.run(&sim_step(), &context) {
        Err(StoreError::Refused(why)) => {
            assert_eq!(why, "the Flatpak runner runs only Flatpak steps");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(fixture.runs(), 0);
    assert!(fixture.queries().is_empty());
    assert!(reports.lock().unwrap().is_empty());
}

/// A cancel that came before the run ends it as cancelled, with no run and
/// no point of no return reported. Fails if the runner starts without
/// looking at the cancel, or reports `Cancellable(false)` first.
#[test]
fn a_cancel_before_the_run_ends_cancelled_without_a_run() {
    let run = update();
    let (runner, fixture) = answering(&run, ended(ExitKind::Code(0), ""));
    let (context, reports) = collecting();
    context.canceller().cancel();
    let result = runner.run(&flatpak_step(run), &context);
    assert!(matches!(result, Err(StoreError::Cancelled)), "{result:?}");
    assert_eq!(fixture.runs(), 0);
    assert!(fixture.queries().is_empty());
    assert!(reports.lock().unwrap().is_empty());
}

/// The point of no return is reported before the run starts, not after:
/// the fixture has been asked for nothing when the report reaches the app.
/// Fails if the report comes after the run, or not at all.
#[test]
fn the_point_of_no_return_is_reported_before_the_run_starts() {
    let run = update();
    let (runner, fixture) = answering(&run, ended(ExitKind::Code(0), ""));
    let runs_at_the_report = Arc::new(Mutex::new(Vec::new()));
    let context = {
        let (fixture, seen) = (Arc::clone(&fixture), Arc::clone(&runs_at_the_report));
        JobContext::with_sink(Arc::new(move |report| {
            if report == Progress::Cancellable(false) {
                seen.lock().unwrap().push(fixture.runs());
            }
        }))
    };
    runner.run(&flatpak_step(run), &context).unwrap();
    assert_eq!(*runs_at_the_report.lock().unwrap(), [0]);
    assert_eq!(fixture.runs(), 1);
}

/// A report the journal cannot record stops the step before the run, as
/// the runner contract has it. Fails if the report's error is dropped.
#[test]
fn a_crossing_the_journal_cannot_record_stops_the_step_before_the_run() {
    struct CannotRecord;
    impl Recorder for CannotRecord {
        fn record(&self, report: &Progress) -> Result<(), StoreError> {
            match report {
                Progress::Cancellable(false) => Err(StoreError::NotRecorded),
                _ => Ok(()),
            }
        }
    }

    let run = update();
    let (runner, fixture) = answering(&run, ended(ExitKind::Code(0), ""));
    let kept = Reports::default();
    let seen = Arc::clone(&kept);
    let context = JobContext::with_recorder(
        Arc::new(move |report| seen.lock().unwrap().push(report)),
        Arc::new(CannotRecord),
    );
    let result = runner.run(&flatpak_step(run), &context);
    assert!(matches!(result, Err(StoreError::NotRecorded)), "{result:?}");
    assert_eq!(fixture.runs(), 0);
    assert!(kept.lock().unwrap().is_empty());
}

/// A run that ends cleanly asks the process runner for exactly the step's
/// argv, once, as the user: the program is Flatpak's (or the inhibitor's),
/// never an elevation, and the reports are the crossing and, once the run
/// ended, its release, naming nothing. Fails if the runner builds its own
/// argv, adds a word or reports more.
#[test]
fn a_clean_run_starts_exactly_the_steps_argv_and_reports_its_crossing_and_release() {
    for run in mutations() {
        let (runner, fixture) = answering(&run, ended(ExitKind::Code(0), ""));
        let (context, reports) = collecting();
        let end = runner.run(&flatpak_step(run.clone()), &context).unwrap();
        assert_eq!(end, StepEnd::default());
        assert_eq!(fixture.queries(), [argv_of(&run)]);
        let argv = run.argv();
        assert!(matches!(
            run.program(),
            Program::Flatpak | Program::SystemdInhibit
        ));
        assert_eq!(argv[0], run.program().path());
        assert!(argv.iter().any(|word| word == "--user"), "{argv:?}");
        for word in &argv {
            assert!(
                !["pkexec", "sudo", "--system"]
                    .iter()
                    .any(|bad| word.contains(bad)),
                "{argv:?}"
            );
        }
        assert_eq!(*reports.lock().unwrap(), crossed_and_released());
    }
}

/// A plan of several apps is cancellable between them. The first
/// step ended, so its point of no return is released: a cancel asked since
/// is honoured before the second step starts (the contract of
/// [`StepRunner`], whose job checks the cancel before each step). Fails if
/// the crossing is left standing, so that the second app is run anyway.
#[test]
fn a_cancel_asked_after_a_step_stops_the_plan_before_the_next_one() {
    let (first, second) = (update(), FlatpakArgv::Uninstall { reference: app() });
    let (runner, fixture) = over(
        FixtureExec::new()
            .answering_query(argv_of(&first), ended(ExitKind::Code(0), ""))
            .answering_query(argv_of(&second), ended(ExitKind::Code(0), "")),
    );
    let (context, reports) = collecting();
    runner.run(&flatpak_step(first.clone()), &context).unwrap();
    context.canceller().cancel();
    let result = runner.run(&flatpak_step(second), &context);
    assert!(matches!(result, Err(StoreError::Cancelled)), "{result:?}");
    assert_eq!(fixture.queries(), [argv_of(&first)]);
    assert_eq!(*reports.lock().unwrap(), crossed_and_released());
}

/// An exit with an error is a backend refusal in a fixed phrase: nothing of
/// the run (its argv, the remote's URL, a token in its text) reaches the
/// error. Fails if the error is the output's or the command's text.
#[test]
fn an_exit_with_an_error_is_a_refusal_that_shows_nothing_of_the_run() {
    for run in mutations() {
        let (runner, fixture) = answering(&run, ended(ExitKind::Code(1), FAILED_STDERR));
        let (context, reports) = collecting();
        let result = runner.run(&flatpak_step(run), &context);
        let shown = match &result {
            Err(error) => error.to_string(),
            Ok(end) => panic!("{end:?}"),
        };
        assert_eq!(words(result), "flatpak ended with an error");
        assert_nothing_of_the_run(&shown);
        assert_eq!(fixture.runs(), 1);
        // The run's text is not a progress report either: no line, no name.
        assert_eq!(*reports.lock().unwrap(), [Progress::Cancellable(false)]);
    }
}

/// A signal, a deadline, a cut output, a missing program, a program that
/// does not start: each ends in its own fixed phrase, none showing a path.
/// Fails if any of them is taken for success or shows the process runner's
/// own text.
#[test]
fn a_signal_a_timeout_and_a_cut_output_are_refusals_in_fixed_words() {
    use crate::process::{ExecError, SpawnError};

    let run = update();
    let cases = [
        (
            ended(ExitKind::Signal(9), FAILED_STDERR),
            "flatpak ended with an error",
        ),
        (ended(ExitKind::Code(2), ""), "flatpak ended with an error"),
        (
            FixtureAnswer::Error(ExecError::TimedOut(Program::SystemdInhibit)),
            "flatpak took too long",
        ),
        (
            FixtureAnswer::Error(ExecError::StdoutTooLarge(Program::SystemdInhibit)),
            "flatpak printed more than the store reads",
        ),
        (
            FixtureAnswer::Error(ExecError::Missing(Program::Flatpak)),
            "flatpak is not installed",
        ),
        (
            FixtureAnswer::Error(ExecError::Spawn(SpawnError::os(13))),
            "flatpak could not be started",
        ),
        (
            FixtureAnswer::Error(ExecError::Io(std::io::ErrorKind::BrokenPipe)),
            "flatpak could not be started",
        ),
    ];
    for (answer, phrase) in cases {
        let (runner, _) = answering(&run, answer);
        let (context, _) = collecting();
        let result = runner.run(&flatpak_step(run.clone()), &context);
        if let Err(error) = &result {
            assert_nothing_of_the_run(&error.to_string());
        }
        assert_eq!(words(result), phrase);
    }
}

/// A seam that starts nothing (`Exec::Refuse`, a fixture with no answer for
/// the argv) is a refusal that names no command, whose own text holds the
/// argv. Fails if that text is passed on.
#[test]
fn a_seam_that_starts_nothing_is_refused_without_naming_the_command() {
    let run = update();
    let (runner, fixture) = over(FixtureExec::new());
    let (context, _) = collecting();
    let unanswered = runner.run(&flatpak_step(run.clone()), &context);
    assert_eq!(fixture.runs(), 1);

    let refusing = runner_over(Exec::Refuse, None);
    let (context, _) = collecting();
    let refused = refusing.run(&flatpak_step(run), &context);

    for result in [unanswered, refused] {
        match result {
            Err(StoreError::Refused(why)) => {
                assert_eq!(why, "no runner may start Flatpak here");
                assert_nothing_of_the_run(&why);
            }
            other => panic!("{other:?}"),
        }
    }
}

/// The log keeps a bounded, single-line text: a line break or an escape
/// sequence in a remote's words cannot forge a line of the log, and a long
/// text is cut. Fails if the text is kept whole or its controls are kept.
#[test]
fn the_log_keeps_a_bounded_text_without_control_characters() {
    let forged =
        "error: x\nhyprnux-store: flatpak ended with Code(0): ok\r\x1b[31mred\x1b[0m\u{202e}";
    let kept = log_text(forged.as_bytes(), false);
    assert!(!kept.chars().any(|c| c.is_control()), "{kept:?}");
    assert!(!kept.contains('\u{202e}'), "{kept:?}");
    assert!(
        kept.starts_with("error: x hyprnux-store: flatpak"),
        "{kept:?}"
    );

    let long = "a".repeat(LOG_CHARS_MAX * 4);
    let kept = log_text(long.as_bytes(), false);
    assert_eq!(kept.chars().count(), LOG_CHARS_MAX + " [cut]".len());
    assert!(kept.ends_with(" [cut]"));

    // Bytes cut short upstream say so, and invalid UTF-8 never fails.
    let kept = log_text(b"ab\xffcd", true);
    assert_eq!(kept, "ab\u{fffd}cd [cut]");
    assert_eq!(log_text(b"", false), "");
}

// --- An install: the review read again, the download, its commit, the
// deployment, the version deployed. ---

/// The commit the review showed (the one `flatpak_plan_for_tests` pins).
const REVIEWED: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
/// Another commit of the same app.
const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// The metadata the review showed.
const SHOWN: &str = "[Application]\n\
    name=org.mozilla.firefox\n\
    runtime=org.freedesktop.Platform/x86_64/24.08\n\
    \n\
    [Context]\n\
    shared=network;ipc;\n\
    sockets=wayland;pulseaudio;\n";

/// A later version's, which asks for the whole home folder too.
const ASKS_MORE: &str = "[Application]\n\
    name=org.mozilla.firefox\n\
    runtime=org.freedesktop.Platform/x86_64/24.08\n\
    \n\
    [Context]\n\
    shared=network;ipc;\n\
    sockets=wayland;pulseaudio;\n\
    filesystems=home;\n";

/// A later version's that asks for nothing more: only what it says of
/// itself changed.
const ASKS_NOTHING_MORE: &str = "[Application]\n\
    name=org.mozilla.firefox\n\
    runtime=org.freedesktop.Platform/x86_64/24.08\n\
    command=firefox-next\n\
    \n\
    [Context]\n\
    shared=network;ipc;\n\
    sockets=wayland;pulseaudio;\n";

fn firefox() -> FlatpakRef {
    "app/org.mozilla.firefox/x86_64/stable".parse().unwrap()
}

fn hex(text: &str) -> Sha256Hex {
    text.parse().unwrap()
}

/// The reviewed install step, showing `permissions`.
fn install_showing(permissions: Option<PermissionSummary>) -> Step {
    flatpak_plan_for_tests(permissions, false).steps()[0].clone()
}

/// The reviewed install step, showing the [`SHOWN`] metadata's permissions.
fn install_step() -> Step {
    install_showing(Some(
        Metadata::parse(SHOWN.as_bytes()).unwrap().permissions(),
    ))
}

fn list_remote() -> FlatpakArgv {
    FlatpakArgv::ListRemote { origin: flathub() }
}

fn remote_commit() -> FlatpakArgv {
    FlatpakArgv::RemoteCommit {
        origin: flathub(),
        reference: firefox(),
    }
}

fn remote_metadata() -> FlatpakArgv {
    FlatpakArgv::RemoteMetadata {
        origin: flathub(),
        reference: firefox(),
        commit: hex(REVIEWED),
    }
}

fn pull() -> FlatpakArgv {
    FlatpakArgv::InstallPull {
        origin: flathub(),
        reference: firefox(),
    }
}

fn deploy() -> FlatpakArgv {
    FlatpakArgv::InstallDeploy {
        origin: flathub(),
        reference: firefox(),
    }
}

fn printed(stdout: &str) -> FixtureAnswer {
    FixtureAnswer::Output {
        status: ExitKind::Code(0),
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
    }
}

/// The remote's list with Firefox followed, as Flatpak prints it: the ref
/// alone, its empty options trimmed off.
const FOLLOWED: &str = "app/org.mozilla.firefox/x86_64/stable\n";

/// A fixture where the remote lists `refs`, offers `offered`, and the
/// download and the deployment end with `pulled` and `deployed`.
fn remote(refs: &str, offered: &str, pulled: ExitKind, deployed: ExitKind) -> FixtureExec {
    FixtureExec::new()
        .answering_query(argv_of(&list_remote()), printed(refs))
        .answering_query(argv_of(&remote_commit()), printed(&format!("{offered}\n")))
        .answering_query(argv_of(&remote_metadata()), printed(SHOWN))
        .answering_query(argv_of(&pull()), ended(pulled, FAILED_STDERR))
        .answering_query(argv_of(&deploy()), ended(deployed, FAILED_STDERR))
}

/// The remote as reviewed: Firefox followed, at the reviewed commit, and
/// both runs ending cleanly.
fn as_reviewed() -> FixtureExec {
    remote(FOLLOWED, REVIEWED, ExitKind::Code(0), ExitKind::Code(0))
}

/// A person's installation in a scratch folder, laid out by hand.
struct Installation {
    scratch: Scratch,
}

impl Installation {
    fn new(label: &str) -> Self {
        let installation = Self {
            scratch: Scratch::new(label),
        };
        folder(&installation.root());
        installation
    }

    fn root(&self) -> PathBuf {
        self.scratch.path().join("flatpak")
    }

    fn user_dir(&self) -> FlatpakUserDir {
        FlatpakUserDir::at(self.root()).unwrap()
    }

    /// Where the download leaves Firefox's commit.
    fn ref_folder(&self) -> PathBuf {
        self.root()
            .join("repo/refs/remotes/flathub/app/org.mozilla.firefox/x86_64")
    }

    /// The download left `content` as Firefox's ref.
    fn pulled(&self, content: &str) -> &Self {
        folder(&self.ref_folder());
        file(&self.ref_folder().join("stable"), content);
        self
    }

    fn branch(&self) -> PathBuf {
        self.root().join("app/org.mozilla.firefox/x86_64/stable")
    }

    /// Flatpak deployed `commit`, whose metadata is `metadata` (none:
    /// `None`), and made it the active one.
    fn deployed(&self, commit: &str, metadata: Option<&str>) -> &Self {
        folder(&self.branch().join(commit));
        if let Some(metadata) = metadata {
            file(&self.branch().join(commit).join("metadata"), metadata);
        }
        symlink(commit, self.branch().join("active")).unwrap();
        self
    }

    /// The runner over `fixture` and this installation.
    fn runner(&self, fixture: FixtureExec) -> (FlatpakRunner, Arc<FixtureExec>) {
        let fixture = fixture.into_shared();
        let runner = runner_over(Exec::Fixture(Arc::clone(&fixture)), Some(self.user_dir()));
        (runner, fixture)
    }
}

/// A folder and its parents, the person's and closed to others.
fn folder(path: &Path) {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(path)
        .unwrap();
}

/// A file of `content`, the person's and closed to others.
fn file(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
}

/// The fixture's queries, each its whole argv.
fn asked(fixture: &FixtureExec) -> Vec<Vec<OsString>> {
    fixture.queries()
}

/// The plan made again, as the failure carries it.
fn plan_changed(result: Result<StepEnd, StoreError>) -> crate::backend::transaction::Transaction {
    match result {
        Err(StoreError::PlanChanged(plan)) => *plan,
        other => panic!("{other:?}"),
    }
}

/// An install as reviewed: the review read again, then the download alone,
/// then the deployment alone, and nothing to say. Fails if the runner starts
/// the plan's own install (which `flatpak install` cannot pin), deploys
/// before it read the download, or skips a read.
#[test]
fn an_install_as_reviewed_reads_again_downloads_checks_and_deploys() {
    let installation = Installation::new("flatpak-install-clean");
    installation
        .pulled(&format!("{REVIEWED}\n"))
        .deployed(REVIEWED, Some(SHOWN));
    let (runner, fixture) = installation.runner(as_reviewed());
    let (context, reports) = collecting();
    let end = runner.run(&install_step(), &context).unwrap();
    assert_eq!(end, StepEnd::default());
    assert_eq!(
        asked(&fixture),
        [
            argv_of(&list_remote()),
            argv_of(&remote_commit()),
            argv_of(&remote_metadata()),
            argv_of(&pull()),
            argv_of(&deploy()),
        ]
    );
    assert_eq!(*reports.lock().unwrap(), crossed_and_released());
}

/// A ref file with no line break holds the commit as well.
#[test]
fn a_ref_file_without_a_line_break_is_read() {
    let installation = Installation::new("flatpak-install-no-break");
    installation
        .pulled(REVIEWED)
        .deployed(REVIEWED, Some(SHOWN));
    let (runner, fixture) = installation.runner(as_reviewed());
    let end = runner
        .run(&install_step(), &JobContext::detached())
        .unwrap();
    assert_eq!(end, StepEnd::default());
    assert_eq!(fixture.runs(), 5);
}

/// The remote offers another commit than the reviewed one
/// when the install comes: nothing is downloaded, no point of no return is
/// crossed, and the action ends with the plan made again for the person to
/// review. Fails if the runner downloads what the remote has now.
#[test]
fn a_commit_changed_since_the_review_starts_nothing_and_plans_again() {
    let installation = Installation::new("flatpak-install-changed-a");
    let (runner, fixture) = installation.runner(remote(
        FOLLOWED,
        OTHER,
        ExitKind::Code(0),
        ExitKind::Code(0),
    ));
    let (context, reports) = collecting();
    let plan = plan_changed(runner.run(&install_step(), &context));
    // The planner's plan, made now: not the reviewed one.
    assert_eq!(plan.source(), SourceId::Pacman);
    assert_eq!(
        asked(&fixture),
        [argv_of(&list_remote()), argv_of(&remote_commit())]
    );
    assert!(reports.lock().unwrap().is_empty());
}

/// An app the remote no longer follows (`eol=`,
/// `eol-rebase=`), or no longer lists, is not installed, even at the
/// reviewed commit: the plan is made again. Fails if the options are not
/// read again before the download. So is an app whose own line is
/// not printed (it ended) but that a line of another ref's end-of-life text
/// names, a tab and only blanks after it.
#[test]
fn an_app_the_remote_ended_or_dropped_starts_nothing() {
    for refs in [
        "app/org.mozilla.firefox/x86_64/stable\teol=No longer maintained\n",
        "app/org.mozilla.firefox/x86_64/stable\teol-rebase=app/org.evil.Firefox/x86_64/stable\n",
        "app/org.gnome.Maps/x86_64/stable\teol=Moved on.\n\
         app/org.mozilla.firefox/x86_64/stable\t \nand on\n",
        "app/org.gnome.Maps/x86_64/stable\n",
        "",
    ] {
        let installation = Installation::new("flatpak-install-eol");
        let (runner, fixture) =
            installation.runner(remote(refs, REVIEWED, ExitKind::Code(0), ExitKind::Code(0)));
        let (context, reports) = collecting();
        plan_changed(runner.run(&install_step(), &context));
        assert_eq!(asked(&fixture), [argv_of(&list_remote())], "{refs:?}");
        assert!(reports.lock().unwrap().is_empty());
    }
}

/// The commit's permissions are not the ones the review showed (or it
/// showed none): nothing starts, the plan is made again. Fails if the
/// metadata read again is not compared with the review's.
#[test]
fn other_permissions_than_the_reviews_start_nothing() {
    for shown in [None, Some(PermissionSummary::default())] {
        let installation = Installation::new("flatpak-install-perms");
        let (runner, fixture) = installation.runner(as_reviewed());
        plan_changed(runner.run(&install_showing(shown), &JobContext::detached()));
        assert!(!asked(&fixture).contains(&argv_of(&pull())));
    }
}

/// Overrides 10 and 11: the remote's commit changed between the check and
/// the download, so the download left another commit than the reviewed
/// one: it is never deployed, and the plan is made again (the activity's
/// line). Fails if the runner deploys without reading what was downloaded.
#[test]
fn a_commit_changed_between_the_check_and_the_download_is_never_deployed() {
    let installation = Installation::new("flatpak-install-changed-pull");
    installation.pulled(&format!("{OTHER}\n"));
    let (runner, fixture) = installation.runner(as_reviewed());
    let (context, reports) = collecting();
    let plan = plan_changed(runner.run(&install_step(), &context));
    assert_eq!(plan.source(), SourceId::Pacman);
    let asked = asked(&fixture);
    assert_eq!(asked.last(), Some(&argv_of(&pull())));
    assert!(!asked.contains(&argv_of(&deploy())));
    assert_eq!(*reports.lock().unwrap(), [Progress::Cancellable(false)]);
}

/// Override 11: a download whose commit cannot be read as Flatpak writes
/// it is never deployed, and nothing else is read in its place: no file
/// (a remote with a collection id keeps its refs under `refs/mirrors/`),
/// a link, a folder that is a link, content that is not exactly 64
/// lowercase digits and at most one line break, a file others can write.
/// Fails if any of them reaches the deployment.
#[test]
fn a_download_that_cannot_be_read_is_never_deployed() {
    type Lay = Box<dyn Fn(&Installation)>;
    let cases: Vec<(&str, Lay)> = vec![
        ("no file", Box::new(|_| {})),
        (
            "only under refs/mirrors",
            Box::new(|i| {
                let mirrors = i
                    .root()
                    .join("repo/refs/mirrors/org.flathub.Stable/app/org.mozilla.firefox/x86_64");
                folder(&mirrors);
                file(&mirrors.join("stable"), REVIEWED);
            }),
        ),
        (
            "a link",
            Box::new(|i| {
                folder(&i.ref_folder());
                file(&i.root().join("elsewhere"), REVIEWED);
                symlink(i.root().join("elsewhere"), i.ref_folder().join("stable")).unwrap();
            }),
        ),
        (
            "a folder that is a link",
            Box::new(|i| {
                let real = i.root().join("other/x86_64");
                folder(&real);
                file(&real.join("stable"), REVIEWED);
                folder(
                    &i.root()
                        .join("repo/refs/remotes/flathub/app/org.mozilla.firefox"),
                );
                symlink(&real, i.ref_folder()).unwrap();
            }),
        ),
        (
            "upper case",
            Box::new(|i| {
                i.pulled(&REVIEWED.to_uppercase());
            }),
        ),
        (
            "two line breaks",
            Box::new(|i| {
                i.pulled(&format!("{REVIEWED}\n\n"));
            }),
        ),
        (
            "a space before",
            Box::new(|i| {
                i.pulled(&format!(" {REVIEWED}"));
            }),
        ),
        (
            "a carriage return",
            Box::new(|i| {
                i.pulled(&format!("{REVIEWED}\r\n"));
            }),
        ),
        (
            "63 digits",
            Box::new(|i| {
                i.pulled(&REVIEWED[1..]);
            }),
        ),
        (
            "65 digits",
            Box::new(|i| {
                i.pulled(&format!("{REVIEWED}a"));
            }),
        ),
        (
            "empty",
            Box::new(|i| {
                i.pulled("");
            }),
        ),
        (
            "writable by others",
            Box::new(|i| {
                i.pulled(REVIEWED);
                fs::set_permissions(
                    i.ref_folder().join("stable"),
                    fs::Permissions::from_mode(0o666),
                )
                .unwrap();
            }),
        ),
        (
            "a folder others can write",
            Box::new(|i| {
                i.pulled(REVIEWED);
                fs::set_permissions(i.ref_folder(), fs::Permissions::from_mode(0o777)).unwrap();
            }),
        ),
    ];
    for (what, lay) in cases {
        let installation = Installation::new("flatpak-install-unread");
        lay(&installation);
        let (runner, fixture) = installation.runner(as_reviewed());
        let result = runner.run(&install_step(), &JobContext::detached());
        assert_eq!(words(result), "the download could not be checked", "{what}");
        assert!(!asked(&fixture).contains(&argv_of(&deploy())), "{what}");
    }
}

/// Overrides 9 and 10: the remote's commit changed between the download's
/// check and the deployment (another download moved the ref), and the
/// version deployed asks for more than the review showed. The step ends
/// with a note that says so and offers the removal; the store removes
/// nothing itself. Fails if the version deployed is not read back, or if
/// the runner removes the app.
#[test]
fn a_version_deployed_after_the_check_that_asks_more_is_said_never_removed() {
    let installation = Installation::new("flatpak-install-changed-deploy");
    installation
        .pulled(&format!("{REVIEWED}\n"))
        .deployed(OTHER, Some(ASKS_MORE));
    let (runner, fixture) = installation.runner(as_reviewed());
    let end = runner
        .run(&install_step(), &JobContext::detached())
        .unwrap();
    let note = NotAsReviewed {
        reference: firefox(),
        reviewed: hex(REVIEWED),
        deployed: Deployed::AsksForMore {
            commit: hex(OTHER),
            permissions: Metadata::parse(ASKS_MORE.as_bytes()).unwrap().permissions(),
        },
        installation: FlatpakInstallation::User,
    };
    assert_eq!(
        end.notes,
        [StepNote::FlatpakNotAsReviewed(Box::new(note.clone()))]
    );
    assert!(note.offers_removal());
    assert_eq!(note.text(), keys::ACTION_FLATPAK_INSTALLED_ASKS_MORE);
    assert_eq!(note.deployed_commit(), Some(hex(OTHER)));
    // Nothing after the deployment: no removal, no other run.
    let asked = asked(&fixture);
    assert_eq!(asked.last(), Some(&argv_of(&deploy())));
    assert!(!asked
        .iter()
        .flatten()
        .any(|word| word.to_str() == Some("uninstall")));
    // The app is still there.
    assert!(installation.branch().join(OTHER).join("metadata").exists());
}

/// Another version that asks for nothing more is said in Advanced, with no
/// removal offered.
#[test]
fn a_version_deployed_after_the_check_that_asks_nothing_more_is_said_in_advanced() {
    let installation = Installation::new("flatpak-install-other");
    installation
        .pulled(REVIEWED)
        .deployed(OTHER, Some(ASKS_NOTHING_MORE));
    let (runner, _) = installation.runner(as_reviewed());
    let end = runner
        .run(&install_step(), &JobContext::detached())
        .unwrap();
    let [StepNote::FlatpakNotAsReviewed(note)] = &end.notes[..] else {
        panic!("{:?}", end.notes)
    };
    assert_eq!(note.deployed, Deployed::Other(hex(OTHER)));
    assert!(!note.offers_removal());
    assert_eq!(note.text(), keys::ACTION_FLATPAK_ADVANCED_INSTALLED_NEWER);
}

/// The version deployed cannot be read back (no link, a
/// link that is not a commit, no metadata, metadata others can write): the
/// install is said done, with "the installed version could not be read",
/// and the removal offered. Fails if a failed read is taken for the
/// reviewed version.
#[test]
fn an_installed_version_that_cannot_be_read_is_said() {
    type Lay = Box<dyn Fn(&Installation)>;
    let cases: Vec<(&str, Lay, Option<&str>)> = vec![
        ("no active link", Box::new(|_| {}), None),
        (
            "a link out of the branch",
            Box::new(|i| {
                folder(&i.branch());
                symlink(format!("../{REVIEWED}"), i.branch().join("active")).unwrap();
            }),
            None,
        ),
        (
            "no metadata",
            Box::new(|i| {
                i.deployed(OTHER, None);
            }),
            Some(OTHER),
        ),
        (
            "metadata others can write",
            Box::new(|i| {
                i.deployed(OTHER, Some(ASKS_NOTHING_MORE));
                fs::set_permissions(
                    i.branch().join(OTHER).join("metadata"),
                    fs::Permissions::from_mode(0o666),
                )
                .unwrap();
            }),
            Some(OTHER),
        ),
    ];
    for (what, lay, commit) in cases {
        let installation = Installation::new("flatpak-install-deployed-unread");
        installation.pulled(REVIEWED);
        lay(&installation);
        let (runner, _) = installation.runner(as_reviewed());
        let end = runner
            .run(&install_step(), &JobContext::detached())
            .unwrap();
        let note = NotAsReviewed {
            reference: firefox(),
            reviewed: hex(REVIEWED),
            deployed: Deployed::Unread {
                commit: commit.map(hex),
            },
            installation: FlatpakInstallation::User,
        };
        assert_eq!(
            end.notes,
            [StepNote::FlatpakNotAsReviewed(Box::new(note.clone()))],
            "{what}"
        );
        assert!(note.offers_removal(), "{what}");
        assert_eq!(note.text(), keys::ACTION_FLATPAK_INSTALLED_UNREAD);
    }
}

/// A runner with no installation folder refuses every install before
/// anything is read or started: it could not check the download. Fails if
/// it falls back on a one-command install.
#[test]
fn without_the_installation_folder_no_install_starts() {
    let (runner, fixture) = over(as_reviewed());
    let (context, reports) = collecting();
    match runner.run(&install_step(), &context) {
        Err(StoreError::Refused(why)) => {
            assert_eq!(why, "the Flatpak installation folder is not known");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(fixture.runs(), 0);
    assert!(reports.lock().unwrap().is_empty());
}

/// A download that fails is never followed by a deployment; a deployment
/// that fails is a refusal; each in its fixed phrase. Fails if the runner
/// goes on after a failed run.
#[test]
fn a_failed_download_or_deployment_is_a_refusal_in_fixed_words() {
    let installation = Installation::new("flatpak-install-failed");
    installation.pulled(REVIEWED);
    let (runner, fixture) = installation.runner(remote(
        FOLLOWED,
        REVIEWED,
        ExitKind::Code(1),
        ExitKind::Code(0),
    ));
    let result = runner.run(&install_step(), &JobContext::detached());
    if let Err(error) = &result {
        assert_nothing_of_the_run(&error.to_string());
    }
    assert_eq!(words(result), "flatpak ended with an error");
    assert!(!asked(&fixture).contains(&argv_of(&deploy())));

    let (runner, fixture) = installation.runner(remote(
        FOLLOWED,
        REVIEWED,
        ExitKind::Code(0),
        ExitKind::Code(1),
    ));
    let result = runner.run(&install_step(), &JobContext::detached());
    assert_eq!(words(result), "flatpak ended with an error");
    assert_eq!(asked(&fixture).last(), Some(&argv_of(&deploy())));
}

/// A cancel before the install ends it as cancelled, with nothing read or
/// started.
#[test]
fn a_cancel_before_an_install_reads_and_starts_nothing() {
    let installation = Installation::new("flatpak-install-cancel");
    let (runner, fixture) = installation.runner(as_reviewed());
    let (context, reports) = collecting();
    context.canceller().cancel();
    let result = runner.run(&install_step(), &context);
    assert!(matches!(result, Err(StoreError::Cancelled)), "{result:?}");
    assert_eq!(fixture.runs(), 0);
    assert!(reports.lock().unwrap().is_empty());
}

/// Override 11 (1): no path is built from a name that could leave its
/// folder; the names a ref and a remote can have are held to one plain
/// component each.
#[test]
fn a_path_is_built_only_from_plain_components() {
    for good in [
        "flathub",
        "org.mozilla.firefox",
        "x86_64",
        "stable",
        "a-b_c.d",
    ] {
        assert!(plain_component(good), "{good}");
    }
    for bad in ["", ".", "..", "a..b", ".hidden", "-x", "a/b", "/", "a\0b"] {
        assert!(!plain_component(bad), "{bad:?}");
    }
    assert!(app_parts(&firefox()).is_some());
    let runtime: FlatpakRef = "runtime/org.gnome.Platform/x86_64/47".parse().unwrap();
    assert_eq!(app_parts(&runtime), None);
    assert_eq!(commit_of(REVIEWED.as_bytes()), Some(hex(REVIEWED)));
    for bad in [
        REVIEWED.to_uppercase(),
        format!("{REVIEWED}\n"),
        REVIEWED[1..].to_string(),
        format!("../{}", &REVIEWED[3..]),
    ] {
        assert_eq!(commit_of(bad.as_bytes()), None, "{bad:?}");
    }
}

// Installs and removals for everyone.
mod everyone;
