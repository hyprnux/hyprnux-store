//! The Flathub card's flow (`flathub_flow`): shown once, the answer kept,
//! nothing kept when it is closed, never a password; and the review of a
//! Flatpak app (`flatpak_flow`), which opens for no source the store does
//! not use.
//!
//! Every window here is a bench whose sources are the real detection over a
//! sandbox: a fixture runner that answers only the exact argv it was given,
//! a sandbox system root and a sandbox state folder. Nothing starts a
//! process, reaches Flatpak, the network or the real state folder. The
//! outputs below are written by hand after the shapes Flatpak prints (its
//! JSON for `remotes`, its `repo/config`); the recorded real ones replace
//! them when they are taken on the bench.
//!
//! A task is not run here: the work a message starts runs where it stands
//! (`flathub_flow::off_thread`), so the runs it made and the file it wrote
//! are seen at once, and the reply stays in the task. A test then drops the
//! task (a window closed before the add returned) or feeds the end by hand,
//! as the aur flow's tests feed theirs.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::Path;

use hyprnux_flathub_file::FileRoot;

use super::action_tests::Bench;
use super::flathub_flow::{edition_note, finish, reread, FlathubUi, FlatpakAlert, Stage};
use super::flatpak_catalog::FlatpakRead;
use super::*;
use crate::actions::Subject;
use crate::backend::flatpak::{AddFlathubError, FlathubState, FlatpakBackend, FlatpakReadError};
use crate::backend::sim::fixtures::name;
use crate::backend::transaction::{
    flatpak_everyone_plan_for_tests, flatpak_plan_for_tests, flatpak_removal_plan_for_tests,
    Transaction,
};
use crate::backend::types::{CancelToken, InstallReason};
use crate::catalog::merge::{Entry, PackageEntry};
use crate::catalog::snapshot::{Card, ItemId, ItemSource};
use crate::catalog::{Listing, Offering, PackageKey, Status};
use crate::config::fixture::{Fixture, Lock};
use crate::edition::Edition;
use crate::flatpak_argv::FlatpakArgv;
use crate::ident::{ActionId, FlatpakInstallation, RemoteName, SourceId};
use crate::planner::action::ActionState;
use crate::planner::engine::plan_again;
use crate::planner::job::Event;
use crate::planner::test_runner::{scripted, Script};
use crate::planner::{HelperFailure, StoreError};
use crate::process::{
    Call, CallClass, Exec, ExecError, ExitKind, FixtureAnswer, FixtureExec, Program,
};
use crate::sources::flathub_offer::{self, Answer, OfferRecord};
use crate::sources::Sources;
use crate::state_dir::StateDir;
use crate::test_support::Scratch;
use crate::ui::level::Level;
use crate::ui::review::flatpak::installation_of;
use crate::ui::welcome::{CardVariant, EditionNote, FlathubCard, FlathubMsg};

/// What `flatpak remotes --user --show-disabled --columns=name,title,url,options
/// --json` prints, written by hand.
const REMOTES_NONE: &str = "[]";
const REMOTES_FLATHUB: &str = r#"[{"name":"flathub","title":"Flathub","url":"https://dl.flathub.org/repo/","options":"user"}]"#;
const REMOTES_FLATHUB_OFF: &str = r#"[{"name":"flathub","title":"Flathub","url":"https://dl.flathub.org/repo/","options":"user,disabled"}]"#;
const REMOTES_FLATHUB_RENAMED: &str = r#"[{"name":"flathub-x","title":"Flathub","url":"https://dl.flathub.org/repo/","options":"user"}]"#;
const REMOTES_OTHER_URL: &str = r#"[{"name":"flathub","title":"-","url":"https://mirror.example.org/flathub/","options":"user"}]"#;
const REMOTES_NO_GPG: &str = r#"[{"name":"flathub","title":"Flathub","url":"https://dl.flathub.org/repo/","options":"user,no-gpg-verify"}]"#;

/// The system installation's `repo/config` with Flathub in it, written by
/// hand after the file Flatpak keeps under `/var/lib/flatpak/repo`.
const SYSTEM_FLATHUB: &str = "[core]
repo_version=1
mode=bare-user-only

