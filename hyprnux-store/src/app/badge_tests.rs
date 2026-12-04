//! The desktop badge's file after an update made in the window: only an
//! update that finished arms the rewrite, a catalog and a read that follow
//! it say what waits, and the file then holds the new counts. The runners
//! are scripted ones and the state folder a sandbox: nothing here starts a
//! process or touches the real state.

use futures_lite::StreamExt;

use super::action_tests::Bench;
use super::badge::{Badge, Step};
use super::*;
use crate::backend::traits::{UpdateScope, Updater};
use crate::backend::types::CancelToken;
use crate::planner::engine::Events;
use crate::planner::test_runner::{scripted, Script};
use crate::sources::updates::file::UpdatesFile;
use crate::sources::updates::ready::SortedApps;
use crate::sources::updates::{file, Rewrite};
use crate::state_dir::StateDir;
use crate::ui::updates::Pending;

use ActionState as S;

/// What the last check left in the file: the one update the sim lists
/// (gimp, an app), checked at 200.
fn write_check(dir: &StateDir, pending: &Pending) -> UpdatesFile {
    let list: Vec<_> = pending
        .apps
        .iter()
        .chain(&pending.system)
        .cloned()
        .collect();
    let mut file = UpdatesFile::next(
        None,
        file::Found {
            state: file::CheckState::Ok,
            cause: None,
            copy_as_of: Some(50),
            repos: Vec::new(),
            updates: Some(list),
        },
        100,
        &SortedApps(&pending.apps),
    );
    file.checked_at = 200;
    file.write(&dir.open().unwrap().unwrap()).unwrap();
    file
}

fn read_file(dir: &StateDir) -> UpdatesFile {
    UpdatesFile::read(&dir.open().unwrap().unwrap()).expect("a file the reader accepts")
}

/// The window, its badge writing to a sandbox folder, and the system
/// update's action run by a script, its events read by the test.
struct Run {
    bench: Bench,
    dir: StateDir,
    script: Script,
    id: ActionId,
    events: Events,
    waiting: Pending,
}

impl Run {
    fn start(label: &str) -> (Self, crate::test_support::Scratch) {
        let scratch = crate::test_support::Scratch::new(label);
        let dir = StateDir::Sandbox(scratch.path().join("state"));
        let (mut bench, _unused) = Bench::scripted();
        bench.app.badge = Badge::new(dir.clone());
        let (runner, script) = scripted(Arc::clone(&bench.backend));
        let subject = Subject {
            origin: Origin::System,
            intent: Intent::Update(UpdateScope::All),
            planner: bench.app.planner.clone().unwrap(),
        };
        let plan = bench
            .backend
            .plan_update(&UpdateScope::All, &CancelToken::new())
            .unwrap();
        let waiting = Pending {
            apps: bench.backend.check_updates(&CancelToken::new()).unwrap(),
            ..Pending::default()
        };
        let (id, effects) = bench
            .app
            .actions
            .enqueue(subject, plan, runner)
            .expect("queued");
        let events = effects
            .into_iter()
            .find_map(|effect| match effect {
                Effect::Start(started) => Some(started.events),
                _ => None,
            })
            .expect("it started");
        let run = Self {
            bench,
            dir,
            script,
            id,
            events,
            waiting,
        };
        (run, scratch)
    }

    fn state(&self) -> ActionState {
        self.bench
            .app
            .actions
            .get(&self.id)
            .unwrap()
            .action
            .state()
            .clone()
    }

    /// The next event of the action, handed to the window.
    fn pump(&mut self) {
        let event = futures_lite::future::block_on(self.events.next()).expect("an event");
        let id = self.id.clone();
        self.bench.feed(&id, event);
    }

    fn pump_until(&mut self, wanted: ActionState) {
        while self.state() != wanted {
            self.pump();
        }
    }

    fn pump_to_end(&mut self) {
        while !self.state().is_final() {
            self.pump();
        }
    }

    fn running(&mut self) {
        self.script.ask_password();
        self.pump_until(S::WaitingForPassword);
        self.script.give_password();
        self.pump_until(S::Running { critical: false });
    }

