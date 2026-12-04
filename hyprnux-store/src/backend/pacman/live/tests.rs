//! Tests of the live index: the cell it is published into and the thread
//! that follows pacman's files. Real inotify on a sandbox folder; no timer
//! decides anything: a test waits for an event on the cell (a deadline only
//! fails it).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::backend::pacman::conf::read_repo_order;
use crate::backend::pacman::dbcopy::RuntimeDbCopy;
use crate::backend::pacman::index::{IndexParts, RepoIndexCache, UnpinnedReason};
use crate::backend::transaction::{DbFingerprint, FingerprintInput};
use crate::backend::types::SearchQuery;
use crate::i18n::{keys, I18n};
use crate::test_support::{conf_dump_all, pacman_sandbox, PacmanSandbox, TestPkg};

/// Only a failure ends a wait this long.
const GUARD: Duration = Duration::from_secs(20);

fn pkg(name: &str) -> TestPkg {
    TestPkg::sync(name, "1.0-1", "A public test package")
}

fn sandbox() -> PacmanSandbox {
    pacman_sandbox(
        "live",
        &[("core", &[pkg("alpha")]), ("extra", &[pkg("beta")])],
        &[],
    )
}

/// A build like the backend's, counting its runs.
fn counting_build(sandbox: &PacmanSandbox, runs: &Arc<AtomicUsize>) -> Build {
    let root = sandbox.root.clone();
    let runtime = sandbox.runtime();
    let runs = Arc::clone(runs);
    let mut cache = RepoIndexCache::new();
    let exec = conf_dump_all(&["core", "extra"]);
    Box::new(move || {
        runs.fetch_add(1, Ordering::SeqCst);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).map_err(IndexError::Copy)?;
        let parts = IndexParts::read(
            &root,
            &copy,
            read_repo_order(&exec),
            DbFingerprint::of(&[FingerprintInput::Contents(Vec::new())]),
            &mut cache,
        )?;
        PacmanIndex::build(parts)
    })
}

fn finds(cell: &IndexCell, name: &str) -> bool {
    let index = cell.current().expect("an index was built");
    let query = SearchQuery::new(name).unwrap();
    index
        .search(&query)
        .iter()
        .any(|entry| entry.name.as_str() == name)
}

fn started(sandbox: &PacmanSandbox) -> (Arc<IndexCell>, Arc<AtomicUsize>, IndexWatcher) {
    let cell = Arc::new(IndexCell::new());
    let runs = Arc::new(AtomicUsize::new(0));
    let watcher = IndexWatcher::spawn(
        WatchTargets::of(&sandbox.root),
        Arc::clone(&cell),
        counting_build(sandbox, &runs),
    )
    .unwrap();
    // The first build is the reader's wait, not a timer.
    cell.current_blocking().expect("the first build works");
    (cell, runs, watcher)
}

#[test]
fn a_rebuild_waits_while_pacman_holds_its_lock() {
    assert_eq!(after_drain(false), AfterDrain::Rebuild);
    assert_eq!(after_drain(true), AfterDrain::WaitForUnlock);
}

#[test]
fn only_a_missing_lock_counts_as_absent() {
    let sandbox = sandbox();
    let lock = sandbox.root.pacman_lock();
    assert!(!lock_present(&lock));
    fs::write(&lock, b"").unwrap();
    assert!(lock_present(&lock));
    // A lock that cannot be looked at is a lock: a path through a file.
    assert!(lock_present(&lock.join("inside")));
}

#[test]
fn the_watch_follows_the_files_a_catalog_change_comes_from() {
    let sandbox = sandbox();
    let targets = WatchTargets::of(&sandbox.root);
    assert!(targets.files.contains(&sandbox.root.pacman_conf()));
    assert!(targets.files.contains(&sandbox.root.pacman_lock()));
    assert_eq!(targets.lock, sandbox.root.pacman_lock());
    assert!(targets.folders.contains(&sandbox.root.pacman_sync_dir()));
    assert!(targets.folders.contains(&sandbox.root.pacman_local_dir()));
    assert!(targets.folders.contains(&sandbox.root.pacman_d_dir()));
}

