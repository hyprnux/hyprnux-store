//! `updates.json` on its own: the entries' rules, the bounds, `seenAt`, and
//! the reader and writer on a sandbox state folder.

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};

use super::*;
use crate::backend::types::PackageKind;
use crate::sources::updates::ready::NoLaunchers;
use crate::state_dir::StateDir;
use crate::test_support::Scratch;

fn folder(scratch: &Scratch) -> StateFolder {
    StateDir::Sandbox(scratch.path().join("state"))
        .open()
        .unwrap()
        .unwrap()
}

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

fn found(updates: Vec<AvailableUpdate>) -> Found {
    Found {
        state: CheckState::Ok,
        cause: None,
        copy_as_of: Some(50),
        repos: vec![RepoEntry {
            repo: "core".into(),
            outcome: "not-modified".into(),
            stage: None,
            cause: None,
        }],
        updates: Some(updates),
    }
}

fn temp_files(folder: &StateFolder) -> Vec<String> {
    fs::read_dir(folder.path())
        .unwrap()
        .filter_map(|entry| entry.unwrap().file_name().into_string().ok())
        .filter(|name| name.starts_with(".updates.json.tmp-"))
        .collect()
}

fn written(folder: &StateFolder) -> Vec<u8> {
    fs::read(folder.path().join(NAME)).unwrap()
}

#[test]
fn a_written_file_reads_back_as_written_and_is_closed_to_others() {
    let scratch = Scratch::new("updates-file-round-trip");
    let folder = folder(&scratch);
    let mut file = UpdatesFile::next(
        None,
        found(vec![update("zqxtool", "1.0-1", "1.1-1")]),
        100,
        &NoLaunchers,
    );
    file.write(&folder).unwrap();
    assert_eq!(UpdatesFile::read(&folder), Some(file.clone()));
    assert_eq!(file.updates[0].repo.as_deref(), Some("core"));
    assert_eq!(file.updates[0].seen_at, 100);
    let meta = fs::metadata(folder.path().join(NAME)).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    assert!(temp_files(&folder).is_empty());
    let json: serde_json::Value = serde_json::from_slice(&written(&folder)).unwrap();
    assert_eq!(json["version"], 2);
    assert_eq!(json["state"], "ok");
    assert_eq!(json["updates"][0]["seenAt"], 100);
    assert_eq!(json["skipped"], 0);
    assert_eq!(json["truncated"], false);
}

#[test]
fn seen_at_stays_while_the_same_version_is_offered_and_the_notification_fields_carry_over() {
    let mut previous = UpdatesFile::next(
        None,
        found(vec![
            update("kept", "1-1", "2-1"),
            update("moved", "1-1", "2-1"),
        ]),
        100,
        &NoLaunchers,
    );
    previous.notified_at = Some(100);
    previous.notification_id = Some(7);
    previous.notification_server = Some("abc/:1.4".into());
    let next = UpdatesFile::next(
        Some(&previous),
        found(vec![
            update("kept", "1-1", "2-1"),
            update("moved", "1-1", "3-1"),
            update("new", "1-1", "2-1"),
        ]),
        200,
        &NoLaunchers,
    );
    let seen: Vec<(&str, u64)> = next
        .updates
        .iter()
        .map(|entry| (entry.name.as_str(), entry.seen_at))
        .collect();
    assert_eq!(seen, [("kept", 100), ("moved", 200), ("new", 200)]);
    assert_eq!(next.notified_at, Some(100));
    assert_eq!(next.notification_id, Some(7));
    assert_eq!(next.notification_server.as_deref(), Some("abc/:1.4"));
    assert_eq!(next.checked_at, 200);
}