[remote \"flathub\"]
gpg-verify=true
gpg-verify-summary=true
url=https://dl.flathub.org/repo/
xa.title=Flathub
";

/// A system installation whose remote called `flathub` is not Flathub's
/// (another address): never repaired, never used.
const SYSTEM_FOREIGN_FLATHUB: &str = "[core]
repo_version=1
mode=bare-user-only

[remote \"flathub\"]
gpg-verify=true
gpg-verify-summary=true
url=https://mirror.example.org/flathub/
xa.title=Not Flathub
";

/// The same where the system's remote named `flathub` is at Flathub's
/// address with the signature checks off: never used either.
const SYSTEM_FLATHUB_UNSIGNED: &str = "[core]
repo_version=1
mode=bare-user-only

[remote \"flathub\"]
gpg-verify=false
url=https://dl.flathub.org/repo/
";

/// The same where the system's remote named `flathub` is at Flathub's
/// address, checked, and switched off.
const SYSTEM_FLATHUB_OFF: &str = "[core]
repo_version=1
mode=bare-user-only

[remote \"flathub\"]
gpg-verify=true
url=https://dl.flathub.org/repo/
xa.disable=true
";

/// The person's Flathub and a second remote that is not Flathub, both
/// enabled and checked.
const REMOTES_FLATHUB_AND_NIGHTLY: &str = r#"[{"name":"flathub","title":"Flathub","url":"https://dl.flathub.org/repo/","options":"user"},{"name":"gnome-nightly","title":"-","url":"https://nightly.gnome.org/repo/","options":"user"}]"#;

/// The Flathub file the store ships, a short synthetic key, written by hand.
const FLATHUB_FILE_TEXT: &str = "[Flatpak Repo]
Title=Flathub
Url=https://dl.flathub.org/repo/
Homepage=https://flathub.org/
GPGKey=mQINBFlD2sABEADsiUZUOYBg1UdD+/AAAAAAkQ==
";

/// What a test sets up before the window is built.
#[derive(Default)]
struct Setup {
    /// What `flatpak remotes` prints.
    remotes: &'static str,
    /// What `flatpak list --user --app` prints; nothing installed when empty.
    installed: &'static str,
    /// The system installation's `repo/config`, when it has one.
    system: Option<&'static str>,
    /// The person's `store.json`.
    settings: Option<&'static str>,
    /// The administrator's lock file.
    lock: Option<&'static str>,
    /// No `flatpak` program on the system.
    missing: bool,
    /// What other runs print: each run's exact argv and its output.
    answers: Vec<(FlatpakArgv, String)>,
}

impl Setup {
    /// Flathub nowhere, the program there.
    fn nowhere() -> Self {
        Self {
            remotes: REMOTES_NONE,
            ..Self::default()
        }
    }

    fn with_remotes(remotes: &'static str) -> Self {
        Self {
            remotes,
            ..Self::default()
        }
    }
}

/// A bench over detected sources, and what the test looks at.
struct World {
    bench: Bench,
    exec: Arc<FixtureExec>,
    state: StateDir,
    update: Arc<SourcesUpdate>,
    file_root: FileRoot,
    /// What the window detects Flatpak again with.
    probe: crate::sources::FlatpakProbe,
    _settings: Fixture,
    _scratch: Scratch,
}

fn flathub() -> RemoteName {
    "flathub".parse().unwrap()
}

fn user() -> FlathubState {
    FlathubState::User {
        name: flathub(),
        also_system: false,
    }
}

fn added(result: Result<FlathubState, AddFlathubError>) -> FlathubMsg {
    FlathubMsg::Added(Arc::new(result))
}

/// The whole argv a fixture answers by, program first.
fn key(run: &FlatpakArgv) -> Vec<OsString> {
    run.argv().into_iter().map(OsString::from).collect()
}

fn output(text: &str) -> FixtureAnswer {
    FixtureAnswer::Output {
        status: ExitKind::Code(0),
        stdout: text.as_bytes().to_vec(),
        stderr: Vec::new(),
    }
}

/// Makes the folders from `base` down to `dir` that are not there yet, each
/// 0755, ours: what the reads that trust a folder accept.
fn folder(base: &Path, dir: &Path) {
    let mut here = base.to_owned();
    for part in dir.strip_prefix(base).unwrap().components() {
        here.push(part);
        if !here.exists() {
            fs::create_dir(&here).unwrap();
            fs::set_permissions(&here, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

/// Writes `text` at `path` under `base`, folders 0755 and the file 0644,
/// ours: what the reads that trust a folder accept.
fn put(base: &Path, path: &Path, text: &str) {
    folder(base, path.parent().unwrap());
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
}

fn launch(setup: Setup) -> World {
    launch_on(setup, Bench::new(Runners::Refuse))
}

/// [`launch`], on `bench`: one whose confirm queues, for the card that
/// installs Flatpak.
fn launch_on(setup: Setup, mut bench: Bench) -> World {
    let settings = Fixture::new("flathub-flow");
    let scratch = Scratch::new("flathub-flow");
    let base = settings.root().base().to_owned();
    if let Some(text) = setup.system {
        put(&base, &base.join("var/lib/flatpak/repo/config"), text);
    }
    if let Some(json) = setup.settings {
        settings.write_user(json);
    }
    if let Some(json) = setup.lock {
        settings.write_lock(Lock::Etc, json);
    }
    // The Flathub file the add reads, under a root of its own.
    let files = scratch.path().join("files");
    fs::create_dir(&files).unwrap();
    fs::set_permissions(&files, fs::Permissions::from_mode(0o755)).unwrap();
    let file_root = FileRoot {
        owner: fs::metadata(&files).unwrap().uid(),
        root: files,
    };
    put(&file_root.root, &file_root.file(), FLATHUB_FILE_TEXT);

    let mut exec = FixtureExec::new()
        .answering_query(key(&FlatpakArgv::Remotes), output(setup.remotes))
        .answering_query(
            key(&FlatpakArgv::ListInstalledApps),
            output(setup.installed),
        )
        .answering_query(key(&FlatpakArgv::AddFlathub), output(""))
        .answering_query(
            key(&FlatpakArgv::AddFlathub
                .in_scope(FlatpakInstallation::System)
                .unwrap()),
            output(""),
        )
        .answering_query(
            key(&FlatpakArgv::UpdateAppstream { origin: flathub() }),
            output(""),
        );
    for (run, printed) in &setup.answers {
        exec = exec.answering_query(key(run), output(printed));
    }
    if setup.missing {
        exec = exec.answering(
            Call {
                program: Program::Flatpak,
                args: &[],
                class: CallClass::LocalRead,
                limits: FlatpakArgv::Remotes.limits(),
            },
            FixtureAnswer::Error(ExecError::Missing(Program::Flatpak)),
        );
    }
    let exec = exec.into_shared();

    let system = System::sandboxed(
        settings.root().clone(),
        Exec::Refuse,
        scratch.path().join("run"),
        settings.source(),
    )
    .with_flatpak(
        Exec::Fixture(Arc::clone(&exec)),
        Some(scratch.path().join("data/flatpak")),
    );
    let config = Arc::new(system.config.load());
    let sources = Sources::detect(&system.probe, &config, None);
    let update = Arc::new(SourcesUpdate {
        config,
        config_followed: false,
        sources,
    });
    // The base the state folder lives under: the person's, 0700.
    let base = scratch.path().join("state");
    fs::create_dir(&base).unwrap();
    fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
    let state = StateDir::Sandbox(base);
    attach(&mut bench, &update, &state, &file_root);
    let probe = system.probe.flatpak();
    bench.app.flathub_ui.set_probe(probe.clone());
    World {
        bench,
        exec,
        state,
        update,
        file_root,
        probe,
        _settings: settings,
        _scratch: scratch,
    }
}

/// Puts the detected sources, the state folder and the Flathub file's root
/// in `bench`'s window.
fn attach(bench: &mut Bench, update: &Arc<SourcesUpdate>, state: &StateDir, file_root: &FileRoot) {
    bench.app.sources = SourcesState::Detected(Arc::clone(update));
    bench.app.state_dir = state.clone();
    bench.app.flathub_ui = FlathubUi::sandboxed(file_root.clone());
}

impl World {
    /// A new launch: a new window over the same system and the same state
    /// folder, so what was kept is read again.
    fn relaunch(&self) -> Bench {
        let mut bench = Bench::new(Runners::Refuse);
        attach(&mut bench, &self.update, &self.state, &self.file_root);
        bench.app.flathub_ui.set_probe(self.probe.clone());
        bench
    }

    /// Every run of Flatpak so far, as the fixture saw it.
    fn argvs(&self) -> Vec<Vec<String>> {
        self.exec
            .queries()
            .into_iter()
            .map(|argv| {
                argv.into_iter()
                    .map(|word| word.to_string_lossy().into_owned())
                    .collect()
            })
            .collect()
    }

    fn ran(&self, run: &FlatpakArgv) -> usize {
        let wanted = run.argv();
        self.argvs().iter().filter(|argv| **argv == wanted).count()
    }

    /// The answer kept in the state folder.
    fn answer(&self) -> Option<Answer> {
        flathub_offer::read(&self.state).map(|record| record.answer)
    }

    fn card(&self) -> Option<FlathubCard> {
        self.bench.app.flathub_card()
    }

    /// Sends the card's `msg`; how much work it started.
    fn press(&mut self, msg: FlathubMsg) -> usize {
        self.bench.app.flathub(msg).units()
    }

    fn backend(&self) -> &Arc<FlatpakBackend> {
        self.bench
            .app
            .flatpak_backend()
            .expect("the Flatpak source is present")
    }
}

/// No run of Flatpak but the detection's read of the remotes.
fn only_the_detection_ran(world: &World) -> bool {
    world
        .argvs()
        .iter()
        .all(|argv| *argv == FlatpakArgv::Remotes.argv())
}

/// Flathub nowhere: the card shows, in Basic and in Advanced, and
/// says its edition's note when there is one. The system's only: the card's
/// system variant. Fails on a card that follows the level, drops the note
/// or does not tell the two apart.
#[test]
fn the_card_shows_where_the_person_has_no_flathub_at_either_level() {
    for (system, variant) in [
        (None, CardVariant::Standard),
        (Some(SYSTEM_FLATHUB), CardVariant::SystemOnly),
    ] {
        let mut world = launch(Setup {
            system,
            ..Setup::nowhere()
        });
        for level in [Level::Basic, Level::Advanced] {
            world.bench.app.level = level;
            assert_eq!(
                world.card(),
                Some(FlathubCard {
                    variant,
                    edition_note: None,
                    busy: false,
                    failed: false,
                }),
                "{variant:?} at {level:?}"
            );
        }
        for note in [EditionNote::Pro7, EditionNote::Enterprise30] {
            world.bench.app.flathub_ui.set_edition(Some(note));
            assert_eq!(world.card().unwrap().edition_note, Some(note));
        }
        // Reading the sources ran the remotes' read and nothing else.
        assert!(only_the_detection_ran(&world));
    }
}

/// No card where the person has Flathub already, whatever it is called or
/// whether the system has it too, nor where a remote named `flathub` is not
/// Flathub (another address, or its signatures not checked): that one is
/// neither repaired nor taken for Flathub. Fails on a card for any of them.
#[test]
fn no_card_where_flathub_is_the_persons_or_the_name_is_taken() {
    let cases = [
        ("the person's", Setup::with_remotes(REMOTES_FLATHUB)),
        (
            "the person's and the system's",
            Setup {
                system: Some(SYSTEM_FLATHUB),
                ..Setup::with_remotes(REMOTES_FLATHUB)
            },
        ),
        ("switched off", Setup::with_remotes(REMOTES_FLATHUB_OFF)),
        (
            "under another name",
            Setup::with_remotes(REMOTES_FLATHUB_RENAMED),
        ),
        ("another address", Setup::with_remotes(REMOTES_OTHER_URL)),
        ("signatures off", Setup::with_remotes(REMOTES_NO_GPG)),
    ];
    for (label, setup) in cases {
        let mut world = launch(setup);
        assert_eq!(world.card(), None, "{label}");
        // A button nobody drew adds nothing and keeps nothing.
        for msg in [FlathubMsg::Add, FlathubMsg::NotNow] {
            assert_eq!(world.press(msg), 0, "{label}");
        }
        assert_eq!(world.answer(), None, "{label}");
        assert!(only_the_detection_ran(&world), "{label}");
    }
}

/// A source the person switched off, or the administrator locked off
/// (`sources.flatpak.enabled`), gives no card, no add and no command at
/// all, not even the read of the remotes. Fails on a card or a run there.
#[test]
fn no_card_no_add_and_no_command_where_the_source_is_off_or_locked() {
    let off = r#"{ "sources": { "flatpak": { "enabled": false } } }"#;
    for (label, setup) in [
        (
            "off by the person",
            Setup {
                settings: Some(off),
                ..Setup::nowhere()
            },
        ),
        (
            "locked by the administrator",
            Setup {
                lock: Some(off),
                ..Setup::nowhere()
            },
        ),
    ] {
        let mut world = launch(setup);
        assert!(world.bench.app.flatpak_backend().is_none(), "{label}");
        assert_eq!(world.card(), None, "{label}");
        assert_eq!(world.press(FlathubMsg::Add), 0, "{label}");
        assert_eq!(world.answer(), None, "{label}");
        assert!(world.argvs().is_empty(), "{label}");
    }
}

/// No `flatpak` program: the source is « not installed », like any absent
/// package, and the card offers to turn it on; no
/// error, no command, and a forged « Ajouter Flathub » adds nothing. Fails
/// on a run, or an add, on a system without Flatpak.
#[test]
fn without_the_flatpak_program_the_card_offers_it_and_nothing_runs() {
    let mut world = launch(Setup {
        missing: true,
        ..Setup::nowhere()
    });
    assert!(world.bench.app.flatpak_backend().is_none());
    assert_eq!(
        world.card().map(|card| card.variant),
        Some(CardVariant::NoFlatpak)
    );
    assert_eq!(world.press(FlathubMsg::Add), 0);
    assert_eq!(world.press(FlathubMsg::Added(Arc::new(Ok(user())))), 0);
    assert_eq!(world.answer(), None);
    assert!(world.argvs().is_empty());
}

/// Before any detection answered (and when it could not start) there is no
/// source, so no card. Fails on a card drawn before the system is known.
#[test]
fn no_card_before_the_sources_are_detected() {
    let mut bench = Bench::new(Runners::Refuse);
    assert!(matches!(bench.app.sources, SourcesState::Detecting));
    assert_eq!(bench.app.flathub_card(), None);
    assert_eq!(bench.app.flathub(FlathubMsg::Add).units(), 0);
    bench.app.sources = SourcesState::CannotStart(std::io::ErrorKind::Other);
    assert_eq!(bench.app.flathub_card(), None);
}

/// An answer kept in the state folder keeps the card away at the next
/// launch, whichever it is; none kept, the card shows. Fails on a card
/// that asks again.
#[test]
fn a_kept_answer_hides_the_card_at_the_next_launch() {
    let world = launch(Setup::nowhere());
    assert!(world.relaunch().app.flathub_card().is_some());
    for answer in [Answer::Declined, Answer::Added, Answer::AddedUnverified] {
        flathub_offer::write(&world.state, &OfferRecord { answer, at: 1 }).unwrap();
        assert_eq!(world.relaunch().app.flathub_card(), None, "{answer:?}");
    }
}

/// Escape and the card's cross close the card and keep nothing, run nothing
/// and start no work; the card comes back at the next launch. Fails on an
/// answer written, a run, or a card that stays.
#[test]
fn escape_keeps_nothing_runs_nothing_and_the_card_comes_back() {
    let mut world = launch(Setup::nowhere());
    assert!(world.card().is_some());
    assert_eq!(world.press(FlathubMsg::Dismiss), 0);
    assert_eq!(world.card(), None, "closed for this run");
    assert_eq!(world.answer(), None, "nothing kept");
    assert!(only_the_detection_ran(&world), "no run");
    assert!(
        world.relaunch().app.flathub_card().is_some(),
        "back at the next launch"
    );
}

/// « Ajouter Flathub » runs one `AddFlathub`, as the person
/// (`--user`, never `--system`), whichever card it is; a second press,
/// « Pas maintenant » and Escape while it runs do nothing, and nothing is
/// kept before it returns. Fails on a second add, a system-wide run, or an
/// answer written before the add ended.
#[test]
fn an_add_runs_one_add_for_the_person_and_only_one() {
    for system in [None, Some(SYSTEM_FLATHUB)] {
        let mut world = launch(Setup {
            system,
            ..Setup::nowhere()
        });
        assert_eq!(world.press(FlathubMsg::Add), 1);
        assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 1);
        assert_eq!(world.bench.app.flathub_ui.stage, Stage::Adding);
        let card = world.card().expect("the card stays while it runs");
        assert!(card.busy && !card.failed);

        // Pressed again, declined, closed: the add is not taken back.
        assert_eq!(world.press(FlathubMsg::Add), 0);
        assert_eq!(world.press(FlathubMsg::NotNow), 0);
        assert_eq!(world.press(FlathubMsg::Dismiss), 0);
        assert!(world.card().is_some());
        assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 1);
        assert_eq!(world.answer(), None, "nothing kept before it ends");

        for argv in world.argvs() {
            assert!(argv.iter().any(|word| word == "--user"), "{argv:?}");
            assert!(
                argv.iter()
                    .all(|word| word != "--system" && !word.starts_with("--installation")),
                "{argv:?}"
            );
        }
    }
}

/// The window closed before the add returned (its task dropped with it)
/// keeps nothing: no answer is written by the work itself. What the next
/// launch shows is what the remotes then say, not what was read before the
/// add: the add may have written the remote (no card, and nothing kept), or
/// not (the card asks again). Fails on an answer written before the add
/// came back to the window, or a card that comes back over a Flathub the
/// person has.
#[test]
fn a_window_closed_before_the_add_returned_keeps_nothing() {
    let mut world = launch(Setup::nowhere());
    let task = world.bench.app.flathub(FlathubMsg::Add);
    assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 1);
    // The window and its task go: no end is ever delivered.
    drop(task);
    assert_eq!(world.answer(), None);
    // The next launch, where the add did not write the remote.
    assert!(launch(Setup::nowhere()).card().is_some());
    // The next launch, where it did: Flathub is the person's, no card.
    let written = launch(Setup::with_remotes(REMOTES_FLATHUB));
    assert_eq!(written.card(), None);
    assert_eq!(written.answer(), None);
}

/// The end of the add as Flathub: the answer `added` is kept first, then
/// the remote's AppStream data is fetched (the run that reaches Flathub),
/// off the UI thread, and the card closes. Fails on a missing answer, on no
/// fetch, or on a card that stays.
#[test]
fn an_add_that_reads_back_as_flathub_keeps_added_then_fetches_the_data() {
    // The remote is there in this world, as it is after the add.
    let mut world = launch(Setup::with_remotes(REMOTES_FLATHUB));
    world.bench.app.flathub_ui.stage = Stage::Adding;
    assert_eq!(world.press(added(Ok(user()))), 1);
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Finishing);
    assert_eq!(world.answer(), Some(Answer::Added));
    assert_eq!(
        world.ran(&FlatpakArgv::UpdateAppstream { origin: flathub() }),
        1
    );
    assert!(world.bench.app.flathub_ui.closed);
    assert_eq!(world.card(), None);
    assert_eq!(world.bench.app.flathub_ui.alert(), None);
    // Added, not an add: no `AddFlathub` came of it.
    assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 0);
}

/// The answer is written before the fetch, and a fetch that fails does not
/// take it back: the remote is added. Fails on an answer that waits for
/// the fetch, or one lost with it.
#[test]
fn the_answer_is_kept_before_the_fetch_and_a_failed_fetch_keeps_it() {
    let world = launch(Setup::with_remotes(REMOTES_FLATHUB));
    // A remote the person does not have: the fetch is refused.
    let other = FlathubState::User {
        name: "flathub-other".parse().unwrap(),
        also_system: false,
    };
    let result = finish(&world.state, Some(world.backend().as_ref()), other);
    assert!(result.is_err(), "the fetch of a remote not the person's");
    assert_eq!(world.answer(), Some(Answer::Added));
    // No source (switched off since): the answer, and no run at all.
    assert!(finish(&world.state, None, user()).is_ok());
    assert!(only_the_detection_ran(&world));
}

/// An add that reads back as something that is not Flathub keeps
/// `added_unverified` and says so over the page; the card closes and does
/// not ask again. Fails on `added` kept for it, on no alert, or on a card
/// that stays.
#[test]
fn an_add_that_is_not_flathub_keeps_added_unverified_and_says_so() {
    let mut world = launch(Setup::nowhere());
    world.press(FlathubMsg::Add);
    assert_eq!(world.press(added(Err(AddFlathubError::NotFlathub))), 1);
    assert_eq!(world.answer(), Some(Answer::AddedUnverified));
    assert_eq!(
        world.bench.app.flathub_ui.alert(),
        Some(FlatpakAlert::NotFlathub)
    );
    assert_eq!(world.card(), None);
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Idle);
    assert_eq!(world.relaunch().app.flathub_card(), None);
    // Nothing was fetched from a source that is not Flathub.
    assert_eq!(
        world.ran(&FlatpakArgv::UpdateAppstream { origin: flathub() }),
        0
    );
    world.bench.app.flathub_ui.close_alert();
    assert_eq!(world.bench.app.flathub_ui.alert(), None);
}

/// An end of the add where nothing ran (the file refused, the source off)
/// keeps nothing: the card stays and says it failed, the buttons answer
/// again, and « Ajouter Flathub » tries once more. Fails on an answer for a
/// failure, on a card that goes, on a read of the remotes for a failure
/// that wrote nothing, or on a card stuck waiting.
#[test]
fn a_failed_add_that_ran_nothing_keeps_nothing_and_the_card_stays_for_another_try() {
    let failures = [
        AddFlathubError::File(hyprnux_flathub_file::FileRefusal::Missing),
        AddFlathubError::Off,
    ];
    for failure in failures {
        let label = failure.to_string();
        let mut world = launch(Setup::nowhere());
        world.press(FlathubMsg::Add);
        let reads = world.ran(&FlatpakArgv::Remotes);
        assert_eq!(world.press(added(Err(failure))), 0, "{label}");
        let card = world.card().expect("the card stays");
        assert!(card.failed && !card.busy, "{label}");
        assert_eq!(world.answer(), None, "{label}");
        assert_eq!(world.bench.app.flathub_ui.alert(), None, "{label}");
        assert_eq!(
            world.ran(&FlatpakArgv::Remotes),
            reads,
            "{label}: no second read"
        );
        // Another try is one more add, and the failure is cleared.
        assert_eq!(world.press(FlathubMsg::Add), 1, "{label}");
        assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 2, "{label}");
        assert!(!world.card().unwrap().failed, "{label}");
    }
}

/// A run or a read that failed after the add may have written the remote,
/// so the remotes are read again before the card says anything: the card
/// waits (busy, not failed) while it reads, and the end of the read, where
/// Flathub is not there, is a failure that keeps nothing and lets the person
/// try again. Fails on a failure said at once, on no second read, or on a
/// card stuck waiting.
#[test]
fn a_failed_run_reads_the_remotes_again_and_a_flathub_not_there_is_a_failure() {
    for failure in [FlatpakReadError::Failed, FlatpakReadError::Malformed] {
        let label = format!("{failure:?}");
        let mut world = launch(Setup::nowhere());
        world.press(FlathubMsg::Add);
        let reads = world.ran(&FlatpakArgv::Remotes);
        assert_eq!(
            world.press(added(Err(AddFlathubError::Run(failure)))),
            1,
            "{label}: the second read"
        );
        assert_eq!(world.ran(&FlatpakArgv::Remotes), reads + 1, "{label}");
        assert_eq!(world.bench.app.flathub_ui.stage, Stage::Checking, "{label}");
        let card = world.card().expect("the card stays");
        assert!(
            card.busy && !card.failed,
            "{label}: waiting, nothing said yet"
        );
        assert_eq!(world.answer(), None, "{label}");
        // The read says Flathub is not there: now it is a failure.
        let seen = reread(world.backend()).expect("the read");
        assert_eq!(seen, FlathubState::Nowhere, "{label}");
        assert_eq!(world.press(added(Ok(seen))), 0, "{label}");
        let card = world.card().expect("the card stays");
        assert!(card.failed && !card.busy, "{label}");
        assert_eq!(world.bench.app.flathub_ui.stage, Stage::Idle, "{label}");
        assert_eq!(world.answer(), None, "{label}");
        assert_eq!(world.bench.app.flathub_ui.alert(), None, "{label}");
        assert_eq!(world.press(FlathubMsg::Add), 1, "{label}: another try");
    }
}

/// The run failed but Flathub is there (the add wrote it and only the read
/// after it failed, or the run was cut after writing): the second read
/// finds it and the end is an add that worked: `added` kept, the data
/// fetched, the card closed, and no failure said. Fails on a card that says
/// « not added » over a Flathub the person has.
#[test]
fn a_failed_run_that_did_write_flathub_is_an_add_that_worked() {
    // The remote is there in this world, as it is after the add.
    let mut world = launch(Setup::with_remotes(REMOTES_FLATHUB));
    world.bench.app.flathub_ui.stage = Stage::Adding;
    let reads = world.ran(&FlatpakArgv::Remotes);
    let failure = AddFlathubError::Run(FlatpakReadError::Failed);
    assert_eq!(world.press(added(Err(failure))), 1);
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Checking);
    assert_eq!(world.ran(&FlatpakArgv::Remotes), reads + 1, "read again");
    // What the second read sees, as the work reads it.
    let seen = reread(world.backend()).expect("the read");
    assert!(matches!(seen, FlathubState::User { .. }), "{seen:?}");
    assert_eq!(world.press(added(Ok(seen))), 1);
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Finishing);
    assert_eq!(world.answer(), Some(Answer::Added));
    assert_eq!(
        world.ran(&FlatpakArgv::UpdateAppstream { origin: flathub() }),
        1
    );
    assert!(world.bench.app.flathub_ui.closed);
    assert_eq!(world.card(), None);
    assert!(!world.bench.app.flathub_ui.failed);
    assert_eq!(world.bench.app.flathub_ui.alert(), None);
    // The add was not run again.
    assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 0);
}

