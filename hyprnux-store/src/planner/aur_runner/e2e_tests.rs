//! The runner end to end: both runs through `fake-pkexec`'s AUR modes,
//! which speak `aur.1` from the fixtures in `tests/fixtures/aur/`, and the
//! engine's path from `enqueue_aur` to `answer_aur`. Debug builds only, as
//! `fake-pkexec`. Nothing is elevated, and no helper, pacman, makepkg or
//! network runs.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use futures_lite::StreamExt;

use super::*;
use crate::helper::aur::protocol::{RequestNode, RequestRecipeFile};
use crate::planner::action::ActionState;
use crate::planner::action::Intent;
use crate::planner::engine::{Effect, Engine};
use crate::planner::job::{Cancel, Event as JobEvent};
use crate::planner::journal::Journal;
use crate::planner::pacman_runner::BuildStop;
use crate::planner::{PasswordStep, Progress};
use crate::state_dir::StateDir;
use crate::test_support::{fixtures_dir, Scratch};

const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// The helpers cargo built for this test binary: `fake-pkexec` checks
/// the AUR checker is among them.
fn helpers() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    // `target/<profile>/`: the binary sits in its `deps/` up to cargo 1.99,
    // in its `build/<package>/<hash>/deps/` from 1.100.
    let dir = exe
        .ancestors()
        .skip(1)
        .find(|dir| dir.join("hyprnux-store-aurbuild-check").is_file());
    assert!(
        dir.is_some(),
        "no helper built in any folder above {}",
        exe.display()
    );
    dir.unwrap().to_owned()
}

/// `fake-pkexec`'s sandbox: the program stand-ins it requires, and the
/// folder it records into.
struct Side {
    scratch: Scratch,
}

impl Side {
    fn new(label: &str) -> Self {
        let side = Self {
            scratch: Scratch::new(label),
        };
        let base = side.base();
        for folder in ["usr/bin", "fake"] {
            fs::create_dir_all(base.join(folder)).unwrap();
        }
        for part in ["", "usr", "usr/bin"] {
            fs::set_permissions(base.join(part), fs::Permissions::from_mode(0o755)).unwrap();
        }
        // AUR building, installed: the guard before any launch looks for
        // its entry points where the stand-in's sandbox stands for `/`.
        let entries = base.join("usr/lib/hyprnux-store");
        fs::create_dir_all(&entries).unwrap();
        for part in ["usr/lib", "usr/lib/hyprnux-store"] {
            fs::set_permissions(base.join(part), fs::Permissions::from_mode(0o755)).unwrap();
        }
        for family in Family::AUR {
            let entry = entries.join(family.program());
            fs::write(&entry, "").unwrap();
            fs::set_permissions(&entry, fs::Permissions::from_mode(0o755)).unwrap();
        }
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
        side
    }

    fn base(&self) -> PathBuf {
        self.scratch.path().join("root")
    }

    /// AUR building without `family`'s entry point.
    fn remove_entry(&self, family: Family) {
        fs::remove_file(
            self.base()
                .join("usr/lib/hyprnux-store")
                .join(family.program()),
        )
        .unwrap();
    }

    fn fake(&self, name: &str) -> String {
        fs::read_to_string(self.base().join("fake").join(name)).unwrap_or_default()
    }

