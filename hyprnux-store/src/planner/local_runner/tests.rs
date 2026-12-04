//! The local runner on a sandbox: the committed `fake-makepkg` as
//! `makepkg`, a sim for the repository items, and a recording installer.
//! Nothing here builds, installs or elevates for real.

use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use super::*;
use crate::aur::local::fixture::{node, Spec};
use crate::backend::pacman::backend::PacmanBackend;
use crate::backend::pacman::conf::PACMAN_CONF_DUMP;
use crate::backend::sim::fixtures::{installed, name, pacman_like};
use crate::backend::sim::{SimAction, SimBackend, SimCapabilities};
use crate::backend::traits::{Installer, Remover, Updater};
use crate::backend::transaction::{DbFingerprint, Step, StepCommand};
use crate::backend::types::{InstallReason, InstalledPackage};
use crate::ident::SourceId;
use crate::planner::aur_runner::AurAnswer;
use crate::planner::job::Cancel;
use crate::planner::SimRunner;
use crate::process::{ExitKind, FixtureAnswer, FixtureExec};
use crate::test_support::keyring::sha256_hex;
use crate::test_support::{conf_dump, pacman_sandbox, Scratch, TestPkg};

/// What the installer was handed for one package.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sent {
    name: String,
    /// The sha256 of the bytes it read from the open file.
    sha256: String,
    has_install: bool,
    command: String,
}

/// Installs nothing: records what it is handed, in the shared log.
struct Recording {
    log: Arc<Mutex<Vec<String>>>,
    sent: Mutex<Vec<Sent>>,
}

impl LocalInstaller for Recording {
    fn install(
        &self,
        install: &LocalInstall,
        mut file: std::fs::File,
        _context: &JobContext,
    ) -> Result<StepEnd, StoreError> {
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        let sent = Sent {
            name: String::new(),
            sha256: sha256_hex(&bytes),
            has_install: false,
            command: install.shown_command_line(),
        };
        // The package's own name, from the log the question left.
        let asked = self
            .log
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|entry| entry.strip_prefix("package ").map(str::to_string))
            .unwrap_or_default();
        let (name, has_install) = match asked.strip_suffix(" (install script)") {
            Some(name) => (name.to_string(), true),
            None => (asked, false),
        };
        self.log.lock().unwrap().push(format!("install {name}"));
        self.sent.lock().unwrap().push(Sent {
            name,
            has_install,
            ..sent
        });
        Ok(StepEnd::default())
    }
}

/// How the person answers each question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Say {
    Yes,
    NoToDeps,
    NoToPackages,
    NoToRemove,
    /// Yes to all, and Cancel pressed as soon as the removal ended.
    CancelOnceRemoved,
}

/// The sim's own runner, except that every removal fails, changing
/// nothing.
struct FailingRemoval(Arc<SimBackend>);

impl StepRunner for FailingRemoval {
    fn run(&self, step: &Step, context: &JobContext) -> Result<StepEnd, StoreError> {
        match step.command() {
            // Another manager holds pacman's lock: nothing removed.
            StepCommand::Sim(sim) if sim.action == SimAction::Remove => {
                Err(StoreError::Helper(HelperFailure::Busy))
            }
            _ => SimRunner(Arc::clone(&self.0)).run(step, context),
        }
    }
}

/// The sim for everything but the system update, which a real
/// `PacmanBackend` plans on its own sandbox, its pacman answered by a
/// fixture.
struct UpdatesFromPacman {
    sim: Arc<SimBackend>,
    pacman: PacmanBackend,
}

impl Backend for UpdatesFromPacman {
    fn source(&self) -> SourceId {
        self.sim.source()
    }

    fn installed(&self) -> Result<Vec<InstalledPackage>, BackendError> {
        self.sim.installed()
    }

    fn fingerprint(&self) -> Result<DbFingerprint, BackendError> {
        self.sim.fingerprint()
    }

    fn updater(&self) -> Option<&dyn Updater> {
        Some(&self.pacman)
    }

    fn installer(&self) -> Option<&dyn Installer> {
        self.sim.installer()
    }

    fn remover(&self) -> Option<&dyn Remover> {
        self.sim.remover()
    }
}

struct Bench {
    scratch: Scratch,
    log: Arc<Mutex<Vec<String>>>,
    installer: Arc<Recording>,
    /// The `PackageAsk`s the person was shown, in order.
    shown: Arc<Mutex<Vec<PackageAsk>>>,
    deps: Arc<Mutex<Vec<DepsAsk>>>,
    sim: Arc<SimBackend>,
    /// What the runner plans with: the sim unless a test sets another.
    backend: Option<Arc<dyn Backend>>,
    /// Runs the repository and removal steps: the sim's own runner unless
    /// a test sets another.
    steps: Option<Arc<dyn StepRunner>>,
    /// The removals the person was shown, in order.
    removes: Arc<Mutex<Vec<RemoveAsk>>>,
    say: Say,
}