/// The second read after a failed run: a remote named `flathub` that is
/// not Flathub is said as such and kept as `added_unverified`, like an add
/// that read back so; any other state, and a read that fails, is a failure
/// that keeps nothing and does not read a third time. Fails on `added` for
/// a source that is not Flathub, or on a loop of reads.
#[test]
fn the_second_read_after_a_failed_run_is_taken_as_it_is() {
    let mut world = launch(Setup::nowhere());
    world.press(FlathubMsg::Add);
    world.press(added(Err(AddFlathubError::Run(FlatpakReadError::Failed))));
    assert_eq!(world.press(added(Ok(FlathubState::Foreign))), 1);
    assert_eq!(world.answer(), Some(Answer::AddedUnverified));
    assert_eq!(
        world.bench.app.flathub_ui.alert(),
        Some(FlatpakAlert::NotFlathub)
    );
    assert_eq!(world.card(), None);

    let others = [
        Ok(FlathubState::Nowhere),
        Ok(FlathubState::SystemOnly { name: flathub() }),
        Ok(FlathubState::UserDisabled {
            name: flathub(),
            also_system: false,
        }),
        Err(AddFlathubError::Run(FlatpakReadError::Failed)),
    ];
    for other in others {
        let label = format!("{other:?}");
        let mut world = launch(Setup::nowhere());
        world.press(FlathubMsg::Add);
        world.press(added(Err(AddFlathubError::Run(FlatpakReadError::Failed))));
        let reads = world.ran(&FlatpakArgv::Remotes);
        assert_eq!(world.press(added(other)), 0, "{label}");
        assert!(world.card().unwrap().failed, "{label}");
        assert_eq!(world.answer(), None, "{label}");
        assert_eq!(world.bench.app.flathub_ui.stage, Stage::Idle, "{label}");
        assert_eq!(
            world.ran(&FlatpakArgv::Remotes),
            reads,
            "{label}: no further read"
        );
    }
}

