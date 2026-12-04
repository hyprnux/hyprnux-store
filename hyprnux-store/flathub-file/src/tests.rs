//! The Flathub file's checks: its text, and the walk to it.
//!
//! Every text is written here by hand (no recorded file, no fixtures
//! folder): the shape is Flathub's own `.flatpakrepo` with a short synthetic
//! `GPGKey`. The recorded real file is checked later, on the bench, by the
//! store's own tests. Nothing here starts a program.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use super::*;

const URL_LINE: &str = "Url=https://dl.flathub.org/repo/";
const KEY_LINE: &str = "GPGKey=mQINBFlD2sABEADsiUZUOYBg1UdD+/AAAAAAkQ==";

/// Written by hand after Flathub's own file, its key shortened. The real
/// recording comes later, on the bench.
const FLATHUB_TEXT: &str = "[Flatpak Repo]
Title=Flathub
Url=https://dl.flathub.org/repo/
Homepage=https://flathub.org/
Comment=Central repository of Flatpak applications
Description=Central repository of Flatpak applications
Icon=https://dl.flathub.org/repo/logo.svg
GPGKey=mQINBFlD2sABEADsiUZUOYBg1UdD+/AAAAAAkQ==
";

/// A `[Flatpak Repo]` group with `lines` under it.
fn text_with(lines: &[&str]) -> String {
    let mut text = String::from("[Flatpak Repo]\n");
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    text
}

fn refusal_of(text: &str) -> Result<(), ContentRefusal> {
    check_contents(text.as_bytes())
}

// What the file is, as constants.

#[test]
fn the_file_and_its_address_are_literal() {
    assert_eq!(FLATHUB_FILE, "/usr/share/hyprnux-store/flathub.flatpakrepo");
    assert_eq!(FLATHUB_URL, "https://dl.flathub.org/repo/");
    assert_eq!(FLATHUB_REMOTE_NAME, "flathub");
    assert_eq!(MAX_FILE_BYTES, 16 * 1024);
    assert_eq!(
        FileRoot::system(),
        FileRoot {
            root: PathBuf::from("/"),
            owner: 0
        },
        "root's, from /"
    );
    assert_eq!(
        FileRoot::system().file(),
        PathBuf::from(FLATHUB_FILE),
        "the constant and the walk name the same file"
    );
}

/// The crate runs nothing: its source names no process API.
#[test]
fn no_program_is_started_here() {
    let source = include_str!("lib.rs");
    for word in ["std::process", "Command", "spawn", "exec"] {
        assert!(!source.contains(word), "lib.rs names {word}");
    }
}

#[test]
fn every_refusal_says_why() {
    use ContentRefusal::*;
    let all = [
        NotUtf8,
        ControlCharacter,
        OutsideGroup,
        DuplicateGroup,
        OtherGroup,
        BadLine,
        DuplicateKey,
        UnknownKey,
        NoGroup,
        OtherUrl,
        NoKey,
    ];
    let said: BTreeSet<String> = all.iter().map(ToString::to_string).collect();
    assert_eq!(said.len(), all.len(), "one sentence each");
    assert!(said.iter().all(|line| !line.is_empty()));
    assert!(FileRefusal::Missing.to_string().contains("not there"));
    assert!(FileRefusal::Unsafe("usr: writable".into())
        .to_string()
        .contains("usr: writable"));
    assert!(FileRefusal::Content(NoKey)
        .to_string()
        .contains(&NoKey.to_string()));
}

// The text.

#[test]
fn a_flathub_file_passes() {
    assert_eq!(refusal_of(FLATHUB_TEXT), Ok(()));
    assert_eq!(refusal_of(&text_with(&[URL_LINE, KEY_LINE])), Ok(()));
    // Comments, blank lines and a leading blank are GLib's too.
    let commented = format!("# Flathub\n\n{}", text_with(&["  # x", URL_LINE, KEY_LINE]));
    assert_eq!(refusal_of(&commented), Ok(()));
    // No final newline.
    assert_eq!(refusal_of(FLATHUB_TEXT.trim_end_matches('\n')), Ok(()));
    // Every key a Flathub file may hold, in another order.
    let shuffled = text_with(&[
        KEY_LINE,
        "Icon=https://dl.flathub.org/repo/logo.svg",
        "Description=x",
        "Comment=x",
        "Homepage=https://flathub.org/",
        URL_LINE,
        "Title=Flathub",
    ]);
    assert_eq!(refusal_of(&shuffled), Ok(()));
}