#[test]
fn a_first_build_that_fails_is_the_error_readers_get_until_one_works() {
    let cell = IndexCell::new();
    cell.publish(Err(IndexError::Follow(io::ErrorKind::PermissionDenied)));
    assert!(cell.current().is_none());
    assert!(matches!(
        cell.current_blocking().unwrap_err().as_ref(),
        IndexError::Follow(io::ErrorKind::PermissionDenied)
    ));
    assert_eq!(cell.generation(), 1);
}

#[test]
fn a_failed_rebuild_keeps_the_last_index_marked_stale() {
    let sandbox = sandbox();
    let runs = Arc::new(AtomicUsize::new(0));
    let first = (counting_build(&sandbox, &runs))().unwrap();
    let cell = IndexCell::new();
    cell.publish(Ok(first));
    assert!(!cell.current().unwrap().is_stale());
    cell.publish(Err(IndexError::Follow(io::ErrorKind::Other)));
    let kept = cell.current().expect("the last index is kept");
    assert!(kept.is_stale());
    assert!(finds(&cell, "alpha"));
    // A good rebuild clears the mark.
    cell.publish(Ok((counting_build(&sandbox, &runs))().unwrap()));
    assert!(!cell.current().unwrap().is_stale());
    assert_eq!(cell.generation(), 3);
}

#[test]
fn a_closed_cell_with_no_index_says_it_was_stopped() {
    let cell = IndexCell::new();
    cell.close();
    assert!(matches!(
        cell.current_blocking().unwrap_err().as_ref(),
        IndexError::Stopped
    ));
}

#[test]
fn a_replaced_database_is_rebuilt_without_a_timer() {
    let sandbox = sandbox();
    let (cell, runs, watcher) = started(&sandbox);
    assert!(!finds(&cell, "gamma"));
    let seen = cell.generation();
    sandbox.replace_db("extra", &[pkg("beta"), pkg("gamma")]);
    cell.wait_beyond(seen, GUARD)
        .expect("the change was followed");
    assert!(finds(&cell, "gamma"));
    assert!(runs.load(Ordering::SeqCst) >= 2);
    watcher.stop_and_join();
}

#[test]
fn an_installed_package_is_followed_through_the_local_folder() {
    let sandbox = sandbox();
    let (cell, _runs, watcher) = started(&sandbox);
    let seen = cell.generation();
    sandbox.install(&TestPkg::local("delta", "2.0-1", "Installed", None));
    cell.wait_beyond(seen, GUARD)
        .expect("the install was followed");
    assert!(cell
        .current()
        .unwrap()
        .installed()
        .iter()
        .any(|package| package.name.as_str() == "delta"));
    watcher.stop_and_join();
}

#[test]
fn a_changed_pacman_conf_is_followed() {
    let sandbox = sandbox();
    let (cell, _runs, watcher) = started(&sandbox);
    let seen = cell.generation();
    sandbox.write_conf("[options]\n# changed\n");
    cell.wait_beyond(seen, GUARD)
        .expect("pacman.conf was followed");
    watcher.stop_and_join();
}

#[test]
fn no_rebuild_starts_while_pacman_holds_its_lock() {
    let sandbox = sandbox();
    let (cell, runs, watcher) = started(&sandbox);
    let lock = sandbox.root.pacman_lock();
    fs::write(&lock, b"").unwrap();
    // Taking the lock is itself a change: the loop sees it and puts the
    // rebuild off.
    let deferred = cell.wait_deferred_beyond(cell.deferred(), GUARD);
    assert!(deferred.is_some(), "the lock was noticed");
    let seen = cell.generation();
    let built = runs.load(Ordering::SeqCst);
    sandbox.replace_db("extra", &[pkg("beta"), pkg("gamma")]);
    let before = cell.deferred();
    cell.wait_deferred_beyond(before, GUARD)
        .expect("the change under the lock was put off");
    assert_eq!(cell.generation(), seen);
    assert_eq!(runs.load(Ordering::SeqCst), built);
    // Releasing it is a change too: now the rebuild runs.
    fs::remove_file(&lock).unwrap();
    cell.wait_beyond(seen, GUARD)
        .expect("the rebuild ran once the lock was gone");
    assert!(finds(&cell, "gamma"));
    watcher.stop_and_join();
}

