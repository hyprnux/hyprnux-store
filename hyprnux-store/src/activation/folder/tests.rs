use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};

use super::*;
use crate::activation::testing::Home;
use crate::private_dir::PrivateDirError;

fn put(folder: &Folder, name: &str, bytes: &[u8]) {
    fs::write(folder.path().join(name), bytes).unwrap();
}

#[test]
#[should_panic(expected = "ActivationDir::real() in a test")]
fn asking_for_the_real_folder_in_a_test_panics() {
    let _ = ActivationDir::real();
}

#[test]
fn the_refusing_seam_opens_nothing() {
    assert!(ActivationDir::Refuse.open().unwrap().is_none());
}

#[test]
fn the_folder_is_made_private_under_the_stores_own() {
    let home = Home::new("activation-folder-made");
    let folder = home.folder();
    assert_eq!(
        folder.path(),
        home.scratch
            .path()
            .join("state/org.hyprnux.store/activation")
    );
    for path in [
        home.scratch.path().join("state/org.hyprnux.store"),
        folder.path().to_path_buf(),
    ] {
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o700,
            "{}",
            path.display()
        );
    }
    // Opened again: the same folder, nothing made twice.
    let again = home.dir().open().unwrap().unwrap();
    assert_eq!(again.path(), folder.path());
}

#[test]
fn a_folder_that_is_a_link_or_open_to_others_is_refused() {
    let home = Home::new("activation-folder-refused");
    let parent = home.scratch.path().join("state/org.hyprnux.store");
    fs::create_dir_all(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    // A link in place of the folder.
    let elsewhere = home.scratch.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    symlink(&elsewhere, parent.join("activation")).unwrap();
    let refused = home.dir().open().unwrap_err();
    assert!(
        matches!(
            refused,
            FolderError::Private(PrivateDirError::NotPrivate { .. })
        ),
        "{refused:?}"
    );
    fs::remove_file(parent.join("activation")).unwrap();
    // A real folder open to the group and others.
    fs::create_dir(parent.join("activation")).unwrap();
    fs::set_permissions(parent.join("activation"), fs::Permissions::from_mode(0o770)).unwrap();
    let refused = home.dir().open().unwrap_err();
    assert!(
        matches!(
            refused,
            FolderError::Private(PrivateDirError::NotPrivate { .. })
        ),
        "{refused:?}"
    );
}

#[test]
fn the_lock_is_held_by_one_at_a_time() {
    let home = Home::new("activation-folder-lock");
    let first = home.folder();
    let second = home.folder();
    let held = first.try_lock().unwrap().expect("free");
    assert!(second.try_lock().unwrap().is_none());
    drop(held);
    assert!(second.try_lock().unwrap().is_some());
}

#[test]
fn a_write_is_whole_private_and_leaves_no_temporary_file() {
    let home = Home::new("activation-folder-write");
    let folder = home.folder();
    folder.write(STATE, b"one").unwrap();
    assert_eq!(fs::read(folder.path().join(STATE)).unwrap(), b"one");
    folder.write(STATE, b"two, longer").unwrap();
    folder.write(STATE, b"3").unwrap();
    let path = folder.path().join(STATE);
    assert_eq!(fs::read(&path).unwrap(), b"3");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let names: Vec<_> = fs::read_dir(folder.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, [STATE]);
}

#[test]
fn a_write_over_a_link_replaces_the_link_not_its_target() {
    let home = Home::new("activation-folder-write-link");
    let folder = home.folder();
    let target = home.scratch.path().join("target.json");
    fs::write(&target, b"mine").unwrap();
    symlink(&target, folder.path().join(STATE)).unwrap();
    folder.write(STATE, b"ours").unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"mine");
    let meta = fs::symlink_metadata(folder.path().join(STATE)).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!(fs::read(folder.path().join(STATE)).unwrap(), b"ours");
}

#[test]
fn a_stale_temporary_name_does_not_stop_a_write() {
    let home = Home::new("activation-folder-write-stale");
    let folder = home.folder();
    // The name another process of this pid made, left behind.
    let stale = fs::read_dir(folder.path()).unwrap().count();
    assert_eq!(stale, 0);
    for _ in 0..3 {
        folder.write(STATE, b"x").unwrap();
    }
}

#[test]
fn a_file_is_read_whole_and_left_where_it_is() {
    let home = Home::new("activation-folder-read");
    let folder = home.folder();
    assert_eq!(folder.read(REQUEST, 512), Taken::Absent);
    put(&folder, REQUEST, b"{}");
    assert_eq!(folder.read(REQUEST, 512), Taken::Bytes(b"{}".to_vec()));
    assert!(folder.exists(REQUEST));
}