/// The card's note comes from the edition: Pro and Enterprise say Flathub's
/// apps are not held back; Community and an unknown edition say nothing.
#[test]
fn the_edition_gives_the_note() {
    assert_eq!(edition_note(Some(Edition::Pro)), Some(EditionNote::Pro7));
    assert_eq!(
        edition_note(Some(Edition::Enterprise)),
        Some(EditionNote::Enterprise30)
    );
    assert_eq!(edition_note(Some(Edition::Community)), None);
    assert_eq!(edition_note(None), None);
}

/// An end that is Ok but not Flathub (the contract says `User`) is a
/// failure, and keeps nothing: no `added` without a remote read back as
/// Flathub. Fails on `added` kept for any other state.
#[test]
fn an_ok_that_is_not_flathub_is_a_failure_and_keeps_nothing() {
    let others = [
        FlathubState::Nowhere,
        FlathubState::Foreign,
        FlathubState::SystemOnly { name: flathub() },
        FlathubState::UserDisabled {
            name: flathub(),
            also_system: false,
        },
    ];
    for other in others {
        let mut world = launch(Setup::nowhere());
        world.press(FlathubMsg::Add);
        assert_eq!(world.press(added(Ok(other.clone()))), 0, "{other:?}");
        assert!(world.card().unwrap().failed, "{other:?}");
        assert_eq!(world.answer(), None, "{other:?}");
    }
}

/// An end that no add waits for (no press before it, or the one before
/// already ended) is dropped: a forged or late message keeps nothing, runs
/// nothing and says nothing. Fails on an answer written or a fetch run for
/// it.
#[test]
fn an_end_that_nothing_waits_for_is_dropped() {
    let mut world = launch(Setup::with_remotes(REMOTES_FLATHUB));
    for end in [
        Ok(user()),
        Err(AddFlathubError::NotFlathub),
        Err(AddFlathubError::Off),
    ] {
        assert_eq!(world.press(added(end)), 0);
        assert_eq!(world.answer(), None);
        assert_eq!(world.bench.app.flathub_ui.alert(), None);
    }
    assert!(only_the_detection_ran(&world));
}

/// `--qa-flathub` draws the card as the value says, with no source at all,
/// and runs, adds and keeps nothing: « Pas maintenant » only closes it, and
/// « Ajouter » (« Activer Flatpak » without Flatpak) closes it and says
/// over the page, in plain words, that nothing is added. Debug builds only. Fails on a card that closes without
/// saying so, a line for a card that was not there, or a run or an answer.
#[cfg(debug_assertions)]
#[test]
fn qa_flathub_draws_the_card_and_runs_and_keeps_nothing() {
    use crate::cli::QaFlathub;

    let cases = [
        (QaFlathub::None, Some(CardVariant::Standard)),
        (QaFlathub::System, Some(CardVariant::SystemOnly)),
        (QaFlathub::User, None),
        (QaFlathub::Both, None),
        (QaFlathub::Declined, None),
        (QaFlathub::Foreign, None),
        (QaFlathub::Absent, Some(CardVariant::NoFlatpak)),
    ];
    for (qa, variant) in cases {
        // The card's main button: « Activer Flatpak » without Flatpak.
        let main = variant.map_or(FlathubMsg::Add, crate::ui::welcome::main_msg);
        for (msg, simulated) in [(main, true), (FlathubMsg::NotNow, false)] {
            let scratch = Scratch::new("flathub-qa");
            let base = scratch.path().join("state");
            fs::create_dir(&base).unwrap();
            fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
            let state = StateDir::Sandbox(base);
            let mut bench = Bench::new(Runners::Refuse);
            bench.app.state_dir = state.clone();
            bench.app.flathub_ui = FlathubUi::for_tests().with_qa(Some(qa));
            assert!(matches!(bench.app.sources, SourcesState::Detecting));
            assert_eq!(
                bench.app.flathub_card().map(|card| card.variant),
                variant,
                "{qa:?}"
            );
            assert_eq!(bench.app.flathub(msg).units(), 0, "{qa:?}");
            assert_eq!(flathub_offer::read(&state), None, "{qa:?}");
            assert_eq!(bench.app.flathub_card(), None, "{qa:?}: closed");
            // Only « Ajouter » on a card that showed says nothing is added.
            let said = (variant.is_some() && simulated).then_some(FlatpakAlert::Simulated);
            assert_eq!(bench.app.flathub_ui.alert(), said, "{qa:?}");
        }
    }
}

/// The line over the page after « Ajouter » on the card of `--qa-flathub`
/// says in plain words that nothing is added, in both languages. Debug
/// builds only.
#[cfg(debug_assertions)]
#[test]
fn the_simulated_add_says_that_nothing_is_added() {
    for (tag, said) in [
        ("en", "Simulation: nothing is added."),
        // French typography: the catalog puts a no-break space before ':'.
        ("fr", "Simulation\u{a0}: rien n’est ajouté."),
    ] {
        let i18n = I18n::builtin_for(tag);
        for level in [Level::Basic, Level::Advanced] {
            assert_eq!(
                flatpak_alert_text(&i18n, level, FlatpakAlert::Simulated),
                said,
                "{tag} at {level:?}"
            );
        }
    }
}

/// A review from a source the store does not use opens nothing, makes no
/// planner and starts no work, and says so over the page: a remote named
/// `flathub` that is not Flathub (another address, signatures off), one
/// switched off, one the person does not have, and no Flatpak at all.
/// Fails on a review, or a planner, for any of them.
#[test]
fn a_review_from_a_source_that_cannot_be_used_opens_nothing_and_says_so() {
    let cases = [
        (
            "another address",
            Setup::with_remotes(REMOTES_OTHER_URL),
            "flathub",
        ),
        (
            "signatures off",
            Setup::with_remotes(REMOTES_NO_GPG),
            "flathub",
        ),
        (
            "switched off",
            Setup::with_remotes(REMOTES_FLATHUB_OFF),
            "flathub",
        ),
        ("unknown", Setup::with_remotes(REMOTES_FLATHUB), "nowhere"),
        (
            "no flatpak",
            Setup {
                missing: true,
                ..Setup::nowhere()
            },
            "flathub",
        ),
    ];
    for (label, setup, remote) in cases {
        let mut world = launch(setup);
        let item = world.bench.item();
        let task = world
            .bench
            .app
            .update(Message::Action(ActionMsg::ReviewFlatpak(
                Intent::Install(vec![name("vlc")]),
                Origin::Item(item),
                remote.parse().unwrap(),
                FlatpakInstallation::System,
            )));
        assert_eq!(task.units(), 0, "{label}");
        assert!(!world.bench.app.reviews.is_open(), "{label}");
        assert_eq!(
            world.bench.app.flathub_ui.alert(),
            Some(FlatpakAlert::SourceUnusable),
            "{label}"
        );
        assert!(only_the_detection_ran(&world), "{label}");
    }
}

/// A review from the person's own Flathub opens, plans off the UI thread
/// with that remote's backend and no pacman, and is for what was asked.
/// Fails on a review planned by pacman's planner, or on none.
#[test]
fn a_review_from_the_persons_flathub_is_planned_by_that_remotes_backend() {
    let mut world = launch(Setup::with_remotes(REMOTES_FLATHUB));
    let item = world.bench.item();
    let intent = Intent::Install(vec![name("vlc")]);
    let task = world
        .bench
        .app
        .update(Message::Action(ActionMsg::ReviewFlatpak(
            intent.clone(),
            Origin::Item(item.clone()),
            flathub(),
            FlatpakInstallation::System,
        )));
    assert_eq!(task.units(), 1, "the plan is made off the UI thread");
    let id = world
        .bench
        .app
        .reviews
        .open()
        .expect("the review opens")
        .id();
    assert_eq!(world.bench.app.flathub_ui.alert(), None);

    // Hand it a made plan, as the task would, then take what the confirm
    // would queue.
    let plan = world.bench.plan();
    assert!(world.bench.app.reviews.planned(id, Arc::new(Ok(plan))));
    let (subject, _) = world
        .bench
        .app
        .reviews
        .take_confirmed(id)
        .expect("a plan that changes something");
    assert_eq!(subject.planner.backend.source(), SourceId::Flatpak);
    assert!(subject.planner.pacman.is_none());
    assert_eq!(subject.intent, intent);
    assert_eq!(subject.origin, Origin::Item(item));
}