#[test]
fn a_first_build_under_pacmans_lock_is_marked_stale_until_it_is_released() {
    let sandbox = sandbox();
    let lock = sandbox.root.pacman_lock();
    fs::write(&lock, b"").unwrap();
    let cell = Arc::new(IndexCell::new());
    let runs = Arc::new(AtomicUsize::new(0));
    let watcher = IndexWatcher::spawn(
        WatchTargets::of(&sandbox.root),
        Arc::clone(&cell),
        counting_build(&sandbox, &runs),
    )
    .unwrap();
    let first = cell.current_blocking().expect("a first index was built");
    // Read in the middle of a transaction: browsing works, no target is
    // qualified, whatever the fingerprint says.
    assert!(first.is_stale());
    assert!(matches!(
        first.status().stale.as_deref(),
        Some(IndexError::Locked)
    ));
    assert!(finds(&cell, "alpha"));
    let alpha = "alpha".parse().unwrap();
    let (target, why) = first.install_target(&alpha, first.fingerprint()).unwrap();
    assert!(!target.is_pinned());
    assert_eq!(why, Some(UnpinnedReason::StaleIndex));

    // The lock's removal is an event: a clean index follows.
    let seen = cell.generation();
    fs::remove_file(&lock).unwrap();
    cell.wait_beyond(seen, GUARD)
        .expect("the rebuild ran once the lock was gone");
    let clean = cell.current().unwrap();
    assert!(!clean.is_stale());
    let (target, _) = clean.install_target(&alpha, clean.fingerprint()).unwrap();
    assert!(target.is_pinned());
    watcher.stop_and_join();
}

#[test]
fn a_rebuild_can_be_asked_for_and_still_waits_for_the_lock() {
    let sandbox = sandbox();
    let (cell, runs, watcher) = started(&sandbox);
    let built = runs.load(Ordering::SeqCst);
    let seen = cell.generation();
    watcher.rebuild();
    cell.wait_beyond(seen, GUARD).expect("the rebuild ran");
    assert_eq!(runs.load(Ordering::SeqCst), built + 1);

    // Under the lock the request is put off like any change.
    let lock = sandbox.root.pacman_lock();
    fs::write(&lock, b"").unwrap();
    cell.wait_deferred_beyond(cell.deferred(), GUARD)
        .expect("the lock was noticed");
    let seen = cell.generation();
    let before = cell.deferred();
    watcher.rebuild();
    cell.wait_deferred_beyond(before, GUARD)
        .expect("the request was put off");
    assert_eq!(cell.generation(), seen);
    fs::remove_file(&lock).unwrap();
    cell.wait_beyond(seen, GUARD)
        .expect("the rebuild ran once the lock was gone");
    watcher.stop_and_join();
}

#[test]
fn stopping_ends_the_thread_and_closes_the_cell() {
    let sandbox = sandbox();
    let (cell, _runs, watcher) = started(&sandbox);
    watcher.stop_and_join();
    assert!(cell.wait_closed(GUARD));
    // What was built stays readable.
    assert!(finds(&cell, "alpha"));
}

#[test]
fn dropping_the_watcher_asks_the_thread_to_stop() {
    let sandbox = sandbox();
    let (cell, _runs, watcher) = started(&sandbox);
    drop(watcher);
    assert!(cell.wait_closed(GUARD));
}

/// A lock file in the sandbox whose own modification time is `age` ago.
fn aged_lock(sandbox: &PacmanSandbox, age: Duration) -> PathBuf {
    let lock = sandbox.root.pacman_lock();
    fs::write(&lock, b"").unwrap();
    age_lock(&lock, age);
    lock
}

fn age_lock(lock: &Path, age: Duration) {
    fs::File::options()
        .write(true)
        .open(lock)
        .unwrap()
        .set_modified(SystemTime::now() - age)
        .unwrap();
}

