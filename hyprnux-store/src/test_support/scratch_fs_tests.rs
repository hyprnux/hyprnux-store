//! The scratch root and the placing of fixture stand-ins.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::panic::AssertUnwindSafe;
use std::path::Path;

use super::scratch_fs::{link_from_copy, place_fixture, private_root_in, writable};
use super::{fixtures_dir, scratch_root, Scratch};

#[test]
fn the_scratch_root_ends_in_test_scratch() {
    assert!(scratch_root().ends_with("test-scratch"));
}

/// Where the filesystems agree the stand-in is the fixture itself under a
/// second name; across them, a copy's (`ETXTBSY` is the same either way).
#[test]
fn a_fixture_is_placed_by_a_hard_link_to_itself_or_to_its_copy() {
    let scratch = Scratch::new("place-link");
    let fixture = fixtures_dir().join("fake-pacman");
    let dest = scratch.path().join("pacman");
    place_fixture(&fixture, &dest);
    let (a, b) = (
        fs::metadata(&fixture).unwrap(),
        fs::metadata(&dest).unwrap(),
    );
    if a.dev() == fs::metadata(scratch.path()).unwrap().dev() {
        assert_eq!((a.dev(), a.ino()), (b.dev(), b.ino()));
    } else {
        assert!(b.nlink() >= 2);
    }
    assert_eq!(fs::read(&fixture).unwrap(), fs::read(&dest).unwrap());
    assert_ne!(b.permissions().mode() & 0o100, 0);
}

/// What `place_fixture` falls back to across filesystems, run directly:
/// the copy is its own file with the fixture's bytes and an execute bit,
/// `dest` is a second name for it, and this process holds no descriptor on
/// it, so another test's fork cannot inherit one that fails a start with
/// `ETXTBSY`.
#[test]
fn a_fixture_placed_from_a_copy_is_an_executable_copy_no_descriptor_here_holds() {
    let scratch = Scratch::new("place-copy");
    let fixture = fixtures_dir().join("fake-pacman");
    let dest = scratch.path().join("pacman");
    link_from_copy(&fixture, &dest);
    link_from_copy(&fixture, &scratch.path().join("again"));

    let placed = fs::metadata(&dest).unwrap();
    let original = fs::metadata(&fixture).unwrap();
    assert_ne!(
        (placed.dev(), placed.ino()),
        (original.dev(), original.ino())
    );
    assert_eq!(fs::read(&dest).unwrap(), fs::read(&fixture).unwrap());
    assert_eq!(
        placed.permissions().mode() & 0o111,
        original.permissions().mode() & 0o111
    );
    assert_ne!(placed.permissions().mode() & 0o100, 0);
    // The copy, `dest` and `again`: one copy for both placings.
    assert!(placed.nlink() >= 3);
    assert_eq!(
        fs::metadata(scratch.path().join("again")).unwrap().ino(),
        placed.ino()
    );

    let held = fs::read_dir("/proc/self/fd")
        .unwrap()
        .flatten()
        .filter_map(|fd| fs::metadata(fd.path()).ok())
        .any(|meta| (meta.dev(), meta.ino()) == (placed.dev(), placed.ino()));
    assert!(!held, "this process holds a descriptor on the copy");
}

#[test]
fn the_system_temporary_folder_is_used_through_a_private_folder_only() {
    let scratch = Scratch::new("private-root");
    let uid = rustix::process::geteuid().as_raw();
    let root = private_root_in(scratch.path(), uid);
    assert!(root.ends_with("test-scratch"));
    let parent = root.parent().unwrap();
    assert_eq!(fs::metadata(parent).unwrap().mode() & 0o777, 0o700);
    // Again: the folder it made is accepted.
    assert_eq!(private_root_in(scratch.path(), uid), root);
    // Another user's, or one others can write, is refused.
    let refuses = |base: &Path, uid| {
        std::panic::catch_unwind(AssertUnwindSafe(|| private_root_in(base, uid))).is_err()
    };
    assert!(refuses(scratch.path(), uid + 1));
    fs::set_permissions(parent, fs::Permissions::from_mode(0o770)).unwrap();
    assert!(refuses(scratch.path(), uid));
}

#[test]
fn a_place_is_writable_when_a_folder_can_be_made_in_it() {
    let scratch = Scratch::new("writable");
    assert!(writable(&scratch.path().join("new/deeper")));
    let shut = scratch.path().join("shut");
    fs::create_dir(&shut).unwrap();
    fs::set_permissions(&shut, fs::Permissions::from_mode(0o500)).unwrap();
    // Present, yet nothing can be made in it (root is not held back).
    assert_eq!(writable(&shut), rustix::process::geteuid().is_root());
}
