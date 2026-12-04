//! The runner end to end: a plan made by the pacman backend (its pacman
//! answered by a fixture), run through `fake-pkexec` and the root helper
//! built here, against the helper's sandbox and its program stand-ins.
//! Debug builds only (`fake-pkexec` refuses a release helper). Nothing is
//! elevated and no real pacman runs.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use super::*;
use crate::backend::pacman::conf::PACMAN_CONF_DUMP;
use crate::backend::traits::{Installer, Remover, UpdateScope, Updater};
use crate::backend::transaction::Transaction;
use crate::backend::types::CancelToken;
use crate::helper::protocol::RemoveMode;
use crate::planner::job::Cancel;
use crate::planner::{PasswordStep, Phase, Progress};
use crate::process::{Exec, ExitKind, FixtureAnswer, FixtureExec};
use crate::test_support::{
    conf_dump, fixtures_dir, pacman_sandbox, sync_db_bytes, PacmanSandbox, Scratch, TestPkg,
};

/// The recorded download of `extra/tree` on an up-to-date system.
const DOWNLOAD_TREE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/pacman/questions/real/clean-uptodate.w-private.stdout.txt"
));

const PROCEED: &str = ":: Proceed with installation? [Y/n] ";
const PROCEED_REMOVE: &str = ":: Do you want to remove these packages? [Y/n] ";

/// A commit's stdout up to its question, listing `packages`.
fn commit_listing(packages: &[&str]) -> String {
    format!(
        ":: Starting full system upgrade...\nresolving dependencies...\n\
         looking for conflicting packages...\n\nPackages ({}) {}\n\n\
         Total Installed Size:  0.09 MiB\n\n",
        packages.len(),
        packages.join("  ")
    )
}

/// The helpers cargo built for this test binary.
fn helpers() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    // `target/<profile>/`: the binary sits in its `deps/` up to cargo 1.99,
    // in its `build/<package>/<hash>/deps/` from 1.100.
    let dir = exe
        .ancestors()
        .skip(1)
        .find(|dir| dir.join("hyprnux-store-helper-install").is_file());
    assert!(
        dir.is_some(),
        "no helper built in any folder above {}",
        exe.display()
    );
    dir.unwrap().to_owned()
}

/// The helper's side: `root/` stands in for `/`, as the helper's own tests
/// lay it out.
pub(crate) struct HelperSide {
    pub(crate) scratch: Scratch,
}

impl HelperSide {
    pub(crate) fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let side = Self { scratch };
        let base = side.base();
        for folder in [
            "usr/bin",
            "usr/lib/hyprnux-store",
            "fake",
            "run",
            "var/lib/pacman/local",
            "var/lib/pacman/sync",
        ] {
            fs::create_dir_all(base.join(folder)).unwrap();
        }
        for part in [
            "",
            "usr",
            "usr/bin",
            "usr/lib",
            "usr/lib/hyprnux-store",
            "run",
            "var",
            "var/lib",
            "var/lib/pacman",
            "var/lib/pacman/local",
            "var/lib/pacman/sync",
        ] {
            fs::set_permissions(base.join(part), fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(base.join("var/lib/pacman/local/ALPM_DB_VERSION"), "9\n").unwrap();
        for (fake, program) in [
            ("fake-pacman", "pacman"),
            ("fake-pacman-conf", "pacman-conf"),
            ("fake-systemd-run", "systemd-run"),
            ("fake-systemd-inhibit", "systemd-inhibit"),
        ] {
            crate::test_support::place_fixture(
                fixtures_dir().join(fake),
                base.join("usr/bin").join(program),
            );
        }
        std::fs::create_dir_all(base.join("usr/share/libalpm/scripts")).unwrap();
        for (fake, path) in [
            ("fake-pacman-key", "usr/bin/pacman-key"),
            ("fake-gpg", "usr/bin/gpg"),
            (
                "fake-hyprnux-keyring-check",
                "usr/share/libalpm/scripts/hyprnux-keyring-check",
            ),
        ] {
            crate::test_support::place_fixture(fixtures_dir().join(fake), base.join(path));
        }
        let list = base.join("usr/lib/hyprnux-store/protected-packages.json");
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("data/helper/protected-packages.json"),
            &list,
        )
        .unwrap();
        fs::set_permissions(&list, fs::Permissions::from_mode(0o644)).unwrap();
        side
    }

    /// The install of `extra/tree`, as the helper's own tests script it.
    pub(crate) fn tree(label: &str) -> Self {
        let side = Self::new(label);
        side.sync_db(
            "extra",
            &[
                TestPkg::sync("tree", "2.3.2-1", "A tree"),
                TestPkg::sync("vlc", "3.0.21-1", "A player"),
            ],
        );
        side.stage("download", DOWNLOAD_TREE, "", 0);
        side.stage("root-plan", "extra/tree 2.3.2-1\n", "", 0);
        side.stage("commit", &commit_listing(&["tree-2.3.2-1"]), PROCEED, 0);
        side.fake(
            "commit.after",
            b"checking keyring...\nchecking package integrity...\n\
              :: Processing package changes...\ninstalling tree...\n\
              :: Running post-transaction hooks...\n(1/1) Arming ConditionNeedsUpdate...\n",
        );
        side.fake("commit.local", b"+tree 2.3.2-1\n");
        side
    }

    pub(crate) fn base(&self) -> PathBuf {
        self.scratch.path().join("root")
    }

    pub(crate) fn fake(&self, name: &str, data: &[u8]) {
        let path = self.base().join("fake").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn sync_db(&self, repo: &str, packages: &[TestPkg]) {
        self.fake(&format!("sync/{repo}.db"), &sync_db_bytes(packages));
    }

    pub(crate) fn stage(&self, stage: &str, stdout: &str, stderr: &str, status: i32) {
        self.fake(&format!("{stage}.stdout"), stdout.as_bytes());
        self.fake(&format!("{stage}.stderr"), stderr.as_bytes());
        self.fake(&format!("{stage}.status"), format!("{status}\n").as_bytes());
    }

    fn install_local(&self, name: &str, version: &str) {
        let dir = self
            .base()
            .join(format!("var/lib/pacman/local/{name}-{version}"));
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            dir.join("desc"),
            format!("%NAME%\n{name}\n\n%VERSION%\n{version}\n\n"),
        )
        .unwrap();
    }

    fn read_replies(&self, stage: &str) -> String {
        fs::read_to_string(self.base().join(format!("fake/{stage}.replies"))).unwrap_or_default()
    }

    pub(crate) fn local_entries(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.base().join("var/lib/pacman/local"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != "ALPM_DB_VERSION")
            .collect();
        names.sort();
        names
    }