#[test]
fn a_file_is_read_only_when_it_is_the_users_and_a_plain_file() {
    let home = Home::new("activation-folder-read-refused");
    let folder = home.folder();
    // A link, even to a good file.
    put(&folder, "real.json", b"{}");
    symlink(folder.path().join("real.json"), folder.path().join(REQUEST)).unwrap();
    assert_eq!(folder.read(REQUEST, 512), Taken::Refused(Refusal::Link));
    // A folder.
    fs::create_dir(folder.path().join(CANCEL)).unwrap();
    assert_eq!(
        folder.read(CANCEL, 512),
        Taken::Refused(Refusal::NotRegular)
    );
    // A named pipe: opened without waiting, and not read.
    let pipe = folder.path().join("pipe.json");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &pipe,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    assert_eq!(
        folder.read("pipe.json", 512),
        Taken::Refused(Refusal::NotRegular)
    );
    // Open to the group.
    put(&folder, "open.json", b"{}");
    fs::set_permissions(
        folder.path().join("open.json"),
        fs::Permissions::from_mode(0o666),
    )
    .unwrap();
    assert_eq!(
        folder.read("open.json", 512),
        Taken::Refused(Refusal::Untrusted(Untrusted::Writable))
    );
    // Not the user's: the folder checked for another owner.
    put(&folder, "mine.json", b"{}");
    let other = rustix::process::geteuid().as_raw() + 1;
    let folder = folder.with_uid(other);
    assert_eq!(
        folder.read("mine.json", 512),
        Taken::Refused(Refusal::Untrusted(Untrusted::Owner))
    );
}

#[test]
fn a_file_over_the_cap_is_refused_unread() {
    let home = Home::new("activation-folder-read-cap");
    let folder = home.folder();
    put(&folder, "big.json", &[b'x'; 513]);
    assert_eq!(
        folder.read("big.json", 512),
        Taken::Refused(Refusal::TooLarge)
    );
    put(&folder, "edge.json", &[b'x'; 512]);
    assert!(matches!(folder.read("edge.json", 512), Taken::Bytes(bytes) if bytes.len() == 512));
}

#[test]
fn taking_a_file_reads_and_removes_it() {
    let home = Home::new("activation-folder-take");
    let folder = home.folder();
    assert_eq!(folder.take(REQUEST, 512).unwrap(), Taken::Absent);
    put(&folder, REQUEST, b"{\"v\":1}");
    assert_eq!(
        folder.take(REQUEST, 512).unwrap(),
        Taken::Bytes(b"{\"v\":1}".to_vec())
    );
    assert!(!folder.exists(REQUEST));
    // Nothing of ours is left behind.
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
}

#[test]
fn taking_removes_whatever_it_finds_and_touches_no_target() {
    let home = Home::new("activation-folder-take-any");
    let folder = home.folder();
    // A link: removed, its target kept and unread.
    let target = home.scratch.path().join("secret.json");
    fs::write(&target, b"secret").unwrap();
    symlink(&target, folder.path().join(REQUEST)).unwrap();
    assert_eq!(
        folder.take(REQUEST, 512).unwrap(),
        Taken::Refused(Refusal::Link)
    );
    assert!(!folder.exists(REQUEST));
    assert_eq!(fs::read(&target).unwrap(), b"secret");
    // A dangling link goes too.
    symlink(
        home.scratch.path().join("nowhere"),
        folder.path().join(REQUEST),
    )
    .unwrap();
    assert_eq!(
        folder.take(REQUEST, 512).unwrap(),
        Taken::Refused(Refusal::Link)
    );
    assert!(!folder.exists(REQUEST));
    // An empty folder.
    fs::create_dir(folder.path().join(REQUEST)).unwrap();
    assert_eq!(
        folder.take(REQUEST, 512).unwrap(),
        Taken::Refused(Refusal::NotRegular)
    );
    assert!(!folder.exists(REQUEST));
    // A file that is too big.
    put(&folder, REQUEST, &[b'x'; 4096]);
    assert_eq!(
        folder.take(REQUEST, 512).unwrap(),
        Taken::Refused(Refusal::TooLarge)
    );
    assert!(!folder.exists(REQUEST));
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
}

#[test]
fn a_folder_that_is_not_empty_cannot_be_cleared_and_says_so() {
    let home = Home::new("activation-folder-stuck");
    let folder = home.folder();
    let stuck = folder.path().join(REQUEST);
    fs::create_dir(&stuck).unwrap();
    fs::write(stuck.join("inner"), b"x").unwrap();
    // Taken away under a name of ours, then it cannot be removed.
    let error = folder.take(REQUEST, 512).unwrap_err();
    assert!(matches!(error, FolderError::Remove { .. }), "{error:?}");
    assert!(matches!(folder.remove("missing.json"), Ok(())));
}

#[test]
fn a_name_that_is_there_even_as_a_dangling_link_exists() {
    let home = Home::new("activation-folder-exists");
    let folder = home.folder();
    assert!(!folder.exists(REQUEST));
    symlink("/nowhere/at/all", folder.path().join(REQUEST)).unwrap();
    assert!(folder.exists(REQUEST));
    folder.remove(REQUEST).unwrap();
    assert!(!folder.exists(REQUEST));
}