#[test]
fn a_second_group_is_refused() {
    let again = format!(
        "{}[Flatpak Repo]\nTitle=x\n",
        text_with(&[URL_LINE, KEY_LINE])
    );
    assert_eq!(refusal_of(&again), Err(ContentRefusal::DuplicateGroup));
    // GLib merges two groups of one name: a late Url would win there.
    let late_url = format!(
        "{}[Flatpak Repo]\nUrl=https://evil.example/repo/\n",
        text_with(&[URL_LINE, KEY_LINE])
    );
    assert_eq!(refusal_of(&late_url), Err(ContentRefusal::DuplicateGroup));
}

#[test]
fn a_key_twice_is_refused() {
    use ContentRefusal::DuplicateKey;
    // GLib keeps the last: the evil one would win.
    let two_urls = text_with(&[URL_LINE, KEY_LINE, "Url=https://evil.example/repo/"]);
    assert_eq!(refusal_of(&two_urls), Err(DuplicateKey));
    // A second, empty key can't blank the first.
    assert_eq!(
        refusal_of(&text_with(&[URL_LINE, KEY_LINE, "GPGKey="])),
        Err(DuplicateKey)
    );
    assert_eq!(
        refusal_of(&text_with(&[URL_LINE, KEY_LINE, "GPGKey=AAAA"])),
        Err(DuplicateKey)
    );
    assert_eq!(
        refusal_of(&text_with(&[URL_LINE, KEY_LINE, "Title=a", "Title=b"])),
        Err(DuplicateKey)
    );
}

#[test]
fn an_unknown_key_is_refused() {
    use ContentRefusal::{BadLine, UnknownKey};
    for line in [
        "Filter=/etc/x",
        "NoGpgVerify=true",
        "url=https://dl.flathub.org/repo/",
    ] {
        assert_eq!(
            refusal_of(&text_with(&[URL_LINE, KEY_LINE, line])),
            Err(UnknownKey),
            "{line}"
        );
    }
    // A translated key is read by GLib as a locale of the key.
    assert_eq!(
        refusal_of(&text_with(&[
            URL_LINE,
            KEY_LINE,
            "Url[fr]=https://evil.example/"
        ])),
        Err(BadLine)
    );
}

#[test]
fn a_carriage_return_or_a_control_character_is_refused() {
    use ContentRefusal::ControlCharacter;
    let crlf = text_with(&[URL_LINE, KEY_LINE]).replace('\n', "\r\n");
    assert_eq!(refusal_of(&crlf), Err(ControlCharacter));
    // One stray `\r`, where GLib would read the Url differently.
    assert_eq!(
        refusal_of(&text_with(&[URL_LINE, KEY_LINE, "Title=a\rb"])),
        Err(ControlCharacter)
    );
    assert_eq!(
        refusal_of(&text_with(&[URL_LINE, KEY_LINE, "Title=a\x1bb"])),
        Err(ControlCharacter)
    );
    assert_eq!(
        refusal_of(&text_with(&[URL_LINE, KEY_LINE, "Title=a\0b"])),
        Err(ControlCharacter)
    );
    assert_eq!(
        refusal_of(&text_with(&[URL_LINE, KEY_LINE, "Title=a\tb"])),
        Err(ControlCharacter)
    );
}

#[test]
fn another_url_is_refused() {
    use ContentRefusal::{BadLine, OtherUrl};
    for url in [
        "https://evil.example/repo/",
        "http://dl.flathub.org/repo/",
        "https://dl.flathub.org/repo",
        "https://dl.flathub.org/repo//",
        "https://dl.flathub.org/repo/x",
        "https://dl.flathub.org@evil.example/repo/",
        "https://dl.flathub.org.evil.example/repo/",
        "https://DL.flathub.org/repo/",
        "https://dl.flathub.org:443/repo/",
        " https://dl.flathub.org/repo/",
        "https://dl.flathub.org/repo/ ",
        "",
    ] {
        let line = format!("Url={url}");
        assert_eq!(
            refusal_of(&text_with(&[&line, KEY_LINE])),
            Err(OtherUrl),
            "{url:?}"
        );
    }
    // No Url at all.
    assert_eq!(refusal_of(&text_with(&[KEY_LINE])), Err(OtherUrl));
    // A space around the `=` makes another key name, which GLib trims.
    assert_eq!(
        refusal_of(&text_with(&[
            "Url = https://dl.flathub.org/repo/",
            KEY_LINE
        ])),
        Err(BadLine)
    );
}