impl Bench {
    fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let base = scratch.path();
        let bin = base.join("usr/bin");
        fs::create_dir_all(&bin).unwrap();
        crate::test_support::place_fixture(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-makepkg"),
            bin.join("makepkg"),
        );
        for dir in ["fake", "home", "cache"] {
            fs::create_dir(base.join(dir)).unwrap();
        }
        let log = Arc::new(Mutex::new(Vec::new()));
        Self {
            installer: Arc::new(Recording {
                log: Arc::clone(&log),
                sent: Mutex::new(Vec::new()),
            }),
            log,
            scratch,
            shown: Arc::default(),
            deps: Arc::default(),
            sim: Arc::new(pacman_like(SimCapabilities::ALL)),
            backend: None,
            steps: None,
            removes: Arc::default(),
            say: Say::Yes,
        }
    }

    /// A bench for a change of version: the system up to date, and the
    /// official `telegram-desktop` installed beside `gimp`.
    fn switching(label: &str) -> Self {
        let mut bench = Self::new(label);
        bench.sim = Arc::new(
            pacman_like(SimCapabilities::ALL)
                .with_updates(Vec::new())
                .with_installed(vec![
                    installed(SourceId::Pacman, "gimp", "3.0.4-1"),
                    installed(SourceId::Pacman, "telegram-desktop", "5.0-1"),
                ]),
        );
        bench
    }

    /// A change of version where the official app pulled in `qt6-base`
    /// (installed as a dependency, needed by nothing else), with `also`
    /// installed and needing what it lists.
    fn switching_with(label: &str, also: &[(&str, &[&str])]) -> Self {
        let mut bench = Self::new(label);
        let mut installs = vec![
            installed(SourceId::Pacman, "gimp", "3.0.4-1"),
            installed(SourceId::Pacman, "telegram-desktop", "5.0-1"),
            InstalledPackage {
                reason: InstallReason::Dependency,
                ..installed(SourceId::Pacman, "qt6-base", "6.9.1-1")
            },
        ];
        installs.extend(
            also.iter()
                .map(|(package, _)| installed(SourceId::Pacman, package, "1-1")),
        );
        let mut sim = pacman_like(SimCapabilities::ALL)
            .with_updates(Vec::new())
            .with_installed(installs)
            .with_depends(name("telegram-desktop"), vec![name("qt6-base")]);
        for (package, needs) in also {
            sim = sim.with_depends(name(package), needs.iter().map(|n| name(n)).collect());
        }
        bench.sim = Arc::new(sim);
        bench
    }

    /// Whether the sim has `package` installed.
    fn has(&self, package: &str) -> bool {
        self.sim
            .installed()
            .unwrap()
            .iter()
            .any(|installed| installed.name == name(package))
    }

    fn base(&self) -> &Path {
        self.scratch.path()
    }

    /// What the fake build makes for `recipe`.
    fn makes(&self, recipe: &str, spec: &Spec<'_>) {
        let dir = self.base().join("fake/packages").join(recipe);
        fs::create_dir_all(&dir).unwrap();
        spec.write_in(&dir);
    }

    fn scenario(&self, file: &str, recipe: &str) {
        fs::write(self.base().join("fake").join(file), format!("{recipe}\n")).unwrap();
    }

    fn makepkg_log(&self) -> String {
        fs::read_to_string(self.base().join("fake/makepkg.log")).unwrap_or_default()
    }

    fn runner(&self) -> LocalRunner {
        LocalRunner::new(
            Arc::new(Exec::stand_in(self.base())),
            self.backend
                .clone()
                .unwrap_or_else(|| Arc::clone(&self.sim) as Arc<dyn Backend>),
            self.steps
                .clone()
                .unwrap_or_else(|| Arc::new(SimRunner(Arc::clone(&self.sim)))),
            Arc::clone(&self.installer) as Arc<dyn LocalInstaller>,
            CacheDir::Sandbox(self.base().join("cache")),
            self.base().join("home"),
        )
    }

    /// Runs `input` to its end, the person answering as `self.say`.
    fn run(&self, input: LocalInput) -> Result<Ended, StoreError> {
        self.run_job(&LocalJob::new(input))
    }

    /// Runs `job` to its end, the person answering as `self.say`.
    fn run_job(&self, job: &LocalJob) -> Result<Ended, StoreError> {
        let answers = Arc::new(Answers::new().unwrap());
        let (log, shown, deps, removes, say) = (
            Arc::clone(&self.log),
            Arc::clone(&self.shown),
            Arc::clone(&self.deps),
            Arc::clone(&self.removes),
            self.say,
        );
        let given = Arc::clone(&answers);
        let cancel: Arc<OnceLock<Cancel>> = Arc::default();
        let press = Arc::clone(&cancel);
        let context = JobContext::with_sink(Arc::new(move |progress| {
            let mut log = log.lock().unwrap();
            match progress {
                Progress::Local(LocalProgress::Phase(phase)) => {
                    log.push(format!("{phase:?}"));
                }
                Progress::Local(LocalProgress::ConfirmDeps { ask, deps: asked }) => {
                    log.push(format!("deps {:?}", asked.added));
                    deps.lock().unwrap().push(*asked);
                    let answer = if say == Say::NoToDeps {
                        AurAnswer::Cancel(ask)
                    } else {
                        AurAnswer::Confirm(ask)
                    };
                    given.give(answer).unwrap();
                }
                Progress::Local(LocalProgress::ConfirmPackage { ask, package }) => {
                    let note = if package.has_install {
                        " (install script)"
                    } else {
                        ""
                    };
                    log.push(format!("package {}{note}", package.name));
                    shown.lock().unwrap().push(*package);
                    let answer = if say == Say::NoToPackages {
                        AurAnswer::Cancel(ask)
                    } else {
                        AurAnswer::Confirm(ask)
                    };
                    given.give(answer).unwrap();
                }
                Progress::Local(LocalProgress::ConfirmRemove { ask, remove }) => {
                    log.push(format!("remove {:?}", remove.removed));
                    removes.lock().unwrap().push(*remove);
                    let answer = if say == Say::NoToRemove {
                        AurAnswer::Cancel(ask)
                    } else {
                        AurAnswer::Confirm(ask)
                    };
                    given.give(answer).unwrap();
                }
                Progress::Local(LocalProgress::Removed) => {
                    log.push("removed".to_string());
                    if say == Say::CancelOnceRemoved {
                        press.get().unwrap().cancel();
                    }
                }
                _ => {}
            }
        }));
        cancel.set(context.canceller().clone()).unwrap();
        self.runner().run(job, &answers, &context)
    }

    fn events(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

/// `libdep` (index 0), which `app` (index 1, the one asked for) needs.
fn app_and_its_dependency() -> LocalInput {
    LocalInput::new(
        vec![
            node("libdep", &["libdep"], &[]),
            node("app", &["app"], &[0]),
        ],
        vec![name("vlc")],
    )
}

fn one(base: &str) -> LocalInput {
    LocalInput::new(vec![node(base, &[base], &[])], vec![name("gimp")])
}

#[test]
fn the_repository_items_come_first_and_each_dependency_is_installed_before_the_next_build() {
    let bench = Bench::new("local-order");
    bench.makes("libdep", &Spec::new("libdep", "1.0-1", "libdep"));
    bench.makes("app", &Spec::new("app", "2.0-1", "app"));
    bench.run(app_and_its_dependency()).unwrap();
    assert_eq!(
        bench.events(),
        [
            "Deps",
            "deps [PackageName(\"vlc\")]",
            "Building { node: 0, of: 2 }",
            "package libdep",
            "Installing { node: 0, of: 2 }",
            "install libdep",
            "Building { node: 1, of: 2 }",
            "package app",
            "Installing { node: 1, of: 2 }",
            "install app",
        ]
    );
    // The two builds ran in that order, and the repository item was
    // installed in the sim before them.
    let log = bench.makepkg_log();
    let cwds: Vec<&str> = log
        .lines()
        .filter(|line| line.starts_with("cwd="))
        .collect();
    assert_eq!(cwds.len(), 2);
    assert!(cwds[0].ends_with("aur/build/libdep"), "{cwds:?}");
    assert!(cwds[1].ends_with("aur/build/app"), "{cwds:?}");
    let installed = crate::backend::traits::Installer::plan_install(
        bench.sim.as_ref(),
        &[name("vlc")],
        &crate::backend::types::CancelToken::new(),
    )
    .unwrap();
    assert!(installed.is_empty(), "vlc was installed first");
}

#[test]
fn nothing_is_asked_about_the_repository_when_it_is_all_there() {
    let bench = Bench::new("local-no-deps");
    bench.makes("tool", &Spec::new("tool", "1.0-1", "tool"));
    bench.run(one("tool")).unwrap();
    assert!(bench.deps.lock().unwrap().is_empty());
    assert_eq!(bench.events()[0], "Deps");
    assert!(!bench
        .events()
        .iter()
        .any(|event| event.starts_with("deps ")));
}

#[test]
fn makepkg_runs_with_the_exact_arguments_and_never_as_root() {
    let bench = Bench::new("local-argv");
    bench.makes("tool", &Spec::new("tool", "1.0-1", "tool"));
    bench.run(one("tool")).unwrap();
    let log = bench.makepkg_log();
    assert!(
        log.contains("argv=--noconfirm --noprogressbar --nocheck --cleanbuild -f\n"),
        "{log}"
    );
    let euid = rustix::process::geteuid().as_raw();
    assert_ne!(euid, 0);
    assert!(log.contains(&format!("uid={euid}\n")), "{log}");
    // No `-s`, no `--syncdeps`, no `-i`: makepkg installs nothing.
    for forbidden in ["-s", "--syncdeps", "-i", "--install", "-A", "--ignorearch"] {
        assert!(
            !log.lines()
                .find(|line| line.starts_with("argv="))
                .unwrap()
                .split(' ')
                .any(|arg| arg == forbidden),
            "{forbidden}"
        );
    }
    let cache = bench.base().join("cache/hyprnux-store/aur");
    let build = cache.join("build/tool");
    assert!(log.contains(&format!("cwd={}\n", build.display())), "{log}");
    let pkgdest = log
        .lines()
        .find_map(|line| line.strip_prefix("PKGDEST="))
        .unwrap();
    assert!(
        Path::new(pkgdest).starts_with(cache.join("pkg")),
        "{pkgdest}"
    );
}

#[test]
fn the_person_is_asked_before_the_installer_is_called() {
    let bench = Bench::new("local-before");
    bench.makes("tool", &Spec::new("tool", "1.0-1", "tool").install());
    bench.run(one("tool")).unwrap();
    let events = bench.events();
    let asked = events
        .iter()
        .position(|e| e.starts_with("package "))
        .unwrap();
    let installed = events
        .iter()
        .position(|e| e.starts_with("install "))
        .unwrap();
    assert!(asked < installed, "{events:?}");
    // What the question says: the name, the version, the install script.
    let shown = bench.shown.lock().unwrap();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].name.as_str(), "tool");
    assert_eq!(shown[0].version.as_str(), "1.0-1");
    assert!(shown[0].has_install);
    // The command shown is the one that ran: its folder, its package
    // folder and its exact arguments.
    let cache = bench.base().join("cache/hyprnux-store/aur");
    assert!(
        shown[0].makepkg.starts_with(&format!(
            "cd {} && PKGDEST={}/",
            cache.join("build/tool").display(),
            cache.join("pkg").display()
        )),
        "{}",
        shown[0].makepkg
    );
    assert!(
        shown[0]
            .makepkg
            .ends_with("makepkg --noconfirm --noprogressbar --nocheck --cleanbuild -f"),
        "{}",
        shown[0].makepkg
    );
}