#[test]
fn a_check_without_a_list_keeps_the_previous_one() {
    let previous = UpdatesFile::next(
        None,
        found(vec![update("zqxtool", "1-1", "2-1")]),
        100,
        &NoLaunchers,
    );
    let next = UpdatesFile::next(
        Some(&previous),
        Found {
            state: CheckState::Failed,
            cause: Some("order"),
            copy_as_of: None,
            repos: Vec::new(),
            updates: None,
        },
        300,
        &NoLaunchers,
    );
    assert_eq!(next.state, CheckState::Failed);
    assert_eq!(next.cause.as_deref(), Some("order"));
    assert_eq!(next.updates, previous.updates);
    assert_eq!(next.copy_as_of, previous.copy_as_of);
    assert_eq!(next.checked_at, 300);
}

/// The list a failed check keeps: what is still installed at its `from`,
/// `seenAt` and the rest as they were; `ready` counted again only when an
/// entry went.
#[test]
fn a_kept_list_is_only_what_is_still_installed_at_its_from() {
    let mut aur = update("zqxaur", "1-1", "2-1");
    aur.source = SourceId::Aur;
    aur.origin = Origin::None;
    let mut previous = UpdatesFile::next(
        None,
        found(vec![
            update("updated", "1-1", "2-1"),
            update("waits", "1-1", "2-1"),
            update("removed", "1-1", "2-1"),
            aur,
        ]),
        100,
        &NoLaunchers,
    );
    previous.notified_at = Some(100);
    assert_eq!(previous.ready, Ready { apps: 1, system: 3 });
    let installed = |name: &PackageName, version: &str| match name.as_str() {
        "updated" => version == "2-1",
        "waits" | "zqxaur" => version == "1-1",
        _ => false,
    };
    let kept = previous.still_waiting(&installed, &NoLaunchers);
    let names: Vec<&str> = kept
        .updates
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, ["waits", "zqxaur"]);
    assert_eq!(kept.ready, Ready { apps: 1, system: 1 });
    assert!(kept.updates.iter().all(|entry| entry.seen_at == 100));
    assert_eq!(kept.notified_at, Some(100));
    assert_eq!(kept.copy_as_of, previous.copy_as_of);

    // Everything still waits: the counts are the last list's own.
    let mut whole = previous.clone();
    whole.ready = Ready { apps: 7, system: 9 };
    let all = |_: &PackageName, _: &str| true;
    assert_eq!(whole.still_waiting(&all, &NoLaunchers), whole);
    // Nothing can be confirmed: nothing is counted.
    let none = |_: &PackageName, _: &str| false;
    let empty = previous.still_waiting(&none, &NoLaunchers);
    assert!(empty.updates.is_empty());
    assert_eq!(empty.ready, Ready::default());
}

#[test]
fn more_than_the_cap_of_entries_is_truncated() {
    let list = (0..MAX_UPDATES + 904)
        .map(|n| update(&format!("pkg{n:05}"), "1-1", "2-1"))
        .collect();
    let file = UpdatesFile::next(None, found(list), 100, &NoLaunchers);
    assert_eq!(file.updates.len(), MAX_UPDATES);
    assert!(file.truncated);
    let file = UpdatesFile::next(
        None,
        found(vec![update("one", "1-1", "2-1")]),
        100,
        &NoLaunchers,
    );
    assert!(!file.truncated);
}