    /// pacman's runs, from the stand-in's log: commits and downloads.
    pub(crate) fn pacman_log(&self) -> String {
        fs::read_to_string(self.base().join("fake/pacman.log")).unwrap_or_default()
    }

    pub(crate) fn committed(&self) -> bool {
        self.pacman_log()
            .lines()
            .any(|line| !(line.contains("-Syuw") || line.contains("-Sup")))
    }

    /// `family`'s entry point, as the helper package installs it: the file
    /// the real pkexec's launch checks (`fake-pkexec` runs the helper built
    /// here, whatever it holds).
    fn install_entry_point(&self, family: Family) {
        let entry = self
            .base()
            .join("usr/lib/hyprnux-store")
            .join(family.program());
        fs::write(&entry, b"#!/bin/false\n").unwrap();
        fs::set_permissions(&entry, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Whether `fake-pkexec` ever ran in this sandbox: it records its mode
    /// before anything else it starts.
    pub(crate) fn pkexec_ran(&self) -> bool {
        self.base().join("fake/mode").exists()
    }

    pub(crate) fn fifo(&self, name: &str) {
        rustix::fs::mknodat(
            rustix::fs::CWD,
            self.base().join("fake").join(name),
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
    }
}

/// The app's side: a system with `extra/tree`, and the backend that plans
/// on it, its pacman answered by a fixture with the plan of `extra/tree`.
pub(crate) struct AppSide {
    pub(crate) sandbox: PacmanSandbox,
    pub(crate) backend: Arc<PacmanBackend>,
}

impl AppSide {
    pub(crate) fn new(label: &str) -> Self {
        Self::installing(label, "tree", "2.3.2-1", "A tree")
    }

    /// A system with `extra/<name>` at `version`, whose pacman answers the
    /// plan of its install alone.
    fn installing(label: &str, name: &str, version: &str, description: &str) -> Self {
        Self::answering(
            label,
            &[TestPkg::sync(name, version, description)],
            &[],
            name,
            format!("extra/{name} {version} 44562\n").as_bytes(),
            0,
        )
    }

    /// A system with `sync` in `extra` and `local` installed, whose pacman
    /// answers the plan of installing `extra/<name>` with `stdout` and
    /// `status`.
    pub(crate) fn answering(
        label: &str,
        sync: &[TestPkg],
        local: &[TestPkg],
        name: &str,
        stdout: &[u8],
        status: i32,
    ) -> Self {
        let sandbox = pacman_sandbox(label, &[("extra", sync)], local);
        let target = format!("extra/{name}");
        let copy = sandbox.scratch.path().join("run/hyprnux-store/pacman");
        let plan_argv: Vec<OsString> = [
            "/usr/bin/pacman",
            "--dbpath",
            copy.to_str().unwrap(),
            "--logfile",
            "/dev/null",
            "-Sup",
            "--needed",
            "--print-format",
            "%r/%n %v %s",
            "--",
            target.as_str(),
        ]
        .iter()
        .map(Into::into)
        .collect();
        let fixture = FixtureExec::new()
            .answering(
                PACMAN_CONF_DUMP,
                FixtureAnswer::Output {
                    status: ExitKind::Code(0),
                    stdout: conf_dump(&[("extra", &["All"])]).into_bytes(),
                    stderr: Vec::new(),
                },
            )
            .answering_query(
                plan_argv,
                FixtureAnswer::Output {
                    status: ExitKind::Code(status),
                    stdout: stdout.to_vec(),
                    stderr: Vec::new(),
                },
            )
            .into_shared();
        let backend = Arc::new(PacmanBackend::new(
            sandbox.root.clone(),
            sandbox.runtime(),
            Exec::Fixture(fixture),
        ));
        Self { sandbox, backend }
    }

    fn plan(&self) -> Transaction {
        self.backend
            .plan_install(&["tree".parse().unwrap()], &CancelToken::new())
            .unwrap()
    }

    /// A system with `vlc` installed and `libvlc` as its dependency, whose
    /// `-Rsp` of `vlc` is answered with both.
    fn removal(label: &str) -> Self {
        let sandbox = pacman_sandbox(
            label,
            &[(
                "extra",
                &[
                    TestPkg::sync("vlc", "3.0.21-8", "A player"),
                    TestPkg::sync("libvlc", "3.0.21-8", "Its library"),
                ],
            )],
            &[
                TestPkg::local("vlc", "3.0.21-8", "A player", Some("0")),
                TestPkg::local("libvlc", "3.0.21-8", "Its library", Some("1")),
            ],
        );
        let copy = sandbox.scratch.path().join("run/hyprnux-store/pacman");
        let plan_argv: Vec<OsString> = [
            "/usr/bin/pacman",
            "--dbpath",
            copy.to_str().unwrap(),
            "--logfile",
            "/dev/null",
            "-Rsp",
            "--print-format",
            "%n",
            "--",
            "vlc",
        ]
        .iter()
        .map(Into::into)
        .collect();
        let fixture = FixtureExec::new()
            .answering(
                PACMAN_CONF_DUMP,
                FixtureAnswer::Output {
                    status: ExitKind::Code(0),
                    stdout: conf_dump(&[("extra", &["All"])]).into_bytes(),
                    stderr: Vec::new(),
                },
            )
            .answering_query(
                plan_argv,
                FixtureAnswer::Output {
                    status: ExitKind::Code(0),
                    stdout: b"vlc\nlibvlc\n".to_vec(),
                    stderr: Vec::new(),
                },
            )
            .into_shared();
        let backend = Arc::new(PacmanBackend::new(
            sandbox.root.clone(),
            sandbox.runtime(),
            Exec::Fixture(fixture),
        ));
        Self { sandbox, backend }
    }

    fn removal_plan(&self) -> Transaction {
        self.backend
            .plan_remove(
                &["vlc".parse().unwrap()],
                RemoveMode::WithOrphans,
                &CancelToken::new(),
            )
            .unwrap()
    }

    /// The runner with the real pkexec ([`Elevation::Pkexec`]): its own
    /// launch checks the entry point in `helper`'s sandbox, then
    /// `fake-pkexec` runs it in pkexec's place
    /// ([`PacmanRunner::with_pkexec_under`]).
    fn pkexec_runner(&self, helper: &HelperSide, mode: &str) -> PacmanRunner {
        let root = crate::helper::root::HelperRoot::sandbox(
            &helper.base(),
            rustix::process::geteuid().as_raw(),
        )
        .unwrap();
        PacmanRunner::new(Arc::clone(&self.backend), Elevation::Pkexec)
            .with_pkexec_under(
                root,
                Some((fixtures_dir().join("fake-pkexec"), helper.base())),
            )
            .with_fake("FAKE_PKEXEC_HELPERS", helpers())
            .with_fake("FAKE_PKEXEC_MODE", mode)
    }

    pub(crate) fn runner(&self, helper: &HelperSide, mode: &str) -> PacmanRunner {
        let elevation =
            Elevation::stand_in(fixtures_dir().join("fake-pkexec"), helper.base()).unwrap();
        PacmanRunner::new(Arc::clone(&self.backend), elevation)
            .with_fake("FAKE_PKEXEC_HELPERS", helpers())
            .with_fake("FAKE_PKEXEC_MODE", mode)
    }
}

/// The longest a run may take. A run that hangs (a stand-in waiting for a
/// line nobody sends) stops the test binary with a message after this,
/// instead of blocking it: the run borrows its runner, so it cannot be
/// left on a thread of its own and its test failed alone.
const RUN_BOUND: Duration = Duration::from_secs(30);

/// Stops the test binary, with a message, when [`RUN_BOUND`] passes before
/// it is dropped (the run's end, or its panic).
struct RunBound {
    _done: std::sync::mpsc::Sender<()>,
}

impl RunBound {
    fn start() -> Self {
        let (done, ended) = std::sync::mpsc::channel();
        let test = std::thread::current().name().unwrap_or("?").to_owned();
        std::thread::spawn(move || {
            if ended.recv_timeout(RUN_BOUND) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                // Straight to stderr: the harness's capture would hide it.
                let _ = std::io::Write::write_all(
                    &mut std::io::stderr(),
                    format!("\n{test}: the run took over {RUN_BOUND:?}: it hung\n").as_bytes(),
                );
                std::process::abort();
            }
        });
        Self { _done: done }
    }
}

/// One run: its end and every report, in order. `on_report` sees each
/// report as the job does, with the job's canceller. A build with the
/// window gate gives the go once the outcome's hash is shown, as the person
/// does. A run over [`RUN_BOUND`] fails the test run with a message.
fn run(
    runner: &PacmanRunner,
    plan: &Transaction,
    on_report: impl Fn(&Progress, &Cancel) + Send + Sync + 'static,
) -> (Result<StepEnd, StoreError>, Vec<Progress>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let canceller: Arc<OnceLock<Cancel>> = Arc::new(OnceLock::new());
    let sink = {
        let seen = Arc::clone(&seen);
        let canceller = Arc::clone(&canceller);
        #[cfg(feature = "window-gate")]
        let fifo = gate_fifo(runner);
        Arc::new(move |progress: Progress| {
            #[cfg(feature = "window-gate")]
            if matches!(&progress, Progress::Line(line) if line.starts_with("outcome sha256 ")) {
                give_the_go(fifo.clone());
            }
            on_report(&progress, canceller.get().expect("the job's canceller"));
            seen.lock().unwrap().push(progress);
        })
    };
    let context = JobContext::with_sink(sink);
    canceller.set(context.canceller().clone()).ok().unwrap();
    let [step] = plan.steps() else {
        panic!("one step expected: {:?}", plan.steps())
    };
    let _bound = RunBound::start();
    let end = runner.run(step, &context);
    let seen = seen.lock().unwrap().clone();
    (end, seen)
}

fn nothing(_: &Progress, _: &Cancel) {}

/// The window gate's FIFO of `runner`'s backend.
#[cfg(feature = "window-gate")]
fn gate_fifo(runner: &PacmanRunner) -> PathBuf {
    runner
        .backend
        .runtime()
        .path()
        .join("hyprnux-store/window-gate")
}

/// Writes `G` on the gate from another thread, once the gate opened it.
#[cfg(feature = "window-gate")]
fn give_the_go(fifo: PathBuf) {
    std::thread::spawn(move || {
        match rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        ) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(errno) => panic!("{errno}"),
        }
        // Blocks until the gate opens it for reading.
        let mut writer = fs::OpenOptions::new().write(true).open(&fifo).unwrap();
        std::io::Write::write_all(&mut writer, b"G").unwrap();
    });
}

