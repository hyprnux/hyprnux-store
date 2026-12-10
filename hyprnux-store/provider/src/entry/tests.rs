use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;

use super::*;
use crate::places::Owner;
use crate::testing::Tree;

fn id(text: &str) -> EntryId {
    text.parse().expect("a valid id")
}

fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn an_id_is_a_lowercase_word_of_at_most_32_characters() {
    let longest = "a".repeat(ID_MAX);
    for good in ["demo", "a", "my-pkg2", "d-", longest.as_str()] {
        assert!(good.parse::<EntryId>().is_ok(), "{good}");
    }
    let too_long = "a".repeat(ID_MAX + 1);
    for bad in [
        "",
        "Demo",
        "1demo",
        "-demo",
        "de_mo",
        "de mo",
        "démo",
        "demo.json",
        "../demo",
        "demo/x",
        "demo\n",
        too_long.as_str(),
    ] {
        assert!(bad.parse::<EntryId>().is_err(), "{bad:?}");
    }
}

#[test]
fn an_entry_that_is_there_is_taken() {
    let tree = Tree::new();
    tree.demo("demo");
    assert_eq!(check(&tree.places(), &id("demo")), Ok(()));
}

#[test]
fn an_entry_that_is_not_there_is_missing() {
    let tree = Tree::new();
    tree.demo("demo");
    assert_eq!(check(&tree.places(), &id("other")), Err(Refusal::Missing));
}

#[test]
fn a_file_writable_by_the_group_or_others_is_refused() {
    let tree = Tree::new();
    for mode in [0o664, 0o646, 0o666, 0o620, 0o602] {
        let path = tree.demo("demo");
        chmod(&path, mode);
        assert_eq!(
            check(&tree.places(), &id("demo")),
            Err(Refusal::Writable),
            "{mode:o}"
        );
    }
    // Read by others is no problem.
    chmod(&tree.demo("demo"), 0o444);
    assert_eq!(check(&tree.places(), &id("demo")), Ok(()));
}

#[test]
fn a_link_is_never_followed() {
    let tree = Tree::new();
    let real = tree.demo("real");
    symlink(&real, tree.entries.join("demo.json")).unwrap();
    assert_eq!(check(&tree.places(), &id("demo")), Err(Refusal::Link));
    // Nor is one that points nowhere.
    symlink(tree.base.join("nowhere"), tree.entries.join("lost.json")).unwrap();
    assert_eq!(check(&tree.places(), &id("lost")), Err(Refusal::Link));
}

#[test]
fn a_name_that_is_not_a_regular_file_is_refused() {
    let tree = Tree::new();
    fs::create_dir(tree.entries.join("demo.json")).unwrap();
    assert_eq!(check(&tree.places(), &id("demo")), Err(Refusal::NotRegular));
}

#[test]
fn a_file_of_over_4_kib_is_refused() {
    let tree = Tree::new();
    let frame = |pad: usize| {
        format!(
            "{{\"v\":1,\"id\":\"demo\",\"pad\":\"{}\"}}",
            "x".repeat(pad)
        )
    };
    let overhead = frame(0).len();
    let exact = frame(ENTRY_BYTES_MAX as usize - overhead);
    assert_eq!(exact.len() as u64, ENTRY_BYTES_MAX);
    tree.entry("demo.json", &exact);
    assert_eq!(check(&tree.places(), &id("demo")), Ok(()));
    tree.entry("demo.json", &frame(ENTRY_BYTES_MAX as usize - overhead + 1));
    assert_eq!(check(&tree.places(), &id("demo")), Err(Refusal::TooLarge));
}

