use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};

use super::*;
use crate::ident::TransactionId;
use crate::test_support::Scratch;

const I: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "fedcba9876543210fedcba9876543210";

fn id_of(text: &str) -> BuildId {
    BuildId::new(text.parse::<TransactionId>().unwrap()).unwrap()
}

/// A sandbox with `/run`, `/var/cache` and `/var/lib`.
fn sandbox(label: &str) -> (Scratch, HelperRoot) {
    let scratch = Scratch::new(label);
    for dir in ["run", "var/cache", "var/lib"] {
        fs::create_dir_all(scratch.path().join(dir)).unwrap();
    }
    let euid = rustix::process::geteuid().as_raw();
    let root = HelperRoot::sandbox(scratch.path(), euid).unwrap();
    (scratch, root)
}

fn plenty(_: BorrowedFd<'_>, _: &Path) -> Result<u64, FolderError> {
    Ok(SPACE_MIN)
}

fn make(root: &HelperRoot, id: &str) -> Result<Folders, FolderError> {
    Folders::make_with(root, &id_of(id), plenty)
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

#[test]
fn b2_makes_each_folder_with_its_mode() {
    let (scratch, root) = sandbox("aur-folders-make");
    let base = scratch.path();
    let folders = make(&root, I).unwrap();
    for (path, want) in [
        (format!("var/cache/hyprnux-store/build/{I}"), 0o700),
        ("var/cache/hyprnux-store/build".to_string(), 0o700),
        (format!("var/lib/hyprnux-store/aurbuild/trees/{I}"), 0o700),
        ("var/lib/hyprnux-store/aurbuild/trees".to_string(), 0o700),
        ("var/lib/hyprnux-store/aurbuild".to_string(), 0o700),
        (format!("var/cache/hyprnux-store/built/{I}"), 0o755),
        ("var/cache/hyprnux-store/built".to_string(), 0o700),
        ("var/lib/hyprnux-store/aurbuild/.lock".to_string(), 0o600),
    ] {
        assert_eq!(mode(&base.join(&path)), want, "{path}");
    }
    assert!(base.join("run/hyprnux-store").join(I).is_dir());
    assert_eq!(
        folders.work().path(),
        base.join("var/cache/hyprnux-store/build").join(I)
    );
    // Nothing writes the run's result file.
    assert!(!base.join(format!("run/hyprnux-store/{I}.json")).exists());
}

#[test]
fn a_second_build_is_busy_and_leaves_nothing() {
    let (scratch, root) = sandbox("aur-folders-busy");
    let first = make(&root, I).unwrap();
    let busy = make(&root, OTHER).unwrap_err();
    assert_eq!(busy, FolderError::Busy);
    let refusal = busy.refusal().unwrap();
    assert_eq!(refusal.code, AurRefusalCode::BuildCheck);
    assert_eq!(refusal.detail.reason, Some(AurReason::Busy));
    let base = scratch.path();
    for gone in [
        format!("var/cache/hyprnux-store/build/{OTHER}"),
        format!("var/cache/hyprnux-store/built/{OTHER}"),
        format!("var/lib/hyprnux-store/aurbuild/trees/{OTHER}"),
        format!("run/hyprnux-store/{OTHER}"),
    ] {
        assert!(!base.join(&gone).exists(), "{gone}");
    }
    assert!(first.remove(false).is_empty());
    // The lock went with the first build.
    assert!(make(&root, OTHER).unwrap().remove(false).is_empty());
}

#[test]
fn an_existing_id_folder_refuses() {
    for taken in [
        "var/cache/hyprnux-store/build",
        "var/cache/hyprnux-store/built",
        "var/lib/hyprnux-store/aurbuild/trees",
    ] {
        let (scratch, root) = sandbox("aur-folders-exists");
        let dir = scratch.path().join(taken);
        fs::create_dir_all(dir.join(I)).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        // `trees`' parent, made here too, has its own mode.
        if taken.ends_with("/trees") {
            fs::set_permissions(dir.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
        }
        let refused = make(&root, I).unwrap_err();
        assert_eq!(refused, FolderError::Exists(dir.join(I)), "{taken}");
        assert_eq!(
            refused.refusal().unwrap().detail.reason,
            Some(AurReason::RunFolder)
        );
        // What this build made is gone; what was there stays.
        assert!(dir.join(I).is_dir());
        assert!(!scratch.path().join("run/hyprnux-store").join(I).exists());
    }
}

#[test]
fn a_link_or_a_loose_mode_on_the_way_refuses() {
    let (scratch, root) = sandbox("aur-folders-link");
    let elsewhere = scratch.path().join("elsewhere");
    fs::create_dir_all(scratch.path().join("var/cache/hyprnux-store")).unwrap();
    fs::create_dir(&elsewhere).unwrap();
    symlink(
        &elsewhere,
        scratch.path().join("var/cache/hyprnux-store/build"),
    )
    .unwrap();
    assert!(matches!(
        make(&root, I).unwrap_err(),
        FolderError::Dir(DirRefused::Symlink(_))
    ));
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);

    let (scratch, root) = sandbox("aur-folders-mode");
    let aurbuild = scratch.path().join("var/lib/hyprnux-store/aurbuild");
    fs::create_dir_all(&aurbuild).unwrap();
    fs::set_permissions(&aurbuild, fs::Permissions::from_mode(0o755)).unwrap();
    let refused = make(&root, I).unwrap_err();
    assert!(
        matches!(refused, FolderError::Run(RunDirError::Mode(..))),
        "{refused:?}"
    );
    assert_eq!(
        refused.refusal().unwrap().code,
        AurRefusalCode::UnsafeInstall
    );
}

#[test]
fn a_lock_that_is_a_link_refuses() {
    let (scratch, root) = sandbox("aur-folders-lock-link");
    let aurbuild = scratch.path().join("var/lib/hyprnux-store/aurbuild");
    fs::create_dir_all(&aurbuild).unwrap();
    fs::set_permissions(&aurbuild, fs::Permissions::from_mode(0o700)).unwrap();
    symlink(scratch.path().join("target"), aurbuild.join(".lock")).unwrap();
    assert!(matches!(
        make(&root, I).unwrap_err(),
        FolderError::LockFile(_)
    ));
    assert!(!scratch.path().join("target").exists());
}

/// Releasing the lock unlocks it: a copy of its descriptor still open
/// elsewhere (another thread's `fork`, until its `exec`) does not keep it.
#[test]
fn a_released_lock_is_free_while_a_copy_of_it_is_still_open() {
    let (_scratch, root) = sandbox("aur-folders-lock-copy");
    let folders = make(&root, I).unwrap();
    let copy = folders.lock.as_ref().unwrap().0.try_clone().unwrap();
    assert!(folders.remove(false).is_empty());
    let again = make(&root, I).unwrap();
    drop(copy);
    assert!(again.remove(false).is_empty());
}

#[test]
fn too_little_space_refuses_and_leaves_nothing() {
    let (scratch, root) = sandbox("aur-folders-space");
    let refused = Folders::make_with(&root, &id_of(I), |_, _| Ok(SPACE_MIN - 1)).unwrap_err();
    assert!(matches!(refused, FolderError::Space(_, available) if available == SPACE_MIN - 1));
    assert_eq!(
        refused.refusal().unwrap().detail.reason,
        Some(AurReason::DiskSpace)
    );
    assert!(!scratch
        .path()
        .join("var/cache/hyprnux-store/build")
        .join(I)
        .exists());
    // The lock is free again.
    assert!(make(&root, I).unwrap().remove(false).is_empty());
}

#[test]
fn b2_measures_the_real_file_systems() {
    // The scratch folder's own free space, through `statvfs`: enough
    // makes the folders, too little refuses with the measured bytes.
    let (_scratch, root) = sandbox("aur-folders-statvfs");
    match Folders::make(&root, &id_of(I)) {
        Ok(folders) => assert!(folders.remove(false).is_empty()),
        Err(FolderError::Space(_, available)) => assert!(available < SPACE_MIN),
        Err(other) => panic!("{other}"),
    }
}

#[test]
fn b13_removes_by_descriptor_and_never_follows_a_link() {
    let (scratch, root) = sandbox("aur-folders-remove");
    let outside = scratch.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), b"x").unwrap();
    let folders = make(&root, I).unwrap();
    let tree = folders.trees().path().join("evaluate-0");
    fs::create_dir_all(tree.join("usr/lib/deep")).unwrap();
    fs::write(tree.join("usr/lib/deep/file"), b"x").unwrap();
    symlink(&outside, tree.join("link")).unwrap();
    symlink(outside.join("keep"), tree.join("usr/file-link")).unwrap();
    // A folder without any permission is still removed.
    fs::create_dir(tree.join("locked")).unwrap();
    fs::set_permissions(tree.join("locked"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        folders.built().path().join("foo-1-1-x86_64.pkg.tar.zst"),
        b"pkg",
    )
    .unwrap();
    let built = folders.built().path().to_owned();
    assert!(folders.remove(true).is_empty());
    assert!(outside.join("keep").exists());
    let base = scratch.path();
    assert!(!base
        .join("var/lib/hyprnux-store/aurbuild/trees")
        .join(I)
        .exists());
    assert!(!base.join("var/cache/hyprnux-store/build").join(I).exists());
    assert!(!base.join("run/hyprnux-store").join(I).exists());
    // `built` kept the output.
    assert!(built.join("foo-1-1-x86_64.pkg.tar.zst").exists());
}

#[test]
fn a_failed_build_also_removes_its_output() {
    let (_scratch, root) = sandbox("aur-folders-remove-output");
    let folders = make(&root, I).unwrap();
    let built = folders.built().path().to_owned();
    fs::write(built.join("foo-1-1-x86_64.pkg.tar.zst"), b"pkg").unwrap();
    assert!(folders.remove(false).is_empty());
    assert!(!built.exists());
}

#[test]
fn removal_stops_at_its_depth() {
    let (_scratch, root) = sandbox("aur-folders-deep");
    let folders = make(&root, I).unwrap();
    let mut deep = folders.trees().path().to_owned();
    for _ in 0..REMOVE_DEPTH_MAX {
        deep.push("d");
    }
    fs::create_dir_all(&deep).unwrap();
    let failed = folders.remove(false);
    assert!(
        failed
            .iter()
            .any(|why| matches!(why, FolderError::TooDeep(_))),
        "{failed:?}"
    );
}