/// The gate's FIFO is the store's, mode 0600, and the go confirmed.
#[cfg(feature = "window-gate")]
#[test]
fn the_window_gate_lets_the_confirm_go_on_g() {
    let app = AppSide::new("runner-e2e-gate");
    let helper = HelperSide::tree("runner-e2e-gate-helper");
    let runner = app.runner(&helper, "ok");
    let (end, _) = run(&runner, &app.plan(), nothing);
    assert!(end.is_ok(), "{end:?}");
    let meta = fs::symlink_metadata(gate_fifo(&runner)).unwrap();
    assert!(std::os::unix::fs::FileTypeExt::is_fifo(&meta.file_type()));
    assert_eq!(meta.permissions().mode() & 0o7777, 0o600);
    assert_eq!(helper.local_entries(), ["tree-2.3.2-1"]);
}

#[test]
fn an_install_goes_through_the_helper_and_confirms_its_outcome() {
    let app = AppSide::new("runner-e2e-ok");
    let helper = HelperSide::tree("runner-e2e-ok-helper");
    let plan = app.plan();
    let (end, seen) = run(&app.runner(&helper, "ok"), &plan, nothing);
    let end = end.unwrap_or_else(|error| panic!("{error:?}\n{seen:#?}"));
    assert_eq!(end.problems, None);
    assert_eq!(end.changed, vec!["tree".parse().unwrap()]);
    assert_eq!(helper.local_entries(), ["tree-2.3.2-1"]);
    // The order the app follows: asked, given, accepted, the outcome's
    // hash, the point of no return, then the commit.
    let at = |wanted: &dyn Fn(&Progress) -> bool| {
        seen.iter()
            .position(wanted)
            .unwrap_or_else(|| panic!("{seen:#?}"))
    };
    let asked = at(&|p| *p == Progress::Password(PasswordStep::Asked));
    let given = at(&|p| *p == Progress::Password(PasswordStep::Given));
    let accepted = at(&|p| matches!(p, Progress::Accepted(_)));
    let hash = at(&|p| matches!(p, Progress::Line(line) if line.starts_with("outcome sha256 ")));
    let crossed = at(&|p| *p == Progress::Cancellable(false));
    let applying = at(&|p| *p == Progress::Phase(Phase::Applying));
    assert!(asked < given && given < accepted && accepted < hash);
    assert!(hash < crossed && crossed < applying, "{seen:#?}");
    assert!(!seen.contains(&Progress::WaitingForLock));
}

#[test]
fn a_dismissed_password_is_password_dismissed() {
    let app = AppSide::new("runner-e2e-dismiss");
    let helper = HelperSide::tree("runner-e2e-dismiss-helper");
    let (end, seen) = run(&app.runner(&helper, "dismiss"), &app.plan(), nothing);
    assert!(matches!(end, Err(StoreError::PasswordDismissed)), "{end:?}");
    assert_eq!(seen, [Progress::Password(PasswordStep::Asked)]);
    assert!(!helper.committed());
}