#[test]
fn a_file_that_is_not_an_entry_is_refused() {
    let tree = Tree::new();
    for text in [
        "",
        "not json",
        "[]",
        "\"demo\"",
        "{}",
        r#"{"id":"demo"}"#,
        r#"{"v":1}"#,
        r#"{"v":2,"id":"demo"}"#,
        r#"{"v":"1","id":"demo"}"#,
        r#"{"v":1,"id":"other"}"#,
        r#"{"v":1,"id":7}"#,
    ] {
        tree.entry("demo.json", text);
        assert_eq!(
            check(&tree.places(), &id("demo")),
            Err(Refusal::Content),
            "{text}"
        );
    }
    // What else the file holds is the service's to judge.
    tree.entry("demo.json", r#"{"v":1,"id":"demo","unit":"x"}"#);
    assert_eq!(check(&tree.places(), &id("demo")), Ok(()));
}

#[test]
fn a_level_writable_by_the_group_or_others_is_refused() {
    for level in [
        "usr",
        "usr/share",
        "usr/share/hyprnux",
        "usr/share/hyprnux/store",
    ] {
        let tree = Tree::new();
        tree.demo("demo");
        chmod(&tree.base.join(level), 0o775);
        assert_eq!(
            check(&tree.places(), &id("demo")),
            Err(Refusal::Writable),
            "{level}"
        );
        chmod(&tree.base.join(level), 0o757);
        assert_eq!(
            check(&tree.places(), &id("demo")),
            Err(Refusal::Writable),
            "{level}"
        );
    }
    // The folder itself, and the root the seam stands on.
    for level in ["usr/share/hyprnux/store/activation.d", ""] {
        let tree = Tree::new();
        tree.demo("demo");
        chmod(&tree.base.join(level), 0o775);
        assert_eq!(
            check(&tree.places(), &id("demo")),
            Err(Refusal::Writable),
            "{level:?}"
        );
    }
}

#[test]
fn a_link_on_the_way_is_never_followed() {
    let tree = Tree::new();
    tree.demo("demo");
    let share = tree.base.join("usr/share");
    fs::rename(share.join("hyprnux"), share.join("moved")).unwrap();
    symlink("moved", share.join("hyprnux")).unwrap();
    assert_eq!(check(&tree.places(), &id("demo")), Err(Refusal::Link));
    assert!(list(&tree.places()).is_empty());
}

#[test]
fn the_folder_that_is_not_there_is_missing() {
    let tree = Tree::new();
    fs::remove_dir(&tree.entries).unwrap();
    assert_eq!(check(&tree.places(), &id("demo")), Err(Refusal::Missing));
    assert!(list(&tree.places()).is_empty());
}

#[test]
fn files_of_the_wrong_owner_are_refused() {
    let tree = Tree::new();
    tree.demo("demo");
    // The tree is the test's: asking for another owner refuses it, and so
    // does the system's rule (anyone but the current user) when the files
    // are the current user's, as the files of a person's own are.
    for owner in [Owner::Is(uid().wrapping_add(1)), Owner::NotUser(uid())] {
        let places = tree.places().owned_by(owner);
        assert_eq!(
            check(&places, &id("demo")),
            Err(Refusal::Owner),
            "{owner:?}"
        );
        assert!(list(&places).is_empty(), "{owner:?}");
    }
}

#[test]
fn a_file_of_another_owner_than_its_folders_is_refused() {
    // The folders may be accepted by the rule while the file is not: the
    // rule is applied to the file on its own.
    let tree = Tree::new();
    tree.demo("demo");
    let dir = tree.places().entries_dir().unwrap();
    let owner = Owner::Is(uid().wrapping_add(1));
    assert_eq!(
        check_file(&dir, "demo.json", "demo", owner),
        Err(Refusal::Owner)
    );
    assert_eq!(
        check_file(&dir, "demo.json", "demo", Owner::Is(uid())),
        Ok(())
    );
}

#[test]
fn a_seam_that_cannot_be_applied_opens_nothing() {
    let tree = Tree::new();
    tree.demo("demo");
    let places = Places::sandbox(Path::new("relative/base"), &tree.mountinfo);
    assert_eq!(check(&places, &id("demo")), Err(Refusal::Seam));
    assert!(list(&places).is_empty());
    let places = Places::sandbox(&tree.base, Path::new("relative"));
    assert_eq!(places.folder().unwrap_err(), Refusal::Seam);
}

#[test]
fn the_list_holds_the_valid_entries_sorted() {
    let tree = Tree::new();
    tree.demo("beta");
    tree.demo("alpha");
    tree.demo("gamma-2");
    // What is left out: other names, bad ids, bad content, a mode, a link, a
    // folder.
    tree.entry("readme.txt", "x");
    tree.entry("Upper.json", r#"{"v":1,"id":"Upper"}"#);
    tree.entry(".hidden.json", r#"{"v":1,"id":".hidden"}"#);
    tree.entry("liar.json", r#"{"v":1,"id":"other"}"#);
    tree.entry("empty.json", "");
    chmod(&tree.demo("loose"), 0o666);
    symlink(
        tree.entries.join("alpha.json"),
        tree.entries.join("link.json"),
    )
    .unwrap();
    fs::create_dir(tree.entries.join("dir.json")).unwrap();
    let ids: Vec<String> = list(&tree.places())
        .iter()
        .map(|id| id.as_str().to_string())
        .collect();
    assert_eq!(ids, ["alpha", "beta", "gamma-2"]);
}

#[test]
fn an_empty_folder_lists_nothing() {
    let tree = Tree::new();
    assert!(list(&tree.places()).is_empty());
}

#[test]
fn more_than_64_names_leave_the_whole_folder_out() {
    let tree = Tree::new();
    for number in 0..ENTRIES_MAX {
        tree.demo(&format!("e{number:02}"));
    }
    assert_eq!(list(&tree.places()).len(), crate::state::LISTED_MAX);
    tree.entry("one-more.txt", "x");
    assert!(list(&tree.places()).is_empty());
}

#[test]
fn a_snapshot_holds_at_most_what_its_keys_allow() {
    let tree = Tree::new();
    for number in 0..ENTRIES_MAX {
        tree.demo(&format!("e{number:02}"));
    }
    let ids = list(&tree.places());
    assert_eq!(ids.len(), 42);
    assert_eq!(ids[0].as_str(), "e00");
    assert_eq!(ids[41].as_str(), "e41");
}