/// Who an install's review is for, as the window reads it: the
/// settings' « Tout le monde » (the default) or « Seulement moi », and
/// whether the account is an administrator's. An administrator's box makes
/// the review again for the person and back; a standard account's review
/// is the person's, its box greyed; a removal has no box. Fails if a
/// standard account is ever planned for everyone, or the box does nothing.
#[test]
fn an_install_is_for_everyone_only_for_an_administrator_who_leaves_the_box() {
    use crate::ui::review::flatpak::{FlatpakAsk, ForWhom};

    let only_me = r#"{ "sources": { "flatpak": { "scope": "user" } } }"#;
    let cases = [
        ("standard", None, false, ForWhom::Standard),
        ("only me", Some(only_me), true, ForWhom::Me),
        (
            "admin",
            None,
            true,
            ForWhom::Everyone {
                only_me: false,
                adds_flathub: false,
            },
        ),
    ];
    for (label, settings, admin, expected) in cases {
        let mut world = launch(Setup {
            settings,
            system: Some(SYSTEM_FLATHUB),
            ..Setup::with_remotes(REMOTES_FLATHUB)
        });
        world.bench.app.flathub_ui.accounts = crate::admin::tests::accounts(admin);
        let item = world.bench.item();
        let task = world
            .bench
            .app
            .update(Message::Action(ActionMsg::ReviewFlatpak(
                Intent::Install(vec![name("vlc")]),
                Origin::Item(item.clone()),
                flathub(),
                FlatpakInstallation::System,
            )));
        assert_eq!(task.units(), 1, "{label}");
        let open = world.bench.app.reviews.open().expect("the review opens");
        let asked = FlatpakAsk {
            remote: flathub(),
            for_whom: Some(expected),
        };
        assert_eq!(open.flatpak(), Some(&asked), "{label}");
        let id = open.id();

        // The box: only an administrator's review is made again.
        let _ = world
            .bench
            .app
            .update(Message::Action(ActionMsg::FlatpakOnlyMe(id, true)));
        let open = world.bench.app.reviews.open().expect("still open");
        if admin && settings.is_none() {
            assert_ne!(open.id(), id, "made again");
            let mine = Some(ForWhom::Everyone {
                only_me: true,
                adds_flathub: false,
            });
            assert_eq!(open.flatpak().and_then(|ask| ask.for_whom), mine);
            assert_eq!(
                mine.map(ForWhom::installation),
                Some(FlatpakInstallation::User)
            );
            let id = open.id();
            let _ = world
                .bench
                .app
                .update(Message::Action(ActionMsg::FlatpakOnlyMe(id, false)));
            let open = world.bench.app.reviews.open().expect("still open");
            assert_eq!(open.flatpak(), Some(&asked), "for everyone again");
        } else {
            assert_eq!(open.id(), id, "{label}: nothing made again");
            assert_eq!(open.flatpak(), Some(&asked), "{label}");
        }
        assert!(world.bench.app.reviews.open().is_some());

        // A removal is the person's: no box.
        let _ = world
            .bench
            .app
            .update(Message::Action(ActionMsg::ReviewFlatpak(
                Intent::Remove(vec![name("vlc")], RemoveMode::WithOrphans),
                Origin::Item(item),
                flathub(),
                FlatpakInstallation::User,
            )));
        let open = world.bench.app.reviews.open().expect("the review opens");
        assert_eq!(
            open.flatpak().map(|ask| ask.for_whom),
            Some(None),
            "{label}"
        );
    }
}

/// What the review of an install for everyone knows at plan time about
/// Flathub: when the system has no remote named `flathub`, the
/// install adds it for the whole machine, and the review says so; it does
/// not when a usable system Flathub is there, nor for « Seulement pour moi »,
/// nor for a standard account, nor on a system whose `flathub` is not
/// Flathub (the install is then the person's, and the review says it is).
/// Fails while the review does not carry it, or carries it for
/// any of the other cases.
#[test]
fn the_review_of_an_install_for_everyone_knows_when_it_adds_flathub() {
    use crate::backend::flatpak::EveryoneRefused;
    use crate::ui::review::flatpak::ForWhom;

    let only_me = r#"{ "sources": { "flatpak": { "scope": "user" } } }"#;
    let everyone = |only_me, adds_flathub| {
        Some(ForWhom::Everyone {
            only_me,
            adds_flathub,
        })
    };
    let cases = [
        ("no system flathub", None, true, None, everyone(false, true)),
        (
            "system flathub",
            None,
            true,
            Some(SYSTEM_FLATHUB),
            everyone(false, false),
        ),
        (
            "standard account",
            None,
            false,
            None,
            Some(ForWhom::Standard),
        ),
        (
            "settings: only me",
            Some(only_me),
            true,
            None,
            Some(ForWhom::Me),
        ),
        (
            "foreign system flathub",
            None,
            true,
            Some(SYSTEM_FOREIGN_FLATHUB),
            Some(ForWhom::FellBack(EveryoneRefused::Elsewhere)),
        ),
    ];
    for (label, settings, admin, system, expected) in cases {
        let mut world = launch(Setup {
            settings,
            system,
            ..Setup::with_remotes(REMOTES_FLATHUB)
        });
        world.bench.app.flathub_ui.accounts = crate::admin::tests::accounts(admin);
        let item = world.bench.item();
        let _ = world
            .bench
            .app
            .update(Message::Action(ActionMsg::ReviewFlatpak(
                Intent::Install(vec![name("vlc")]),
                Origin::Item(item),
                flathub(),
                FlatpakInstallation::System,
            )));
        let open = world.bench.app.reviews.open().expect("the review opens");
        let for_whom = open.flatpak().and_then(|ask| ask.for_whom);
        assert_eq!(for_whom, expected, "{label}");
        // Nothing was added to ask the question: the review only reads.
        assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 0, "{label}");

        if expected != everyone(false, true) {
            continue;
        }
        // « Seulement pour moi » ticked: the person's own install adds
        // nothing for anyone else; unticked, the review says it again.
        let id = open.id();
        let _ = world
            .bench
            .app
            .update(Message::Action(ActionMsg::FlatpakOnlyMe(id, true)));
        let open = world.bench.app.reviews.open().expect("still open");
        let for_whom = open.flatpak().and_then(|ask| ask.for_whom);
        assert_eq!(for_whom, everyone(true, false), "{label}: box checked");
        let id = open.id();
        let _ = world
            .bench
            .app
            .update(Message::Action(ActionMsg::FlatpakOnlyMe(id, false)));
        let open = world.bench.app.reviews.open().expect("still open");
        let for_whom = open.flatpak().and_then(|ask| ask.for_whom);
        assert_eq!(for_whom, everyone(false, true), "{label}: box unchecked");
        assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 0, "{label}");
    }
}

/// An account that said « Pas maintenant » never
/// reaches Flathub for everyone, not even as an administrator on a system
/// that has it. Its review of an install asked for everyone opens nothing,
/// and nothing runs past the detection: no add, no read of the system's
/// remote, no refresh. Fails if a refusal could ever start a run for
/// everyone.
#[test]
fn an_account_that_said_not_now_never_reaches_flathub_for_everyone() {
    let mut world = launch(Setup {
        system: Some(SYSTEM_FLATHUB),
        ..Setup::nowhere()
    });
    assert_eq!(world.press(FlathubMsg::NotNow), 1);
    assert_eq!(world.answer(), Some(Answer::Declined));
    world.bench.app.flathub_ui.accounts = crate::admin::tests::accounts(true);
    let item = world.bench.item();
    let task = world
        .bench
        .app
        .update(Message::Action(ActionMsg::ReviewFlatpak(
            Intent::Install(vec![name("vlc")]),
            Origin::Item(item),
            flathub(),
            FlatpakInstallation::System,
        )));
    assert_eq!(task.units(), 0);
    assert!(!world.bench.app.reviews.is_open());
    assert!(only_the_detection_ran(&world));
    assert!(world
        .argvs()
        .iter()
        .all(|argv| !argv.iter().any(|word| word == "--system")));
}

/// The two forms of who an install is for, and the one installation each
/// changes: the system's only for an administrator who left the box.
#[test]
fn only_an_unchecked_administrators_review_changes_everyones_apps() {
    use crate::ui::review::flatpak::ForWhom;

    let setting = [FlatpakInstallation::System, FlatpakInstallation::User];
    for setting in setting {
        for admin in [false, true] {
            for only_me in [false, true] {
                let for_whom = ForWhom::of(setting, admin, only_me);
                let everyone = setting == FlatpakInstallation::System && admin && !only_me;
                let expected = if everyone {
                    FlatpakInstallation::System
                } else {
                    FlatpakInstallation::User
                };
                assert_eq!(for_whom.installation(), expected, "{for_whom:?}");
            }
        }
    }
    assert_eq!(
        ForWhom::of(FlatpakInstallation::System, false, false),
        ForWhom::Standard
    );
    assert_eq!(
        ForWhom::of(FlatpakInstallation::User, true, false),
        ForWhom::Me
    );
}

/// An install review asked for everyone, with the window set up as `setup`
/// and an account that is an administrator's or not; `only_me` is the box.
/// Opens the review and returns the window.
fn install_review(setup: Setup, admin: bool, only_me: bool, remote: &str) -> World {
    let mut world = launch(setup);
    world.bench.app.flathub_ui.accounts = crate::admin::tests::accounts(admin);
    let item = world.bench.item();
    let _ = world.bench.app.review_flatpak(
        Intent::Install(vec![name("vlc")]),
        Origin::Item(item),
        remote.parse().unwrap(),
        FlatpakInstallation::System,
        only_me,
    );
    world
}