#[test]
fn the_lock_is_seen_with_its_own_time_and_no_link_is_followed() {
    let sandbox = sandbox();
    let lock = sandbox.root.pacman_lock();
    assert_eq!(lock_held(&lock), None);

    let old = Duration::from_secs(3 * 3600);
    let target = sandbox.root.pacman_db_dir().join("elsewhere");
    fs::write(&target, b"").unwrap();
    age_lock(&target, old);
    let held = lock_held(&target).expect("a file is a lock");
    assert!(held.looks_orphaned(SystemTime::now()));

    // A link is judged by its own time: the file it points to is old, the
    // link was made now.
    std::os::unix::fs::symlink(&target, &lock).unwrap();
    let held = lock_held(&lock).expect("a link is a lock");
    assert!(!held.looks_orphaned(SystemTime::now()));
    fs::remove_file(&lock).unwrap();

    // A lock that cannot be looked at is a lock of unknown age, never an old
    // one.
    let held = lock_held(&target.join("inside")).expect("doubt is a lock");
    assert_eq!(held.since, None);
    assert!(!held.looks_orphaned(SystemTime::now() + Duration::from_secs(10 * 3600)));
}

#[test]
fn a_lock_looks_left_over_only_after_the_threshold() {
    let now = SystemTime::now();
    let held = |age: Duration| LockHeld {
        path: PathBuf::from("/var/lib/pacman/db.lck"),
        since: Some(now - age),
    };
    let second = Duration::from_secs(1);
    assert!(!held(Duration::ZERO).looks_orphaned(now));
    assert!(!held(ORPHAN_AFTER - second).looks_orphaned(now));
    assert!(held(ORPHAN_AFTER).looks_orphaned(now));
    assert!(held(ORPHAN_AFTER * 48).looks_orphaned(now));
    // Dated in the future: a clock that moved back, not an old lock.
    let future = LockHeld {
        path: PathBuf::from("/var/lib/pacman/db.lck"),
        since: Some(now + ORPHAN_AFTER * 2),
    };
    assert!(!future.looks_orphaned(now));
}

#[test]
fn the_advanced_line_waits_then_names_the_lock_file() {
    let now = SystemTime::now();
    let at = |age: Duration| LockHeld {
        path: PathBuf::from("/var/lib/pacman/db.lck"),
        since: Some(now - age),
    };
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        let waiting = at(Duration::from_secs(60)).text(&i18n, now);
        let left_over = at(ORPHAN_AFTER).text(&i18n, now);
        assert_ne!(waiting, left_over, "{tag}");
        assert!(!waiting.contains("db.lck"), "{tag}: {waiting}");
        assert!(left_over.contains("/var/lib/pacman/db.lck"), "{tag}");
        // Neither offers to remove the file.
        for text in [&waiting, &left_over] {
            assert!(!text.contains("{{"), "{tag}: {text}");
            assert!(!text.to_lowercase().contains("remov"), "{tag}: {text}");
            assert!(!text.to_lowercase().contains("suppr"), "{tag}: {text}");
            assert!(!text.to_lowercase().contains("delete"), "{tag}: {text}");
        }
    }
}

#[test]
fn the_loop_keeps_the_lock_it_saw_while_it_waits_and_forgets_it_when_it_is_gone() {
    let sandbox = sandbox();
    let (cell, _runs, watcher) = started(&sandbox);
    assert_eq!(cell.lock_held(), None);

    let lock = sandbox.root.pacman_lock();
    fs::write(&lock, b"").unwrap();
    cell.wait_deferred_beyond(cell.deferred(), GUARD)
        .expect("the lock was noticed");
    let held = cell.lock_held().expect("the lock the rebuild waits for");
    let i18n = I18n::builtin_for("en");
    assert_eq!(
        held.text(&i18n, SystemTime::now()),
        i18n.t(keys::SOURCES_ADVANCED_LOCK_WAITING)
    );

    // Hours later (the lock's time does not move; only the clock does) the
    // same state says it may be left over. No timer ran in between.
    let later = SystemTime::now() + ORPHAN_AFTER * 2;
    assert_eq!(
        held.text(&i18n, later),
        i18n.t_with(
            keys::SOURCES_ADVANCED_LOCK_LEFT_OVER,
            &[("path", &lock.display().to_string())]
        )
    );

    let seen = cell.generation();
    fs::remove_file(&lock).unwrap();
    cell.wait_beyond(seen, GUARD)
        .expect("the rebuild ran once the lock was gone");
    assert_eq!(cell.lock_held(), None);
    watcher.stop_and_join();
}