    fn step(&self) -> Step {
        self.bench.app.badge.step()
    }
}

/// An update that ends well, then the catalog that follows it and the read
/// it asks for, make the file say what waits now: nothing, with zero counts,
/// and the check's other fields as they were. The file is read back by the
/// reader. Fails if the window never rewrites the file.
#[test]
fn a_finished_update_rewrites_the_file_with_the_new_counts() {
    let (mut run, _scratch) = Run::start("badge-finished");
    let before = write_check(&run.dir, &run.waiting);
    assert_eq!((before.ready.apps, before.ready.system), (1, 0));
    assert_eq!(run.step(), Step::Idle);

    run.running();
    run.script.cross_pnr();
    run.pump_until(S::Running { critical: true });
    // Still running: nothing is armed.
    assert_eq!(run.step(), Step::Idle);
    run.script.finish();
    run.pump_to_end();
    assert_eq!(run.state(), S::Done { problems: false });
    assert_eq!(run.step(), Step::AwaitCatalog);
    // The file is not touched before what waits is known.
    assert_eq!(read_file(&run.dir), before);

    run.bench.app.badge.catalog_built(7);
    assert_eq!(run.step(), Step::AwaitRead(7));
    let write = run
        .bench
        .app
        .badge
        .read_answered(7, Some(&Arc::new(Pending::default())))
        .expect("the read it waited for is a write");
    assert_eq!(run.step(), Step::Idle);
    assert_eq!(write.run().unwrap(), Rewrite::Written);

    let after = read_file(&run.dir);
    assert_eq!((after.ready.apps, after.ready.system), (0, 0));
    assert!(after.updates.is_empty());
    assert_eq!(after.checked_at, 200);
    assert_eq!(after.copy_as_of, Some(50));
    assert_eq!(after.state, before.state);
}

/// An update that fails arms nothing: the catalog and the read that follow
/// write nothing, and the file stays byte for byte as the check left it.
#[test]
fn a_failed_update_leaves_the_file_alone() {
    let (mut run, _scratch) = Run::start("badge-failed");
    let before = write_check(&run.dir, &run.waiting);
    let bytes = std::fs::read(run.dir.open().unwrap().unwrap().path().join(file::NAME)).unwrap();

    run.running();
    run.script.fail();
    run.pump_to_end();
    assert!(matches!(run.state(), S::Failed(_)), "{:?}", run.state());
    assert_eq!(run.step(), Step::Idle);

    run.bench.app.badge.catalog_built(1);
    assert_eq!(run.step(), Step::Idle);
    let answer = Arc::new(Pending::default());
    assert!(run
        .bench
        .app
        .badge
        .read_answered(1, Some(&answer))
        .is_none());
    assert_eq!(read_file(&run.dir), before);
    let now = std::fs::read(run.dir.open().unwrap().unwrap().path().join(file::NAME)).unwrap();
    assert_eq!(now, bytes);
}

/// An update the person cancelled (the password dialog closed) arms nothing
/// either.
#[test]
fn a_cancelled_update_leaves_the_file_alone() {
    let (mut run, _scratch) = Run::start("badge-cancelled");
    let before = write_check(&run.dir, &run.waiting);

    run.script.ask_password();
    run.pump_until(S::WaitingForPassword);
    run.script.dismiss();
    run.pump_to_end();
    assert!(
        matches!(run.state(), S::Cancelled { .. }),
        "{:?}",
        run.state()
    );
    assert_eq!(run.step(), Step::Idle);

    run.bench.app.badge.catalog_built(1);
    assert!(run
        .bench
        .app
        .badge
        .read_answered(1, Some(&Arc::new(Pending::default())))
        .is_none());
    assert_eq!(read_file(&run.dir), before);
}