#[test]
fn a_refused_authorization_is_auth_failed_when_wheel_cannot_be_read() {
    // The backend's runner is a fixture with no answer for `getent`: the
    // account's groups cannot be read, so the generic text.
    let app = AppSide::new("runner-e2e-denied");
    let helper = HelperSide::tree("runner-e2e-denied-helper");
    let (end, _) = run(&app.runner(&helper, "denied"), &app.plan(), nothing);
    assert!(
        matches!(end, Err(StoreError::Helper(HelperFailure::AuthFailed))),
        "{end:?}"
    );
}

/// What fake-pkexec says on stderr when it reaches its password gate: the
/// prompt is up, and nothing it says follows.
const AT_THE_GATE: &str = "fake-pkexec: waiting at the password gate";

/// The cancel comes when the prompt is up, which fake-pkexec says itself by
/// that line, not when the run starts: a cancel at the start races with the
/// stand-in's own start, and its line can already be waiting in the pipe
/// when the interrupt lands (a test process held back for a while, under
/// load). Here the line comes first, always, and the interrupt ends the
/// stand-in blocked at its gate (a second line cannot follow).
#[test]
fn a_cancel_at_the_password_prompt_interrupts_pkexec() {
    let app = AppSide::new("runner-e2e-cancel");
    let helper = HelperSide::tree("runner-e2e-cancel-helper");
    helper.fifo("password.gate");
    let (end, seen) = run(
        &app.runner(&helper, "password-gate"),
        &app.plan(),
        |progress, cancel| {
            if matches!(progress, Progress::Line(line) if line == AT_THE_GATE) {
                cancel.cancel();
            }
        },
    );
    assert!(matches!(end, Err(StoreError::Cancelled)), "{end:?}");
    assert_eq!(
        seen,
        [
            Progress::Password(PasswordStep::Asked),
            Progress::Line(AT_THE_GATE.to_string())
        ]
    );
    assert!(helper.pacman_log().is_empty());
}

/// The race behind the cancel above: bash defers a SIGINT that arrives while
/// it waits for a foreground command, and drops it when the command exits
/// normally. The startup `grep` is slowed down (it tells the test when it
/// starts), and the interrupt comes then: the script must still end, killed by SIGINT as
/// pkexec does, and not go on to wait at the password gate.
#[test]
fn an_interrupt_during_a_foreground_command_still_ends_fake_pkexec() {
    use std::os::unix::process::{CommandExt, ExitStatusExt};

    let helper = HelperSide::tree("runner-e2e-deferred-int");
    helper.fifo("password.gate");
    let started = helper.base().join("fake/grep.started");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &started,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    let slow = helper.scratch.path().join("slow-bin");
    fs::create_dir(&slow).unwrap();
    let wrapper = slow.join("grep");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\necho >{}\n/usr/bin/sleep 2\nexec /usr/bin/grep \"$@\"\n",
            started.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();

    #[allow(clippy::disallowed_methods)] // the stand-in itself, run directly
    let mut command = std::process::Command::new(fixtures_dir().join("fake-pkexec"));
    command
        .arg("/usr/lib/hyprnux-store/hyprnux-store-helper-install")
        .env_clear()
        .env("PATH", format!("{}:/usr/bin", slow.display()))
        .env("HYPRNUX_STORE_ROOT", helper.base())
        .env("FAKE_PKEXEC_HELPERS", helpers())
        .env("FAKE_PKEXEC_MODE", "password-gate")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    // SAFETY: `signal` is async-signal-safe; the test may have been started
    // with SIGINT ignored, which `exec` would keep and the stand-in refuses.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();
    let pid = rustix::process::Pid::from_child(&child);

    // Opens once the slowed `grep` writes: the script waits for it now.
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(fs::File::open(&started).unwrap()),
        &mut line,
    )
    .unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::INT).unwrap();

    let (ended, waiter) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let status = child.wait();
        let mut stderr = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut pipe, &mut stderr);
        }
        let _ = ended.send((status, stderr));
    });
    match waiter.recv_timeout(Duration::from_secs(10)) {
        Ok((status, stderr)) => {
            let status = status.unwrap();
            // Killed by the signal, as pkexec is (a shell says 130).
            assert_eq!(status.signal(), Some(libc::SIGINT), "{status:?}\n{stderr}");
            thread.join().unwrap();
        }
        Err(_) => {
            // Still at the gate: end it, so no stand-in is left waiting.
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
            panic!("the interrupt was lost: fake-pkexec went on to the password gate");
        }
    }
}

#[test]
fn a_root_plan_the_download_did_not_list_is_a_stale_plan() {
    let app = AppSide::new("runner-e2e-changed");
    let helper = HelperSide::tree("runner-e2e-changed-helper");
    helper.stage(
        "root-plan",
        "extra/tree 2.3.2-1\nextra/vlc 3.0.21-1\n",
        "",
        0,
    );
    let (end, seen) = run(&app.runner(&helper, "plan-changed"), &app.plan(), nothing);
    assert!(matches!(end, Err(StoreError::StalePlan)), "{end:?}");
    assert!(!seen.contains(&Progress::Cancellable(false)));
    assert!(!helper.committed());
}

#[test]
fn a_hook_that_failed_is_done_with_problems() {
    let app = AppSide::new("runner-e2e-hook");
    let helper = HelperSide::tree("runner-e2e-hook-helper");
    helper.fake(
        "commit.after",
        b":: Processing package changes...\ninstalling tree...\n\
          stderr: warning: /etc/tree.conf installed as /etc/tree.conf.pacnew\n\
          :: Running post-transaction hooks...\n(1/2) Arming ConditionNeedsUpdate...\n\
          (2/2) Updating the MIME type database...\n\
          stderr: error: command failed to execute correctly\n",
    );
    let (end, _) = run(&app.runner(&helper, "hook-failure"), &app.plan(), nothing);
    let problems = end.unwrap().problems.unwrap();
    assert_eq!(problems.hook_failures, [2]);
    assert_eq!(
        problems.pacnew,
        [crate::helper::protocol::PacnewPath::new("/etc/tree.conf.pacnew").unwrap()]
    );
}