#[test]
fn the_file_never_grows_past_its_byte_cap() {
    let scratch = Scratch::new("updates-file-cap");
    let folder = folder(&scratch);
    let long = "1".repeat(VERSION_MAX);
    // 4,096 entries of the longest names and versions: well past 1 MiB.
    let list = (0..MAX_UPDATES)
        .map(|n| update(&format!("{n:0>255}"), &long, &long))
        .collect();
    let mut file = UpdatesFile::next(None, found(list), 100, &NoLaunchers);
    assert_eq!(file.updates.len(), MAX_UPDATES);
    assert!(!file.truncated);
    file.write(&folder).unwrap();
    let bytes = written(&folder);
    assert!(bytes.len() <= MAX_FILE, "{}", bytes.len());
    // As much as fits beside the notification's room, no less: one more
    // entry would not.
    assert!(
        bytes.len() > MAX_FILE - NOTIFICATION_ROOM - 700,
        "{}",
        bytes.len()
    );
    assert!(file.truncated);
    assert!(file.updates.len() < MAX_UPDATES);
    assert_eq!(UpdatesFile::read(&folder), Some(file.clone()));

    // A notification set afterwards, at its largest, still fits and leaves
    // the list as it was: the count it told is the list written.
    let kept = file.updates.len();
    file.notified_at = Some(u64::MAX);
    file.notification_id = Some(u32::MAX);
    file.notification_server = Some(format!("{}/:{}", "f".repeat(32), "9".repeat(254)));
    assert!(server_text(file.notification_server.as_deref().unwrap()));
    file.write(&folder).unwrap();
    let bytes = written(&folder);
    assert!(bytes.len() <= MAX_FILE, "{}", bytes.len());
    assert_eq!(file.updates.len(), kept);
    assert_eq!(UpdatesFile::read(&folder), Some(file));
}

#[test]
fn the_notification_fields_fit_their_room_and_read_back() {
    let mut file = UpdatesFile::next(
        None,
        found(vec![update("one", "1-1", "2-1")]),
        100,
        &NoLaunchers,
    );
    let bare = file.to_bytes().unwrap().len();
    file.notified_at = Some(u64::MAX);
    file.notification_id = Some(u32::MAX);
    file.notification_server = Some(format!("{}/:{}", "f".repeat(32), "9".repeat(254)));
    let full = file.to_bytes().unwrap().len();
    assert!(full - bare <= NOTIFICATION_ROOM, "{}", full - bare);

    let scratch = Scratch::new("updates-file-server");
    let folder = folder(&scratch);
    file.write(&folder).unwrap();
    assert_eq!(UpdatesFile::read(&folder), Some(file.clone()));
    // An identity out of the rules makes the whole file absent.
    let text = String::from_utf8(written(&folder)).unwrap();
    let path = folder.path().join(NAME);
    fs::remove_file(&path).unwrap();
    let forged = text.replace(":9999", ": 9999");
    fs::write(&path, forged).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(UpdatesFile::read(&folder).is_none());
}

#[test]
fn an_entry_out_of_the_rules_is_left_out_and_counted() {
    let mut list = vec![
        update("good", "1-1", "2-1"),
        // A bidirectional mark, a control character, a space, too long.
        update("bidi", "1-1", "2\u{202E}1-1"),
        update("control", "1-1", "2\u{7}"),
        update("spaced", "1 1", "2-1"),
        update("long", "1-1", &"9".repeat(300)),
        update("empty", "", "2-1"),
    ];
    list.sort_by(|a, b| a.name.cmp(&b.name));
    let mut found = found(list);
    found.repos.push(RepoEntry {
        repo: "extra".into(),
        outcome: "failed".into(),
        stage: Some("database".into()),
        cause: Some("Status(503)\nforged".into()),
    });
    let file = UpdatesFile::next(None, found, 100, &NoLaunchers);
    let names: Vec<&str> = file.updates.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["good"]);
    assert_eq!(file.repos.len(), 1);
    assert_eq!(file.skipped, 6);
    assert!(entry_text("zqx-tool+2", PACKAGE_NAME_MAX));
    assert!(!entry_text("é", PACKAGE_NAME_MAX));
}