    fn fifo(&self, name: &str) {
        rustix::fs::mknodat(
            rustix::fs::CWD,
            self.base().join("fake").join(name),
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
    }

    /// The runner, its build run in `build` mode and its install run in
    /// `install` mode.
    fn runner(&self, build: &str, install: &str) -> AurRunner {
        let elevation =
            Elevation::stand_in(fixtures_dir().join("fake-pkexec"), self.base()).unwrap();
        AurRunner::new(elevation)
            .with_fake(Family::Build, "FAKE_PKEXEC_HELPERS", helpers())
            .with_fake(Family::Build, "FAKE_PKEXEC_MODE", build)
            .with_fake(Family::InstallAur, "FAKE_PKEXEC_HELPERS", helpers())
            .with_fake(Family::InstallAur, "FAKE_PKEXEC_MODE", install)
    }
}

/// The job the fixtures answer: `foo` (with the network) and `libbar`.
fn job() -> AurJob {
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
    AurJob::new(
        RequestBuild {
            nodes: vec![
                node("foo", vec![1], true, 5),
                node("libbar", Vec::new(), false, 3),
            ],
        },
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

/// The person's answer to each question, by its ask.
#[derive(Clone, Copy)]
enum Person {
    /// Confirms both.
    Confirms,
    /// Cancels question `n`, confirms the one before.
    CancelsAt(u32),
    /// Confirms question 0 with no answer, and cancels the action at
    /// question `n` instead.
    LeavesAt(u32),
    /// Reads question 0 for [`SLOW_READER`] before confirming it: the
    /// confirm is refused when the run ended meanwhile.
    ReadsSlowly,
}

/// How long [`Person::ReadsSlowly`] reads: far past `aur-build-stops`'s
/// one second wait.
const SLOW_READER: std::time::Duration = std::time::Duration::from_secs(5);

/// One run of `job` through `runner`: its end and every report, in order.
/// `on_report` sees each report as the job does, with its canceller.
fn run(
    runner: &AurRunner,
    person: Person,
    on_report: impl Fn(&Progress, &Cancel) + Send + Sync + 'static,
) -> (Result<Ended, StoreError>, Vec<Progress>) {
    let answers = Arc::new(Answers::new().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let canceller: Arc<OnceLock<Cancel>> = Arc::new(OnceLock::new());
    let sink = {
        let (answers, seen, canceller) = (
            Arc::clone(&answers),
            Arc::clone(&seen),
            Arc::clone(&canceller),
        );
        Arc::new(move |progress: Progress| {
            let cancel = canceller.get().expect("the job's canceller");
            on_report(&progress, cancel);
            if let Progress::Aur(
                AurProgress::ConfirmBuild { ask, .. } | AurProgress::ConfirmInstall { ask, .. },
            ) = &progress
            {
                // The question was opened before it was reported.
                match person {
                    Person::CancelsAt(n) if ask.0 == n => {
                        answers.give(AurAnswer::Cancel(*ask)).unwrap()
                    }
                    Person::LeavesAt(n) if ask.0 == n => cancel.cancel(),
                    Person::ReadsSlowly => {
                        let (answers, ask) = (Arc::clone(&answers), *ask);
                        std::thread::spawn(move || {
                            std::thread::sleep(SLOW_READER);
                            let _ = answers.give(AurAnswer::Confirm(ask));
                        });
                    }
                    _ => answers.give(AurAnswer::Confirm(*ask)).unwrap(),
                }
            }
            seen.lock().unwrap().push(progress);
        })
    };
    let context = JobContext::with_sink(sink);
    canceller.set(context.canceller().clone()).ok().unwrap();
    let end = runner.run(&job(), &answers, &context);
    let seen = seen.lock().unwrap().clone();
    (end, seen)
}

fn nothing(_: &Progress, _: &Cancel) {}

fn asked(seen: &[Progress]) -> usize {
    seen.iter()
        .filter(|p| **p == Progress::Password(PasswordStep::Asked))
        .count()
}

fn questions(seen: &[Progress]) -> Vec<u32> {
    seen.iter()
        .filter_map(|progress| match progress {
            Progress::Aur(AurProgress::ConfirmBuild { ask, .. }) => Some(ask.0),
            Progress::Aur(AurProgress::ConfirmInstall { ask, .. }) => Some(ask.0),
            _ => None,
        })
        .collect()
}

#[test]
fn a_build_and_its_install_go_through_with_a_password_each() {
    let side = Side::new("aur-e2e-ok");
    let runner = side.runner("aur-build-ok", "aur-install-ok");
    let (end, seen) = run(&runner, Person::Confirms, nothing);
    let end = end.unwrap_or_else(|error| panic!("{error:?}\n{seen:#?}"));
    let [step] = &end.steps[..] else {
        panic!("{end:?}")
    };
    assert!(!end.problems);
    let changed: Vec<String> = step.changed.iter().map(|name| name.to_string()).collect();
    assert_eq!(changed, ["foo", "libbar", "zlib"]);
    // Two runs: two passwords, two questions, the build's then the install's.
    assert_eq!(asked(&seen), 2, "{seen:#?}");
    assert_eq!(questions(&seen), [0, 1]);
    let at = |wanted: &dyn Fn(&Progress) -> bool| {
        seen.iter()
            .position(wanted)
            .unwrap_or_else(|| panic!("{seen:#?}"))
    };
    let built = at(&|p| matches!(p, Progress::Aur(AurProgress::Built(_))));
    let crossed = at(&|p| *p == Progress::Cancellable(false));
    assert!(built < crossed);
    // The recipe went as its bytes; the install asked for node 0's `foo`
    // and the dependency, not `foo-docs`; each answer was its plan's hash.
    assert_eq!(side.fake("aur.recipe"), "foo!!bar");
    let request = side.fake("aur.request");
    assert!(request.contains(r#""verb":"install_aur""#), "{request}");
    assert!(!request.contains("foo-docs"), "{request}");
    let answers = side.fake("aur.answers");
    assert_eq!(answers.lines().count(), 2, "{answers}");
    assert!(answers
        .lines()
        .all(|line| line.starts_with(r#"{"t":"confirm","hash":""#)));
}

/// AUR building is an optional package: while either of its entry points
/// is missing (here from the sandbox standing in for `/`), the run ends as
/// `aur_not_installed` before any launch. No password is asked and nothing
/// starts: the stand-in, told to record its launch, records nothing.
#[test]
fn without_aur_building_the_run_starts_nothing_and_says_so() {
    for family in Family::AUR {
        let side = Side::new("aur-e2e-not-installed");
        side.remove_entry(family);
        let (end, seen) = run(
            &side.runner("record-launch", "record-launch"),
            Person::Confirms,
            nothing,
        );
        assert!(
            matches!(end, Err(StoreError::Helper(HelperFailure::AurNotInstalled))),
            "{family:?}: {end:?}"
        );
        assert_eq!(asked(&seen), 0, "{family:?}: {seen:#?}");
        let recorded: Vec<_> = fs::read_dir(side.base().join("fake"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert!(recorded.is_empty(), "{family:?}: {recorded:?}");
    }
}

#[test]
fn a_build_that_failed_or_a_check_stopped_ends_before_the_install() {
    for (mode, end) in [
        (
            "aur-build-failed:fetch_failed",
            StoreError::Helper(HelperFailure::BuildFailed),
        ),
        (
            "aur-build-check:system_outdated",
            StoreError::Helper(HelperFailure::BuildStopped(BuildStop::SystemOutdated)),
        ),
    ] {
        let side = Side::new("aur-e2e-failed");
        let (got, seen) = run(
            &side.runner(mode, "aur-install-ok"),
            Person::Confirms,
            nothing,
        );
        assert_eq!(
            format!("{got:?}"),
            format!("{:?}", Err::<Ended, _>(end)),
            "{mode}"
        );
        assert_eq!(asked(&seen), 1, "{seen:#?}");
        assert!(!seen.contains(&Progress::Cancellable(false)));
    }
}

#[test]
fn a_cancel_at_either_question_cancels_with_nothing_changed() {
    for (person, passwords) in [
        (Person::CancelsAt(0), 1),
        (Person::CancelsAt(1), 2),
        (Person::LeavesAt(0), 1),
        (Person::LeavesAt(1), 2),
    ] {
        let side = Side::new("aur-e2e-cancel");
        let (end, seen) = run(
            &side.runner("aur-build-ok", "aur-install-ok"),
            person,
            nothing,
        );
        assert!(matches!(end, Err(StoreError::Cancelled)), "{end:?}");
        assert_eq!(asked(&seen), passwords, "{seen:#?}");
        assert!(!seen.contains(&Progress::Cancellable(false)));
        assert_eq!(
            side.fake("aur.answers").lines().last(),
            Some(r#"{"t":"cancel"}"#)
        );
    }
}

#[test]
fn a_cancel_during_the_phases_cancels_the_build() {
    let side = Side::new("aur-e2e-phases");
    side.fifo("aur-phases.gate");
    let gate = side.base().join("fake/aur-phases.gate");
    let (end, seen) = run(
        &side.runner("aur-build-ok", "aur-install-ok"),
        Person::Confirms,
        move |progress, cancel| {
            if let Progress::Aur(AurProgress::Phase(phase)) = progress {
                if phase.phase == crate::helper::aur::protocol::AurPhase::Fetching {
                    cancel.cancel();
                    let fifo = gate.clone();
                    std::thread::spawn(move || {
                        let mut writer = fs::OpenOptions::new().write(true).open(&fifo).unwrap();
                        std::io::Write::write_all(&mut writer, b"go\n").unwrap();
                    });
                }
            }
        },
    );
    assert!(matches!(end, Err(StoreError::Cancelled)), "{end:?}");
    assert_eq!(asked(&seen), 1);
    assert!(!seen
        .iter()
        .any(|p| matches!(p, Progress::Aur(AurProgress::Built(_)))));
}

/// A helper that stops while the person reads its plan (its deadline, or
/// its end) ends the run at once, as stopped: no answer is sent, and the
/// person's late confirm finds no question.
#[test]
fn a_helper_that_stops_during_the_question_ends_the_run_at_once() {
    for how in ["timeout", "exit"] {
        let side = Side::new("aur-e2e-stops");
        let started = std::time::Instant::now();
        let (end, seen) = run(
            &side.runner(&format!("aur-build-stops:{how}"), "aur-install-ok"),
            Person::ReadsSlowly,
            nothing,
        );
        assert!(
            matches!(end, Err(StoreError::Helper(HelperFailure::Stopped))),
            "{how}: {end:?}"
        );
        assert!(
            started.elapsed() < SLOW_READER,
            "{how}: waited for the person"
        );
        assert_eq!(questions(&seen), [0], "{how}");
        assert_eq!(side.fake("aur.answers"), "", "{how}: an answer was sent");
    }
}

/// The app's path: queued by `enqueue_aur`, its events read off its
/// stream, its questions answered through `answer_aur`, and an answer to
/// no open question refused.
#[test]
fn the_engine_runs_an_aur_action_and_takes_its_answers() {
    let side = Side::new("aur-e2e-engine");
    let mut engine = Engine::new(Journal::new(StateDir::Refuse));
    let runner = Arc::new(side.runner("aur-build-ok", "aur-install-ok"));
    let intent = Intent::Install(vec!["foo".parse().unwrap()]);
    let (id, effects) = engine.enqueue_aur(intent, job(), runner).unwrap();
    assert!(engine
        .answer_aur(&id, AurAnswer::Confirm(AskId(0)))
        .is_err());
    let mut effects = effects.into_iter();
    let (Some(Effect::Start(started)), None) = (effects.next(), effects.next()) else {
        panic!("one start")
    };
    let mut events = started.events;
    let mut asked = Vec::new();
    while !engine.view().action(&id).unwrap().state().is_final() {
        let event = futures_lite::future::block_on(events.next()).expect("an event");
        let question = match &event {
            JobEvent::Progress(Progress::Aur(
                AurProgress::ConfirmBuild { ask, .. } | AurProgress::ConfirmInstall { ask, .. },
            )) => Some(*ask),
            _ => None,
        };
        engine.on_event(&id, event);
        if let Some(ask) = question {
            asked.push(ask.0);
            engine.answer_aur(&id, AurAnswer::Confirm(ask)).unwrap();
        }
    }
    assert_eq!(asked, [0, 1]);
    assert_eq!(
        *engine.view().action(&id).unwrap().state(),
        ActionState::Done { problems: false }
    );
    assert_eq!(engine.view().refused(), 0);
    assert!(engine
        .answer_aur(&id, AurAnswer::Confirm(AskId(1)))
        .is_err());
}