/// The helper's plan replaces `man` with `core/man-db`, which print mode
/// could not see: nothing is confirmed, the helper's plan comes back to be
/// reviewed, and once adopted the same helper's outcome is confirmed.
#[test]
fn a_replacement_comes_back_to_be_reviewed_then_runs_once_adopted() {
    let app = AppSide::new("runner-e2e-replacement");
    let helper = replacement_side("runner-e2e-replacement-helper");
    let runner = app.runner(&helper, "replacement");
    let reviewed = app.plan();
    let (end, seen) = run(&runner, &reviewed, nothing);
    let Err(StoreError::HelperPlanDiffers(outcome)) = end else {
        panic!("{end:?}")
    };
    assert!(!seen.contains(&Progress::Cancellable(false)), "{seen:#?}");
    assert!(!helper.committed());
    assert_eq!(helper.local_entries(), ["man-1.0-1"]);
    let adopted = Installer::adopt_helper_plan(app.backend.as_ref(), &reviewed, *outcome).unwrap();
    assert!(!adopted.same_plan(&reviewed));
    // Basic says what goes away.
    let removed: Vec<String> = adopted
        .replacements()
        .iter()
        .map(|replacement| replacement.old.to_string())
        .collect();
    assert_eq!(removed, ["man"]);
    let (end, seen) = run(&runner, &adopted, nothing);
    let end = end.unwrap();
    assert_eq!(
        end.changed,
        ["man", "man-db", "tree"]
            .map(|name| name.parse().unwrap())
            .to_vec()
    );
    assert!(seen.contains(&Progress::Cancellable(false)));
    assert_eq!(helper.local_entries(), ["man-db-2.13.1-2", "tree-2.3.2-1"]);
}

/// The helper's side where its plan replaces `man` with `core/man-db`,
/// which print mode could not see: a plan other than the reviewed one.
pub(crate) fn replacement_side(label: &str) -> HelperSide {
    let helper = HelperSide::new(label);
    helper.sync_db("core", &[TestPkg::sync("man-db", "2.13.1-2", "Manuals")]);
    helper.sync_db("extra", &[TestPkg::sync("tree", "2.3.2-1", "A tree")]);
    helper.install_local("man", "1.0-1");
    helper.stage(
        "download",
        ":: Synchronizing package databases...\n core downloading...\n extra downloading...\n\
         :: Starting full system upgrade...\n:: Replace man with core/man-db? [Y/n] \n\
         resolving dependencies...\nlooking for conflicting packages...\n\n\
         Packages (3) man-1.0-1 [removal]  man-db-2.13.1-2  tree-2.3.2-1\n\n\
         Total Download Size:   0.10 MiB\n\n:: Proceed with download? [Y/n] \n\
         :: Retrieving packages...\nchecking keyring...\nchecking package integrity...\n",
        "",
        0,
    );
    helper.stage(
        "root-plan",
        "core/man-db 2.13.1-2\nextra/tree 2.3.2-1\n",
        "",
        0,
    );
    helper.stage(
        "commit",
        &commit_listing(&["man-1.0-1 [removal]", "man-db-2.13.1-2", "tree-2.3.2-1"]),
        PROCEED,
        0,
    );
    helper.fake(
        "commit.after",
        b":: Processing package changes...\nremoving man...\ninstalling man-db...\n\
          installing tree...\n",
    );
    helper.fake("commit.local", b"-man\n+man-db 2.13.1-2\n+tree 2.3.2-1\n");
    helper
}

impl HelperSide {
    /// The removal of `vlc` with `libvlc`, as the helper's own tests script
    /// it.
    fn vlc_removal(label: &str) -> Self {
        let side = Self::new(label);
        side.install_local("vlc", "3.0.21-8");
        side.install_local("libvlc", "3.0.21-8");
        side.stage("remove-plan", "vlc\nlibvlc\n", "", 0);
        side.stage(
            "remove-commit",
            "checking dependencies...\n\nPackages (2) libvlc-3.0.21-8  vlc-3.0.21-8\n\n\
             Total Removed Size:  0.10 MiB\n\n",
            PROCEED_REMOVE,
            0,
        );
        side.fake(
            "remove-commit.after",
            b":: Processing package changes...\nremoving vlc...\nremoving libvlc...\n",
        );
        side.fake("remove-commit.local", b"-vlc\n-libvlc\n");
        side
    }