#[test]
fn a_file_out_of_the_rules_reads_as_absent() {
    let scratch = Scratch::new("updates-file-reader");
    let folder = folder(&scratch);
    let path = folder.path().join(NAME);
    let mut good = UpdatesFile::next(
        None,
        found(vec![update("zqxtool", "1-1", "2-1")]),
        100,
        &NoLaunchers,
    );
    good.write(&folder).unwrap();
    let bytes = written(&folder);
    let put = |bytes: &[u8], mode: u32| {
        let _ = fs::remove_file(&path);
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    };
    put(&bytes, 0o600);
    assert!(UpdatesFile::read(&folder).is_some());

    // Too large, even when it parses.
    let mut padded = bytes.clone();
    padded.resize(MAX_FILE + 1, b' ');
    put(&padded, 0o600);
    assert!(UpdatesFile::read(&folder).is_none());
    // Another version.
    let text = String::from_utf8(bytes.clone()).unwrap();
    put(
        text.replace("\"version\":2", "\"version\":1").as_bytes(),
        0o600,
    );
    assert!(UpdatesFile::read(&folder).is_none());
    // An entry out of the rules.
    put(text.replace("\"2-1\"", "\"2\\u0007\"").as_bytes(), 0o600);
    assert!(UpdatesFile::read(&folder).is_none());
    // An unknown state.
    put(text.replace("\"ok\"", "\"great\"").as_bytes(), 0o600);
    assert!(UpdatesFile::read(&folder).is_none());
    // Open to others, or someone else's.
    put(&bytes, 0o644);
    assert!(UpdatesFile::read(&folder).is_none());
    put(&bytes, 0o600);
    let uid = rustix::process::geteuid().as_raw();
    let foreign = StateDir::Sandbox(scratch.path().join("state"))
        .open()
        .unwrap()
        .unwrap()
        .with_uid(uid + 1);
    assert!(UpdatesFile::read(&foreign).is_none());
    // A link to a good file of ours.
    let elsewhere = scratch.path().join("elsewhere.json");
    fs::write(&elsewhere, &bytes).unwrap();
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(&path).unwrap();
    symlink(&elsewhere, &path).unwrap();
    assert!(UpdatesFile::read(&folder).is_none());
    // A fifo: opened without waiting, refused.
    fs::remove_file(&path).unwrap();
    rustix::fs::mknodat(
        folder.fd(),
        NAME,
        FileType::Fifo,
        Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    assert!(UpdatesFile::read(&folder).is_none());
    // Missing.
    fs::remove_file(&path).unwrap();
    assert!(UpdatesFile::read(&folder).is_none());
}

#[test]
fn a_link_planted_at_the_name_is_replaced_never_followed() {
    let scratch = Scratch::new("updates-file-link");
    let folder = folder(&scratch);
    let target = scratch.path().join("target");
    fs::write(&target, b"someone else's").unwrap();
    symlink(&target, folder.path().join(NAME)).unwrap();
    let mut file = UpdatesFile::next(
        None,
        found(vec![update("zqxtool", "1-1", "2-1")]),
        100,
        &NoLaunchers,
    );
    file.write(&folder).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"someone else's");
    let meta = fs::symlink_metadata(folder.path().join(NAME)).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!(UpdatesFile::read(&folder), Some(file));
}

#[test]
fn a_failed_write_leaves_the_previous_file_and_no_temporary_file() {
    let scratch = Scratch::new("updates-file-failed-write");
    let folder = folder(&scratch);
    let mut file = UpdatesFile::next(
        None,
        found(vec![update("zqxtool", "1-1", "2-1")]),
        100,
        &NoLaunchers,
    );
    file.write(&folder).unwrap();
    let before = written(&folder);
    let err = write_bytes(&folder, b"{}", |out, _| {
        out.write_all(b"{\"vers")?;
        Err(io::Error::other("injected"))
    })
    .unwrap_err();
    assert!(matches!(err, WriteError::Folder(_)), "{err}");
    assert_eq!(written(&folder), before);
    assert!(temp_files(&folder).is_empty());

    // A rename that fails (a folder holds the name): the same.
    let path = folder.path().join(NAME);
    fs::remove_file(&path).unwrap();
    fs::create_dir_all(path.join("inside")).unwrap();
    assert!(file.write(&folder).is_err());
    assert!(temp_files(&folder).is_empty());
    assert!(path.join("inside").is_dir());
}