#[test]
fn an_old_lock_found_at_the_start_is_known_before_the_first_index_is() {
    let sandbox = sandbox();
    let lock = aged_lock(&sandbox, ORPHAN_AFTER * 2);
    let (cell, _runs, watcher) = started(&sandbox);
    let held = cell.lock_held().expect("the lock was seen");
    assert!(held.looks_orphaned(SystemTime::now()));
    // Nothing is rebuilt and nothing is removed: the lock is still there.
    assert!(lock.exists());
    assert!(cell.current().unwrap().is_stale());
    watcher.stop_and_join();
}

#[test]
fn the_lock_is_looked_at_again_at_every_wake() {
    let sandbox = sandbox();
    let (cell, _runs, watcher) = started(&sandbox);
    let lock = sandbox.root.pacman_lock();
    fs::write(&lock, b"").unwrap();
    cell.wait_deferred_beyond(cell.deferred(), GUARD)
        .expect("the lock was noticed");
    assert!(!cell.lock_held().unwrap().looks_orphaned(SystemTime::now()));

    // Another pacman replaced it long ago, or the clock says so: the next
    // change under the lock reads its time again.
    age_lock(&lock, ORPHAN_AFTER * 2);
    let seen = cell.deferred();
    sandbox.replace_db("extra", &[pkg("beta"), pkg("gamma")]);
    cell.wait_deferred_beyond(seen, GUARD)
        .expect("the change was put off");
    assert!(cell.lock_held().unwrap().looks_orphaned(SystemTime::now()));
    watcher.stop_and_join();
}

/// A build that runs `during` while it reads, as pacman can take or drop its
/// lock under a read.
fn build_with(sandbox: &PacmanSandbox, during: impl Fn() + Send + 'static) -> Build {
    let runs = Arc::new(AtomicUsize::new(0));
    let mut inner = counting_build(sandbox, &runs);
    Box::new(move || {
        during();
        inner()
    })
}

#[test]
fn a_build_reports_the_lock_it_ended_with() {
    let sandbox = sandbox();
    let lock = sandbox.root.pacman_lock();

    // No lock before, during or after: a clean index and no lock.
    let mut build = build_with(&sandbox, || {});
    let (result, held) = build_unlocked(&mut build, &lock);
    assert!(!result.unwrap().is_stale());
    assert_eq!(held, None);

    // The lock appears under the read: stale, and the lock is reported.
    let taken = lock.clone();
    let mut build = build_with(&sandbox, move || fs::write(&taken, b"").unwrap());
    let (result, held) = build_unlocked(&mut build, &lock);
    let index = result.unwrap();
    assert!(matches!(
        index.status().stale.as_deref(),
        Some(IndexError::Locked)
    ));
    assert_eq!(held.expect("the lock is reported").path, lock);

    // It was there before and is gone by the end: stale, and no lock to
    // report (its removal is an event that brings a clean rebuild).
    let dropped = lock.clone();
    let mut build = build_with(&sandbox, move || fs::remove_file(&dropped).unwrap());
    let (result, held) = build_unlocked(&mut build, &lock);
    assert!(result.unwrap().is_stale());
    assert_eq!(held, None);
}

#[test]
fn a_lock_taken_during_a_rebuild_is_published_with_the_stale_index() {
    let sandbox = sandbox();
    let lock = sandbox.root.pacman_lock();
    let cell = IndexCell::new();
    let taken = lock.clone();
    let mut build = build_with(&sandbox, move || fs::write(&taken, b"").unwrap());
    rebuild(&cell, &mut build, &lock);
    // The stale reason and the lock line come from one look: a reader that
    // sees the index marked stale for the lock also sees the lock.
    assert!(cell.current().unwrap().is_stale());
    assert_eq!(cell.lock_held().expect("the lock is known").path, lock);
}