    /// What `fake-pkexec` was started with (`record-launch`): its argv,
    /// `$0` first.
    fn launch_args(&self) -> Vec<String> {
        fs::read_to_string(self.base().join("fake/launch"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.strip_prefix("arg="))
            .map(str::to_string)
            .collect()
    }
}

/// A removal goes to the remove entry point, through the same `pkexec`
/// seam as an install: the helper announces the `-Rs` plan the review
/// showed, the outcome is confirmed, and both packages go. Fails if the
/// runner starts the install entry point for it (the helper would refuse
/// the `remove` request), or if the outcome differs from the review's.
#[test]
fn a_removal_goes_to_the_remove_helper_and_confirms_its_outcome() {
    let app = AppSide::removal("runner-e2e-remove");
    let helper = HelperSide::vlc_removal("runner-e2e-remove-helper");
    let plan = app.removal_plan();
    let (end, seen) = run(&app.runner(&helper, "record-launch"), &plan, nothing);
    let end = end.unwrap_or_else(|error| panic!("{error:?}\n{seen:#?}"));
    // `$0`, then the one entry point it was asked to run.
    let args = helper.launch_args();
    assert_eq!(
        args[1..],
        [crate::elevation::entry_point(Family::Remove)
            .display()
            .to_string()],
        "{args:?}"
    );
    let mut changed = end.changed.clone();
    changed.sort();
    assert_eq!(
        changed,
        ["libvlc", "vlc"].map(|name| name.parse().unwrap()).to_vec()
    );
    assert_eq!(helper.local_entries(), Vec::<String>::new());
    assert_eq!(helper.read_replies("remove-commit"), "y\n");
    assert!(seen.contains(&Progress::Cancellable(false)), "{seen:#?}");
}

// --- the real pkexec's own launch ([`Elevation::Pkexec`]) ---

/// The real pkexec's path, its entry point installed: the reviewed plan is
/// confirmed and committed. The control of the two below: the path runs.
#[test]
fn the_pkexec_path_confirms_the_reviewed_plan() {
    let app = AppSide::new("runner-e2e-pkexec-ok");
    let helper = HelperSide::tree("runner-e2e-pkexec-ok-helper");
    helper.install_entry_point(Family::Install);
    let (end, seen) = run(&app.pkexec_runner(&helper, "ok"), &app.plan(), nothing);
    let end = end.unwrap_or_else(|error| panic!("{error:?}\n{seen:#?}"));
    assert_eq!(end.changed, vec!["tree".parse().unwrap()]);
    assert!(seen.contains(&Progress::Cancellable(false)));
    assert!(helper.pkexec_ran());
    assert!(helper.committed());
}

/// The real pkexec's path, its entry point installed, and the helper
/// returns a plan other than the reviewed one: the client compares, cancels
/// and ends with that plan; nothing is confirmed or committed. Fails if the
/// comparison is skipped on this path.
#[test]
fn the_pkexec_path_aborts_on_a_plan_that_differs_from_the_review() {
    let app = AppSide::new("runner-e2e-pkexec-differs");
    let helper = replacement_side("runner-e2e-pkexec-differs-helper");
    helper.install_entry_point(Family::Install);
    let reviewed = app.plan();
    let (end, seen) = run(
        &app.pkexec_runner(&helper, "replacement"),
        &reviewed,
        nothing,
    );
    let Err(StoreError::HelperPlanDiffers(outcome)) = end else {
        panic!("{end:?}")
    };
    assert!(outcome
        .plan
        .iter()
        .any(|package| package.name.to_string() == "man-db"));
    assert!(helper.pkexec_ran());
    assert!(!seen.contains(&Progress::Cancellable(false)), "{seen:#?}");
    assert!(!helper.committed());
    assert_eq!(helper.local_entries(), ["man-1.0-1"]);
}

/// The real pkexec's path with no entry point installed (the helper
/// package missing), a stand-in ready to run: the run ends « not
/// installed » before anything starts. `fake-pkexec` never ran, pacman
/// never ran, nothing was asked. Fails if the check comes after the start.
#[test]
fn the_pkexec_path_without_its_entry_point_starts_nothing() {
    let app = AppSide::new("runner-e2e-pkexec-missing");
    let helper = HelperSide::tree("runner-e2e-pkexec-missing-helper");
    let (end, seen) = run(&app.pkexec_runner(&helper, "ok"), &app.plan(), nothing);
    assert!(
        matches!(end, Err(StoreError::Helper(HelperFailure::NotInstalled))),
        "{end:?}"
    );
    assert!(seen.is_empty(), "{seen:?}");
    assert!(!helper.pkexec_ran());
    assert!(helper.pacman_log().is_empty());
}

/// A removal on the real pkexec's path, the remove entry point installed:
/// the reviewed removal is confirmed and both packages go. The control of
/// the two below.
#[test]
fn the_pkexec_path_confirms_the_reviewed_removal() {
    let app = AppSide::removal("runner-e2e-pkexec-remove-ok");
    let helper = HelperSide::vlc_removal("runner-e2e-pkexec-remove-ok-helper");
    helper.install_entry_point(Family::Remove);
    let (end, seen) = run(
        &app.pkexec_runner(&helper, "ok"),
        &app.removal_plan(),
        nothing,
    );
    let end = end.unwrap_or_else(|error| panic!("{error:?}\n{seen:#?}"));
    let mut changed = end.changed.clone();
    changed.sort();
    assert_eq!(
        changed,
        ["libvlc", "vlc"].map(|name| name.parse().unwrap()).to_vec()
    );
    assert!(helper.pkexec_ran());
    assert_eq!(helper.read_replies("remove-commit"), "y\n");
    assert_eq!(helper.local_entries(), Vec::<String>::new());
}

/// A removal on the real pkexec's path whose helper plan differs from the
/// reviewed one (it would leave `libvlc`): the client compares, cancels and
/// ends with that plan; nothing is confirmed, nothing goes. Fails if the
/// comparison is skipped for a removal.
#[test]
fn the_pkexec_path_aborts_a_removal_that_differs_from_the_review() {
    let app = AppSide::removal("runner-e2e-pkexec-remove-differs");
    let helper = HelperSide::vlc_removal("runner-e2e-pkexec-remove-differs-helper");
    helper.stage("remove-plan", "vlc\n", "", 0);
    helper.install_entry_point(Family::Remove);
    let (end, seen) = run(
        &app.pkexec_runner(&helper, "ok"),
        &app.removal_plan(),
        nothing,
    );
    let Err(StoreError::HelperPlanDiffers(outcome)) = end else {
        panic!("{end:?}\n{seen:#?}")
    };
    assert!(!outcome
        .plan
        .iter()
        .any(|package| package.name.to_string() == "libvlc"));
    assert!(helper.pkexec_ran());
    assert!(!seen.contains(&Progress::Cancellable(false)), "{seen:#?}");
    assert_eq!(helper.read_replies("remove-commit"), "");
    assert_eq!(helper.local_entries(), ["libvlc-3.0.21-8", "vlc-3.0.21-8"]);
}

/// A removal on the real pkexec's path with no remove entry point (the
/// install one present, which never stands in for it): the run ends « not
/// installed » before anything starts. Fails if the check comes after the
/// start, or looks at another family's entry point.
#[test]
fn the_pkexec_path_without_the_remove_entry_point_starts_nothing() {
    let app = AppSide::removal("runner-e2e-pkexec-remove-missing");
    let helper = HelperSide::vlc_removal("runner-e2e-pkexec-remove-missing-helper");
    helper.install_entry_point(Family::Install);
    let (end, seen) = run(
        &app.pkexec_runner(&helper, "ok"),
        &app.removal_plan(),
        nothing,
    );
    assert!(
        matches!(end, Err(StoreError::Helper(HelperFailure::NotInstalled))),
        "{end:?}"
    );
    assert!(seen.is_empty(), "{seen:?}");
    assert!(!helper.pkexec_ran());
    assert!(helper.pacman_log().is_empty());
    assert_eq!(helper.local_entries(), ["libvlc-3.0.21-8", "vlc-3.0.21-8"]);
}

/// Another package manager holds pacman's lock: the run waits, Cancel
/// offered, and starts the helper once the lock is gone.
#[test]
fn the_run_waits_for_pacmans_lock_before_the_password() {
    let app = AppSide::new("runner-e2e-lock");
    let helper = HelperSide::tree("runner-e2e-lock-helper");
    let plan = app.plan();
    let lock = app.sandbox.root.pacman_lock();
    fs::write(&lock, b"").unwrap();
    let removed = lock.clone();
    let (end, seen) = run(&app.runner(&helper, "ok"), &plan, move |progress, _| {
        if *progress == Progress::WaitingForLock {
            // The other package manager finishes.
            fs::remove_file(&removed).unwrap();
        }
    });
    assert!(end.is_ok(), "{end:?}");
    assert_eq!(seen[0], Progress::WaitingForLock);
    assert_eq!(seen[1], Progress::Password(PasswordStep::Asked));
}

/// A cancel while the run waits for the lock: nothing starts.
#[test]
fn a_cancel_during_the_lock_wait_starts_nothing() {
    let app = AppSide::new("runner-e2e-lock-cancel");
    let helper = HelperSide::tree("runner-e2e-lock-cancel-helper");
    let plan = app.plan();
    fs::write(app.sandbox.root.pacman_lock(), b"").unwrap();
    let (end, seen) = run(&app.runner(&helper, "ok"), &plan, |progress, cancel| {
        if *progress == Progress::WaitingForLock {
            cancel.cancel();
        }
    });
    assert!(matches!(end, Err(StoreError::Cancelled)), "{end:?}");
    assert_eq!(seen, [Progress::WaitingForLock]);
    assert!(helper.pacman_log().is_empty());
    assert!(!helper.base().join("fake/mode").exists(), "pkexec started");
}

/// The recorded download that stopped on a key import, under `--ask 64`
/// as the helper runs it: stdout, stderr (status 1).
pub(crate) const KEY_STDOUT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/pacman/questions/real/import-key-ask64.w-private.stdout.txt"
));
pub(crate) const KEY_STDERR: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/pacman/questions/real/import-key-ask64.w-private.stderr.txt"
));

