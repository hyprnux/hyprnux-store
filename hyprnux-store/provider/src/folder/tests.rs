use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};

use super::*;
use crate::testing::Tree;

fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

fn chmod(path: &std::path::Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn the_folder_is_opened_when_it_is_the_users_and_closed_to_others() {
    let tree = Tree::new();
    assert!(Folder::open(&tree.folder, uid()).is_ok());
    assert_eq!(
        Folder::open(&tree.folder, uid().wrapping_add(1)).unwrap_err(),
        Refusal::Owner
    );
    for mode in [0o770, 0o707, 0o777, 0o720, 0o702] {
        chmod(&tree.folder, mode);
        assert_eq!(
            Folder::open(&tree.folder, uid()).unwrap_err(),
            Refusal::Writable,
            "{mode:o}"
        );
    }
    chmod(&tree.folder, 0o755);
    assert!(Folder::open(&tree.folder, uid()).is_ok());
}

#[test]
fn a_folder_that_is_not_there_or_not_absolute_is_refused() {
    let tree = Tree::new();
    assert_eq!(
        Folder::open(&tree.base.join("nowhere"), uid()).unwrap_err(),
        Refusal::Missing
    );
    assert_eq!(
        Folder::open(Path::new("relative/activation"), uid()).unwrap_err(),
        Refusal::NotFolder
    );
    assert_eq!(
        Folder::open(&tree.folder.join("../activation"), uid()).unwrap_err(),
        Refusal::NotFolder
    );
}

#[test]
fn a_link_to_the_folder_is_never_followed() {
    let tree = Tree::new();
    let link = tree.base.join("link");
    symlink(&tree.folder, &link).unwrap();
    assert_eq!(Folder::open(&link, uid()).unwrap_err(), Refusal::Link);
    // Nor one on the way.
    let way = tree.base.join("way");
    symlink(tree.folder.parent().unwrap(), &way).unwrap();
    assert_eq!(
        Folder::open(&way.join("activation"), uid()).unwrap_err(),
        Refusal::Link
    );
}

#[test]
fn a_file_is_read_whole() {
    let tree = Tree::new();
    tree.put(STATE, "{\"v\":1}");
    assert_eq!(
        tree.open().read(STATE, STATE_BYTES_MAX),
        Taken::Bytes(b"{\"v\":1}".to_vec())
    );
    // Reading leaves it where it is.
    assert!(tree.read(STATE).is_some());
}

#[test]
fn a_file_that_is_not_there_is_absent() {
    let tree = Tree::new();
    assert_eq!(tree.open().read(STATE, STATE_BYTES_MAX), Taken::Absent);
}

#[test]
fn a_link_in_the_folder_is_never_read() {
    let tree = Tree::new();
    let target = tree.base.join("target.json");
    fs::write(&target, "{}").unwrap();
    symlink(&target, tree.folder.join(STATE)).unwrap();
    assert_eq!(
        tree.open().read(STATE, STATE_BYTES_MAX),
        Taken::Refused(Refusal::Link)
    );
}

#[test]
fn a_file_that_is_not_regular_is_never_read() {
    let tree = Tree::new();
    fs::create_dir(tree.folder.join(STATE)).unwrap();
    assert_eq!(
        tree.open().read(STATE, STATE_BYTES_MAX),
        Taken::Refused(Refusal::NotRegular)
    );
}

#[test]
fn a_file_writable_by_others_is_never_read() {
    let tree = Tree::new();
    let path = tree.state("{}");
    for mode in [0o660, 0o606, 0o666] {
        chmod(&path, mode);
        assert_eq!(
            tree.open().read(STATE, STATE_BYTES_MAX),
            Taken::Refused(Refusal::Writable),
            "{mode:o}"
        );
    }
}

#[test]
fn a_file_of_another_owner_is_never_read() {
    let tree = Tree::new();
    tree.state("{}");
    let folder = Folder {
        fd: rustix::fs::open(&tree.folder, DIR_FLAGS, Mode::empty()).unwrap(),
        uid: uid().wrapping_add(1),
    };
    assert_eq!(
        folder.read(STATE, STATE_BYTES_MAX),
        Taken::Refused(Refusal::Owner)
    );
}

#[test]
fn a_file_over_the_cap_is_never_read_and_one_at_the_cap_is() {
    let tree = Tree::new();
    tree.put(STATE, &"x".repeat(STATE_BYTES_MAX as usize));
    assert!(matches!(
        tree.open().read(STATE, STATE_BYTES_MAX),
        Taken::Bytes(bytes) if bytes.len() as u64 == STATE_BYTES_MAX
    ));
    tree.put(STATE, &"x".repeat(STATE_BYTES_MAX as usize + 1));
    assert_eq!(
        tree.open().read(STATE, STATE_BYTES_MAX),
        Taken::Refused(Refusal::TooLarge)
    );
}

#[test]
fn a_request_is_written_whole_and_leaves_no_other_file() {
    let tree = Tree::new();
    let body = br#"{"v":1,"op":"install","entry":"demo"}"#;
    assert_eq!(tree.open().put(REQUEST, body), Ok(Put::Written));
    assert_eq!(tree.names(), [REQUEST]);
    assert_eq!(tree.read(REQUEST).unwrap().as_bytes(), body);
    let mode = fs::metadata(tree.folder.join(REQUEST))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    // The same bytes read back through the folder, as the service would.
    assert_eq!(
        tree.open().read(REQUEST, REQUEST_BYTES_MAX),
        Taken::Bytes(body.to_vec())
    );
}

#[test]
fn a_request_never_replaces_one_that_is_there() {
    let tree = Tree::new();
    tree.put(REQUEST, "first");
    assert_eq!(tree.open().put(REQUEST, b"second"), Ok(Put::AlreadyThere));
    assert_eq!(tree.read(REQUEST).as_deref(), Some("first"));
    assert_eq!(tree.names(), [REQUEST]);
}

#[test]
fn a_request_is_not_written_through_a_link() {
    let tree = Tree::new();
    let target = tree.base.join("target");
    fs::write(&target, "keep").unwrap();
    symlink(&target, tree.folder.join(CANCEL)).unwrap();
    // The name is taken, by a link: nothing is replaced and nothing is
    // written through it.
    assert_eq!(tree.open().put(CANCEL, b"x"), Ok(Put::AlreadyThere));
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
    assert_eq!(tree.names(), [CANCEL]);
}

#[test]
fn a_request_over_the_cap_is_never_written() {
    let tree = Tree::new();
    let body = vec![b'x'; REQUEST_BYTES_MAX as usize + 1];
    assert_eq!(tree.open().put(REQUEST, &body), Err(Refusal::TooLarge));
    assert!(tree.names().is_empty());
    assert_eq!(tree.open().put(REQUEST, &body[1..]), Ok(Put::Written));
}

#[test]
fn a_name_is_consumed_once() {
    let tree = Tree::new();
    tree.put(RELOAD, "");
    let folder = tree.open();
    assert!(folder.consume(RELOAD));
    assert!(!folder.consume(RELOAD));
    assert!(tree.names().is_empty());
}

#[test]
fn a_folder_of_that_name_is_not_consumed() {
    let tree = Tree::new();
    fs::create_dir(tree.folder.join(RELOAD)).unwrap();
    assert!(!tree.open().consume(RELOAD));
    assert_eq!(tree.names(), [RELOAD]);
}

#[test]
fn the_words_are_the_services() {
    assert_eq!(
        [REQUEST, CANCEL, STATE, RELOAD],
        [
            "request.json",
            "cancel.json",
            "state.json",
            "reload.pending"
        ]
    );
}

#[test]
fn the_random_names_differ_and_are_16_hex_digits() {
    let one = random_hex().unwrap();
    let two = random_hex().unwrap();
    assert_ne!(one, two);
    for name in [one, two] {
        assert_eq!(name.len(), 16);
        assert!(name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    }
}