#[test]
fn a_no_to_the_package_means_the_installer_is_never_called() {
    let mut bench = Bench::new("local-no-package");
    bench.say = Say::NoToPackages;
    bench.makes("tool", &Spec::new("tool", "1.0-1", "tool"));
    let result = bench.run(one("tool"));
    assert!(matches!(result, Err(StoreError::Cancelled)), "{result:?}");
    assert!(bench.installer.sent.lock().unwrap().is_empty());
    assert!(!bench
        .events()
        .iter()
        .any(|event| event.starts_with("install ")));
}

#[test]
fn a_no_to_the_repository_items_builds_nothing() {
    let mut bench = Bench::new("local-no-deps-answer");
    bench.say = Say::NoToDeps;
    let result = bench.run(app_and_its_dependency());
    assert!(matches!(result, Err(StoreError::Cancelled)), "{result:?}");
    assert_eq!(bench.makepkg_log(), "", "no build started");
    assert!(bench.installer.sent.lock().unwrap().is_empty());
}

#[test]
fn the_fingerprint_shown_is_the_fingerprint_of_the_bytes_sent() {
    let bench = Bench::new("local-sha");
    let spec = Spec::new("tool", "1.0-1", "tool");
    bench.makes("tool", &spec);
    bench.run(one("tool")).unwrap();
    let shown = bench.shown.lock().unwrap();
    let sent = bench.installer.sent.lock().unwrap();
    assert_eq!(shown.len(), 1);
    assert_eq!(sent.len(), 1);
    assert_eq!(shown[0].sha256.to_hex(), sent[0].sha256);
    assert_eq!(sent[0].sha256, sha256_hex(&spec.bytes()));
    assert_eq!(shown[0].size, spec.bytes().len() as u64);
    // The command shown is the one the installer was built for.
    assert_eq!(shown[0].install, sent[0].command);
    assert!(shown[0]
        .install
        .starts_with("/usr/bin/pacman --noprogressbar -U -- /var/cache/hyprnux-store/built/"));
}