impl AppSide {
    /// A system with `tree` 2.3.1-1 installed and 2.3.2-1 offered, whose
    /// `-Sup` with no target (the system update) is answered with it.
    fn update(label: &str) -> Self {
        Self::update_over(label, "2.3.2-1", &["extra"], b"extra/tree 2.3.2-1 44562\n")
    }

    /// A system with `tree` 2.3.1-1 installed and offered, and `multilib`
    /// listed by `pacman-conf` with no database in the copy (the system
    /// never synced it): the `-Sup` passes over it and prints nothing.
    fn update_with_a_list_missing(label: &str) -> Self {
        Self::update_over(label, "2.3.1-1", &["extra", "multilib"], b"")
    }

    /// `tree` 2.3.1-1 installed, `offered` in `extra`'s database, `repos`
    /// listed by `pacman-conf` in this order, and the `-Sup` with no target
    /// answered with `sup`.
    fn update_over(label: &str, offered: &str, repos: &[&str], sup: &[u8]) -> Self {
        let sandbox = pacman_sandbox(
            label,
            &[("extra", &[TestPkg::sync("tree", offered, "A tree")])],
            &[TestPkg::local("tree", "2.3.1-1", "A tree", Some("0"))],
        );
        let copy = sandbox.scratch.path().join("run/hyprnux-store/pacman");
        let plan_argv: Vec<OsString> = [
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
        .collect();
        let each: Vec<(&str, &[&str])> = repos.iter().map(|repo| (*repo, &["All"][..])).collect();
        let fixture = FixtureExec::new()
            .answering(
                PACMAN_CONF_DUMP,
                FixtureAnswer::Output {
                    status: ExitKind::Code(0),
                    stdout: conf_dump(&each).into_bytes(),
                    stderr: Vec::new(),
                },
            )
            .answering_query(
                plan_argv,
                FixtureAnswer::Output {
                    status: ExitKind::Code(0),
                    stdout: sup.to_vec(),
                    stderr: Vec::new(),
                },
            )
            .into_shared();
        let backend = Arc::new(PacmanBackend::new(
            sandbox.root.clone(),
            sandbox.runtime(),
            Exec::Fixture(fixture),
        ));
        Self { sandbox, backend }
    }

    fn update_plan(&self) -> Transaction {
        Updater::plan_update(
            self.backend.as_ref(),
            &UpdateScope::All,
            &CancelToken::new(),
        )
        .unwrap()
    }
}

impl HelperSide {
    /// The update of `tree` from 2.3.1-1 to 2.3.2-1, as the helper's own
    /// tests script a `sysupgrade`.
    fn tree_update(label: &str) -> Self {
        let side = Self::new(label);
        side.sync_db("extra", &[TestPkg::sync("tree", "2.3.2-1", "A tree")]);
        side.install_local("tree", "2.3.1-1");
        side.stage("download", DOWNLOAD_TREE, "", 0);
        side.stage("root-plan", "extra/tree 2.3.2-1\n", "", 0);
        side.stage("commit", &commit_listing(&["tree-2.3.2-1"]), PROCEED, 0);
        side.fake(
            "commit.after",
            b":: Processing package changes...\nupgrading tree...\n\
              stderr: warning: /etc/tree.conf installed as /etc/tree.conf.pacnew\n",
        );
        side.fake("commit.local", b"-tree\n+tree 2.3.2-1\n");
        side
    }
}

/// The system update goes to the update entry point, through the same
/// `pkexec` seam as an install: the helper's one `-Syuw` then its `-Su`
/// with no target, the outcome confirmed as the review's, and the
/// `.pacnew` file a clean run left carried to the done screen. Fails if
/// the runner starts another entry point for it (the helper would refuse
/// the `sysupgrade` request), if the outcome differs from the review's, or
/// if a clean run drops its `.pacnew` files.
#[test]
fn a_system_update_goes_to_the_update_helper_and_confirms_its_outcome() {
    let app = AppSide::update("runner-e2e-update");
    let helper = HelperSide::tree_update("runner-e2e-update-helper");
    let plan = app.update_plan();
    assert_eq!(
        plan.steps()[0].helper_run().unwrap().family(),
        Family::Update
    );
    let (end, seen) = run(&app.runner(&helper, "record-launch"), &plan, nothing);
    let end = end.unwrap_or_else(|error| panic!("{error:?}\n{seen:#?}"));
    let args = helper.launch_args();
    assert_eq!(
        args[1..],
        [crate::elevation::entry_point(Family::Update)
            .display()
            .to_string()],
        "{args:?}"
    );
    assert_eq!(end.problems, None);
    assert_eq!(
        end.pacnew,
        [crate::helper::protocol::PacnewPath::new("/etc/tree.conf.pacnew").unwrap()]
    );
    assert_eq!(end.changed, vec!["tree".parse().unwrap()]);
    assert_eq!(helper.local_entries(), ["tree-2.3.2-1"]);
    assert_eq!(helper.read_replies("commit"), "y\n");
    assert!(seen.contains(&Progress::Cancellable(false)), "{seen:#?}");
    // One refresh, with the upgrade, as root into the helper's own
    // databases; then the commit with no target.
    let log = helper.pacman_log();
    let runs: Vec<String> = log.lines().map(|line| format!(" {line} ")).collect();
    assert_eq!(runs.len(), 3, "{log}");
    assert!(runs[0].contains(" -Syuw "), "{log}");
    assert!(runs[1].contains(" -Sup "), "{log}");
    assert!(
        runs[2].starts_with(" --noprogressbar -Su --needed "),
        "{log}"
    );
    assert!(runs.iter().all(|run| !run.contains(" -Sy ")), "{log}");
}

/// A missing key during the update's download, with no newer keyring to
/// offer: the helper's `keyring_fallback`, which the app ends with the
/// plain advice to update the keys first. Nothing past the download runs.
#[test]
fn a_key_missing_during_the_update_is_the_keyring_advice() {
    let app = AppSide::update("runner-e2e-update-key");
    let helper = HelperSide::tree_update("runner-e2e-update-key-helper");
    helper.stage("download", KEY_STDOUT, KEY_STDERR, 1);
    let (end, seen) = run(&app.runner(&helper, "ok"), &app.update_plan(), nothing);
    assert!(
        matches!(end, Err(StoreError::Helper(HelperFailure::KeyringNeeded))),
        "{end:?}"
    );
    assert!(!seen.contains(&Progress::Cancellable(false)), "{seen:#?}");
    assert!(!seen.contains(&Progress::KeyringInstall), "{seen:#?}");
    assert!(!helper.committed());
    assert_eq!(helper.local_entries(), ["tree-2.3.1-1"]);
}

/// The update the Store plans when nothing waits but a list of the order
/// was never synced: the helper's run with no line, whose `-Syuw` fetches
/// every list. Here that sync finds `tree` 2.3.2-1: the outcome is not the
/// reviewed plan (no line), so the client stops before its `confirm`,
/// nothing is committed, and the helper's plan comes back to be reviewed,
/// never applied unseen. Fails if the empty plan is not given to the
/// helper, or if the comparison lets an outcome with lines through.
#[test]
fn an_update_fetching_the_lists_never_applies_what_its_sync_finds() {
    let app = AppSide::update_with_a_list_missing("runner-e2e-update-lists");
    let helper = HelperSide::tree_update("runner-e2e-update-lists-helper");
    let reviewed = app.update_plan();
    assert!(reviewed.changes().is_empty());
    let step = reviewed.steps()[0].helper_run().unwrap();
    assert_eq!(step.family(), Family::Update);
    assert!(step.expected().plan().is_empty());
    let (end, seen) = run(&app.runner(&helper, "ok"), &reviewed, nothing);
    let Err(StoreError::HelperPlanDiffers(outcome)) = end else {
        panic!("{end:?}\n{seen:#?}")
    };
    assert!(outcome
        .plan
        .iter()
        .any(|package| package.name.to_string() == "tree"));
    assert!(!seen.contains(&Progress::Cancellable(false)), "{seen:#?}");
    assert!(!helper.committed(), "{}", helper.pacman_log());
    assert_eq!(helper.local_entries(), ["tree-2.3.1-1"]);
    // The engine's next move (`run_action`): the helper's plan, adopted,
    // is another plan, the one the person reviews.
    let adopted = Updater::adopt_helper_plan(app.backend.as_ref(), &reviewed, *outcome).unwrap();
    assert!(!adopted.same_plan(&reviewed));
    let names: Vec<String> = adopted
        .changes()
        .iter()
        .map(|c| c.name.to_string())
        .collect();
    assert_eq!(names, ["tree"]);
}

// --- Flatpak's install from the Flathub card ---

#[cfg(feature = "net")]
const FLATPAK_VERSION: &str = "1.16.1-1";

/// The install of `extra/flatpak`, scripted as the helper's own tests
/// script `extra/tree`'s.
#[cfg(feature = "net")]
fn flatpak_side(label: &str) -> HelperSide {
    let side = HelperSide::new(label);
    side.sync_db(
        "extra",
        &[
            TestPkg::sync("flatpak", FLATPAK_VERSION, "Application sandboxing"),
            TestPkg::sync("tree", "2.3.2-1", "A tree"),
        ],
    );
    side.stage(
        "download",
        ":: Synchronizing package databases...\n extra downloading...\n\
         :: Starting full system upgrade...\nresolving dependencies...\n\
         looking for conflicting packages...\n\nPackages (1) flatpak-1.16.1-1\n\n\
         Total Download Size:   0.10 MiB\n\n:: Proceed with download? [Y/n] \n\
         :: Retrieving packages...\nchecking keyring...\nchecking package integrity...\n",
        "",
        0,
    );
    side.stage("root-plan", "extra/flatpak 1.16.1-1\n", "", 0);
    side.stage("commit", &commit_listing(&["flatpak-1.16.1-1"]), PROCEED, 0);
    side.fake(
        "commit.after",
        b":: Processing package changes...\ninstalling flatpak...\n",
    );
    side.fake("commit.local", b"+flatpak 1.16.1-1\n");
    side
}

/// (b) What « Activer Flatpak » confirms reaches the helper as the install
/// of `flatpak` alone: the plan of the enabler's intent (the code's
/// constant) is one `install` request whose one target is `extra/flatpak`,
/// started through the `pkexec` seam on the install entry point only, and
/// pacman, as root, installs `flatpak` and nothing else. Fails on another
/// entry point, a second target, or a run that names another package.
#[cfg(feature = "net")]
#[test]
fn the_flatpak_cards_install_asks_the_helper_for_flatpak_alone() {
    let flatpak: crate::ident::PackageName = "flatpak".parse().unwrap();
    let crate::planner::action::Intent::Install(targets) =
        crate::actions::Enabler::Flatpak.intent()
    else {
        panic!("the enabler installs");
    };
    assert_eq!(targets, std::slice::from_ref(&flatpak));
    let app = AppSide::installing(
        "runner-e2e-flatpak",
        "flatpak",
        FLATPAK_VERSION,
        "Application sandboxing",
    );
    let helper = flatpak_side("runner-e2e-flatpak-helper");
    let plan = app
        .backend
        .plan_install(&targets, &CancelToken::new())
        .unwrap();
    let [step] = plan.steps() else {
        panic!("one step: {:?}", plan.steps())
    };
    let request = step.helper_run().expect("a run of the root helper");
    assert_eq!(request.family(), Family::Install);
    assert_eq!(request.expected().verb(), Family::Install.verb());
    assert_eq!(request.expected().targets(), ["extra/flatpak"]);

    let (end, seen) = run(&app.runner(&helper, "record-launch"), &plan, nothing);
    let end = end.unwrap_or_else(|error| panic!("{error:?}\n{seen:#?}"));
    // `$0`, then the one entry point it was asked to run.
    let args = helper.launch_args();
    assert_eq!(
        args[1..],
        [crate::elevation::entry_point(Family::Install)
            .display()
            .to_string()],
        "{args:?}"
    );
    assert_eq!(end.changed, vec![flatpak]);
    assert_eq!(helper.local_entries(), ["flatpak-1.16.1-1"]);
    assert_eq!(helper.read_replies("commit"), "y\n");
    let log = helper.pacman_log();
    assert!(helper.committed(), "{log}");
    for line in log.lines() {
        assert!(line.contains("flatpak"), "{line}");
        assert!(!line.contains("tree"), "{line}");
    }
}
