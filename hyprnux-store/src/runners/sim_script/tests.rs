//! The simulation through the window's own side of the engine
//! ([`ActionsState`]): fixtures read and refused, every end reached, holds
//! released by a byte on a scratch FIFO or by a cancel. Nothing here starts
//! a process.

use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::sync::mpsc;
use std::time::Duration;

use futures_lite::StreamExt;

use super::*;
use crate::actions::outcome::EndText;
use crate::actions::tests::vlc;
use crate::actions::{ActionsState, Origin, Subject};
use crate::backend::sim::fixtures::name;
use crate::backend::transaction::ChangeAction;
use crate::helper::protocol::RemoveMode;
use crate::i18n::{keys, Key};
use crate::ident::ActionId;
use crate::planner::action::{ActionState, Changed};
use crate::planner::engine::{plan_again, Effect, Events};
use crate::planner::job::Event as JobEvent;
use crate::test_support::{runtime_fixture, Scratch};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sim")
        .join(name)
}

/// A simulation whose holds wait in `scratch`'s runtime folder, never the
/// session's.
fn kit(scratch: &Scratch, name: &str) -> SimKit {
    SimKit::load(&fixture(name), || Ok(runtime_fixture(scratch))).unwrap()
}

/// A loader that must not be reached: a fixture refused before its holds
/// never asks for the runtime folder.
fn no_runtime() -> Result<RuntimeDir, RuntimeDirError> {
    Err(RuntimeDirError::Unset)
}

fn refusal(path: &Path) -> FixtureError {
    match SimKit::load(path, no_runtime) {
        Err(why) => why,
        Ok(kit) => panic!("{} was accepted: {kit:?}", path.display()),
    }
}