/// An administrator whose install would be for everyone, and the
/// system has no Flathub the store may use, is told the install is for them
/// only, with the reason the store can tell: the system's `flathub` is at
/// another address, has no signature checks, or is off; or the app does not
/// come from Flathub. The review is the person's (no box, no system run).
/// Fails while the review quietly falls back to `ForWhom::Me`.
#[test]
fn an_install_that_falls_back_to_the_person_says_so_and_why() {
    use crate::backend::flatpak::EveryoneRefused::{Disabled, Elsewhere, NotFlathub, Unsigned};
    use crate::ui::review::flatpak::{FlatpakAsk, ForWhom};

    let cases = [
        (SYSTEM_FOREIGN_FLATHUB, "flathub", Elsewhere),
        (SYSTEM_FLATHUB_UNSIGNED, "flathub", Unsigned),
        (SYSTEM_FLATHUB_OFF, "flathub", Disabled),
        // The system is fine: the app's own source is not Flathub.
        (SYSTEM_FLATHUB, "gnome-nightly", NotFlathub),
    ];
    for (system, remote, why) in cases {
        let setup = Setup {
            system: Some(system),
            ..Setup::with_remotes(REMOTES_FLATHUB_AND_NIGHTLY)
        };
        let mut world = install_review(setup, true, false, remote);
        let open = world.bench.app.reviews.open().expect("the review opens");
        let asked = FlatpakAsk {
            remote: remote.parse().unwrap(),
            for_whom: Some(ForWhom::FellBack(why)),
        };
        assert_eq!(open.flatpak(), Some(&asked), "{why:?}");
        assert_eq!(
            ForWhom::FellBack(why).installation(),
            FlatpakInstallation::User
        );
        // It has no box: pressing it changes nothing.
        let id = open.id();
        let _ = world
            .bench
            .app
            .update(Message::Action(ActionMsg::FlatpakOnlyMe(id, true)));
        let open = world.bench.app.reviews.open().expect("still open");
        assert_eq!(open.id(), id, "{why:?}: not made again");
        assert_eq!(open.flatpak(), Some(&asked), "{why:?}");
        // Nothing of it ran in the system installation.
        assert!(world
            .argvs()
            .iter()
            .all(|argv| !argv.iter().any(|word| word == "--system")));
    }
}

/// The line shows only where the install would have been for
/// everyone and fell back. Not a standard account (it has its own line), not
/// when the person chose « Seulement moi » in the settings or ticked the box,
/// not when the system Flathub is usable, not for a removal. Fails if any of
/// these says the install is for the person only.
#[test]
fn only_a_fallback_from_everyone_says_the_install_is_for_the_person_only() {
    use crate::ui::review::flatpak::{FlatpakAsk, ForWhom};

    let only_me = r#"{ "sources": { "flatpak": { "scope": "user" } } }"#;
    // (label, settings, system, administrator, box, expected).
    let cases = [
        (
            "usable system",
            None,
            SYSTEM_FLATHUB,
            true,
            false,
            ForWhom::Everyone {
                only_me: false,
                adds_flathub: false,
            },
        ),
        (
            "usable system, box ticked",
            None,
            SYSTEM_FLATHUB,
            true,
            true,
            ForWhom::Everyone {
                only_me: true,
                adds_flathub: false,
            },
        ),
        (
            "unusable system, box ticked",
            None,
            SYSTEM_FOREIGN_FLATHUB,
            true,
            true,
            ForWhom::Everyone {
                only_me: true,
                adds_flathub: false,
            },
        ),
        (
            "unusable system, standard account",
            None,
            SYSTEM_FOREIGN_FLATHUB,
            false,
            false,
            ForWhom::Standard,
        ),
        (
            "unusable system, only me in the settings",
            Some(only_me),
            SYSTEM_FLATHUB_OFF,
            true,
            false,
            ForWhom::Me,
        ),
        (
            "unusable system, standard, only me in the settings",
            Some(only_me),
            SYSTEM_FLATHUB_UNSIGNED,
            false,
            false,
            ForWhom::Me,
        ),
    ];
    let i18n = I18n::builtin_for("en");
    for (label, settings, system, admin, ticked, expected) in cases {
        let setup = Setup {
            settings,
            system: Some(system),
            ..Setup::with_remotes(REMOTES_FLATHUB)
        };
        let world = install_review(setup, admin, ticked, "flathub");
        let open = world.bench.app.reviews.open().expect("the review opens");
        let asked = FlatpakAsk {
            remote: flathub(),
            for_whom: Some(expected),
        };
        assert_eq!(open.flatpak(), Some(&asked), "{label}");
        for level in [Level::Basic, Level::Advanced] {
            let said: Vec<String> = expected
                .lines_under_the_box(level, &i18n)
                .into_iter()
                .map(|(text, _)| text)
                .collect();
            // Only the lines of who the install is for: never the fallback's.
            let expected_notes = match expected {
                ForWhom::Standard => vec![i18n.t(keys::REVIEW_FLATPAK_ADMIN_ONLY)],
                ForWhom::Everyone {
                    only_me: false,
                    adds_flathub: false,
                } => vec![i18n.t(keys::REVIEW_FLATPAK_FOR_EVERYONE)],
                _ => Vec::new(),
            };
            assert_eq!(said, expected_notes, "{label} {level:?}");
        }
    }

    // A removal is the person's and says nothing of everyone.
    let setup = Setup {
        system: Some(SYSTEM_FOREIGN_FLATHUB),
        ..Setup::with_remotes(REMOTES_FLATHUB)
    };
    let mut world = launch(setup);
    world.bench.app.flathub_ui.accounts = crate::admin::tests::accounts(true);
    let item = world.bench.item();
    let _ = world
        .bench
        .app
        .update(Message::Action(ActionMsg::ReviewFlatpak(
            Intent::Remove(vec![name("vlc")], RemoveMode::WithOrphans),
            Origin::Item(item),
            flathub(),
            FlatpakInstallation::User,
        )));
    let open = world.bench.app.reviews.open().expect("the review opens");
    assert_eq!(open.flatpak().map(|ask| ask.for_whom), Some(None));
}

/// « Pas maintenant » keeps the refusal and runs nothing: no command at all,
/// whichever card it is. The card closes and the « non » holds at the next
/// launch. Fails on an add for a refusal, or a refusal that is not kept.
#[test]
fn not_now_keeps_the_refusal_and_runs_nothing() {
    for system in [None, Some(SYSTEM_FLATHUB)] {
        let mut world = launch(Setup {
            system,
            ..Setup::nowhere()
        });
        // The write: the one thing it starts.
        assert_eq!(world.press(FlathubMsg::NotNow), 1);
        assert_eq!(world.answer(), Some(Answer::Declined));
        assert_eq!(world.card(), None);
        assert!(only_the_detection_ran(&world), "no add");
        assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 0);
        assert_eq!(world.relaunch().app.flathub_card(), None, "the no holds");
    }
}

/// The end of the fetch tells the catalog once: the remotes are read again
/// (the new one must be seen) with the installed apps, in one task, and a
/// stray end after it does nothing. Fails on no read, on two, or on a stray
/// end that starts one.
#[test]
fn the_end_of_the_fetch_tells_the_catalog_once() {
    let mut world = launch(Setup::with_remotes(REMOTES_FLATHUB));
    world.bench.app.flathub_ui.stage = Stage::Finishing;
    assert_eq!(world.press(added(Ok(user()))), 1);
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Idle);
    assert_eq!(world.ran(&FlatpakArgv::ListInstalledApps), 1);
    // The detection's own read of the remotes, and the one of the read.
    assert_eq!(world.ran(&FlatpakArgv::Remotes), 2);
    // Nothing waits for it any more.
    assert_eq!(world.press(added(Ok(user()))), 0);
    assert_eq!(world.ran(&FlatpakArgv::ListInstalledApps), 1);
    assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 0);
}

/// The backend detected again after the add replaces the one the sources
/// hold, for the read that asked for it only: an older answer is dropped.
/// Fails on the old remotes kept after an add, or on a late answer taken.
#[test]
fn a_backend_detected_again_replaces_the_detected_one_for_the_last_read_only() {
    let mut world = launch(Setup::with_remotes(REMOTES_FLATHUB));
    let detected = world.bench.app.flatpak_detected().cloned().unwrap();
    let _ = world.bench.app.flatpak_catalog_changed();
    let read = world.bench.app.flatpak.reads();
    let fresh = detected.redetect().expect("the world still detects");
    assert!(!Arc::ptr_eq(&fresh, &detected));
    // An answer of an older read changes nothing.
    world
        .bench
        .app
        .flatpak_read_ended(&FlatpakRead::for_tests_fresh(read - 1, Arc::clone(&fresh)));
    assert!(Arc::ptr_eq(world.backend(), &detected));
    // The last one's replaces the detected backend, and the sources still
    // hold the one it replaces.
    world
        .bench
        .app
        .flatpak_read_ended(&FlatpakRead::for_tests_fresh(read, Arc::clone(&fresh)));
    assert!(Arc::ptr_eq(world.backend(), &fresh));
    assert!(Arc::ptr_eq(
        world.bench.app.flatpak_detected().unwrap(),
        &detected
    ));
}

// --- « Réessayer » asks again where the action changed things ---

const FIREFOX_ID: &str = "org.mozilla.firefox";
const FIREFOX_REF: &str = "app/org.mozilla.firefox/x86_64/stable";

/// The installations, by who they are for.
const FOR_ME: FlatpakInstallation = FlatpakInstallation::User;
const FOR_ALL: FlatpakInstallation = FlatpakInstallation::System;

/// A deployed commit: 64 lowercase hexadecimal digits.
const COMMIT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// What `flatpak list --user --app` prints for the person's own Firefox from
/// Flathub, written by hand after the shape Flatpak prints.
const USER_FIREFOX: &str = r#"[{"application_id":"org.mozilla.firefox","arch":"x86_64","branch":"stable","origin":"flathub","version":"132.0.2","active_commit":"a81d03c5e4f9"}]"#;

fn remove_firefox() -> Intent {
    Intent::Remove(vec![name(FIREFOX_ID)], RemoveMode::WithOrphans)
}

fn install_firefox() -> Intent {
    Intent::Install(vec![name(FIREFOX_ID)])
}

fn firefox_in(installation: FlatpakInstallation) -> PackageKey {
    PackageKey::Flatpak {
        installation,
        remote: flathub(),
        flatpak_ref: FIREFOX_REF.parse().unwrap(),
    }
}

