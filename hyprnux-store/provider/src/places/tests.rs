use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::PathBuf;

use super::*;
use crate::testing::Tree;

fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

#[test]
fn the_activation_folder_is_found_through_the_mounts() {
    let tree = Tree::new();
    tree.put("state.json", "{}");
    let folder = tree.places().folder().unwrap().expect("a folder");
    assert!(matches!(
        folder.read("state.json", 16),
        crate::folder::Taken::Bytes(_)
    ));
}

#[test]
fn no_mount_of_it_is_not_there_yet() {
    let tree = Tree::new();
    tree.set_mountinfo(&[]);
    assert!(tree.places().folder().unwrap().is_none());
}

#[test]
fn two_mounts_of_it_are_ambiguous() {
    let tree = Tree::new();
    let other = tree
        .base
        .join("other/.local/state/org.hyprnux.store/activation");
    tree.set_mountinfo(&[tree.folder.clone(), other]);
    assert_eq!(tree.places().folder().unwrap_err(), Refusal::Ambiguous);
}

#[test]
fn a_mount_that_cannot_be_used_is_refused() {
    let tree = Tree::new();
    // The mount is named but is not there.
    tree.set_mountinfo(&[tree
        .base
        .join("gone/.local/state/org.hyprnux.store/activation")]);
    assert_eq!(tree.places().folder().unwrap_err(), Refusal::Missing);
    // It is there, and writable by others.
    tree.set_mountinfo(std::slice::from_ref(&tree.folder));
    fs::set_permissions(&tree.folder, fs::Permissions::from_mode(0o770)).unwrap();
    assert_eq!(tree.places().folder().unwrap_err(), Refusal::Writable);
    // It is there, and not the current user's.
    fs::set_permissions(&tree.folder, fs::Permissions::from_mode(0o700)).unwrap();
    let places = tree.places().folder_user(uid().wrapping_add(1));
    assert_eq!(places.folder().unwrap_err(), Refusal::Owner);
}

#[test]
fn a_mountinfo_that_cannot_be_read_is_refused() {
    let tree = Tree::new();
    fs::remove_file(&tree.mountinfo).unwrap();
    assert_eq!(tree.places().folder().unwrap_err(), Refusal::Missing);
}

#[test]
fn a_mountinfo_over_the_cap_is_refused() {
    let tree = Tree::new();
    fs::write(
        &tree.mountinfo,
        vec![b'x'; mountinfo::MAX_BYTES as usize + 1],
    )
    .unwrap();
    assert_eq!(tree.places().folder().unwrap_err(), Refusal::TooLarge);
}

#[test]
fn a_seam_that_cannot_be_applied_opens_nothing() {
    let tree = Tree::new();
    let relative_base = Places::sandbox(&PathBuf::from("base"), &tree.mountinfo);
    let relative_info = Places::sandbox(&tree.base, &PathBuf::from("mountinfo"));
    for places in [relative_base, relative_info] {
        assert_eq!(places.entries_dir().unwrap_err(), Refusal::Seam);
        assert_eq!(places.folder().unwrap_err(), Refusal::Seam);
    }
}

#[test]
fn the_entries_folder_is_opened_level_by_level() {
    let tree = Tree::new();
    assert!(tree.places().entries_dir().is_ok());
    // Not there at some level.
    let share = tree.base.join("usr/share/hyprnux");
    fs::remove_dir_all(share.join("store")).unwrap();
    assert_eq!(tree.places().entries_dir().unwrap_err(), Refusal::Missing);
}

#[test]
fn a_link_to_a_level_is_never_followed() {
    let tree = Tree::new();
    let usr = tree.base.join("usr");
    fs::rename(&usr, tree.base.join("elsewhere")).unwrap();
    symlink("elsewhere", &usr).unwrap();
    assert_eq!(tree.places().entries_dir().unwrap_err(), Refusal::Link);
}

#[test]
fn the_owner_rule_is_not_the_current_user_but_for_the_root_of_the_sandbox() {
    let me = Owner::NotUser(1000);
    // The sandbox shows root as 65534.
    assert!(me.accepts(65534, false));
    assert!(me.accepts(0, false));
    assert!(!me.accepts(1000, false));
    // The sandbox's own `/` is the person's tmpfs.
    assert!(me.accepts(1000, true));
    assert!(Owner::Is(7).accepts(7, false));
    assert!(!Owner::Is(7).accepts(8, false));
    assert!(!Owner::Is(7).accepts(8, true));
}

#[test]
fn the_levels_are_checked_for_the_group_and_others_write_bit() {
    let tree = Tree::new();
    for mode in [0o775, 0o757, 0o777, 0o722] {
        fs::set_permissions(
            tree.base.join("usr/share"),
            fs::Permissions::from_mode(mode),
        )
        .unwrap();
        assert_eq!(
            tree.places().entries_dir().unwrap_err(),
            Refusal::Writable,
            "{mode:o}"
        );
    }
}

#[test]
fn the_watched_folder_is_the_one_the_tail_names() {
    // `~/` + the tail the mount search looks for.
    assert_eq!(WATCH, format!("~/{}", mountinfo::TAIL.join("/")));
    assert_eq!(ENTRIES.join("/"), "usr/share/hyprnux/store/activation.d");
    assert_eq!(MOUNTINFO, "/proc/self/mountinfo");
}

#[test]
#[should_panic(expected = "Places::real() in a test")]
fn the_real_places_are_never_used_in_a_test() {
    let _ = Places::real();
}