#[test]
fn a_missing_or_bad_key_is_refused() {
    use ContentRefusal::NoKey;
    assert_eq!(refusal_of(&text_with(&[URL_LINE])), Err(NoKey));
    assert_eq!(refusal_of(&text_with(&[URL_LINE, "GPGKey="])), Err(NoKey));
    for key in [
        "=",
        "====",
        "not base64",
        " AAAA",
        "AAAA ",
        "AAA===",
        "A=A",
        "AA\u{e9}A",
        "AAAA-AAAA",
    ] {
        let line = format!("GPGKey={key}");
        assert_eq!(
            refusal_of(&text_with(&[URL_LINE, &line])),
            Err(NoKey),
            "{key:?}"
        );
    }
    for key in ["AAAA", "AAA=", "AA==", "mQINBFlD2sABEADs+/Zz09"] {
        let line = format!("GPGKey={key}");
        assert_eq!(
            refusal_of(&text_with(&[URL_LINE, &line])),
            Ok(()),
            "{key:?}"
        );
    }
}

/// What GLib would read differently, or that isn't a Flathub file at all.
#[test]
fn a_file_that_is_no_single_flatpak_repo_group_is_refused() {
    use ContentRefusal::*;
    let outside = format!(
        "Url=https://evil.example/\n{}",
        text_with(&[URL_LINE, KEY_LINE])
    );
    for (text, refusal) in [
        (outside, OutsideGroup),
        (
            format!("[Other]\n{}", text_with(&[URL_LINE, KEY_LINE])),
            OtherGroup,
        ),
        (
            format!("{}[Other]\n", text_with(&[URL_LINE, KEY_LINE])),
            OtherGroup,
        ),
        ("[Flatpak Repo\nUrl=x\n".to_owned(), OtherGroup),
        ("[Flatpak Repo] \nUrl=x\n".to_owned(), OtherGroup),
        ("[flatpak repo]\nUrl=x\n".to_owned(), OtherGroup),
        ("[]\n".to_owned(), OtherGroup),
        (text_with(&[URL_LINE, KEY_LINE, "Title"]), BadLine),
        (text_with(&[URL_LINE, KEY_LINE, "=x"]), BadLine),
        (text_with(&[URL_LINE, KEY_LINE, "Ti tle=x"]), BadLine),
        (String::new(), NoGroup),
        ("# only a comment\n\n".to_owned(), NoGroup),
    ] {
        assert_eq!(refusal_of(&text), Err(refusal), "{text:?}");
    }
}

#[test]
fn a_text_that_is_not_utf8_is_refused() {
    use ContentRefusal::NotUtf8;
    assert_eq!(check_contents(b"[Flatpak Repo]\n\xff\n"), Err(NotUtf8));
    let mut bytes = FLATHUB_TEXT.as_bytes().to_vec();
    bytes.extend_from_slice(b"Title=\xc3\x28\n");
    assert_eq!(check_contents(&bytes), Err(NotUtf8));
}

#[test]
fn is_flathub_url_is_exact() {
    assert!(is_flathub_url(FLATHUB_URL));
    assert!(is_flathub_url("https://dl.flathub.org/repo/"));
    assert!(is_flathub_url("https://dl.flathub.org/repo"));
    assert!(is_flathub_url(FLATHUB_URL.trim_end_matches('/')));
    for url in [
        "",
        "/",
        "https://dl.flathub.org",
        "https://dl.flathub.org/",
        "https://dl.flathub.org/repo//",
        "http://dl.flathub.org/repo/",
        "https://DL.flathub.org/repo/",
        "https://dl.flathub.org:443/repo/",
        "https://dl.flathub.org/repo/x",
        "https://dl.flathub.org/rep",
        "https://dl.flathub.org/repo?x=1",
        "https://dl.flathub.org/repo/#x",
        "https://dl.flathub.org.evil.example/repo/",
        "https://dl.flathub.org@evil.example/repo/",
        "https://evil.example/repo/",
        " https://dl.flathub.org/repo/",
        "https://dl.flathub.org/repo/ ",
        "https://dl.flathub.org/repo/\n",
        "https://dl.flathub.org/repo\n",
        "https://flathub.org/repo/",
        "https://dl.flathub.org/beta-repo/",
        "file:///usr/share/hyprnux-store/flathub.flatpakrepo",
    ] {
        assert!(!is_flathub_url(url), "{url:?}");
    }
}