#[test]
fn a_package_that_is_a_link_is_refused_and_nothing_is_asked() {
    let bench = Bench::new("local-link");
    let elsewhere = bench.base().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let spec = Spec::new("tool", "1.0-1", "tool");
    spec.write_in(&elsewhere);
    let dir = bench.base().join("fake/packages/tool");
    fs::create_dir_all(&dir).unwrap();
    symlink(elsewhere.join(spec.file_name()), dir.join(spec.file_name())).unwrap();
    let result = bench.run(one("tool"));
    assert!(
        matches!(
            result,
            Err(StoreError::Helper(HelperFailure::BuildStopped(
                BuildStop::Unsafe
            )))
        ),
        "{result:?}"
    );
    assert!(bench.shown.lock().unwrap().is_empty());
    assert!(bench.installer.sent.lock().unwrap().is_empty());
}

#[test]
fn a_package_that_is_not_a_regular_file_is_refused() {
    let bench = Bench::new("local-not-regular");
    let spec = Spec::new("tool", "1.0-1", "tool");
    let dir = bench.base().join("fake/packages/tool");
    // A folder carrying a package's name.
    fs::create_dir_all(dir.join(spec.file_name())).unwrap();
    let result = bench.run(one("tool"));
    assert!(
        matches!(
            result,
            Err(StoreError::Helper(HelperFailure::BuildStopped(
                BuildStop::Unsafe
            )))
        ),
        "{result:?}"
    );
    assert!(bench.shown.lock().unwrap().is_empty());
    assert!(bench.installer.sent.lock().unwrap().is_empty());
}