/// A community app still waiting stays in the file after an update made
/// in the window, counted among the apps. Fails if the rewrite keeps only
/// the source's own lists.
#[test]
fn the_badge_rewrite_keeps_the_community_lines() {
    use crate::sources::updates::community::CommunityLine;
    let scratch = crate::test_support::Scratch::new("badge-community");
    let dir = StateDir::Sandbox(scratch.path().join("state"));
    write_check(&dir, &Pending::default());
    let update = crate::backend::types::AvailableUpdate {
        name: "zqxpaint".parse().unwrap(),
        source: crate::ident::SourceId::Aur,
        from: "1.0-1".into(),
        to: "1.2-1".into(),
        kind: crate::backend::types::PackageKind::Unknown,
        origin: crate::backend::types::Origin::Local,
    };
    let waiting = Pending {
        community: vec![CommunityLine {
            update,
            provenance: crate::sources::updates::community::Provenance::of_store(true),
            local_base: None,
            install_date: None,
        }],
        ..Pending::default()
    };
    let mut badge = Badge::new(dir.clone());
    badge.arm();
    badge.catalog_built(1);
    let write = badge
        .read_answered(1, Some(&Arc::new(waiting)))
        .expect("the read it waited for is a write");
    assert_eq!(write.run().unwrap(), Rewrite::Written);
    let after = read_file(&dir);
    assert_eq!((after.ready.apps, after.ready.system), (1, 0));
    assert_eq!(after.updates.len(), 1);
}

/// An install that finished is no reason to touch the update counts: only
/// an update arms the rewrite.
#[test]
fn a_finished_install_arms_nothing() {
    let mut badge = Badge::new(StateDir::Refuse);
    badge.action_ended(
        &Intent::Install(vec!["vlc".parse().unwrap()]),
        &S::Done { problems: false },
    );
    assert_eq!(badge.step(), Step::Idle);
    badge.action_ended(
        &Intent::Update(UpdateScope::All),
        &S::Done { problems: true },
    );
    assert_eq!(badge.step(), Step::AwaitCatalog);
}

/// Only the read the newest catalog asked for writes; an older answer, and
/// an answer of "cannot say", do not, and the second waits for the next
/// catalog.
#[test]
fn only_the_awaited_read_writes() {
    let mut badge = Badge::new(StateDir::Refuse);
    let answer = Arc::new(Pending::default());
    // Nothing armed: a catalog and a read change nothing.
    badge.catalog_built(1);
    assert!(badge.read_answered(1, Some(&answer)).is_none());
    assert_eq!(badge.step(), Step::Idle);

    badge.action_ended(
        &Intent::Update(UpdateScope::All),
        &S::Done { problems: false },
    );
    badge.catalog_built(1);
    // A newer catalog replaces the read waited for.
    badge.catalog_built(2);
    assert!(badge.read_answered(1, Some(&answer)).is_none());
    assert_eq!(badge.step(), Step::AwaitRead(2));
    // The source could not say: wait for the next catalog.
    assert!(badge.read_answered(2, None).is_none());
    assert_eq!(badge.step(), Step::AwaitCatalog);
    badge.catalog_built(3);
    assert!(badge.read_answered(3, Some(&answer)).is_some());
    assert_eq!(badge.step(), Step::Idle);
}

/// The message path: a read answered while the rewrite waits for it takes
/// the rewrite out of the badge (its thread then writes), and a stale
/// answer neither arms nor writes. The badge writes to the refusing seam, so
/// the thread it starts writes nothing.
#[test]
fn the_window_takes_the_awaited_read_and_ignores_a_stale_one() {
    let (mut bench, _script) = Bench::scripted();
    bench.app.badge = Badge::new(StateDir::Refuse);
    bench.app.badge.action_ended(
        &Intent::Update(UpdateScope::All),
        &S::Done { problems: false },
    );
    bench.app.updates_read = 5;
    bench.app.badge.catalog_built(5);

    let stale = Arc::new(Pending::default());
    bench.send(Message::UpdatesRead(4, Some(stale)));
    assert_eq!(bench.app.badge.step(), Step::AwaitRead(5));

    bench.send(Message::UpdatesRead(5, Some(Arc::new(Pending::default()))));
    assert_eq!(bench.app.badge.step(), Step::Idle);
    assert!(bench.app.updates.pending().is_some_and(Pending::is_empty));
}