// The walk.

static NEXT: AtomicU32 = AtomicU32::new(0);

/// The folder the package's `check()` gives the tests (under `$srcdir`):
/// there the tree is read-only.
const SCRATCH_VAR: &str = "HYPRNUX_FLATHUB_FILE_TEST_DIR";

/// Where the tests' folders live, never `/tmp`: [`SCRATCH_VAR`] when set
/// (an absolute path, or the tests stop), else `CARGO_TARGET_TMPDIR` when
/// Cargo sets it (integration tests only), else the crate's
/// `target/tmp`.
fn scratch_base() -> PathBuf {
    if let Some(dir) = std::env::var_os(SCRATCH_VAR) {
        let dir = PathBuf::from(dir);
        assert!(dir.is_absolute(), "{SCRATCH_VAR} is not an absolute path");
        return dir;
    }
    if let Some(dir) = option_env!("CARGO_TARGET_TMPDIR") {
        return PathBuf::from(dir);
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest.join("target/tmp")
}

/// A fresh folder for one test, removed when dropped, permissions restored
/// first so a closed folder leaves nothing stuck.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let dir = scratch_base().join(format!(
            "flathub-file-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        remove_tree(&dir);
        fs::create_dir_all(&dir).expect("create the test folder");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        remove_tree(&self.dir);
    }
}

fn remove_tree(dir: &Path) {
    fn open_up(dir: &Path) {
        let Ok(meta) = fs::symlink_metadata(dir) else {
            return;
        };
        if !meta.is_dir() {
            return;
        }
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                open_up(&entry.path());
            }
        }
    }
    open_up(dir);
    let _ = fs::remove_dir_all(dir);
}

fn mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn folder(path: &Path) {
    fs::create_dir(path).unwrap();
    mode(path, 0o755);
}

fn write_file(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    mode(path, 0o644);
}

/// A root folder only, `0755`, this user's: what `/` is in a test.
fn bare_root(label: &str) -> (Scratch, FileRoot) {
    let scratch = Scratch::new(label);
    let owner = fs::metadata(&scratch.dir).unwrap().uid();
    let root = FileRoot {
        root: scratch.dir.join("root"),
        owner,
    };
    folder(&root.root);
    (scratch, root)
}

/// The folders of [`FLATHUB_DIRS`], the first `count` of them.
fn make_dirs(root: &FileRoot, count: usize) -> PathBuf {
    let mut path = root.root.clone();
    for dir in FLATHUB_DIRS.iter().take(count) {
        path.push(dir.to_str().unwrap());
        folder(&path);
    }
    path
}

/// A full tree: the folders and the file, this user's, `0755`/`0644`.
fn tree(label: &str, bytes: &[u8]) -> (Scratch, FileRoot) {
    let (scratch, root) = bare_root(label);
    make_dirs(&root, FLATHUB_DIRS.len());
    write_file(&root.file(), bytes);
    (scratch, root)
}

/// The walk's reason for a refusal; fails on anything else.
fn unsafe_reason(result: Result<(), FileRefusal>) -> String {
    match result {
        Err(FileRefusal::Unsafe(why)) => why,
        other => panic!("expected an unsafe refusal, got {other:?}"),
    }
}

#[test]
fn a_good_tree_passes() {
    let (_scratch, root) = tree("good", FLATHUB_TEXT.as_bytes());
    assert_eq!(check(&root), Ok(()));
    assert!(root
        .file()
        .ends_with("usr/share/hyprnux-store/flathub.flatpakrepo"));
}