#[test]
fn a_missing_signing_key_is_a_clear_refusal() {
    let bench = Bench::new("local-nokey");
    bench.scenario("makepkg.nokey", "tool");
    let result = bench.run(one("tool"));
    assert!(
        matches!(result, Err(StoreError::Helper(HelperFailure::KeyNeeded))),
        "{result:?}"
    );
    assert!(bench.installer.sent.lock().unwrap().is_empty());
}

#[test]
fn a_failed_build_installs_nothing_and_stops_the_next_build() {
    let bench = Bench::new("local-fail");
    bench.scenario("makepkg.fail", "libdep");
    bench.makes("app", &Spec::new("app", "2.0-1", "app"));
    let result = bench.run(app_and_its_dependency());
    // The repository items were installed first: the end says part of it
    // was done.
    assert!(
        matches!(result, Err(StoreError::Helper(HelperFailure::Incomplete))),
        "{result:?}"
    );
    let builds = bench
        .makepkg_log()
        .lines()
        .filter(|line| line.starts_with("cwd="))
        .count();
    assert_eq!(builds, 1, "the second recipe was never built");
    assert!(bench.installer.sent.lock().unwrap().is_empty());

    let alone = Bench::new("local-fail-alone");
    alone.scenario("makepkg.fail", "tool");
    let result = alone.run(one("tool"));
    assert!(
        matches!(result, Err(StoreError::Helper(HelperFailure::BuildFailed))),
        "{result:?}"
    );
}

/// A build that cannot even start (its program is gone, as a deadline
/// would also end it) after the repository items were installed ends as
/// "part of it was done", never as nothing changed.
#[test]
fn a_build_that_cannot_run_after_a_repository_step_ends_incomplete() {
    let bench = Bench::new("local-exec-after-deps");
    fs::remove_file(bench.base().join("usr/bin/makepkg")).unwrap();
    let result = bench.run(app_and_its_dependency());
    assert!(
        matches!(result, Err(StoreError::Helper(HelperFailure::Incomplete))),
        "{result:?}"
    );
    assert!(bench.installer.sent.lock().unwrap().is_empty());

    // With nothing installed before it, it is a plain failed build.
    let alone = Bench::new("local-exec-alone");
    fs::remove_file(alone.base().join("usr/bin/makepkg")).unwrap();
    let result = alone.run(one("tool"));
    assert!(
        matches!(result, Err(StoreError::Helper(HelperFailure::BuildFailed))),
        "{result:?}"
    );
}

#[test]
fn a_build_that_makes_nothing_is_a_failure() {
    let bench = Bench::new("local-nothing");
    let result = bench.run(one("tool"));
    assert!(
        matches!(result, Err(StoreError::Helper(HelperFailure::BuildFailed))),
        "{result:?}"
    );
    assert!(bench.shown.lock().unwrap().is_empty());
}

#[test]
fn what_was_built_is_not_kept() {
    let bench = Bench::new("local-clean");
    bench.makes("tool", &Spec::new("tool", "1.0-1", "tool"));
    bench.run(one("tool")).unwrap();
    let aur = bench.base().join("cache/hyprnux-store/aur");
    assert!(!aur.join("build/tool").exists());
    let leftovers: Vec<_> = fs::read_dir(aur.join("pkg"))
        .map(|entries| entries.flatten().collect())
        .unwrap_or_default();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn a_cancel_during_the_build_stops_the_run_before_any_question() {
    let bench = Bench::new("local-cancel");
    bench.scenario("makepkg.hang", "tool");
    let answers = Arc::new(Answers::new().unwrap());
    let context = JobContext::detached();
    let runner = bench.runner();
    let job = LocalJob::new(one("tool"));
    let result = std::thread::scope(|scope| {
        let running = scope.spawn(|| runner.run(&job, &answers, &context));
        // The build is under way once makepkg logged its start.
        while !bench.makepkg_log().contains("--\n") {
            std::thread::yield_now();
        }
        context.canceller().cancel();
        running.join().unwrap()
    });
    assert!(matches!(result, Err(StoreError::Cancelled)), "{result:?}");
    assert!(bench.installer.sent.lock().unwrap().is_empty());
}

/// The community `telegram-desktop-bin`, which stands for the official
/// `telegram-desktop` (as the real recipe declares).
fn telegram_bin() -> Spec<'static> {
    Spec::new("telegram-desktop-bin", "5.1-1", "telegram-desktop-bin")
        .relation("provides", "telegram-desktop")
        .relation("conflict", "telegram-desktop")
}

fn telegram_input() -> LocalInput {
    LocalInput::new(
        vec![node("telegram-desktop-bin", &["telegram-desktop-bin"], &[])],
        vec![name("gimp")],
    )
}

/// The change of the official Telegram to the community's.
fn switch_job() -> LocalJob {
    LocalJob::replacing(telegram_input(), vec![name("telegram-desktop")])
}