/// Every refusal of a fixture: a missing file, a link (even to a good
/// fixture), a FIFO and a folder (never read), past 64 KiB, and a file
/// that is not a scenario. Each is its own error: a refused link or FIFO
/// fails without `O_NOFOLLOW` or the `fstat` check, even where the bytes
/// behind it would parse.
#[test]
fn sim_fixture_refusals() {
    let scratch = Scratch::new("sim-refusals");

    let missing = scratch.path().join("missing.json");
    assert!(matches!(refusal(&missing), FixtureError::Missing(_)));

    let link = scratch.path().join("link.json");
    symlink(fixture("stale.json"), &link).unwrap();
    assert!(matches!(refusal(&link), FixtureError::Link(_)));

    // A FIFO with a writer holding valid JSON: read, it would parse.
    let fifo = scratch.path().join("fifo.json");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &fifo,
        FileType::Fifo,
        Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    let reader = rustix::fs::open(&fifo, OFlags::RDONLY | OFlags::NONBLOCK, Mode::empty()).unwrap();
    let writer = rustix::fs::open(&fifo, OFlags::WRONLY | OFlags::NONBLOCK, Mode::empty()).unwrap();
    rustix::io::write(&writer, br#"{"seed": "empty"}"#).unwrap();
    assert!(matches!(refusal(&fifo), FixtureError::NotRegular(_)));
    drop((reader, writer));

    assert!(matches!(
        refusal(scratch.path()),
        FixtureError::NotRegular(_)
    ));

    // Exactly 64 KiB is read; one byte more is refused.
    let padded = |len: usize| {
        let mut text = br#"{"seed": "empty"}"#.to_vec();
        text.resize(len, b' ');
        text
    };
    let at_bound = scratch.path().join("at-bound.json");
    fs::write(&at_bound, padded(FIXTURE_MAX_BYTES as usize)).unwrap();
    SimKit::load(&at_bound, no_runtime).unwrap();
    let past = scratch.path().join("past.json");
    fs::write(&past, padded(FIXTURE_MAX_BYTES as usize + 1)).unwrap();
    assert!(matches!(refusal(&past), FixtureError::TooLarge(_)));

    let mut invalid = 0;
    for entry in fs::read_dir(fixture("bad")).unwrap() {
        let path = entry.unwrap().path();
        assert!(
            matches!(refusal(&path), FixtureError::Invalid { .. }),
            "{}",
            path.display()
        );
        invalid += 1;
    }
    assert!(invalid >= 16, "{invalid}");

    // A scenario that holds with no runtime folder to wait in refuses too.
    assert!(matches!(
        refusal(&fixture("done.json")),
        FixtureError::Hold(_)
    ));
}

/// Every failure word of the root helper is a `failure:` end, by its own
/// name; any other is refused, never taken as a plain failure.
#[test]
fn every_failure_word_is_an_end() {
    use HelperFailure as F;
    let all = [
        F::Launch,
        F::AuthFailed,
        F::NotAdmin,
        F::VersionMismatch,
        F::Protocol,
        F::Request,
        F::Policy,
        F::LocksUnusable,
        F::Protected,
        F::Busy,
        F::Question,
        F::UnreadableOutput,
        F::KeyNeeded,
        F::KeyringNeeded,
        F::KeyringUpdated,
        F::KeyringUncertain,
        F::KeyringFiles,
        F::Stopped,
        F::UnsafeInstall,
        F::UnsignedSource,
        F::NotInstalled,
        F::AurNotInstalled,
        F::Failed,
        F::BuildFailed,
        F::Incomplete,
        F::Unsettled,
    ];
    // An exhaustive match: a new failure word must be listed above.
    for failure in all {
        match failure {
            F::Launch
            | F::AuthFailed
            | F::NotAdmin
            | F::VersionMismatch
            | F::Protocol
            | F::Request
            | F::Policy
            | F::LocksUnusable
            | F::Protected
            | F::Busy
            | F::Question
            | F::UnreadableOutput
            | F::KeyNeeded
            | F::KeyringNeeded
            | F::KeyringUpdated
            | F::KeyringUncertain
            | F::KeyringFiles
            | F::Stopped
            | F::UnsafeInstall
            | F::UnsignedSource
            | F::NotInstalled
            | F::AurNotInstalled
            | F::Failed
            | F::BuildFailed
            | F::Incomplete
            | F::Unsettled => {}
            // It carries the check that stopped it: no single word names
            // it, so a script cannot end with it (refused below).
            F::BuildStopped(_) => continue,
        }
        let word = serde_json::to_value(failure).unwrap();
        let word = word.as_str().unwrap();
        assert_eq!(
            End::parse(&format!("failure:{word}")),
            Ok(End::Failure(failure))
        );
    }
    for unknown in [
        "failure:",
        "failure:build_stopped",
        "failure:exploded",
        "failure:AuthFailed",
        "failed",
    ] {
        assert!(End::parse(unknown).is_err(), "{unknown}");
    }
}

/// A run of one action, read as the app reads it.
struct Drive {
    actions: ActionsState,
    id: ActionId,
    events: Events,
    fifo: Option<PathBuf>,
    /// The holds this drive released.
    released: Vec<String>,
}

impl Drive {
    /// `intent`, reviewed (planned over the kit's sim), then confirmed.
    fn start(kit: &SimKit, intent: Intent) -> Self {
        let planner = kit.planner();
        let plan = plan_again(&intent, &planner.backend, &CancelToken::new()).unwrap();
        let runner = kit.runner(&intent);
        let origin = match intent {
            Intent::Update(_) => Origin::System,
            _ => Origin::Item(vlc()),
        };
        let subject = Subject {
            origin,
            intent,
            planner,
        };
        let mut actions = ActionsState::default();
        let (id, effects) = actions.enqueue(subject, plan, runner).unwrap();
        let events = effects
            .into_iter()
            .find_map(|effect| match effect {
                Effect::Start(started) => Some(started.events),
                _ => None,
            })
            .expect("the action started");
        Self {
            actions,
            id,
            events,
            fifo: kit.hold_fifo(),
            released: Vec::new(),
        }
    }

    fn state(&self) -> ActionState {
        self.actions.get(&self.id).unwrap().action.state().clone()
    }

    /// Takes one event; `release` says whether a hold it announces is let
    /// go at once. The hold that said so is the one waiting.
    fn pump(&mut self, release: bool) -> Option<String> {
        let event =
            futures_lite::future::block_on(self.events.next()).expect("an event before the end");
        let held = match &event {
            JobEvent::Progress(Progress::Line(line)) => {
                line.strip_prefix(HOLD_LINE).map(String::from)
            }
            _ => None,
        };
        let _ = self.actions.on_event(&self.id, event);
        if let (true, Some(label)) = (release, &held) {
            write_byte(self.fifo.as_ref().expect("a hold FIFO"), RELEASE);
            self.released.push(label.clone());
        }
        held
    }

    fn run_to_end(&mut self) {
        while !self.state().is_final() {
            self.pump(true);
        }
    }

    fn end(&self) -> EndText {
        let shown = self.actions.get(&self.id).unwrap();
        let action = shown.action;
        EndText::of(
            action.state(),
            action.marks(),
            action.intent(),
            shown.display,
        )
        .unwrap()
    }
}

/// A writer of the hold FIFO, which a hold has open.
fn writer(fifo: &Path) -> OwnedFd {
    rustix::fs::open(
        fifo,
        OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap()
}

fn write_byte(fifo: &Path, byte: u8) {
    rustix::io::write(writer(fifo), &[byte]).unwrap();
}

/// The words an action of this intent ends with.
type EndKey = fn(&Intent) -> Key;

fn intents() -> [Intent; 3] {
    [
        Intent::Install(vec![name("sim-new")]),
        Intent::Remove(vec![name("sim-old")], RemoveMode::WithOrphans),
        Intent::Update(UpdateScope::All),
    ]
}

/// Each fixture ends each kind of action with its own words, through the
/// engine's real paths (the plan made again at the head of the queue, the
/// journal's marks, the worker lost). Fails if an end is mapped to another,
/// or if a hold is never reached or never let go.
#[test]
fn sim_every_end_state() {
    let ends: [(&str, EndKey); 11] = [
        ("done.json", |intent| match intent {
            Intent::Install(_) => keys::ACTION_END_INSTALLED,
            Intent::Remove(..) => keys::ACTION_END_REMOVED,
            Intent::Update(_) => keys::ACTION_END_UPDATED,
        }),
        ("done_with_problems.json", |_| keys::ACTION_END_PROBLEMS),
        ("incomplete.json", |_| keys::ACTION_FAILURE_INCOMPLETE),
        ("failure_auth_failed.json", |_| {
            keys::ACTION_FAILURE_AUTH_FAILED
        }),
        ("plan_changed.json", |_| keys::ACTION_PLAN_CHANGED),
        ("stale.json", |_| keys::ACTION_PLAN_CHANGED),
        ("lost_partial.json", |_| keys::ACTION_FAILURE_UNSETTLED),
        ("not_recorded.json", |_| keys::ACTION_END_CANCELLED_NOTHING),
        ("cancelled_partial.json", |_| {
            keys::ACTION_END_CANCELLED_PARTIAL
        }),
        ("password_dismissed.json", |_| {
            keys::ACTION_END_PASSWORD_DISMISSED
        }),
        ("critical.json", |intent| match intent {
            Intent::Install(_) => keys::ACTION_END_INSTALLED,
            Intent::Remove(..) => keys::ACTION_END_REMOVED,
            Intent::Update(_) => keys::ACTION_END_UPDATED,
        }),
    ];
    for (name, expected) in ends {
        for intent in intents() {
            let scratch = Scratch::new("sim-ends");
            let kit = kit(&scratch, name);
            let mut drive = Drive::start(&kit, intent.clone());
            drive.run_to_end();
            let end = drive.end();
            assert_eq!(end.basic, expected(&intent), "{name} {intent:?}");
            match name {
                "done.json" => {
                    assert_eq!(drive.released, ["password", "download"], "{intent:?}");
                }
                "critical.json" => assert_eq!(drive.released, ["finishing"]),
                _ => assert!(drive.released.is_empty(), "{name}"),
            }
            assert_eq!(end.see_new_plan, name == "plan_changed.json", "{name}");
            assert_eq!(end.not_recorded, name == "not_recorded.json", "{name}");
            assert_eq!(
                end.retry,
                name == "failure_auth_failed.json" || name == "password_dismissed.json",
                "{name}"
            );
            if name == "done_with_problems.json" {
                assert_eq!(end.problems.hook_failures, [1]);
                assert_eq!(end.problems.pacnew.len(), 1);
            }
        }
    }
}

/// A plan the sim made is applied to the sim only: a done install shows
/// installed there, and a second install of it plans nothing.
#[test]
fn a_done_run_changes_the_sim_only() {
    let kit = SimKit::load(&fixture("done_with_problems.json"), no_runtime).unwrap();
    let install = Intent::Install(vec![name("sim-new")]);
    let planner = kit.planner();
    let cancel = CancelToken::new();
    let before = plan_again(&install, &planner.backend, &cancel).unwrap();
    assert_eq!(before.changes().len(), 1);
    let mut drive = Drive::start(&kit, install.clone());
    drive.run_to_end();
    assert_eq!(drive.state(), ActionState::Done { problems: true });
    let after = plan_again(&install, &planner.backend, &cancel).unwrap();
    assert!(after.changes().is_empty());
}

/// Cancel wakes a hold before the point of no return: the action ends
/// cancelled with nothing changed, and no byte was needed. Fails when the
/// hold does not wait on the cancel: the watchdog then has to write the
/// byte, and says so.
#[test]
fn a_cancel_wakes_a_hold() {
    let scratch = Scratch::new("sim-cancel");
    let kit = kit(&scratch, "cancel.json");
    let fifo = kit.hold_fifo().unwrap();
    let mut drive = Drive::start(&kit, Intent::Install(vec![name("sim-new")]));
    while drive.pump(false).is_none() {}
    assert!(!drive.state().is_final());

    // A watchdog, so a hold deaf to the cancel fails the test instead of
    // hanging it.
    let (done, wait) = mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || match wait.recv_timeout(Duration::from_secs(10)) {
        Err(mpsc::RecvTimeoutError::Timeout) => {
            write_byte(&fifo, RELEASE);
            true
        }
        _ => false,
    });
    drive.actions.cancel(&drive.id.clone());
    drive.run_to_end();
    let _ = done.send(());
    assert!(!watchdog.join().unwrap(), "the hold ignored the cancel");
    assert_eq!(
        drive.state(),
        ActionState::Cancelled {
            changed: Changed::Nothing
        }
    );
}

/// Past the point of no return a hold no longer listens to Cancel: the
/// press is answered too late and the byte ends the run, done.
#[test]
fn a_critical_hold_waits_for_its_byte() {
    let scratch = Scratch::new("sim-critical");
    let kit = kit(&scratch, "critical.json");
    let mut drive = Drive::start(&kit, Intent::Install(vec![name("sim-new")]));
    while drive.pump(false).is_none() {}
    assert_eq!(drive.state(), ActionState::Running { critical: true });
    drive.actions.cancel(&drive.id.clone());
    write_byte(&kit.hold_fifo().unwrap(), RELEASE);
    drive.run_to_end();
    assert_eq!(drive.state(), ActionState::Done { problems: false });
    assert!(drive.actions.get(&drive.id).unwrap().display.too_late);
}

/// Any byte but `n` refuses the run: a hold is never released by
/// accident.
#[test]
fn another_byte_refuses_the_hold() {
    let scratch = Scratch::new("sim-byte");
    let kit = kit(&scratch, "cancel.json");
    let mut drive = Drive::start(&kit, Intent::Install(vec![name("sim-new")]));
    while drive.pump(false).is_none() {}
    write_byte(&kit.hold_fifo().unwrap(), b'G');
    drive.run_to_end();
    assert_eq!(drive.end().basic, keys::REVIEW_BLOCKED_BASIC);
}

/// A writer still open when the next hold opens the FIFO (a `printf` that
/// closes late) neither releases nor refuses that hold when it closes: the
/// next hold waits for its own byte. Fails if a writer that leaves without
/// a byte ends the hold.
#[test]
fn a_late_writer_never_ends_the_next_hold() {
    let scratch = Scratch::new("sim-late");
    let kit = kit(&scratch, "done.json");
    let fifo = kit.hold_fifo().unwrap();
    let mut drive = Drive::start(&kit, Intent::Install(vec![name("sim-new")]));
    while drive.pump(false).is_none() {}
    let late = writer(&fifo);
    rustix::io::write(&late, &[RELEASE]).unwrap();
    assert_eq!(
        std::iter::from_fn(|| Some(drive.pump(false)))
            .flatten()
            .next()
            .as_deref(),
        Some("download")
    );
    drop(late);
    write_byte(&fifo, RELEASE);
    drive.run_to_end();
    assert_eq!(drive.end().basic, keys::ACTION_END_INSTALLED);
}

/// A `snapshot` seed plans over the catalog shown: an app it offers is
/// planned, an installed one is not offered again, and the overrides come
/// on top.
#[test]
fn a_snapshot_seed_plans_over_the_catalog() {
    let snapshot = crate::ui::test_snapshot("en");
    let kit = SimKit::load(&fixture("snapshot.json"), no_runtime).unwrap();
    let planner = kit.planner();
    let cancel = CancelToken::new();
    // Before the catalog, only the overrides.
    let item = snapshot
        .items
        .iter()
        .find_map(|item| crate::ui::review::install_targets(item, None))
        .expect("an app to install");
    assert!(plan_again(&Intent::Install(item.clone()), &planner.backend, &cancel).is_err());
    kit.seed(Some(&snapshot));
    let plan = plan_again(&Intent::Install(item.clone()), &planner.backend, &cancel).unwrap();
    assert_eq!(plan.changes().len(), item.len());
    let installed = planner.backend.installed().unwrap();
    assert!(installed
        .iter()
        .any(|package| package.name == name("sim-old")));
    assert!(installed.len() > 1, "the catalog's installed packages");
}

/// `remove.json`, as `--qa-sim` with `--qa-open-review` plays it on an
/// installed app: the review's own targets planned over the catalog shown,
/// the removal run with its holds let go, ended « Retiré », and the app
/// gone from the sim. Fails if an installed app's « Retirer » plans
/// anything but removals, or if the run is not a removal's.
#[test]
fn a_removal_plays_end_to_end_over_the_catalog() {
    let scratch = Scratch::new("sim-remove");
    let snapshot = crate::ui::test_snapshot("en");
    let kit = kit(&scratch, "remove.json");
    kit.seed(Some(&snapshot));
    let targets = snapshot
        .items
        .iter()
        .find_map(crate::ui::review::remove_targets)
        .expect("an installed app");
    let intent = Intent::Remove(targets.clone(), RemoveMode::WithOrphans);
    let planner = kit.planner();
    let cancel = CancelToken::new();
    let plan = plan_again(&intent, &planner.backend, &cancel).unwrap();
    assert_eq!(plan.changes().len(), targets.len());
    assert!(plan
        .changes()
        .iter()
        .all(|change| matches!(change.action, ChangeAction::Remove { .. })));
    let mut drive = Drive::start(&kit, intent.clone());
    drive.run_to_end();
    assert_eq!(drive.released, ["password", "removing"]);
    assert_eq!(drive.state(), ActionState::Done { problems: false });
    assert_eq!(drive.end().basic, keys::ACTION_END_REMOVED);
    let installed = planner.backend.installed().unwrap();
    for target in &targets {
        assert!(installed.iter().all(|package| package.name != *target));
    }
    assert!(plan_again(&intent, &planner.backend, &cancel).is_err());
}

/// `update.json`, as `--qa-sim` plays it from the Installed screen's
/// « Mettre à jour le système »: the whole system planned (the one offered update over the catalog),
/// the run past its download, ended « Mis à jour » with the `.pacnew` file
/// it left in the done screen's details, and nothing left to update. Fails
/// if the update plans anything but upgrades, if a clean end drops its
/// `.pacnew` files, or if the run is not an update's.
#[test]
fn an_update_plays_end_to_end_over_the_catalog() {
    let scratch = Scratch::new("sim-update");
    let snapshot = crate::ui::test_snapshot("en");
    let kit = kit(&scratch, "update.json");
    kit.seed(Some(&snapshot));
    let intent = Intent::Update(UpdateScope::All);
    let planner = kit.planner();
    let cancel = CancelToken::new();
    let plan = plan_again(&intent, &planner.backend, &cancel).unwrap();
    assert!(!plan.changes().is_empty());
    assert!(plan
        .changes()
        .iter()
        .all(|change| matches!(change.action, ChangeAction::Upgrade { .. })));
    assert!(plan
        .changes()
        .iter()
        .any(|change| change.name == name("sim-old")));
    let mut drive = Drive::start(&kit, intent.clone());
    drive.run_to_end();
    assert!(drive.released.is_empty());
    assert_eq!(drive.state(), ActionState::Done { problems: false });
    let end = drive.end();
    assert_eq!(end.basic, keys::ACTION_END_UPDATED);
    assert!(end.problems.hook_failures.is_empty());
    assert_eq!(
        end.problems
            .pacnew
            .iter()
            .map(|path| path.as_str())
            .collect::<Vec<_>>(),
        ["/etc/pacman.conf.pacnew"]
    );
    let after = plan_again(&intent, &planner.backend, &cancel);
    assert!(after.map_or(true, |plan| plan.changes().is_empty()));
}

/// The fixtures the benches use parse, and each kind's list ends once.
#[test]
fn the_shipped_fixtures_parse() {
    for entry in fs::read_dir(fixture("")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "json") {
            let script = SimScript::parse(&fs::read(&path).unwrap()).unwrap();
            for intent in intents() {
                let events = script.events(&intent);
                assert!(
                    matches!(events.last(), Some(Event::End(_))),
                    "{}",
                    path.display()
                );
            }
        }
    }
}