/// Writable by the group or by others, the file, any folder above it or
/// the root: each is refused, and the reason names the one that failed.
#[test]
fn a_folder_or_file_others_can_write_is_refused() {
    let (_scratch, root) = tree("writable", FLATHUB_TEXT.as_bytes());
    let file = root.file();
    let store = file.parent().unwrap().to_path_buf();
    let share = store.parent().unwrap().to_path_buf();
    let usr = share.parent().unwrap().to_path_buf();

    for bits in [0o664, 0o662, 0o666] {
        mode(&file, bits);
        assert!(
            unsafe_reason(check(&root)).starts_with("flathub.flatpakrepo"),
            "file {bits:o}"
        );
    }
    mode(&file, 0o644);
    for bits in [0o775, 0o757, 0o777, 0o1777] {
        mode(&store, bits);
        assert!(
            unsafe_reason(check(&root)).starts_with("hyprnux-store"),
            "folder {bits:o}"
        );
    }
    mode(&store, 0o755);
    mode(&share, 0o775);
    assert!(
        unsafe_reason(check(&root)).starts_with("share"),
        "a folder above it"
    );
    mode(&share, 0o755);
    mode(&usr, 0o777);
    assert!(unsafe_reason(check(&root)).starts_with("usr"), "usr");
    mode(&usr, 0o755);
    mode(&root.root, 0o777);
    assert!(
        unsafe_reason(check(&root)).starts_with("/:"),
        "the root itself"
    );
    mode(&root.root, 0o755);
    assert_eq!(check(&root), Ok(()), "nothing else was wrong");
}

/// Not the owner the walk trusts (root on the real system): the file, or a
/// folder of it.
#[test]
fn another_owner_is_refused() {
    let (_scratch, root) = tree("owner", FLATHUB_TEXT.as_bytes());
    assert_eq!(check(&root), Ok(()));
    let other = FileRoot {
        owner: root.owner + 1,
        ..root.clone()
    };
    assert!(
        !unsafe_reason(check(&other)).is_empty(),
        "not the trusted owner"
    );
}

#[test]
fn the_size_cap_is_16_kib() {
    let mut at_cap = FLATHUB_TEXT.as_bytes().to_vec();
    assert!(at_cap.len() < MAX_FILE_BYTES as usize);
    at_cap.resize(MAX_FILE_BYTES as usize, b'\n');
    let (_scratch, root) = tree("cap", &at_cap);
    assert_eq!(check(&root), Ok(()), "16 KiB exactly");

    let mut over = at_cap;
    over.push(b'\n');
    let (_scratch, root) = tree("over", &over);
    let why = unsafe_reason(check(&root));
    assert!(why.contains("over"), "{why}");
}

/// A link in the file, a folder or the root: refused, even to a good copy
/// and even dangling (a dangling one is no "missing" file).
#[test]
fn a_link_anywhere_is_refused() {
    let (_good_scratch, good) = tree("link-target", FLATHUB_TEXT.as_bytes());
    let good_file = good.file();
    let good_store = good_file.parent().unwrap().to_path_buf();
    let good_share = good_store.parent().unwrap().to_path_buf();
    let nowhere = good.root.join("nowhere");

    // The file.
    let (_scratch, root) = bare_root("link-file");
    let store = make_dirs(&root, FLATHUB_DIRS.len());
    symlink(&good_file, store.join("flathub.flatpakrepo")).unwrap();
    assert!(unsafe_reason(check(&root)).contains("flathub.flatpakrepo"));

    // The file, dangling.
    let (_scratch, root) = bare_root("link-file-dangling");
    let store = make_dirs(&root, FLATHUB_DIRS.len());
    symlink(&nowhere, store.join("flathub.flatpakrepo")).unwrap();
    assert!(unsafe_reason(check(&root)).contains("flathub.flatpakrepo"));

    // Its own folder.
    let (_scratch, root) = bare_root("link-store");
    make_dirs(&root, 2);
    symlink(&good_store, root.root.join("usr/share/hyprnux-store")).unwrap();
    assert!(unsafe_reason(check(&root)).contains("hyprnux-store"));

    // Its own folder, dangling.
    let (_scratch, root) = bare_root("link-store-dangling");
    make_dirs(&root, 2);
    symlink(&nowhere, root.root.join("usr/share/hyprnux-store")).unwrap();
    assert!(unsafe_reason(check(&root)).contains("hyprnux-store"));

    // A folder in the middle.
    let (_scratch, root) = bare_root("link-share");
    make_dirs(&root, 1);
    symlink(&good_share, root.root.join("usr/share")).unwrap();
    assert!(unsafe_reason(check(&root)).contains("share"));

    // The first folder under the root.
    let (_scratch, root) = bare_root("link-usr");
    symlink(good.root.join("usr"), root.root.join("usr")).unwrap();
    assert!(unsafe_reason(check(&root)).contains("usr"));

    // The root itself.
    let (scratch, root) = bare_root("link-root");
    let through = FileRoot {
        root: scratch.dir.join("through"),
        owner: root.owner,
    };
    symlink(&good.root, &through.root).unwrap();
    assert!(!unsafe_reason(check(&through)).is_empty());
    // The same tree, reached without the link, is fine.
    assert_eq!(check(&good), Ok(()));
}

