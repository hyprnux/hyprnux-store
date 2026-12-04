//! `updates.json` rewritten after an update made in the store: the new
//! counts, the last check's other fields kept, and the cases where nothing
//! is written. A sandbox state folder: never the real one.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::file::{CheckState, Found, RepoEntry, UpdatesFile, NAME};
use super::ready::{ready_counts, SortedApps};
use super::*;
use crate::backend::types::{Origin, PackageKind};
use crate::ident::SourceId;
use crate::state_dir::StateDir;
use crate::test_support::Scratch;

fn update(name: &str, from: &str, to: &str) -> AvailableUpdate {
    AvailableUpdate {
        name: name.parse().unwrap(),
        source: SourceId::Pacman,
        from: from.to_string(),
        to: to.to_string(),
        kind: PackageKind::Unknown,
        origin: Origin::Repo("core".parse().unwrap()),
    }
}

fn dir(scratch: &Scratch) -> StateDir {
    StateDir::Sandbox(scratch.path().join("state"))
}

/// What the last check left: one app and two other updates, seen at 100,
/// checked at 200 offline from a copy of 50, with a notification recorded.
fn checked(scratch: &Scratch) -> UpdatesFile {
    let apps = [update("gimp", "3.0.4-1", "3.0.4-2")];
    let list = vec![
        apps[0].clone(),
        update("babl", "0.1.112-1", "0.1.114-1"),
        update("zlib", "1.3-1", "1.3.1-1"),
    ];
    let mut file = UpdatesFile::next(
        None,
        Found {
            state: CheckState::Offline,
            cause: None,
            copy_as_of: Some(50),
            repos: vec![RepoEntry {
                repo: "core".into(),
                outcome: "not-modified".into(),
                stage: None,
                cause: None,
            }],
            updates: Some(list),
        },
        100,
        &SortedApps(&apps),
    );
    file.checked_at = 200;
    file.notified_at = Some(150);
    file.notification_id = Some(12);
    file.notification_server = Some("bus/:1.42".into());
    assert_eq!((file.ready.apps, file.ready.system), (1, 2));
    let folder = dir(scratch).open().unwrap().unwrap();
    file.write(&folder).unwrap();
    file
}

fn read(scratch: &Scratch) -> UpdatesFile {
    let folder = dir(scratch).open().unwrap().unwrap();
    UpdatesFile::read(&folder).expect("a file the reader accepts")
}

/// The update left no update waiting: the file says zero, which hides the
/// badge, and the reader still takes it. Everything the check wrote besides
/// the list and the counts is as it was.
#[test]
fn a_finished_update_rewrites_the_counts_and_keeps_the_checks_fields() {
    let scratch = Scratch::new("updates-rewrite-none-left");
    let before = checked(&scratch);

    let done = rewrite_after_update(&dir(&scratch), &[], &[]).unwrap();
    assert_eq!(done, Rewrite::Written);

    let after = read(&scratch);
    assert_eq!((after.ready.apps, after.ready.system), (0, 0));
    assert!(after.updates.is_empty());
    assert_eq!(after.checked_at, before.checked_at);
    assert_eq!(after.state, before.state);
    assert_eq!(after.cause, before.cause);
    assert_eq!(after.copy_as_of, before.copy_as_of);
    assert_eq!(after.repos, before.repos);
    assert_eq!(after.notified_at, before.notified_at);
    assert_eq!(after.notification_id, before.notification_id);
    assert_eq!(after.notification_server, before.notification_server);
    assert_eq!(after.version, before.version);
}

/// Updates that still wait are counted by the check's own rule, each in one
/// kind, and an entry the check already listed keeps its `seenAt`.
#[test]
fn what_still_waits_is_counted_by_the_checks_rule() {
    let scratch = Scratch::new("updates-rewrite-some-left");
    let before = checked(&scratch);
    let app = update("gimp", "3.0.4-1", "3.0.4-2");
    let system = [
        update("zlib", "1.3-1", "1.3.1-1"),
        update("fresh", "1-1", "2-1"),
    ];

    let done = rewrite_after_update(&dir(&scratch), std::slice::from_ref(&app), &system).unwrap();
    assert_eq!(done, Rewrite::Written);

    let after = read(&scratch);
    assert_eq!((after.ready.apps, after.ready.system), (1, 2));
    let all: Vec<_> = std::iter::once(app.clone()).chain(system.clone()).collect();
    assert_eq!(after.ready, ready_counts(&all, &SortedApps(&[app])));
    let names: Vec<_> = after.updates.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(names, ["gimp", "zlib", "fresh"]);
    // Listed by the check at 100: kept. Not listed then: the check's time.
    assert_eq!(after.updates[1].seen_at, before.updates[2].seen_at);
    assert_eq!(after.updates[2].seen_at, before.checked_at);
    assert_eq!(after.checked_at, before.checked_at);
    assert_eq!(after.copy_as_of, before.copy_as_of);
}

/// No file means no check ran yet: the rewrite makes none (the first check
/// does), and makes no folder content either.
#[test]
fn without_a_file_nothing_is_made() {
    let scratch = Scratch::new("updates-rewrite-no-file");
    let done = rewrite_after_update(&dir(&scratch), &[], &[]).unwrap();
    assert_eq!(done, Rewrite::NoFile);
    let folder = dir(&scratch).open().unwrap().unwrap();
    assert!(!folder.path().join(NAME).exists());
}

/// A file the reader would not take is not mended by this: it is left as
/// it is, for the next check to replace.
#[test]
fn a_file_the_reader_refuses_is_left_alone() {
    let scratch = Scratch::new("updates-rewrite-bad-file");
    let folder = dir(&scratch).open().unwrap().unwrap();
    let path = folder.path().join(NAME);
    fs::write(&path, b"{\"version\":1}\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

    let done = rewrite_after_update(&dir(&scratch), &[], &[]).unwrap();
    assert_eq!(done, Rewrite::NoFile);
    assert_eq!(fs::read(&path).unwrap(), b"{\"version\":1}\n");
}

/// A check holds the folder's lock and writes the file itself: the rewrite
/// does not wait for it and does not write under it.
#[test]
fn a_check_holding_the_lock_is_not_waited_for() {
    let scratch = Scratch::new("updates-rewrite-busy");
    let before = checked(&scratch);
    let folder = dir(&scratch).open().unwrap().unwrap();
    let _check = folder.try_lock().unwrap().expect("the lock");

    let done = rewrite_after_update(&dir(&scratch), &[], &[]).unwrap();
    assert_eq!(done, Rewrite::Busy);
    drop(_check);
    assert_eq!(read(&scratch), before);
}

/// The refusing seam opens nothing and writes nothing.
#[test]
fn the_refusing_seam_writes_nothing() {
    let done = rewrite_after_update(&StateDir::Refuse, &[], &[]).unwrap();
    assert_eq!(done, Rewrite::Refused);
}