/// What a change that stopped before its removal leaves: the official
/// version installed, nothing removed, nothing sent to root.
fn assert_nothing_removed(bench: &Bench) {
    assert!(bench.has("telegram-desktop"), "the official one stays");
    assert!(bench.installer.sent.lock().unwrap().is_empty());
    assert!(!bench.events().iter().any(|event| event == "removed"));
}

#[test]
fn a_change_of_version_removes_only_once_built_and_confirmed_then_installs_the_confirmed_bytes() {
    let bench = Bench::switching("local-switch");
    let spec = telegram_bin();
    bench.makes("telegram-desktop-bin", &spec);
    bench.run_job(&switch_job()).unwrap();
    assert_eq!(
        bench.events(),
        [
            "Deps",
            "Building { node: 0, of: 1 }",
            "package telegram-desktop-bin",
            "remove [PackageName(\"telegram-desktop\")]",
            "Removing",
            "removed",
            "Installing { node: 0, of: 1 }",
            "install telegram-desktop-bin",
        ]
    );
    assert!(!bench.has("telegram-desktop"));
    // The removal's question: the app's package, as pacman planned it.
    let removes = bench.removes.lock().unwrap();
    assert_eq!(removes.len(), 1);
    assert_eq!(removes[0].targets, [name("telegram-desktop")]);
    assert_eq!(removes[0].removed, [name("telegram-desktop")]);
    assert!(!removes[0].commands.is_empty());
    // Installed = confirmed: the fingerprint confirmed before the removal
    // is the one of the bytes sent after it, the open file's, unchanged.
    let shown = bench.shown.lock().unwrap();
    let sent = bench.installer.sent.lock().unwrap();
    assert_eq!(shown.len(), 1);
    assert_eq!(sent.len(), 1);
    assert_eq!(shown[0].sha256.to_hex(), sent[0].sha256);
    assert_eq!(sent[0].sha256, sha256_hex(&spec.bytes()));
    assert_eq!(shown[0].install, sent[0].command);
}

#[test]
fn a_no_to_the_removal_removes_nothing() {
    let mut bench = Bench::switching("local-switch-no-remove");
    bench.say = Say::NoToRemove;
    bench.makes("telegram-desktop-bin", &telegram_bin());
    let result = bench.run_job(&switch_job());
    assert!(matches!(result, Err(StoreError::Cancelled)), "{result:?}");
    assert_eq!(bench.removes.lock().unwrap().len(), 1, "it was asked");
    assert!(!bench.events().iter().any(|event| event == "Removing"));
    assert_nothing_removed(&bench);
}

#[test]
fn a_change_that_stops_before_the_removal_question_removes_nothing() {
    // The build fails.
    let failed = Bench::switching("local-switch-build-fails");
    failed.scenario("makepkg.fail", "telegram-desktop-bin");
    let result = failed.run_job(&switch_job());
    assert!(
        matches!(result, Err(StoreError::Helper(HelperFailure::BuildFailed))),
        "{result:?}"
    );
    assert!(failed.removes.lock().unwrap().is_empty());
    assert_nothing_removed(&failed);

    // The build makes nothing to read.
    let nothing = Bench::switching("local-switch-build-empty");
    let result = nothing.run_job(&switch_job());
    assert!(
        matches!(result, Err(StoreError::Helper(HelperFailure::BuildFailed))),
        "{result:?}"
    );
    assert!(nothing.removes.lock().unwrap().is_empty());
    assert_nothing_removed(&nothing);

    // A no to what was built.
    let mut refused = Bench::switching("local-switch-no-package");
    refused.say = Say::NoToPackages;
    refused.makes("telegram-desktop-bin", &telegram_bin());
    let result = refused.run_job(&switch_job());
    assert!(matches!(result, Err(StoreError::Cancelled)), "{result:?}");
    assert!(refused.removes.lock().unwrap().is_empty());
    assert_nothing_removed(&refused);
}

#[test]
fn a_built_package_the_protected_list_covers_is_refused_before_the_removal() {
    for (key, value) in [
        ("provides", "sudo"),
        ("conflict", "systemd"),
        ("replaces", "pacman"),
    ] {
        let bench = Bench::switching(&format!("local-switch-protected-{key}"));
        bench.makes("telegram-desktop-bin", &telegram_bin().relation(key, value));
        let result = bench.run_job(&switch_job());
        assert!(
            matches!(result, Err(StoreError::Helper(HelperFailure::Protected))),
            "{key}: {result:?}"
        );
        // Refused reading only: nothing asked, nothing removed.
        assert!(bench.shown.lock().unwrap().is_empty(), "{key}");
        assert!(bench.removes.lock().unwrap().is_empty(), "{key}");
        assert_nothing_removed(&bench);
    }
}

