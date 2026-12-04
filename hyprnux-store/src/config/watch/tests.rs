//! The watcher on a sandbox folder, with real inotify. No timer decides
//! anything: a test waits for the cell to show the change (a deadline only
//! fails it).

use std::time::Duration;

use super::*;
use crate::config::fixture::{Fixture, Lock};
use crate::config::{StoreConfig, KEYS};

/// Only a failure ends a wait this long.
const GUARD: Duration = Duration::from_secs(20);

fn started(fixture: &Fixture) -> (Arc<ConfigCell>, ConfigWatcher) {
    let watcher = ConfigWatcher::spawn(fixture.source()).unwrap();
    (watcher.cell(), watcher)
}

#[test]
fn the_first_read_is_there_before_any_change() {
    let fixture = Fixture::new("watch-first");
    fixture.write_user(r#"{ "updates": { "notify": false } }"#);
    let (cell, _watcher) = started(&fixture);
    assert!(!cell.current().config.updates.notify);
    assert_eq!(cell.generation(), 0);
    assert!(cell.is_following());
}

#[test]
fn a_change_of_store_json_is_read_and_published() {
    let fixture = Fixture::new("watch-user");
    let (cell, _watcher) = started(&fixture);
    assert_eq!(cell.current().config, StoreConfig::default());

    // The person's folders do not exist yet: the watch moves down as they
    // appear.
    fixture.write_user(r#"{ "sources": { "aur": { "enabled": true } } }"#);
    let now = cell
        .wait_for(GUARD, |c| c.config.sources.aur.enabled)
        .expect("the new store.json is published");
    assert_eq!(now.locks, LockState::Free);

    fixture.write_user(r#"{ "sources": { "aur": { "enabled": false } } }"#);
    cell.wait_for(GUARD, |c| !c.config.sources.aur.enabled)
        .expect("the next write is published too");
}

#[test]
fn a_lock_file_that_appears_is_applied_to_the_users_values() {
    let fixture = Fixture::new("watch-lock-appears");
    fixture.write_user(r#"{ "sources": { "aur": { "enabled": true } } }"#);
    let (cell, _watcher) = started(&fixture);
    assert!(cell.current().config.sources.aur.enabled);

    // `/etc/hyprnux` does not exist when the watch is armed.
    fixture.write_lock(
        Lock::Etc,
        r#"{ "sources": { "aur": { "enabled": false } } }"#,
    );
    let now = cell
        .wait_for(GUARD, |c| c.locked_by("sources.aur.enabled").is_some())
        .expect("the lock is published");
    assert!(!now.config.sources.aur.enabled);
    assert_eq!(
        now.locked_by("sources.aur.enabled"),
        Some(fixture.lock_path(Lock::Etc).as_path())
    );
}

#[test]
fn a_lock_file_that_goes_hands_the_value_back() {
    let fixture = Fixture::new("watch-lock-goes");
    fixture.write_user(r#"{ "sources": { "aur": { "enabled": true } } }"#);
    fixture.write_lock(
        Lock::UsrLib,
        r#"{ "sources": { "aur": { "enabled": false } } }"#,
    );
    let (cell, _watcher) = started(&fixture);
    assert!(!cell.current().config.sources.aur.enabled);

    fixture.remove_lock(Lock::UsrLib);
    let now = cell
        .wait_for(GUARD, |c| c.config.sources.aur.enabled)
        .expect("the removal is published");
    assert_eq!(now.locks, LockState::Free);
}

#[test]
fn a_lock_file_turning_unusable_locks_everything_to_the_defaults() {
    let fixture = Fixture::new("watch-lock-breaks");
    fixture.write_user(r#"{ "updates": { "notify": false } }"#);
    fixture.write_lock(Lock::Etc, r#"{ "images": { "remote": "off" } }"#);
    let (cell, _watcher) = started(&fixture);
    assert!(!cell.current().config.updates.notify);

    fixture.write_lock(Lock::Etc, "{ not json");
    let now = cell
        .wait_for(GUARD, |c| matches!(c.locks, LockState::Unusable(_)))
        .expect("the broken file is published");
    assert_eq!(now.config, StoreConfig::default());
    let etc = fixture.lock_path(Lock::Etc);
    assert!(KEYS
        .iter()
        .all(|(key, _)| now.locked_by(key) == Some(etc.as_path())));
}

#[test]
fn the_thread_ends_when_asked_and_the_last_value_stands() {
    let fixture = Fixture::new("watch-stop");
    let (cell, watcher) = started(&fixture);
    watcher.stop_and_join();
    assert_eq!(cell.current().config, StoreConfig::default());
    assert!(cell.is_following(), "a stop is not a failure to follow");
}

#[test]
fn a_waiter_wakes_on_the_next_config_and_when_the_thread_ends() {
    let fixture = Fixture::new("watch-wait");
    let (cell, watcher) = started(&fixture);
    let (woke, answers) = std::sync::mpsc::channel();
    let waiter = {
        let cell = Arc::clone(&cell);
        std::thread::spawn(move || {
            // The next config, then nothing: the thread is stopped.
            let _ = woke.send(cell.wait_beyond(0));
            let _ = woke.send(cell.wait_beyond(1));
        })
    };
    fixture.write_user(r#"{ "updates": { "notify": false } }"#);
    assert_eq!(answers.recv_timeout(GUARD).unwrap(), Some(1));
    watcher.stop_and_join();
    assert_eq!(answers.recv_timeout(GUARD).unwrap(), None);
    waiter.join().unwrap();
    // Already newer: no wait at all.
    assert_eq!(cell.wait_beyond(0), Some(1));
}