/// Firefox held in `installation`, from Flathub.
fn held_in(installation: FlatpakInstallation) -> Offering {
    Offering::new(
        firefox_in(installation),
        Status::Installed {
            version: "132.0.2".into(),
            reason: InstallReason::Explicit,
            offered: Some("132.0.2".into()),
            update: false,
        },
        Listing::default(),
    )
}

/// Firefox on offer to the person, not installed.
fn on_offer() -> Offering {
    Offering::new(
        firefox_in(FOR_ME),
        Status::Available {
            version: "132.0.2".into(),
        },
        Listing::default(),
    )
}

/// The first app of the catalog, held as `offerings` say and under `card`:
/// what the buttons of its page act on. Its id.
fn hold(world: &mut World, offerings: Vec<Offering>, card: Card) -> ItemId {
    let mut snapshot = crate::ui::test_snapshot("en");
    let item = snapshot
        .items
        .iter_mut()
        .find(|item| item.card == Card::Install && !item.kind.is_system())
        .expect("an app to install");
    item.installed = offerings.iter().any(Offering::is_installed);
    item.entry = Entry::Package(PackageEntry {
        offerings,
        kind: item.kind,
        reason: item.reason,
        install_date: None,
        license: None,
        updated_at: None,
    });
    item.sources = vec![ItemSource {
        source: SourceId::Flatpak,
        repos: Vec::new(),
    }];
    item.card = card;
    let id = item.id.clone();
    world.bench.app.catalog = CatalogState::Ready(Arc::new(snapshot));
    id
}

/// Firefox deployed in the system installation of `world`, from Flathub, as
/// an install for everyone leaves it.
fn deploy_system_firefox(world: &World) {
    let base = world._settings.root().base().to_owned();
    let system = base.join("var/lib/flatpak");
    let deployed = system.join("app/org.mozilla.firefox/x86_64/stable");
    folder(&base, &deployed.join(COMMIT));
    symlink(COMMIT, deployed.join("active")).unwrap();
    put(
        &base,
        &system.join("repo/refs/remotes/flathub/app/org.mozilla.firefox/x86_64/stable"),
        &format!("{COMMIT}\n"),
    );
}

/// A window where Firefox is the person's own and the system's too, over a
/// system whose `repo/config` is `system`, for an account that is an
/// administrator's or not. Its runner is a script's: it queues what it is
/// given and runs nothing of Flatpak's. The script lives as long as the
/// window is used.
fn firefox_twice(system: &'static str, admin: bool) -> (World, Script) {
    let mut world = launch(Setup {
        system: Some(system),
        installed: USER_FIREFOX,
        ..Setup::with_remotes(REMOTES_FLATHUB)
    });
    deploy_system_firefox(&world);
    world.bench.app.flathub_ui.accounts = crate::admin::tests::accounts(admin);
    let (runner, script) = scripted(Arc::clone(&world.bench.backend));
    world.bench.app.runners = Runners::Test(runner);
    (world, script)
}

/// An action that was confirmed as `plan`, asked as `intent` on the app of
/// `origin`, and ended with the password refused: the end that offers
/// « Réessayer ». The id of the action.
fn failed(world: &mut World, origin: &ItemId, intent: Intent, plan: Transaction) -> ActionId {
    let subject = Subject {
        origin: Origin::Item(origin.clone()),
        intent,
        planner: world.bench.app.planner.clone().expect("a planner"),
    };
    let review = world
        .bench
        .app
        .reviews
        .start_ready("Firefox".into(), Level::Basic, subject, plan);
    world
        .bench
        .send(Message::Action(ActionMsg::Confirm(review)));
    let id = world
        .bench
        .app
        .actions
        .view()
        .actions()
        .next()
        .map(|action| action.id().clone())
        .expect("the plan is queued");
    world.bench.feed(
        &id,
        Event::Done(Err(StoreError::Helper(HelperFailure::AuthFailed))),
    );
    let shown = world
        .bench
        .app
        .actions
        .get(&id)
        .expect("the action is kept");
    assert!(matches!(shown.action.state(), ActionState::Failed(_)));
    let end = crate::actions::outcome::EndText::of(
        shown.action.state(),
        shown.action.marks(),
        shown.action.intent(),
        shown.display,
    );
    assert!(end.is_some_and(|end| end.retry), "the end offers a retry");
    id
}

/// « Réessayer » pressed on action `id`; how much work it started.
fn retry(world: &mut World, id: &ActionId) -> usize {
    world
        .bench
        .app
        .update(Message::Action(ActionMsg::Retry(id.clone())))
        .units()
}

/// The installation the open review plans in: what its backend makes of the
/// intent now, over what this world holds (the person's Firefox as the
/// fixture lists it, the system's as it is deployed on disk), and where the
/// runs of that plan change things.
fn planned_in(world: &mut World) -> FlatpakInstallation {
    let id = world
        .bench
        .app
        .reviews
        .open()
        .expect("a review is open")
        .id();
    let plan = world.bench.plan();
    assert!(world.bench.app.reviews.planned(id, Arc::new(Ok(plan))));
    let (subject, _) = world
        .bench
        .app
        .reviews
        .take_confirmed(id)
        .expect("a plan that changes something");
    let plan = plan_again(
        &subject.intent,
        &subject.planner.backend,
        &CancelToken::new(),
    )
    .expect("the removal of Firefox is planned");
    installation_of(&plan)
}

/// « Réessayer » on a removal for everyone that failed asks again for
/// everyone, from the system's remote: the review is planned
/// over the system's Firefox, whether or not the person has a copy of their
/// own, and the person's copy is never the one removed. Fails while the
/// retry asks for the person's installation: it plans the person's copy
/// where there is one, and opens nothing where there is none.
#[test]
fn a_removal_for_everyone_that_failed_is_retried_for_everyone() {
    use crate::ui::review::flatpak::FlatpakAsk;

    let cases = [
        (
            "the person has a copy too",
            vec![held_in(FOR_ME), held_in(FOR_ALL)],
        ),
        ("only everyone's", vec![held_in(FOR_ALL)]),
    ];
    for (label, held) in cases {
        let (mut world, _script) = firefox_twice(SYSTEM_FLATHUB, true);
        let item = hold(&mut world, held, Card::Open);
        let plan = flatpak_removal_plan_for_tests(FOR_ALL);
        let id = failed(&mut world, &item, remove_firefox(), plan);
        assert_eq!(retry(&mut world, &id), 1, "{label}: planned off the thread");
        let open = world.bench.app.reviews.open().expect("a review opens");
        let asked = FlatpakAsk {
            remote: flathub(),
            for_whom: None,
        };
        assert_eq!(open.flatpak(), Some(&asked), "{label}");
        assert_eq!(planned_in(&mut world), FOR_ALL, "{label}");
    }
}

/// A removal for the person that failed stays the person's, though the
/// system holds Firefox too: the review plans the person's own
/// copy and never the system's.
#[test]
fn a_removal_for_the_person_that_failed_stays_the_persons() {
    use crate::ui::review::flatpak::FlatpakAsk;

    let (mut world, _script) = firefox_twice(SYSTEM_FLATHUB, true);
    let held = vec![held_in(FOR_ME), held_in(FOR_ALL)];
    let item = hold(&mut world, held, Card::Open);
    let plan = flatpak_removal_plan_for_tests(FOR_ME);
    let id = failed(&mut world, &item, remove_firefox(), plan);
    assert_eq!(retry(&mut world, &id), 1);
    let open = world.bench.app.reviews.open().expect("a review opens");
    let asked = FlatpakAsk {
        remote: flathub(),
        for_whom: None,
    };
    assert_eq!(open.flatpak(), Some(&asked));
    assert_eq!(planned_in(&mut world), FOR_ME);
}

/// An install that failed is still asked for everyone again,
/// whatever installation the failed one changed: the review reads who it is
/// for again, as for a first press. An administrator over a system with
/// Flathub is asked for everyone, the box unchecked.
#[test]
fn an_install_that_failed_is_asked_for_everyone_again() {
    use crate::ui::review::flatpak::{FlatpakAsk, ForWhom};

    let plans = [
        ("it was for everyone", flatpak_everyone_plan_for_tests(None)),
        ("it was the person's", flatpak_plan_for_tests(None, false)),
    ];
    for (label, plan) in plans {
        let (mut world, _script) = firefox_twice(SYSTEM_FLATHUB, true);
        let item = hold(&mut world, vec![on_offer()], Card::Install);
        let id = failed(&mut world, &item, install_firefox(), plan);
        assert_eq!(retry(&mut world, &id), 1, "{label}");
        let open = world.bench.app.reviews.open().expect("a review opens");
        let asked = FlatpakAsk {
            remote: flathub(),
            for_whom: Some(ForWhom::Everyone {
                only_me: false,
                adds_flathub: false,
            }),
        };
        assert_eq!(open.flatpak(), Some(&asked), "{label}");
    }
}

/// A standard account that retries a removal for everyone gets the review
/// of that removal for everyone, as an administrator does: the
/// review of a removal has no box and no line about who it is for, so it
/// does not read the account. What refuses is the runner, which reads the
/// account before any run for everyone and ends the action with its fixed
/// phrase (`a_standard_account_is_refused_before_any_run`, on a removal of
/// the system's too). The person's own copy is never retried instead.
#[test]
fn a_standard_account_is_given_the_removal_for_everyone_and_the_runner_refuses_it() {
    use crate::ui::review::flatpak::FlatpakAsk;

    let (mut world, _script) = firefox_twice(SYSTEM_FLATHUB, false);
    let item = hold(&mut world, vec![held_in(FOR_ALL)], Card::Open);
    let plan = flatpak_removal_plan_for_tests(FOR_ALL);
    let id = failed(&mut world, &item, remove_firefox(), plan);
    assert_eq!(retry(&mut world, &id), 1);
    let open = world.bench.app.reviews.open().expect("a review opens");
    let asked = FlatpakAsk {
        remote: flathub(),
        for_whom: None,
    };
    assert_eq!(open.flatpak(), Some(&asked));
    assert_eq!(planned_in(&mut world), FOR_ALL);
}