/// A FIFO's mode: the hold's is the store's own, 0600.
#[test]
fn the_hold_fifo_is_private() {
    let scratch = Scratch::new("sim-fifo");
    let kit = kit(&scratch, "cancel.json");
    let mode = fs::metadata(kit.hold_fifo().unwrap())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o7777, 0o600);
}

/// The Updates screen's fixtures: the sim offers the system's update, and
/// what it does not offer is foreign, as pacman says of what no repository
/// lists: the community apps of the screen under the simulation. Fails if
/// an offered package counts as foreign or a foreign one is missed.
#[test]
fn the_updates_fixtures_tell_the_system_from_the_community_apps() {
    // Each fixture with a scratch of its own: a holding one makes its FIFO.
    let read = |fixture: &str| -> (Vec<String>, Vec<String>) {
        let scratch = Scratch::new("sim-updates-fixtures");
        let kit = kit(&scratch, fixture);
        let foreign = kit
            .foreign()
            .into_iter()
            .map(|package| format!("{} {}", package.name, package.version))
            .collect();
        let updates = kit
            .planner()
            .backend
            .updater()
            .unwrap()
            .check_updates(&CancelToken::new())
            .unwrap()
            .into_iter()
            .map(|update| update.name.to_string())
            .collect();
        (foreign, updates)
    };
    let (foreign, updates) = read("updates_system.json");
    assert!(foreign.is_empty());
    assert_eq!(updates, ["zqxlib"]);
    let (foreign, updates) = read("updates_queue.json");
    assert_eq!(foreign, ["zqxpaint 1.0-1", "zqxtool 1.0-1"]);
    assert_eq!(updates, ["zqxlib"]);
    let (foreign, updates) = read("updates_community.json");
    assert_eq!(foreign, ["zqxpaint 1.0-1", "zqxtool 1.0-1"]);
    assert!(updates.is_empty());
}
