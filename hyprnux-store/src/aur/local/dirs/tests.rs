use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::*;
use crate::aur::local::fixture::{base, node};
use crate::test_support::Scratch;

fn dirs(scratch: &Scratch) -> BuildDirs {
    let cache = CacheDir::Sandbox(scratch.path().join("cache"));
    BuildDirs::open(&cache, &scratch.path().join("home")).unwrap()
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn the_build_folder_is_private_and_holds_the_recipe_files() {
    let scratch = Scratch::new("dirs-build");
    let dirs = dirs(&scratch);
    let files = node("tool", &["tool"], &[]).files;
    let fresh = dirs.build_folder(&base("tool"), &files).unwrap();
    assert!(fresh.path.ends_with("aur/build/tool"));
    assert_eq!(mode(&fresh.path), 0o700);
    assert_eq!(
        fs::read(fresh.path.join("PKGBUILD")).unwrap(),
        files[0].bytes
    );
    assert_eq!(mode(&fresh.path.join("PKGBUILD")), 0o600);
    // The descriptor is the folder's own.
    let held = rustix::fs::fstat(&fresh.fd).unwrap();
    assert_eq!(held.st_ino, fs::metadata(&fresh.path).unwrap().ino());
}

#[test]
fn a_build_folder_is_made_fresh_what_an_earlier_build_left_is_gone() {
    let scratch = Scratch::new("dirs-fresh");
    let dirs = dirs(&scratch);
    let files = node("tool", &["tool"], &[]).files;
    let first = dirs.build_folder(&base("tool"), &files).unwrap();
    // A read-only tree, as a Go module cache leaves.
    let cache = first.path.join("go/pkg/mod");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("m.go"), b"x").unwrap();
    fs::set_permissions(&cache, fs::Permissions::from_mode(0o500)).unwrap();
    fs::write(first.path.join("leftover"), b"x").unwrap();
    let second = dirs.build_folder(&base("tool"), &files).unwrap();
    assert!(!second.path.join("leftover").exists());
    assert!(!second.path.join("go").exists());
    assert!(second.path.join("PKGBUILD").exists());
}

#[test]
fn a_link_where_the_folder_goes_is_replaced_never_followed() {
    let scratch = Scratch::new("dirs-link");
    let dirs = dirs(&scratch);
    let files = node("tool", &["tool"], &[]).files;
    let outside = scratch.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), b"x").unwrap();
    let build = dirs.build_folder(&base("other"), &files).unwrap();
    let parent: PathBuf = build.path.parent().unwrap().to_owned();
    symlink(&outside, parent.join("tool")).unwrap();
    let fresh = dirs.build_folder(&base("tool"), &files).unwrap();
    assert!(!fs::symlink_metadata(&fresh.path)
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(outside.join("keep").exists());
    assert!(!outside.join("PKGBUILD").exists());
}

#[test]
fn the_package_folder_is_one_per_run_and_node_and_fresh() {
    let scratch = Scratch::new("dirs-pkg");
    let dirs = dirs(&scratch);
    let first = dirs.pkg_folder("00ff", 0).unwrap();
    assert!(first.path.ends_with("aur/pkg/00ff/0"));
    assert_eq!(mode(&first.path), 0o700);
    fs::write(first.path.join("old.pkg.tar.zst"), b"x").unwrap();
    let again = dirs.pkg_folder("00ff", 0).unwrap();
    assert!(!again.path.join("old.pkg.tar.zst").exists());
    let other = dirs.pkg_folder("00ff", 1).unwrap();
    assert_ne!(other.path, again.path);
}

#[test]
fn removing_a_build_and_a_run_takes_everything_and_misses_nothing_quietly() {
    let scratch = Scratch::new("dirs-remove");
    let dirs = dirs(&scratch);
    let files = node("tool", &["tool"], &[]).files;
    let build = dirs.build_folder(&base("tool"), &files).unwrap();
    let pkg = dirs.pkg_folder("run", 0).unwrap();
    fs::write(pkg.path.join("x.pkg.tar.zst"), b"x").unwrap();
    dirs.remove_build(&base("tool"));
    dirs.remove_run("run");
    assert!(!build.path.exists());
    assert!(!pkg.path.exists());
    assert!(!pkg.path.parent().unwrap().exists());
    // What is not there is not an error.
    dirs.remove_build(&base("tool"));
    dirs.remove_run("run");
}

#[test]
fn a_refusing_cache_opens_no_folders() {
    let scratch = Scratch::new("dirs-refuse");
    let err = BuildDirs::open(&CacheDir::Refuse, scratch.path()).unwrap_err();
    assert!(matches!(err, LocalError::NoCache));
}

#[test]
fn the_aur_folder_of_another_owner_or_open_to_others_is_refused() {
    let scratch = Scratch::new("dirs-open");
    let cache = CacheDir::Sandbox(scratch.path().join("cache"));
    let first = BuildDirs::open(&cache, scratch.path()).unwrap();
    let aur = first.aur_path.clone();
    fs::set_permissions(&aur, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(BuildDirs::open(&cache, scratch.path()).is_err());
}