#[test]
fn a_system_not_up_to_date_is_refused_before_the_removal() {
    let mut bench = Bench::switching("local-switch-outdated");
    // `pacman_like`'s pending gimp update, kept.
    bench.sim = Arc::new(pacman_like(SimCapabilities::ALL).with_installed(vec![
        installed(SourceId::Pacman, "gimp", "3.0.4-1"),
        installed(SourceId::Pacman, "telegram-desktop", "5.0-1"),
    ]));
    bench.makes("telegram-desktop-bin", &telegram_bin());
    let result = bench.run_job(&switch_job());
    assert!(
        matches!(
            result,
            Err(StoreError::Helper(HelperFailure::BuildStopped(
                BuildStop::SystemOutdated
            )))
        ),
        "{result:?}"
    );
    assert!(bench.removes.lock().unwrap().is_empty());
    assert_nothing_removed(&bench);
}

/// pacman's update on a copy with no `multilib` database passes over that
/// one and plans nothing, which is not "up to date": the plan is the
/// helper's run that fetches the lists. The change of version only reads
/// it and refuses, as for any update waiting; it never runs it.
#[test]
fn a_system_with_a_list_missing_is_refused_before_the_removal() {
    let mut bench = Bench::switching("local-switch-updates-unknown");
    let system = pacman_sandbox(
        "local-switch-updates-unknown-system",
        &[(
            "core",
            &[TestPkg::sync("glibc", "2.41-1", "A public test package")],
        )],
        &[],
    );
    let copy = system.scratch.path().join("run/hyprnux-store/pacman");
    let update: Vec<OsString> = [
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
    let all: &[&str] = &["All"];
    let output = |stdout: String| FixtureAnswer::Output {
        status: ExitKind::Code(0),
        stdout: stdout.into_bytes(),
        stderr: Vec::new(),
    };
    let fixture = FixtureExec::new()
        .answering(
            PACMAN_CONF_DUMP,
            output(conf_dump(&[("core", all), ("multilib", all)])),
        )
        .answering_query(update.clone(), output(String::new()))
        .into_shared();
    bench.backend = Some(Arc::new(UpdatesFromPacman {
        sim: Arc::clone(&bench.sim),
        pacman: PacmanBackend::new(
            system.root.clone(),
            system.runtime(),
            Exec::Fixture(fixture.clone()),
        ),
    }));
    bench.makes("telegram-desktop-bin", &telegram_bin());
    let result = bench.run_job(&switch_job());
    assert!(
        matches!(
            result,
            Err(StoreError::Helper(HelperFailure::BuildStopped(
                BuildStop::SystemOutdated
            )))
        ),
        "{result:?}"
    );
    assert_eq!(fixture.queries(), [update], "the update was only planned");
    assert!(bench.removes.lock().unwrap().is_empty());
    assert_nothing_removed(&bench);
}

#[test]
fn what_a_change_removes_is_checked_again_by_the_run() {
    // What the build made, or one name twice: refused, nothing asked.
    for replaces in [
        vec![name("telegram-desktop-bin")],
        vec![name("telegram-desktop"), name("telegram-desktop")],
    ] {
        let bench = Bench::switching("local-switch-replaces");
        bench.makes("telegram-desktop-bin", &telegram_bin());
        let job = LocalJob::replacing(telegram_input(), replaces.clone());
        let result = bench.run_job(&job);
        assert!(
            matches!(result, Err(StoreError::Refused(_))),
            "{replaces:?}: {result:?}"
        );
        assert!(bench.removes.lock().unwrap().is_empty());
        assert_nothing_removed(&bench);
    }
    // A package that is not installed: pacman's plan refuses it.
    let bench = Bench::switching("local-switch-not-installed");
    bench.makes(
        "telegram-desktop-bin",
        &telegram_bin().relation("provides", "vlc"),
    );
    let job = LocalJob::replacing(telegram_input(), vec![name("vlc")]);
    let result = bench.run_job(&job);
    assert!(
        matches!(
            result,
            Err(StoreError::Backend(BackendError::NotFound(ref missing))) if *missing == name("vlc")
        ),
        "{result:?}"
    );
    assert!(bench.removes.lock().unwrap().is_empty());
    assert_nothing_removed(&bench);
}

#[test]
fn only_what_the_built_package_stands_for_is_removed() {
    // Neither provided nor conflicted with: refused, nothing asked.
    let bench = Bench::switching("local-switch-unclaimed");
    bench.makes(
        "telegram-desktop-bin",
        &Spec::new("telegram-desktop-bin", "5.1-1", "telegram-desktop-bin")
            .relation("provides", "telegram")
            .relation("conflict", "telegram-desktop-git"),
    );
    let result = bench.run_job(&switch_job());
    assert!(matches!(result, Err(StoreError::Refused(_))), "{result:?}");
    assert!(bench.shown.lock().unwrap().is_empty());
    assert!(bench.removes.lock().unwrap().is_empty());
    assert_nothing_removed(&bench);

    // Named by `provides` with a version, or by `conflicts` alone: the
    // name is what counts.
    for (label, spec) in [
        (
            "provides-versioned",
            Spec::new("telegram-desktop-bin", "5.1-1", "telegram-desktop-bin")
                .relation("provides", "telegram-desktop=7.2.9"),
        ),
        (
            "conflict-only",
            Spec::new("telegram-desktop-bin", "5.1-1", "telegram-desktop-bin")
                .relation("conflict", "telegram-desktop"),
        ),
        ("provides-and-conflict", telegram_bin()),
    ] {
        let bench = Bench::switching(&format!("local-switch-claimed-{label}"));
        bench.makes("telegram-desktop-bin", &spec);
        bench.run_job(&switch_job()).unwrap();
        assert!(!bench.has("telegram-desktop"), "{label}");
        assert_eq!(bench.removes.lock().unwrap().len(), 1, "{label}");
        assert_eq!(bench.installer.sent.lock().unwrap().len(), 1, "{label}");
    }
}

/// What only the official app pulled in, and the built package needs too,
/// is not in the removal: the targets alone are removed, then the install
/// goes ahead with it still there.
#[test]
fn a_change_of_version_keeps_what_the_official_app_pulled_in() {
    let bench = Bench::switching_with("local-switch-keeps-deps", &[]);
    bench.makes(
        "telegram-desktop-bin",
        &telegram_bin().relation("depend", "qt6-base"),
    );
    bench.run_job(&switch_job()).unwrap();
    let removes = bench.removes.lock().unwrap();
    assert_eq!(removes.len(), 1);
    assert_eq!(removes[0].removed, [name("telegram-desktop")]);
    assert!(!bench.has("telegram-desktop"));
    assert!(bench.has("qt6-base"), "kept for the new version");
    assert_eq!(bench.installer.sent.lock().unwrap().len(), 1);
}

/// Another installed app still needs the official one: pacman's plan
/// refuses it by name before anything is asked; nothing is removed and
/// nothing installed.
#[test]
fn a_change_of_version_something_else_needs_removes_nothing() {
    let bench = Bench::switching_with(
        "local-switch-needed",
        &[("telegram-plugin", &["telegram-desktop"])],
    );
    bench.makes("telegram-desktop-bin", &telegram_bin());
    let result = bench.run_job(&switch_job());
    let Err(StoreError::Backend(BackendError::PlanRefused(refusal))) = result else {
        panic!("{result:?}")
    };
    let crate::backend::pacman::questions::Refusal::Needed { breaks } = *refusal else {
        panic!("{refusal:?}")
    };
    assert_eq!(breaks[0].removing, name("telegram-desktop"));
    assert_eq!(breaks[0].required_by, name("telegram-plugin"));
    assert!(bench.removes.lock().unwrap().is_empty(), "nothing asked");
    assert_nothing_removed(&bench);
    assert!(bench.has("telegram-plugin"));
    assert!(bench.has("qt6-base"));
}

#[test]
fn a_failed_removal_installs_nothing() {
    let mut bench = Bench::switching("local-switch-removal-fails");
    bench.steps = Some(Arc::new(FailingRemoval(Arc::clone(&bench.sim))));
    bench.makes("telegram-desktop-bin", &telegram_bin());
    let result = bench.run_job(&switch_job());
    assert!(result.is_err(), "{result:?}");
    let events = bench.events();
    assert!(events.iter().any(|event| event == "Removing"), "{events:?}");
    assert!(!events.iter().any(|event| event == "removed"), "{events:?}");
    assert!(bench.installer.sent.lock().unwrap().is_empty());
    assert!(bench.has("telegram-desktop"));
}

#[test]
fn a_cancel_once_the_app_is_removed_is_honoured_before_the_install() {
    let mut bench = Bench::switching("local-switch-cancel-after");
    bench.say = Say::CancelOnceRemoved;
    bench.makes("telegram-desktop-bin", &telegram_bin());
    let result = bench.run_job(&switch_job());
    assert!(matches!(result, Err(StoreError::Cancelled)), "{result:?}");
    // The removal was said before the end: the window says the app is no
    // longer installed. Nothing went to root after it.
    assert!(bench.events().iter().any(|event| event == "removed"));
    assert!(bench.installer.sent.lock().unwrap().is_empty());
    assert!(!bench.has("telegram-desktop"));
}

#[test]
fn an_empty_replaces_is_the_plain_install() {
    let plain = Bench::new("local-plain");
    plain.makes("tool", &Spec::new("tool", "1.0-1", "tool"));
    plain.run_job(&LocalJob::new(one("tool"))).unwrap();
    let empty = Bench::new("local-plain-empty-replaces");
    empty.makes("tool", &Spec::new("tool", "1.0-1", "tool"));
    empty
        .run_job(&LocalJob::replacing(one("tool"), Vec::new()))
        .unwrap();
    assert_eq!(plain.events(), empty.events());
    assert!(empty.removes.lock().unwrap().is_empty());
    // The same bytes and the same command, but for the run's own folder.
    let sent = |bench: &Bench| -> Vec<Sent> {
        let mut sent = bench.installer.sent.lock().unwrap().clone();
        for one in &mut sent {
            let (head, tail) = one.command.split_once("/built/").unwrap();
            let (_, file) = tail.split_once('/').unwrap();
            one.command = format!("{head}/built/<run>/{file}");
        }
        sent
    };
    assert_eq!(sent(&plain), sent(&empty));
    assert_eq!(sent(&empty).len(), 1);
}