/// A removal for everyone that failed opens nothing when the system has no
/// Flathub the store may use (its `flathub` is elsewhere, unsigned or off),
/// and never falls back to the person's copy. Fails while the
/// retry plans the person's Firefox in its place.
#[test]
fn a_removal_for_everyone_is_never_retried_as_the_persons_own() {
    let systems = [
        ("elsewhere", SYSTEM_FOREIGN_FLATHUB),
        ("unsigned", SYSTEM_FLATHUB_UNSIGNED),
        ("off", SYSTEM_FLATHUB_OFF),
    ];
    for (label, system) in systems {
        let (mut world, _script) = firefox_twice(system, true);
        let held = vec![held_in(FOR_ME), held_in(FOR_ALL)];
        let item = hold(&mut world, held, Card::Open);
        let plan = flatpak_removal_plan_for_tests(FOR_ALL);
        let id = failed(&mut world, &item, remove_firefox(), plan);
        let before = world.bench.app.reviews.open().map(|open| open.id());
        assert_eq!(retry(&mut world, &id), 0, "{label}");
        let after = world.bench.app.reviews.open().map(|open| open.id());
        assert_eq!(after, before, "{label}: no review opens");
    }
}

/// The card without Flatpak.
mod enable;

/// The apps installed for everyone on the Updates screen.
mod everyone_updates;

// --- the person's Flatpak apps on the Updates screen ---

const MAPS_REF: &str = "app/org.gnome.Maps/x86_64/stable";
const MAPS_NEW: &str = "89abcdef0123456789abcdef0123456789abcdef0123456789abcdef01234567";

/// `flatpak list --user --app ... --json`: Maps from Flathub, deployed at
/// the old commit, written by hand in the shape Flatpak prints.
const USER_MAPS: &str = r#"[{"application_id":"org.gnome.Maps","arch":"x86_64","branch":"stable","origin":"flathub","version":"47.1","active_commit":"0123456789ab"}]"#;

/// `flatpak info --user --show-metadata` and `remote-info --show-metadata`
/// of Maps, the same before and after: no permission added.
const MAPS_METADATA: &str = "\
[Application]
name=org.gnome.Maps
runtime=org.gnome.Platform/x86_64/47
sdk=org.gnome.Sdk/x86_64/47
command=gnome-maps

[Context]
shared=network;ipc;
sockets=x11;wayland;fallback-x11;
devices=dri;
filesystems=!home;xdg-download;
";

fn maps_ref() -> crate::ident::FlatpakRef {
    MAPS_REF.parse().unwrap()
}

/// The reads Flatpak answers when Maps has an update on Flathub: the list
/// of updates, Flathub's refs, the commit it offers and both metadata.
fn maps_update_answers() -> Vec<(FlatpakArgv, String)> {
    vec![
        (FlatpakArgv::ListUpdates, format!("{MAPS_REF}\tflathub\n")),
        (
            FlatpakArgv::ListRemote { origin: flathub() },
            format!("{MAPS_REF}\n"),
        ),
        (
            FlatpakArgv::RemoteCommit {
                origin: flathub(),
                reference: maps_ref(),
            },
            format!("{MAPS_NEW}\n"),
        ),
        (
            FlatpakArgv::RemoteMetadata {
                origin: flathub(),
                reference: maps_ref(),
                commit: MAPS_NEW.parse().unwrap(),
            },
            MAPS_METADATA.to_string(),
        ),
        (
            FlatpakArgv::InstalledMetadata {
                reference: maps_ref(),
            },
            MAPS_METADATA.to_string(),
        ),
    ]
}

/// (b) « Tout mettre à jour » with the system and a Flatpak app waiting:
/// the screen counts both, the press opens ONE review that lists the
/// system's update and the Flatpak app, whose Confirm waits until both
/// plans are made; nothing is queued before Confirm, and Confirm queues the
/// system's plan and the Flatpak one, each in its own lane. The Flatpak
/// action's steps, handed to Flatpak's runner over a fixture that answers
/// one run, ask it for exactly `systemd-inhibit ... -- flatpak update
/// --user --noninteractive --assumeyes --commit=<the commit read> --
/// <Maps>`: no system
/// installation, no runtime, no root. The runners are a script's and the
/// fixture's: no program starts. Fails while « Tout » leaves the Flatpak
/// app out, or its plan is not queued, or queued as another run.
#[test]
fn update_everything_reviews_and_queues_the_flatpak_apps_beside_the_system() {
    use crate::backend::traits::{UpdateScope, Updater};

    let mut world = launch(Setup {
        installed: USER_MAPS,
        answers: maps_update_answers(),
        ..Setup::with_remotes(REMOTES_FLATHUB)
    });
    let (runner, _script) = scripted(Arc::clone(&world.bench.backend));
    world.bench.app.runners = Runners::Test(runner);

    // The system's list was read: one component waits.
    let system = crate::backend::types::AvailableUpdate {
        name: name("zqxlib"),
        source: SourceId::Pacman,
        from: "1.0-1".into(),
        to: "1.1-1".into(),
        kind: crate::backend::types::PackageKind::Unknown,
        origin: crate::backend::types::Origin::Repo("extra".parse().unwrap()),
    };
    let read = world.bench.app.updates_read;
    world.bench.send(Message::UpdatesRead(
        read,
        Some(Arc::new(updates::Pending {
            system: vec![system],
            ..updates::Pending::default()
        })),
    ));
    // The Flatpak apps' read of the same round, as the window makes it.
    let source = world
        .bench
        .app
        .flatpak_updates_source()
        .expect("Flathub is the person's: a source of updates");
    let listed = updates::model::read_flatpak(source.as_ref(), &CancelToken::new());
    world.bench.send(Message::FlatpakUpdatesRead(read, listed));
    let pending = world.bench.app.updates.pending().expect("read").clone();
    let names: Vec<&str> = pending
        .flatpak_updates()
        .iter()
        .map(|update| update.name.as_str())
        .collect();
    assert_eq!(names, ["org.gnome.Maps"]);
    assert_eq!(pending.badge(), Some(2), "the system and Maps");

    // « Tout mettre à jour »: the review opens, nothing is queued.
    let allowed = updates::Allowed {
        can_update: true,
        aur: crate::ui::page::AurInstall::Off,
        include_apps: true,
    };
    let everything = updates::buttons(&pending, allowed).shown.remove(0);
    assert_eq!(everything.choice, updates::Choice::Everything);
    world.bench.send(everything.press().expect("a press"));
    assert_eq!(world.bench.count(), 0);
    let review = world.bench.app.reviews.open().expect("the review").id();

    // The system's plan comes first: no Confirm while Flatpak's is made.
    let system_plan = world
        .bench
        .backend
        .plan_update(&UpdateScope::All, &CancelToken::new())
        .expect("the sim plans the system's update");
    world.bench.send(Message::Action(ActionMsg::Planned(
        review,
        Arc::new(Ok(system_plan)),
    )));
    let i18n = I18n::builtin_for("fr");
    let open = world.bench.app.reviews.open().unwrap();
    let facts = review::facts::Facts::of(open, &i18n, Ok(()));
    assert_eq!(facts.title, "Tout mettre à jour");
    assert!(!facts.can_confirm, "the Flatpak apps' plan is still made");
    world
        .bench
        .send(Message::Action(ActionMsg::Confirm(review)));
    assert_eq!(world.bench.count(), 0, "no Confirm before both plans");

    // The Flatpak apps' plan, made by the source the press used.
    let flatpak_plan = plan_again(
        &Intent::Update(UpdateScope::All),
        &(Arc::clone(&source) as Arc<dyn Backend>),
        &CancelToken::new(),
    )
    .expect("Maps' update is planned");
    world.bench.send(Message::Action(ActionMsg::PlannedBeside(
        review,
        Arc::new(Ok(flatpak_plan)),
    )));
    let open = world.bench.app.reviews.open().unwrap();
    let facts = review::facts::Facts::of(open, &i18n, Ok(()));
    assert!(facts.can_confirm);
    assert!(
        facts
            .notes
            .contains(&"Apps Flatpak\u{a0}: org.gnome.Maps".to_string()),
        "{:?}",
        facts.notes
    );

    world
        .bench
        .send(Message::Action(ActionMsg::Confirm(review)));
    let actions: Vec<_> = world.bench.app.actions.view().actions().collect();
    assert_eq!(actions.len(), 2, "the system's and the Flatpak apps'");
    let lanes: Vec<Lane> = actions.iter().map(|action| action.lane()).collect();
    assert!(lanes.contains(&Lane::User(SourceId::Flatpak)), "{lanes:?}");
    let flatpak = actions
        .iter()
        .find(|action| action.lane() == Lane::User(SourceId::Flatpak))
        .unwrap();
    let subject = world
        .bench
        .app
        .actions
        .subject(flatpak.id())
        .expect("tracked");
    assert_eq!(subject.origin, Origin::FlatpakUpdates);
    let reviewed = flatpak.reviewed().expect("the plan reviewed").clone();

    // Flatpak's runner over a fixture that answers the update alone.
    let expected = FlatpakArgv::Update {
        reference: maps_ref(),
        commit: MAPS_NEW.parse().unwrap(),
    };
    let runs = FixtureExec::new()
        .answering_query(key(&expected), output(""))
        .into_shared();
    let runner = Runners::Refuse.flatpak_runner(
        Arc::new(Exec::Fixture(Arc::clone(&runs))),
        None,
        None,
        Arc::clone(&subject.planner.backend),
        &subject.intent,
    );
    let context = crate::planner::job::JobContext::with_sink(Arc::new(|_| {}));
    for step in reviewed.steps() {
        runner.run(step, &context).expect("the update ran");
    }
    let asked: Vec<Vec<String>> = runs
        .queries()
        .into_iter()
        .map(|argv| {
            argv.into_iter()
                .map(|word| word.to_string_lossy().into_owned())
                .collect()
        })
        .collect();
    assert_eq!(asked, [expected.argv()]);
    assert_eq!(
        expected.argv(),
        [
            "/usr/bin/systemd-inhibit".to_string(),
            "--what=sleep:shutdown".into(),
            "--mode=block".into(),
            "--who=Hyprnux Store".into(),
            "--why=Updating apps".into(),
            "--".into(),
            "/usr/bin/flatpak".into(),
            "update".into(),
            "--user".into(),
            "--noninteractive".into(),
            "--assumeyes".into(),
            format!("--commit={MAPS_NEW}"),
            "--".into(),
            MAPS_REF.into(),
        ]
    );
}