/// Where a folder or the file is another kind of thing.
#[test]
fn something_that_is_no_file_or_folder_is_refused() {
    // A folder where the file should be.
    let (_scratch, root) = bare_root("dir-for-file");
    let store = make_dirs(&root, FLATHUB_DIRS.len());
    folder(&store.join("flathub.flatpakrepo"));
    let why = unsafe_reason(check(&root));
    assert!(why.contains("not a regular file"), "{why}");

    // A file where a folder should be.
    let (_scratch, root) = bare_root("file-for-dir");
    let share = make_dirs(&root, 2);
    write_file(&share.join("hyprnux-store"), FLATHUB_TEXT.as_bytes());
    assert!(unsafe_reason(check(&root)).contains("hyprnux-store"));
}

#[test]
fn a_missing_file_or_folder_says_so() {
    // The file.
    let (_scratch, root) = bare_root("missing-file");
    make_dirs(&root, FLATHUB_DIRS.len());
    assert_eq!(check(&root), Err(FileRefusal::Missing));

    // Its folder, then the ones above it.
    for count in 0..FLATHUB_DIRS.len() {
        let (_scratch, root) = bare_root(&format!("missing-dir-{count}"));
        make_dirs(&root, count);
        assert_eq!(check(&root), Err(FileRefusal::Missing), "{count} folders");
    }

    // A root that is not there is a walk that can't start, not an absent
    // store.
    let (scratch, _root) = bare_root("missing-root");
    let nowhere = FileRoot {
        root: scratch.dir.join("nowhere"),
        owner: 0,
    };
    assert!(!unsafe_reason(check(&nowhere)).is_empty());
}

/// The walk passes, then the text is judged, and the text's refusal is the
/// text's, not the walk's.
#[test]
fn the_text_is_checked_after_the_walk() {
    let other_url = FLATHUB_TEXT.replace(FLATHUB_URL, "https://evil.example/repo/");
    let no_key = text_with(&[URL_LINE]);
    let two_groups = format!("{FLATHUB_TEXT}[Flatpak Repo]\nTitle=x\n");
    let two_urls = format!("{FLATHUB_TEXT}Url=https://evil.example/repo/\n");
    let unknown = format!("{FLATHUB_TEXT}Filter=/etc/x\n");
    let crlf = FLATHUB_TEXT.replace('\n', "\r\n");
    let mut not_utf8 = FLATHUB_TEXT.as_bytes().to_vec();
    not_utf8.extend_from_slice(b"Title=\xff\n");
    for (label, bytes, refusal) in [
        ("url", other_url.into_bytes(), ContentRefusal::OtherUrl),
        ("key", no_key.into_bytes(), ContentRefusal::NoKey),
        (
            "groups",
            two_groups.into_bytes(),
            ContentRefusal::DuplicateGroup,
        ),
        ("twice", two_urls.into_bytes(), ContentRefusal::DuplicateKey),
        ("unknown", unknown.into_bytes(), ContentRefusal::UnknownKey),
        ("cr", crlf.into_bytes(), ContentRefusal::ControlCharacter),
        ("utf8", not_utf8, ContentRefusal::NotUtf8),
        ("empty", Vec::new(), ContentRefusal::NoGroup),
    ] {
        let (_scratch, root) = tree(&format!("text-{label}"), &bytes);
        assert_eq!(check(&root), Err(FileRefusal::Content(refusal)), "{label}");
    }
}
