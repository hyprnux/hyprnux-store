//! Tests of the database readers.
//!
//! The real shape comes from `tests/fixtures/pacman/syncdb/root/` (entries
//! of a real machine, `PROVENANCE.md` there). Everything hostile is built in
//! memory with `test_support::db`: a reader of untrusted archives is tested
//! by the archives it must not trust.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use tar::EntryType;

use super::desc::{self, provided_name, split_dependency};
use super::read::{read_gzip_tar, read_gzip_tar_with, Database, Limits};
use super::*;
use crate::backend::pacman::dbcopy::RuntimeDbCopy;
use crate::backend::pacman::vercmp::{without_description, DepOp, Depend};
use crate::backend::types::InstallReason;
use crate::backend::SystemRoot;
use crate::ident::{PackageName, RepoName, RepoPkg, GROUP_NAME_MAX};
use crate::test_support::db::{desc as desc_text, gzip, Tar};
use crate::test_support::{
    catalog_root, pacman_sandbox, runtime_fixture, syncdb_root, Scratch, TestPkg,
};

fn name(text: &str) -> PackageName {
    text.parse().unwrap()
}

fn repo(text: &str) -> RepoName {
    text.parse().unwrap()
}

fn pkg(text: &str) -> RepoPkg {
    text.parse().unwrap()
}

fn fixture_sync_dir() -> PathBuf {
    syncdb_root().pacman_sync_dir()
}

fn read_bytes(bytes: Vec<u8>) -> Result<Database, DbReadKind> {
    read_gzip_tar(bytes.as_slice(), Limits::default())
}

/// The package names a read produced, sorted.
fn names_of(database: &Database) -> Vec<String> {
    let mut names: Vec<String> = database
        .records
        .iter()
        .map(|record| record.name.to_string())
        .collect();
    names.sort();
    names
}

/// A database holding one package whose `desc` is `desc`.
fn one(desc: &str) -> Vec<u8> {
    gzip(&Tar::new().package("x", "1-1", desc).finish())
}

fn plain(name: &str) -> String {
    desc_text(name, "1-1", &[], &[], &[])
}

// ---------------------------------------------------------------- real data

#[test]
fn the_real_sync_databases_are_read() {
    let index = SyncIndex::read_dir(&fixture_sync_dir(), &[repo("core"), repo("extra")]).unwrap();
    assert_eq!(index.len(), 5);
    assert_eq!(index.skipped(), Skipped::default());

    let jack = index.get(&pkg("extra/pipewire-jack")).unwrap();
    assert_eq!(jack.repo, repo("extra"));
    assert_eq!(jack.record.version.as_str(), "1:1.6.9-1");
    let conflicts: Vec<(&str, bool)> = jack
        .record
        .conflicts
        .iter()
        .map(|c| (c.name.as_str(), c.constrained))
        .collect();
    assert_eq!(
        conflicts,
        [
            ("jack", false),
            ("jack2", false),
            ("pipewire-jack-client", false)
        ]
    );
    // `libjack.so=0-64` provides `libjack.so`.
    let provides: Vec<&str> = jack.record.provides.iter().map(|n| n.as_str()).collect();
    assert_eq!(
        provides,
        ["jack", "libjack.so", "libjacknet.so", "libjackserver.so"]
    );

    // The repository is part of the key.
    assert!(index.get(&pkg("core/man-db")).is_some());
    assert!(index.get(&pkg("extra/man-db")).is_none());
    assert!(index.get(&pkg("extra/nothing")).is_none());
}

/// The path plans use: the user's copy, seeded from a system.
#[test]
fn the_runtime_copy_is_what_is_read() {
    let scratch = Scratch::new("syncdb-copy");
    let runtime = runtime_fixture(&scratch);
    let copy = RuntimeDbCopy::prepare(&runtime, &syncdb_root()).unwrap();
    assert_eq!(SyncIndex::read(&copy).unwrap().len(), 5);
    // Changing the copy changes the answer: the copy is what is read, not
    // the system it was seeded from.
    fs::remove_file(copy.sync_dir().join("core.db")).unwrap();
    fs::write(copy.sync_dir().join("core.db"), gzip(&Tar::new().finish())).unwrap();
    assert_eq!(SyncIndex::read(&copy).unwrap().len(), 4);
}

#[test]
fn the_real_local_database_is_read() {
    let local = LocalIndex::read(&syncdb_root()).unwrap();
    assert_eq!(local.len(), 2);
    assert_eq!(local.skipped(), Skipped::default());
    let jack2 = local.get(&name("jack2")).unwrap();
    assert_eq!(jack2.version.as_str(), "1.9.22-2");

    // jack2 provides `jack`.
    let met_by: Vec<&str> = local
        .satisfying(&name("jack"))
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(met_by, ["jack2"]);
    // A name is met by the package of that name too.
    assert_eq!(local.satisfying(&name("pipewire-pulse")).len(), 1);
    assert!(local.satisfying(&name("pulseaudio")).is_empty());
    // pipewire-pulse conflicts with pulseaudio.
    let conflicting: Vec<&str> = local
        .conflicting_with(&name("pulseaudio"))
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(conflicting, ["pipewire-pulse"]);
    assert!(local.conflicting_with(&name("nothing")).is_empty());
}

/// The fixture folder holds what `PROVENANCE.md` lists, and nothing else.
#[test]
fn the_fixture_folder_is_what_its_provenance_lists() {
    fn walk(dir: &Path, base: &Path, found: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, base, found);
            } else {
                found.push(
                    path.strip_prefix(base)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    let top = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pacman/syncdb");
    let mut found = Vec::new();
    walk(&top, &top, &mut found);
    found.sort();
    assert_eq!(
        found,
        [
            "PROVENANCE.md",
            "root/var/lib/pacman/local/jack2-1.9.22-2/desc",
            "root/var/lib/pacman/local/pipewire-pulse-1:1.6.9-1/desc",
            "root/var/lib/pacman/sync/core.db",
            "root/var/lib/pacman/sync/extra.db",
        ]
    );
    let provenance = fs::read_to_string(top.join("PROVENANCE.md")).unwrap();
    for file in &found[1..] {
        let package = file.split('/').nth(5).filter(|part| !part.ends_with(".db"));
        if let Some(package) = package {
            assert!(provenance.contains(package), "{package}");
        }
    }
    let total: u64 = found
        .iter()
        .map(|file| fs::metadata(top.join(file)).unwrap().len())
        .sum();
    assert!(total < 50_000, "fixtures stay tiny: {total} bytes");
}

// --------------------------------------------------------------- desc parsing

fn parsed(text: &str) -> Option<desc::Parsed> {
    desc::parse(text.as_bytes()).unwrap()
}

#[test]
fn a_desc_gives_its_name_version_and_lists() {
    let text = desc_text(
        "foo",
        "1:2.0-3",
        &["virt", "libfoo.so=1-64"],
        &["bar", "baz<2.0", "qux=1", "quux>=3"],
        &["old", "older<1"],
    );
    let record = parsed(&text).unwrap().record;
    assert_eq!(record.name, name("foo"));
    assert_eq!(record.version.as_str(), "1:2.0-3");
    assert_eq!(
        record.provides,
        [name("virt"), name("libfoo.so")],
        "the version of a provision is dropped"
    );
    let flags: Vec<(&str, bool)> = record
        .conflicts
        .iter()
        .map(|c| (c.name.as_str(), c.constrained))
        .collect();
    assert_eq!(
        flags,
        [("bar", false), ("baz", true), ("qux", true), ("quux", true)]
    );
    assert_eq!(record.replaces, [name("old"), name("older")]);
}

#[test]
fn a_dependency_string_is_a_name_and_a_flag() {
    for (text, want) in [
        ("jack", Some(("jack", false))),
        ("foo<2.0", Some(("foo", true))),
        ("foo>2", Some(("foo", true))),
        ("foo<=2", Some(("foo", true))),
        ("foo>=1:2-3", Some(("foo", true))),
        ("foo=1:2", Some(("foo", true))),
        ("libfoo.so=1-64", Some(("libfoo.so", true))),
        // A constraint with nothing after it still is one: when unsure, defer.
        ("foo=", Some(("foo", true))),
        ("", None),
        ("<2", None),
        ("=1", None),
        // libalpm cuts at the first ": " before it looks for an operator.
        ("foo: a description", Some(("foo", false))),
        ("old: renamed upstream", Some(("old", false))),
        ("foo<2: needs a newer foo", Some(("foo", true))),
        ("foo: a=b", Some(("foo", false))),
        ("fo o: a description", None),
        (": nothing before it", None),
        // A colon with no space after it is part of the text.
        ("foo:bar", None),
        ("fo o", None),
        ("-foo", None),
        ("foo/bar", None),
    ] {
        let got = split_dependency(text).map(|(n, c)| (n.to_string(), c));
        let want = want.map(|(n, c)| (n.to_string(), c));
        assert_eq!(got, want, "{text:?}");
    }
}

/// What the early check's name readers and [`Depend::parse`] say of one
/// relation item. They may differ on an item only one of them understands
/// (`foo=` is a constraint to defer on for the first, no entry at all for
/// the second), never on the name, nor on whether there is a constraint.
fn assert_readers_agree(text: &str) {
    let split = split_dependency(text);
    let parsed = depend_of(text);
    if let (Some((split_name, constrained)), Some(parsed)) = (&split, &parsed) {
        assert_eq!(*split_name, parsed.name, "{text:?}");
        assert_eq!(*constrained, parsed.constraint.is_some(), "{text:?}");
    }
    // A provision is read through `=` only, so it is the name of a
    // `Depend` that is unversioned or `=`.
    if let (Some(provided), Some(parsed)) = (provided_name(text), &parsed) {
        assert_eq!(provided, parsed.name, "{text:?}");
        assert!(
            parsed
                .constraint
                .as_ref()
                .is_none_or(|(op, _)| *op == DepOp::Eq),
            "{text:?}"
        );
    }
}

fn depend_of(text: &str) -> Option<Depend> {
    Depend::parse(text)
}

#[test]
fn the_name_readers_cut_a_dependency_as_depend_parse_does() {
    // The description is cut once, for all of them.
    for (text, cut) in [
        ("foo>=1: desc", "foo>=1"),
        ("foo: desc>1", "foo"),
        ("foo:bar", "foo:bar"),
        ("foo:  two spaces", "foo"),
        (": nothing before it", ""),
        ("", ""),
    ] {
        assert_eq!(without_description(text), cut, "{text:?}");
    }
    // (text, split_dependency, provided_name, Depend::parse)
    type Want = Option<(&'static str, bool)>;
    let cases: [(&str, Want, Option<&str>, Want); 8] = [
        // The first operator is `=`: the early check defers, `Depend` does
        // not understand it (libalpm's `<` comes first, the name is `a=b`).
        ("a=b<c", Some(("a", true)), Some("a"), None),
        // A description with an operator in it is not a constraint, and an
        // operator before the description is.
        (
            "foo>=1: desc",
            Some(("foo", true)),
            None,
            Some(("foo", true)),
        ),
        (
            "foo: desc>1",
            Some(("foo", false)),
            Some("foo"),
            Some(("foo", false)),
        ),
        // An operator with nothing after it: defer, or not understood.
        ("foo<", Some(("foo", true)), None, None),
        ("foo=", Some(("foo", true)), Some("foo"), None),
        ("", None, None, None),
        ("=1", None, None, None),
        (
            "foo=1: a=b<c",
            Some(("foo", true)),
            Some("foo"),
            Some(("foo", true)),
        ),
    ];
    for (text, split, provided, parsed) in cases {
        let flag = |want: Want| want.map(|(n, c)| (n.to_string(), c));
        let got = split_dependency(text).map(|(n, c)| (n.to_string(), c));
        assert_eq!(got, flag(split), "split {text:?}");
        assert_eq!(
            provided_name(text).map(|n| n.to_string()),
            provided.map(str::to_string),
            "provided {text:?}"
        );
        let got = depend_of(text).map(|d| (d.name.to_string(), d.constraint.is_some()));
        assert_eq!(got, flag(parsed), "parse {text:?}");
        assert_readers_agree(text);
    }
}

/// The relation items (`%DEPENDS%`, `%OPTDEPENDS%`, `%PROVIDES%`,
/// `%CONFLICTS%`, `%REPLACES%`) of the `desc` texts of the fixtures.
fn fixture_relation_items() -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pacman/syncdb/root");
    let mut descs: Vec<String> = Vec::new();
    for entry in fs::read_dir(root.join("var/lib/pacman/local")).unwrap() {
        let path = entry.unwrap().path().join("desc");
        descs.push(fs::read_to_string(path).unwrap());
    }
    for database in ["core.db", "extra.db"] {
        let file = fs::File::open(root.join("var/lib/pacman/sync").join(database)).unwrap();
        let mut archive = tar::Archive::new(flate2::read::MultiGzDecoder::new(file));
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            if entry.path().unwrap().ends_with("desc") {
                let mut text = String::new();
                std::io::Read::read_to_string(&mut entry, &mut text).unwrap();
                descs.push(text);
            }
        }
    }
    let mut items = Vec::new();
    for text in descs {
        let mut relation = false;
        for line in text.lines() {
            if line.is_empty() {
                relation = false;
            } else if line.starts_with('%') && line.ends_with('%') {
                relation = [
                    "%DEPENDS%",
                    "%OPTDEPENDS%",
                    "%PROVIDES%",
                    "%CONFLICTS%",
                    "%REPLACES%",
                ]
                .contains(&line);
            } else if relation {
                items.push(line.to_string());
            }
        }
    }
    items
}

#[test]
fn the_readers_agree_on_every_relation_item_of_the_fixtures() {
    let items = fixture_relation_items();
    assert!(items.len() > 50, "{} items", items.len());
    // Real entries are all understood by both, with a description or not.
    assert!(items.iter().any(|item| item.contains(": ")));
    for item in &items {
        assert!(split_dependency(item).is_some(), "{item:?}");
        assert!(depend_of(item).is_some(), "{item:?}");
        assert_readers_agree(item);
    }
    // The items the tests above build with `test_support::db`.
    for item in [
        "virt",
        "libfoo.so=1-64",
        "bar",
        "baz<2.0",
        "qux=1",
        "quux>=3",
        "old",
        "older<1",
        "virt>=1",
        "bad name",
        "with space: description",
        "-option",
    ] {
        assert_readers_agree(item);
    }
}

#[test]
fn items_that_are_not_understood_are_dropped_and_counted() {
    let text = "%NAME%\nfoo\n\n%VERSION%\n1-1\n\n\
                %PROVIDES%\nok\nvirt>=1\nbad name\n=2\n\n\
                %CONFLICTS%\nfine\nwith space: description\n\n\
                %REPLACES%\n-option\n";
    let parsed = parsed(text).unwrap();
    assert_eq!(parsed.record.provides, [name("ok")]);
    assert_eq!(parsed.record.conflicts.len(), 1);
    assert!(parsed.record.replaces.is_empty());
    assert_eq!(parsed.ignored_items, 5);
}

#[test]
fn a_desc_that_is_not_usable_is_skipped_not_guessed() {
    let long_version = format!("%NAME%\nfoo\n\n%VERSION%\n{}\n", "1".repeat(129));
    for (why, text) in [
        ("empty", ""),
        ("no name", "%VERSION%\n1-1\n"),
        ("no version", "%NAME%\nfoo\n"),
        ("invalid name", "%NAME%\n-foo\n\n%VERSION%\n1-1\n"),
        ("name with a path", "%NAME%\n../foo\n\n%VERSION%\n1-1\n"),
        ("two names", "%NAME%\nfoo\nbar\n\n%VERSION%\n1-1\n"),
        (
            "name twice",
            "%NAME%\nfoo\n\n%NAME%\nbar\n\n%VERSION%\n1-1\n",
        ),
        (
            "conflicts twice",
            "%NAME%\nf\n\n%VERSION%\n1\n\n%CONFLICTS%\na\n\n%CONFLICTS%\nb\n",
        ),
        ("version with a space", "%NAME%\nfoo\n\n%VERSION%\n1 1\n"),
        (
            "version with an escape",
            "%NAME%\nfoo\n\n%VERSION%\n1\u{1b}[0m\n",
        ),
        ("version too long", &long_version),
        ("crlf", "%NAME%\r\nfoo\r\n\r\n%VERSION%\r\n1-1\r\n"),
    ] {
        assert!(parsed(text).is_none(), "{why}");
    }
    // Text that is not UTF-8 in a section that is read.
    assert!(desc::parse(b"%NAME%\nfo\xffo\n\n%VERSION%\n1-1\n")
        .unwrap()
        .is_none());
    // In one that is not read, it is nothing.
    assert!(
        desc::parse(b"%NAME%\nfoo\n\n%VERSION%\n1-1\n\n%DESC%\n\xff\xfe\n")
            .unwrap()
            .is_some()
    );
}

#[test]
fn sections_that_are_not_read_are_skipped_by_their_header() {
    let text = "%FILENAME%\nfoo-1-1-x86_64.pkg.tar.zst\n\n%NAME%\nfoo\n\n%DESC%\nA package\n\n\
                %VERSION%\n1-1\n\n%PGPSIG%\nabc\n\n%FUTURE%\nx\ny\n";
    let record = parsed(text).unwrap().record;
    assert!(record.conflicts.is_empty());
    assert_eq!(record.name, name("foo"));
}

/// libalpm reads a list up to its blank line and a single-value key as one
/// line, so a header-shaped line inside either is an item or a value to it,
/// where a reader that switches sections on sight would find a fact. The
/// desc is not trusted at all then. Each text below would, if the header were
/// followed, give a conflict, a replacement or a name libalpm does not see.
#[test]
fn a_header_shaped_line_inside_a_section_makes_the_desc_unusable() {
    for (why, text) in [
        (
            "inside a list that is not read",
            "%NAME%\nf\n\n%VERSION%\n1\n\n%DEPENDS%\n%CONFLICTS%\njack\n\n",
        ),
        (
            "inside a list that is read",
            "%NAME%\nf\n\n%VERSION%\n1\n\n%REPLACES%\nx\n%CONFLICTS%\nold\n",
        ),
        (
            "inside a value that is not read",
            "%NAME%\nf\n\n%VERSION%\n1\n\n%DESC%\n%CONFLICTS%\nold\n",
        ),
        ("straight after a header", "%NAME%\n%VERSION%\n1\n"),
        ("the name", "%NAME%\nf\n%VERSION%\n1\n"),
    ] {
        assert!(parsed(text).is_none(), "{why}");
    }
    // At the top level it is a header: first line, after a blank line, after
    // several blank lines.
    let text = "%NAME%\nf\n\n\n%VERSION%\n1\n\n%CONFLICTS%\nold\n\n";
    assert_eq!(parsed(text).unwrap().record.conflicts.len(), 1);
    // Shaped like a header only by its look is an item: lower case, spaces.
    let text = "%NAME%\nf\n\n%VERSION%\n1\n\n%DESC%\n%not a header%\n%\n";
    assert!(parsed(text).is_some());
}

#[test]
fn a_folder_must_be_the_name_and_the_version() {
    let record = parsed(&plain("foo")).unwrap().record;
    for (folder, want) in [
        ("foo-1-1", true),
        ("foo-1-2", false),
        ("foo-1-1-1", false),
        ("foo", false),
        ("foo-", false),
        ("-1-1", false),
        ("bar-1-1", false),
        ("foo-again-1-1", false),
        ("", false),
    ] {
        assert_eq!(
            desc::is_folder_of(folder.as_bytes(), &record),
            want,
            "{folder}"
        );
    }
}

#[test]
fn the_line_and_list_bounds_hold_at_their_edge() {
    let list = |count: usize| {
        let items: Vec<String> = (0..count).map(|i| format!("p{i}")).collect();
        format!(
            "%NAME%\nf\n\n%VERSION%\n1\n\n%PROVIDES%\n{}\n",
            items.join("\n")
        )
    };
    assert!(desc::parse(list(MAX_SECTION_ITEMS).as_bytes())
        .unwrap()
        .is_some());
    assert_eq!(
        desc::parse(list(MAX_SECTION_ITEMS + 1).as_bytes()).err(),
        Some(Bound::SectionItems)
    );

    let line = |len: usize| {
        format!(
            "%NAME%\nf\n\n%VERSION%\n1\n\n%CONFLICTS%\n{}\n",
            "x".repeat(len)
        )
    };
    // Too long to be a name, so dropped; still within the bound.
    let at_bound = desc::parse(line(MAX_LINE_BYTES).as_bytes())
        .unwrap()
        .unwrap();
    assert_eq!(at_bound.ignored_items, 1);
    assert!(at_bound.record.conflicts.is_empty());
    assert_eq!(
        desc::parse(line(MAX_LINE_BYTES + 1).as_bytes()).err(),
        Some(Bound::LineBytes)
    );
    // A long line in a section that is not read only counts against the size
    // of the file.
    let long_desc = format!(
        "%NAME%\nf\n\n%VERSION%\n1\n\n%DESC%\n{}\n",
        "x".repeat(10_000)
    );
    assert!(desc::parse(long_desc.as_bytes()).unwrap().is_some());
}

// ------------------------------------------------------- what is read of a tar

#[test]
fn a_database_gives_its_packages() {
    let tar = Tar::new()
        .package("a", "1-1", &plain("a"))
        .package("b", "2-1", &desc_text("b", "2-1", &["a"], &["c"], &[]))
        .finish();
    let database = read_bytes(gzip(&tar)).unwrap();
    assert_eq!(names_of(&database), ["a", "b"]);
    assert_eq!(database.skipped, Skipped::default());
}

#[test]
fn an_entry_that_is_not_usable_is_counted() {
    let tar = Tar::new()
        .package("ok", "1-1", &plain("ok"))
        .package("bad", "1-1", "%NAME%\n-bad\n\n%VERSION%\n1\n")
        .package("w", "1", &desc_text("w", "1", &["a b"], &[], &[]))
        .finish();
    let database = read_bytes(gzip(&tar)).unwrap();
    assert_eq!(names_of(&database), ["ok", "w"]);
    assert_eq!(
        database.skipped,
        Skipped {
            entries: 1,
            items: 1
        }
    );
}

/// Only a regular file at exactly `<dir>/desc` is read. Each hostile entry
/// below holds a valid desc under its own name; none may show up.
#[test]
fn hostile_paths_are_never_read() {
    let valid = |who: &str| desc_text(who, "1-1", &[], &["victim"], &[]);
    let mut tar = Tar::new();
    for (who, path) in [
        ("parent", "../x/desc"),
        ("absolute", "/etc/desc"),
        ("nested", "a/b/desc"),
        ("deep", "a/b/c/desc"),
        ("dot", "./desc"),
        ("dotdir", "./x/desc"),
        ("dotdot", "../desc"),
        ("empty-dir", "/desc"),
        ("slashes", "x//desc"),
        ("trailing", "x/desc/"),
        ("not-desc", "x/descx"),
        ("mtree", "x/mtree"),
        ("install", "x/install"),
        ("bare", "desc"),
        ("control", "a\nb/desc"),
    ] {
        tar = tar.entry(path.as_bytes(), EntryType::Regular, valid(who).as_bytes());
    }
    // The right path, a kind that holds no file (and no data).
    for (who, kind) in [
        ("symlink", EntryType::Symlink),
        ("hardlink", EntryType::Link),
        ("dir", EntryType::Directory),
    ] {
        tar = tar.entry(format!("{who}/desc").as_bytes(), kind, b"");
    }
    let tar = tar.package("good", "1-1", &valid("good")).finish();
    let database = read_bytes(gzip(&tar)).unwrap();
    assert_eq!(names_of(&database), ["good"]);
}

/// An extension header changes what the next entry is called or how long it
/// is, in ways the tar crate does not apply in raw mode and libarchive does
/// (pax `size=`), and a tar with one reads to the two readers as two
/// different sets of files. The whole database is then not read.
#[test]
fn an_extension_header_or_a_special_entry_makes_the_database_unsupported() {
    for (why, kind) in [
        ("gnu long name", EntryType::GNULongName),
        ("gnu long link", EntryType::GNULongLink),
        ("pax local", EntryType::XHeader),
        ("pax global", EntryType::XGlobalHeader),
        ("solaris extended", EntryType::new(b'X')),
        ("sparse", EntryType::GNUSparse),
        ("continuous", EntryType::Continuous),
        ("fifo", EntryType::Fifo),
        ("char device", EntryType::Char),
        ("block device", EntryType::Block),
        ("unknown", EntryType::new(b'Z')),
    ] {
        let tar = Tar::new()
            .package("before", "1-1", &desc_text("before", "1-1", &[], &[], &[]))
            .entry(b"extension", kind, b"20 path=../x/desc\n")
            .entry(
                b"renamed/desc",
                EntryType::Regular,
                plain("renamed").as_bytes(),
            )
            .finish();
        assert!(
            matches!(read_bytes(gzip(&tar)), Err(DbReadKind::Unsupported(_))),
            "{why}"
        );
    }
    // The plain kinds are fine: a regular file and a folder or a link
    // without data (a tar header with the NUL type is a regular file).
    let tar = Tar::new()
        .package("a", "1-1", &desc_text("a", "1-1", &[], &[], &[]))
        .entry(b"link", EntryType::Symlink, b"")
        .entry(b"hard", EntryType::Link, b"")
        .entry(b"nul/desc", EntryType::new(0), b"")
        .finish();
    assert_eq!(names_of(&read_bytes(gzip(&tar)).unwrap()), ["a"]);
    // A folder or a link with data: libarchive reads none of it.
    for (why, kind) in [
        ("folder", EntryType::Directory),
        ("symlink", EntryType::Symlink),
        ("hardlink", EntryType::Link),
    ] {
        let tar = Tar::new().entry(b"x/", kind, b"%NAME%\nx\n").finish();
        assert!(
            matches!(
                read_bytes(gzip(&tar)),
                Err(DbReadKind::Unsupported("folder or link with data"))
            ),
            "{why}"
        );
    }
}

/// libalpm reads `desc`, `depends` and `files` of an entry with one parser
/// and merges them, so a `%REPLACES%` in `depends` is a replacement that a
/// reader of `desc` alone would not see. Real databases hold `desc` only.
#[test]
fn a_depends_or_files_entry_makes_the_database_unsupported() {
    for file in ["depends", "files"] {
        let tar = Tar::new()
            .package("a", "1-1", &plain("a"))
            .entry(
                format!("a-1-1/{file}").as_bytes(),
                EntryType::Regular,
                b"%REPLACES%\nold\n",
            )
            .finish();
        assert!(
            matches!(
                read_bytes(gzip(&tar)),
                Err(DbReadKind::Unsupported("depends or files entry"))
            ),
            "{file}"
        );
    }
    // At a path that is not an entry's folder, they are not libalpm's.
    let tar = Tar::new()
        .package("a", "1-1", &plain("a"))
        .entry(b"a/b/depends", EntryType::Regular, b"%REPLACES%\nold\n")
        .entry(b"depends", EntryType::Regular, b"")
        .entry(b"../x/files", EntryType::Regular, b"")
        .finish();
    assert_eq!(names_of(&read_bytes(gzip(&tar)).unwrap()), ["a"]);
}

/// libalpm names a package by its folder; a `desc` that says another name or
/// version is not that package.
#[test]
fn an_entry_under_another_folder_than_its_name_and_version_is_skipped() {
    let tar = Tar::new()
        .package("a", "1-1", &plain("a"))
        .package("a-again", "1-1", &plain("a"))
        .package("b", "2-2", &plain("b"))
        .package("c", "1-1", &plain("c"))
        .finish();
    let database = read_bytes(gzip(&tar)).unwrap();
    // `a-again-1-1` names `a` again (not a duplicate: it is not read), `b-2-2`
    // holds `b` at 1-1.
    assert_eq!(names_of(&database), ["a", "c"]);
    assert_eq!(database.skipped.entries, 2);
}

/// libarchive reads concatenated gzip members as one stream.
#[test]
fn concatenated_gzip_members_are_one_stream() {
    let tar = Tar::new()
        .package("a", "1-1", &plain("a"))
        .package("b", "1-1", &plain("b"))
        .finish();
    let (head, tail) = tar.split_at(tar.len() / 2 / 512 * 512);
    let both = [gzip(head), gzip(tail)].concat();
    assert_eq!(names_of(&read_bytes(both).unwrap()), ["a", "b"]);
}

#[test]
fn a_name_twice_in_one_database_is_refused_but_not_across_repositories() {
    let twice = Tar::new()
        .package("a", "1-1", &plain("a"))
        .package("a", "2-1", &desc_text("a", "2-1", &[], &[], &[]))
        .finish();
    assert!(matches!(
        read_bytes(gzip(&twice)),
        Err(DbReadKind::Duplicate(n)) if n == name("a")
    ));

    let scratch = Scratch::new("syncdb-dups");
    let one_a = gzip(&Tar::new().package("a", "1-1", &plain("a")).finish());
    fs::write(scratch.path().join("core.db"), &one_a).unwrap();
    fs::write(scratch.path().join("extra.db"), &one_a).unwrap();
    let index = SyncIndex::read_dir(scratch.path(), &[repo("core"), repo("extra")]).unwrap();
    assert_eq!(index.len(), 2);
    assert!(index.get(&pkg("core/a")).is_some() && index.get(&pkg("extra/a")).is_some());
}

// ------------------------------------------------------------- compression

#[test]
fn only_gzip_is_read_and_it_is_told_by_its_magic_bytes() {
    let valid = gzip(&Tar::new().finish());
    assert!(read_bytes(valid).is_ok());
    for (what, bytes) in [
        ("zstd", vec![0x28, 0xb5, 0x2f, 0xfd, 0, 0, 0, 0]),
        ("xz", vec![0xfd, b'7', b'z', b'X', b'Z', 0x00, 0, 0]),
        ("bzip2", b"BZh91AY&SY".to_vec()),
        // A plain tar, an empty file, a text file, one byte of a gzip magic.
        (
            "unknown",
            Tar::new().package("a", "1", "%NAME%\na\n").finish(),
        ),
        ("unknown", Vec::new()),
        ("unknown", b"not a database".to_vec()),
        ("unknown", vec![0x1f]),
    ] {
        match read_bytes(bytes) {
            Err(DbReadKind::Unsupported(got)) => assert_eq!(got, what),
            other => panic!("{what}: {:?}", other.map(|_| ())),
        }
    }
}

#[test]
fn a_truncated_or_damaged_gzip_is_corrupt_not_partial() {
    let tar = Tar::new()
        .package("a", "1-1", &plain("a"))
        .package("b", "1-1", &plain("b"))
        .finish();
    let whole = gzip(&tar);
    assert_eq!(names_of(&read_bytes(whole.clone()).unwrap()), ["a", "b"]);

    let corrupt = |bytes: Vec<u8>| matches!(read_bytes(bytes), Err(DbReadKind::Corrupt(_)));
    // Cut in the middle, just before the trailer, and inside the trailer
    // (after the tar's own end blocks, so only the drain notices).
    assert!(corrupt(whole[..whole.len() / 2].to_vec()));
    assert!(corrupt(whole[..whole.len() - 8].to_vec()));
    assert!(corrupt(whole[..whole.len() - 3].to_vec()));
    // The checksum damaged.
    let mut damaged = whole.clone();
    let at = damaged.len() - 6;
    damaged[at] ^= 0xff;
    assert!(corrupt(damaged));
    // Only the header of a gzip, junk after it, a gzip of text.
    assert!(corrupt(vec![0x1f, 0x8b]));
    assert!(corrupt(
        [&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3][..], &[0xff; 40]].concat()
    ));
    assert!(corrupt(gzip(
        b"this is not a tar archive, not even close to one...."
    )));
    // A tar header with a wrong checksum.
    let mut bad = Tar::new().package("a", "1-1", "%NAME%\na\n").finish();
    bad[148] = b'9';
    assert!(corrupt(gzip(&bad)));
}

// ------------------------------------------------------------------- bounds

#[test]
fn the_decompressed_size_is_bounded_exactly() {
    let tar = Tar::new().package("a", "1-1", &plain("a")).finish();
    let at = |limit: u64| {
        read_gzip_tar(
            gzip(&tar).as_slice(),
            Limits {
                decompressed: limit,
                ..Limits::default()
            },
        )
    };
    assert!(at(tar.len() as u64).is_ok(), "exactly at the bound");
    assert!(matches!(
        at(tar.len() as u64 - 1),
        Err(DbReadKind::Bound(Bound::DecompressedBytes))
    ));
    assert!(matches!(
        at(1000),
        Err(DbReadKind::Bound(Bound::DecompressedBytes))
    ));
}

/// A gzip bomb: a small file that is mostly one huge skipped entry stops at
/// the bound.
#[test]
fn a_bomb_stops_at_the_bound() {
    let tar = Tar::new()
        .entry(b"x/mtree", EntryType::Regular, &vec![0u8; 1 << 20])
        .package("a", "1-1", &plain("a"))
        .finish();
    let bytes = gzip(&tar);
    assert!(
        bytes.len() < 16_000,
        "a megabyte of zeros is tiny: {}",
        bytes.len()
    );
    let result = read_gzip_tar(
        bytes.as_slice(),
        Limits {
            decompressed: 256 * 1024,
            ..Limits::default()
        },
    );
    assert!(matches!(
        result,
        Err(DbReadKind::Bound(Bound::DecompressedBytes))
    ));
}

#[test]
fn the_entry_count_is_bounded_exactly() {
    // A folder and its desc are two entries.
    let tar = Tar::new()
        .package("a", "1-1", &plain("a"))
        .package("b", "1-1", &plain("b"))
        .finish();
    let at = |entries: u64| {
        read_gzip_tar(
            gzip(&tar).as_slice(),
            Limits {
                entries,
                ..Limits::default()
            },
        )
    };
    assert!(at(4).is_ok());
    assert!(matches!(at(3), Err(DbReadKind::Bound(Bound::Entries))));
}

#[test]
fn one_desc_is_bounded_exactly() {
    // A desc of exactly MAX_DESC_BYTES, padded in a section that is skipped.
    let head = "%NAME%\nf\n\n%VERSION%\n1\n\n%DESC%\n";
    let pad = |total: usize| format!("{head}{}", "x".repeat(total - head.len()));
    let at_bound = pad(MAX_DESC_BYTES as usize);
    assert_eq!(at_bound.len() as u64, MAX_DESC_BYTES);
    assert!(read_bytes(one(&at_bound)).is_ok());
    assert!(matches!(
        read_bytes(one(&pad(MAX_DESC_BYTES as usize + 1))),
        Err(DbReadKind::Bound(Bound::DescBytes))
    ));
    // A header that claims more than the archive has is a corrupt archive.
    let mut tar = Tar::new().package("x", "1-1", &at_bound).finish();
    tar.truncate(512 + 512 + 512 * 20);
    assert!(matches!(
        read_bytes(gzip(&tar)),
        Err(DbReadKind::Corrupt(_))
    ));
}

#[test]
fn a_limit_in_a_desc_ends_the_database() {
    let long = format!(
        "%NAME%\nf\n\n%VERSION%\n1\n\n%PROVIDES%\n{}\n",
        "x".repeat(MAX_LINE_BYTES + 1)
    );
    assert!(matches!(
        read_bytes(one(&long)),
        Err(DbReadKind::Bound(Bound::LineBytes))
    ));
}

#[test]
fn a_database_file_is_checked_before_it_is_read() {
    let scratch = Scratch::new("syncdb-files");
    let dir = scratch.path();
    let repos = [repo("core")];
    let read = |dir: &Path| SyncIndex::read_dir(dir, &repos);

    // Missing.
    let err = read(dir).unwrap_err();
    assert!(matches!(err.kind, DbReadKind::Io(_)));
    assert!(err.path.ends_with("core.db"));
    assert!(err.to_string().contains("core.db"));

    // A folder and a link to a good database: neither is read.
    fs::create_dir(dir.join("core.db")).unwrap();
    assert!(matches!(
        read(dir).unwrap_err().kind,
        DbReadKind::NotRegularFile
    ));
    fs::remove_dir(dir.join("core.db")).unwrap();
    let good = dir.join("good");
    fs::write(&good, gzip(&Tar::new().finish())).unwrap();
    symlink(&good, dir.join("core.db")).unwrap();
    assert!(matches!(
        read(dir).unwrap_err().kind,
        DbReadKind::NotRegularFile
    ));
    fs::remove_file(dir.join("core.db")).unwrap();

    // Over the compressed bound: a sparse file, so nothing is written.
    let huge = fs::File::create(dir.join("core.db")).unwrap();
    huge.set_len(MAX_COMPRESSED_BYTES + 1).unwrap();
    assert!(matches!(
        read(dir).unwrap_err().kind,
        DbReadKind::Bound(Bound::CompressedBytes)
    ));

    // A good one reads, and any one failing fails all.
    fs::write(dir.join("core.db"), gzip(&Tar::new().finish())).unwrap();
    assert_eq!(read(dir).unwrap().len(), 0);
    let two = [repo("core"), repo("extra")];
    assert!(SyncIndex::read_dir(dir, &two).is_err());
}

#[test]
fn the_number_of_databases_is_bounded() {
    let repos: Vec<RepoName> = (0..=MAX_REPOS).map(|i| repo(&format!("r{i}"))).collect();
    let err = SyncIndex::read_dir(Path::new("/nonexistent"), &repos).unwrap_err();
    assert!(matches!(err.kind, DbReadKind::Bound(Bound::Repos)));
}

#[test]
fn the_number_of_packages_is_bounded() {
    let scratch = Scratch::new("syncdb-packages");
    let tar = Tar::new()
        .package("a", "1-1", &plain("a"))
        .package("b", "1-1", &plain("b"))
        .finish();
    fs::write(scratch.path().join("core.db"), gzip(&tar)).unwrap();
    fs::write(scratch.path().join("extra.db"), gzip(&tar)).unwrap();
    let repos = [repo("core"), repo("extra")];
    assert_eq!(
        SyncIndex::read_dir_bounded(scratch.path(), &repos, 4, MAX_LIST_ITEMS)
            .unwrap()
            .len(),
        4
    );
    let err = SyncIndex::read_dir_bounded(scratch.path(), &repos, 3, MAX_LIST_ITEMS).unwrap_err();
    assert!(matches!(err.kind, DbReadKind::Bound(Bound::Packages)));
}

/// A `desc` with full lists of one-byte items: the biggest one the per-file
/// bounds allow, about 48 KB for 24,576 items.
fn full_lists(name: &str) -> String {
    let items: Vec<&str> = vec!["x"; MAX_SECTION_ITEMS];
    desc_text(name, "1-1", &items, &items, &items)
}

/// Each bound holds alone and together they still add up: a few dozen small
/// `desc` of full lists hold a million items (gigabytes, a few thousand of
/// them). The list items of a whole index are bounded.
#[test]
fn the_list_items_of_an_index_are_bounded() {
    let full = full_lists("n");
    let per_desc = 3 * MAX_SECTION_ITEMS;
    // The real bound, with the most hostile content: stops after a few dozen.
    let count = MAX_LIST_ITEMS / per_desc + 1;
    let mut tar = Tar::new();
    for i in 0..count {
        let name = format!("p{i}");
        tar = tar.package(&name, "1-1", &full_lists(&name));
    }
    let bytes = gzip(&tar.finish());
    assert!(bytes.len() < 1 << 20, "tiny on disk: {}", bytes.len());
    assert!(matches!(
        read_bytes(bytes),
        Err(DbReadKind::Bound(Bound::ListItems))
    ));

    // Exactly at the bound is fine, one more is not.
    let tar = Tar::new().package("n", "1-1", &full).finish();
    let at = |items: usize| {
        read_gzip_tar(
            gzip(&tar).as_slice(),
            Limits {
                items,
                ..Limits::default()
            },
        )
    };
    assert_eq!(at(per_desc).unwrap().items, per_desc);
    assert!(matches!(
        at(per_desc - 1),
        Err(DbReadKind::Bound(Bound::ListItems))
    ));

    // The bound is shared by the databases of an index.
    let scratch = Scratch::new("syncdb-items");
    fs::write(scratch.path().join("core.db"), gzip(&tar)).unwrap();
    fs::write(scratch.path().join("extra.db"), gzip(&tar)).unwrap();
    let repos = [repo("core"), repo("extra")];
    let read =
        |items: usize| SyncIndex::read_dir_bounded(scratch.path(), &repos, MAX_PACKAGES, items);
    assert_eq!(read(2 * per_desc).unwrap().len(), 2);
    let err = read(2 * per_desc - 1).unwrap_err();
    assert!(matches!(err.kind, DbReadKind::Bound(Bound::ListItems)));
    assert!(err.path.ends_with("extra.db"));
}

#[test]
fn the_list_items_of_the_local_database_are_bounded() {
    let scratch = Scratch::new("syncdb-local-items");
    let full = full_lists("n");
    let root = local_root(&scratch, &[("n-1-1", &full)]);
    let per_desc = 3 * MAX_SECTION_ITEMS;
    assert_eq!(
        LocalIndex::read_bounded(&root, per_desc, false)
            .unwrap()
            .len(),
        1
    );
    let err = LocalIndex::read_bounded(&root, per_desc - 1, false).unwrap_err();
    assert!(matches!(err.kind, DbReadKind::Bound(Bound::ListItems)));
}

#[test]
fn every_error_names_what_happened() {
    let path = "/some/core.db";
    for (kind, words) in [
        (DbReadKind::Io(std::io::Error::other("boom")), "boom"),
        (DbReadKind::NotRegularFile, "regular"),
        (DbReadKind::Unsupported("zstd"), "zstd"),
        (DbReadKind::Unsupported("tar extension"), "tar extension"),
        (DbReadKind::Corrupt(std::io::Error::other("cut")), "cut"),
        (DbReadKind::Bound(Bound::Entries), "number of entries"),
        (DbReadKind::Duplicate(name("a")), "a twice"),
    ] {
        let text = DbReadError::new(path, kind).to_string();
        assert!(text.contains(path) && text.contains(words), "{text}");
    }
    for bound in [
        Bound::CompressedBytes,
        Bound::DecompressedBytes,
        Bound::Entries,
        Bound::DescBytes,
        Bound::LineBytes,
        Bound::SectionItems,
        Bound::ListItems,
        Bound::Packages,
        Bound::Repos,
    ] {
        assert!(!bound.to_string().is_empty());
    }
    let wrapped = DbReadError::new(path, DbReadKind::Io(std::io::Error::other("boom")));
    assert!(std::error::Error::source(&wrapped).is_some());
    let plain_error = DbReadError::new(path, DbReadKind::NotRegularFile);
    assert!(std::error::Error::source(&plain_error).is_none());
}

// --------------------------------------------------------------- local folder

/// A sandbox whose local database holds `(folder, desc)`.
fn local_root(scratch: &Scratch, packages: &[(&str, &str)]) -> SystemRoot {
    let base = scratch.path().join("system");
    let local = base.join("var/lib/pacman/local");
    fs::create_dir_all(&local).unwrap();
    for (folder, desc) in packages {
        fs::create_dir_all(local.join(folder)).unwrap();
        fs::write(local.join(folder).join("desc"), desc).unwrap();
    }
    SystemRoot::sandbox(base).unwrap()
}

#[test]
fn the_local_database_is_read_in_place_and_without_links() {
    let scratch = Scratch::new("syncdb-local");
    let root = local_root(
        &scratch,
        &[
            ("a-1-1", &desc_text("a", "1-1", &["virt"], &["b"], &[])),
            ("c-2-1", &desc_text("c", "2-1", &[], &[], &[])),
            ("broken-1-1", "%NAME%\n-broken\n"),
        ],
    );
    let local_dir = root.pacman_local_dir();
    // Not package folders, a folder with no desc, a link to a good folder, a
    // desc that is a link, a desc that is a folder.
    fs::write(local_dir.join("ALPM_DB_VERSION"), "9\n").unwrap();
    fs::create_dir(local_dir.join("empty-1-1")).unwrap();
    symlink(local_dir.join("a-1-1"), local_dir.join("linked-1-1")).unwrap();
    fs::create_dir(local_dir.join("linkdesc-1-1")).unwrap();
    symlink(
        local_dir.join("a-1-1/desc"),
        local_dir.join("linkdesc-1-1/desc"),
    )
    .unwrap();
    fs::create_dir_all(local_dir.join("dirdesc-1-1/desc")).unwrap();

    let index = LocalIndex::read(&root).unwrap();
    assert_eq!(index.len(), 2);
    assert!(index.get(&name("a")).is_some() && index.get(&name("c")).is_some());
    assert!(index.get(&name("broken")).is_none());
    // broken, empty, linkdesc, dirdesc; the link and the file are not
    // package folders and do not count.
    assert_eq!(index.skipped().entries, 4);
}

/// libalpm takes an installed package's identity from its folder.
#[test]
fn a_local_package_under_another_folder_is_skipped() {
    let scratch = Scratch::new("syncdb-local-folder");
    let root = local_root(
        &scratch,
        &[
            ("a-1-1", &plain("a")),
            ("b-9-9", &plain("b")),
            ("other-1-1", &plain("c")),
        ],
    );
    let index = LocalIndex::read(&root).unwrap();
    assert!(index.get(&name("a")).is_some());
    assert_eq!(index.len(), 1);
    assert_eq!(index.skipped().entries, 2);
}

#[test]
fn a_local_database_that_cannot_be_trusted_is_an_error() {
    // Missing.
    let scratch = Scratch::new("syncdb-local-missing");
    let root = SystemRoot::sandbox(scratch.path().join("nothing")).unwrap();
    assert!(matches!(
        LocalIndex::read(&root).unwrap_err().kind,
        DbReadKind::Io(_)
    ));

    // The folder is a link.
    let scratch = Scratch::new("syncdb-local-link");
    let real = local_root(&scratch, &[("a-1-1", &plain("a"))]);
    let other = scratch.path().join("other");
    fs::create_dir_all(other.join("var/lib/pacman")).unwrap();
    symlink(real.pacman_local_dir(), other.join("var/lib/pacman/local")).unwrap();
    let linked = SystemRoot::sandbox(&other).unwrap();
    assert!(matches!(
        LocalIndex::read(&linked).unwrap_err().kind,
        DbReadKind::NotRegularFile
    ));

    // A name twice (a half-finished upgrade leaves two folders).
    let scratch = Scratch::new("syncdb-local-dup");
    let root = local_root(
        &scratch,
        &[
            ("a-1-1", &plain("a")),
            ("a-2-1", &desc_text("a", "2-1", &[], &[], &[])),
        ],
    );
    assert!(matches!(
        LocalIndex::read(&root).unwrap_err().kind,
        DbReadKind::Duplicate(n) if n == name("a")
    ));

    // A desc over its bound, and a limit hit in a desc.
    let scratch = Scratch::new("syncdb-local-big");
    let big = format!("{}{}", plain("a"), "x".repeat(70_000));
    let root = local_root(&scratch, &[("a-1-1", &big)]);
    assert!(matches!(
        LocalIndex::read(&root).unwrap_err().kind,
        DbReadKind::Bound(Bound::DescBytes)
    ));
    let scratch = Scratch::new("syncdb-local-line");
    let long = format!(
        "%NAME%\na\n\n%VERSION%\n1\n\n%PROVIDES%\n{}\n",
        "x".repeat(2000)
    );
    let root = local_root(&scratch, &[("a-1-1", &long)]);
    let err = LocalIndex::read(&root).unwrap_err();
    assert!(matches!(err.kind, DbReadKind::Bound(Bound::LineBytes)));
    assert!(err.path.ends_with("a-1-1"));
}

#[test]
fn the_local_lookups_are_sorted_and_unique() {
    let make = |n: &str, provides: &[&str], conflicts: &[&str]| {
        desc::parse(desc_text(n, "1-1", provides, conflicts, &[]).as_bytes())
            .unwrap()
            .unwrap()
            .record
    };
    let index = LocalIndex::from_records(
        vec![
            make("zed", &["virt", "virt2"], &["victim", "victim<2"]),
            make("alpha", &["virt"], &["victim"]),
            make("virt", &[], &[]),
        ],
        Skipped::default(),
    )
    .unwrap();
    let satisfying = |n: &str| -> Vec<String> {
        index
            .satisfying(&name(n))
            .iter()
            .map(|p| p.name.to_string())
            .collect()
    };
    // `virt` is the name of one package and the provision of two.
    assert_eq!(satisfying("virt"), ["alpha", "virt", "zed"]);
    assert_eq!(satisfying("virt2"), ["zed"]);
    let conflicting = |n: &str| -> Vec<String> {
        index
            .conflicting_with(&name(n))
            .iter()
            .map(|p| p.name.to_string())
            .collect()
    };
    // The constrained entry is not indexed; the unconstrained one is, once.
    assert_eq!(conflicting("victim"), ["alpha", "zed"]);
}

// ------------------------------------------------- the root helper's reading

fn details(text: &str) -> Option<PackageDetails> {
    desc::parse_details(text.as_bytes()).unwrap()
}

fn depend(text: &str) -> crate::backend::pacman::vercmp::Depend {
    crate::backend::pacman::vercmp::Depend::parse(text).unwrap()
}

/// The real entry of the fixture, as the helper reads it.
#[test]
fn the_helper_reads_one_package_with_its_file_facts() {
    let man = read_helper_package_in(&fixture_sync_dir(), &pkg("core/man-db"))
        .unwrap()
        .unwrap();
    assert_eq!(man.name, name("man-db"));
    assert_eq!(man.version.as_str(), "2.13.1-2");
    assert_eq!(
        man.filename.as_deref(),
        Some("man-db-2.13.1-2-x86_64.pkg.tar.zst")
    );
    assert_eq!(
        man.sha256sum.as_deref(),
        Some("499a8dc7e6b080514528352e7dff198717b85427c4722b878c5a7f56c9c14881")
    );
    let signature = man.pgpsig.as_deref().unwrap();
    assert_eq!(signature.len(), 416);
    assert!(signature.starts_with("iQEzBAABCgAdFiEE"));
    assert_eq!(man.depends.len(), 8);
    assert_eq!(man.depends[0], depend("bash"));
    assert_eq!(man.conflicts, [depend("man")]);
    assert_eq!(man.provides, [depend("man")]);
    assert_eq!(man.replaces, [depend("man")]);
    assert_eq!(man.unreadable_items, 0);
    // Absent, and in a repository that does not list it.
    assert_eq!(
        read_helper_package_in(&fixture_sync_dir(), &pkg("core/nothing-here")).unwrap(),
        None
    );
    assert_eq!(
        read_helper_package_in(&fixture_sync_dir(), &pkg("extra/man-db")).unwrap(),
        None
    );
    // A repository with no database file is an error, never another file.
    assert!(read_helper_package_in(&fixture_sync_dir(), &pkg("multilib/man-db")).is_err());
}

/// The helper's reading is the whole database's: a name twice, a hostile
/// entry or a bound anywhere refuses it, as for the early check.
#[test]
fn the_helper_reading_keeps_every_rule_of_the_database() {
    let scratch = Scratch::new("syncdb-helper");
    let sync = scratch.path().join("sync");
    fs::create_dir_all(&sync).unwrap();
    let write = |tar: Tar| fs::write(sync.join("core.db"), gzip(&tar.finish())).unwrap();
    let read = || read_helper_package_in(&sync, &pkg("core/a"));

    write(
        Tar::new()
            .package("a", "1-1", &plain("a"))
            .package("b", "1-1", &plain("b"))
            .package("b", "2-1", &desc_text("b", "2-1", &[], &[], &[])),
    );
    assert!(matches!(
        read().unwrap_err().kind,
        DbReadKind::Duplicate(n) if n == name("b")
    ));
    // Under another folder than its name and version: skipped, not found.
    write(Tar::new().package("a", "9-9", &plain("a")));
    assert_eq!(read().unwrap(), None);
    // Not gzip.
    fs::write(sync.join("core.db"), b"plain bytes").unwrap();
    assert!(matches!(
        read().unwrap_err().kind,
        DbReadKind::Unsupported(_)
    ));
    // A link in place of the database.
    fs::remove_file(sync.join("core.db")).unwrap();
    fs::write(scratch.path().join("real.db"), gzip(&Tar::new().finish())).unwrap();
    symlink(scratch.path().join("real.db"), sync.join("core.db")).unwrap();
    assert!(read().is_err());
}

#[test]
fn a_desc_gives_its_details_with_their_constraints() {
    let text = "%FILENAME%\nf-1-1-any.pkg.tar.zst\n\n%NAME%\nf\n\n%VERSION%\n1-1\n\n\
                %SHA256SUM%\nabc\n\n%PGPSIG%\niQ==\n\n%DEPENDS%\nglibc>=2.40\nsh\n\n\
                %CONFLICTS%\nold<2\n\n%PROVIDES%\nlibf.so=1-64\n\n%REPLACES%\nf-legacy\n";
    let got = details(text).unwrap();
    assert_eq!(got.filename.as_deref(), Some("f-1-1-any.pkg.tar.zst"));
    assert_eq!(got.sha256sum.as_deref(), Some("abc"));
    assert_eq!(got.pgpsig.as_deref(), Some("iQ=="));
    assert_eq!(got.depends, [depend("glibc>=2.40"), depend("sh")]);
    assert_eq!(got.conflicts, [depend("old<2")]);
    assert_eq!(got.provides, [depend("libf.so=1-64")]);
    assert_eq!(got.replaces, [depend("f-legacy")]);
    assert_eq!(got.list_items(), 5);
    // The early reading of the same text is what it always was.
    let early = desc::parse(text.as_bytes()).unwrap().unwrap();
    assert_eq!(early.record.name, name("f"));
    assert_eq!(early.record.provides, [name("libf.so")]);
}

#[test]
fn a_single_value_given_twice_makes_the_details_unusable() {
    let base = "%NAME%\nf\n\n%VERSION%\n1-1\n\n";
    for section in ["FILENAME", "PGPSIG", "SHA256SUM"] {
        let two_lines = format!("{base}%{section}%\none\ntwo\n");
        assert!(details(&two_lines).is_none(), "{section}");
        let twice = format!("{base}%{section}%\none\n\n%{section}%\ntwo\n");
        assert!(details(&twice).is_none(), "{section}");
        assert!(details(&format!("{base}%{section}%\none\n")).is_some());
    }
    // And the shared grammar: a header-shaped line inside a section.
    assert!(details(&format!("{base}%DEPENDS%\na\n%FILENAME%\nx\n")).is_none());
}

#[test]
fn an_unreadable_list_item_is_counted_not_dropped_silently() {
    let got = details("%NAME%\nf\n\n%VERSION%\n1-1\n\n%DEPENDS%\nok\n-bad\nx>=\nx>=1 2\n").unwrap();
    assert_eq!(got.depends, [depend("ok")]);
    assert_eq!(got.unreadable_items, 3);
}

#[test]
fn the_signature_line_is_bounded_at_its_edge() {
    let with = |len: usize| {
        format!(
            "%NAME%\nf\n\n%VERSION%\n1-1\n\n%PGPSIG%\n{}\n",
            "A".repeat(len)
        )
    };
    assert_eq!(
        details(&with(MAX_PGPSIG_BYTES))
            .unwrap()
            .pgpsig
            .unwrap()
            .len(),
        MAX_PGPSIG_BYTES
    );
    assert_eq!(
        desc::parse_details(with(MAX_PGPSIG_BYTES + 1).as_bytes()).err(),
        Some(Bound::LineBytes)
    );
    // Every other detail keeps the ordinary line bound.
    let file = format!(
        "%NAME%\nf\n\n%VERSION%\n1-1\n\n%FILENAME%\n{}\n",
        "a".repeat(MAX_LINE_BYTES + 1)
    );
    assert_eq!(
        desc::parse_details(file.as_bytes()).err(),
        Some(Bound::LineBytes)
    );
    // The early reading skips the signature as any section it does not read.
    assert!(desc::parse(with(MAX_PGPSIG_BYTES + 1).as_bytes())
        .unwrap()
        .is_some());
}

#[test]
fn the_local_details_answer_dependencies_and_conflicts() {
    let scratch = Scratch::new("syncdb-local-details");
    let root = local_root(
        &scratch,
        &[
            (
                "pacman-7.1.0-1",
                "%NAME%\npacman\n\n%VERSION%\n7.1.0-1\n\n%PROVIDES%\nlibalpm.so=16-64\n",
            ),
            (
                "blocker-1-1",
                "%NAME%\nblocker\n\n%VERSION%\n1-1\n\n%CONFLICTS%\nkeys<5\n",
            ),
        ],
    );
    let index = LocalIndex::read_with_details(&root).unwrap();
    assert_eq!(
        index.details(&name("pacman")).unwrap().provides,
        [depend("libalpm.so=16-64")]
    );
    for (dependency, met) in [
        ("pacman", true),
        ("pacman>=7", true),
        ("pacman>7.1.0-1", false),
        ("libalpm.so", true),
        ("libalpm.so=16-64", true),
        ("libalpm.so>=17", false),
        ("gnupg", false),
    ] {
        assert_eq!(index.satisfies(&depend(dependency)), met, "{dependency}");
    }
    // Any constraint counts for the conflicts an installed package names.
    assert_eq!(
        index
            .conflicting_with_any(&name("keys"))
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["blocker"]
    );
    assert!(index.conflicting_with(&name("keys")).is_empty());

    // Read without details, a versioned provision is never assumed met, but
    // the package's own version still answers.
    let plain_index = LocalIndex::read(&root).unwrap();
    assert!(plain_index.details(&name("pacman")).is_none());
    assert!(plain_index.satisfies(&depend("pacman>=7")));
    assert!(plain_index.satisfies(&depend("libalpm.so")));
    assert!(!plain_index.satisfies(&depend("libalpm.so=16-64")));
}

/// libalpm meets an unversioned dependency with any provision of its name,
/// `<` and `>` ones included, which the early records drop: with details,
/// such a provider counts for `satisfies` and `satisfying`; without them,
/// the early answer is unchanged.
#[test]
fn a_provision_with_any_operator_meets_an_unversioned_dependency() {
    let scratch = Scratch::new("syncdb-local-any-provision");
    let root = local_root(
        &scratch,
        &[(
            "keys-ng-2-1",
            "%NAME%\nkeys-ng\n\n%VERSION%\n2-1\n\n%PROVIDES%\nkeys>1\n",
        )],
    );
    let index = LocalIndex::read_with_details(&root).unwrap();
    assert!(index.satisfies(&depend("keys")));
    // A versioned dependency still needs a provision with `=`.
    assert!(!index.satisfies(&depend("keys>=1")));
    assert_eq!(
        index
            .satisfying(&name("keys"))
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["keys-ng"]
    );
    let plain_index = LocalIndex::read(&root).unwrap();
    assert!(!plain_index.satisfies(&depend("keys")));
    assert!(plain_index.satisfying(&name("keys")).is_empty());
}

#[test]
fn the_real_local_database_is_read_with_its_details() {
    let index = LocalIndex::read_with_details(&syncdb_root()).unwrap();
    let jack = index.details(&name("jack2")).unwrap();
    assert!(jack.depends.contains(&depend("libasound.so=2-64")));
    assert_eq!(jack.unreadable_items, 0);
    assert!(index.satisfies(&depend("jack2")));
}

fn catalog_of(text: &str) -> Option<desc::CatalogRead> {
    desc::parse_catalog(text.as_bytes())
}

#[test]
fn catalog_facts_read_summary_and_sizes() {
    let sync = catalog_of(
        "%NAME%\nvlc\n\n%VERSION%\n3.0-1\n\n%DESC%\nA video player\n\n%CSIZE%\n1234\n\n%ISIZE%\n5678\n\n",
    )
    .unwrap();
    assert_eq!(
        sync.facts.summary.as_ref().unwrap().as_str(),
        "A video player"
    );
    assert_eq!(sync.facts.download_bytes, Some(1234));
    assert_eq!(sync.facts.installed_bytes, Some(5678));
    // An installed entry gives `%SIZE%` as its installed size, and no download.
    let local = catalog_of("%NAME%\nvlc\n\n%VERSION%\n3.0-1\n\n%DESC%\nA player\n\n%SIZE%\n42\n\n")
        .unwrap();
    assert_eq!(local.facts.installed_bytes, Some(42));
    assert_eq!(local.facts.download_bytes, None);
    // A number that is not one is a missing size, not a lost package.
    let odd = catalog_of("%NAME%\nvlc\n\n%CSIZE%\nbig\n\n%ISIZE%\n-5\n\n").unwrap();
    assert_eq!(odd.facts.download_bytes, None);
    assert_eq!(odd.facts.installed_bytes, None);
}

#[test]
fn an_installed_entry_gives_its_install_date() {
    let local = catalog_of(
        "%NAME%\nvlc\n\n%VERSION%\n3.0-1\n\n%INSTALLDATE%\n1790000000\n\n%SIZE%\n42\n\n",
    )
    .unwrap();
    assert_eq!(local.install_date, Some(1_790_000_000));
    assert_eq!(local.into_local().install_date, Some(1_790_000_000));
    // A date that is not a number is a missing date; the other facts stay.
    let odd = catalog_of("%NAME%\nvlc\n\n%INSTALLDATE%\nyesterday\n\n%SIZE%\n42\n\n").unwrap();
    assert_eq!(odd.install_date, None);
    assert_eq!(odd.facts.installed_bytes, Some(42));
    // Given twice, like any other section the catalog reads: no facts.
    assert!(catalog_of("%NAME%\nvlc\n\n%INSTALLDATE%\n1\n\n%INSTALLDATE%\n2\n\n").is_none());
    // A sync entry has none.
    assert_eq!(
        catalog_of("%NAME%\nvlc\n\n%CSIZE%\n1\n\n")
            .unwrap()
            .install_date,
        None
    );
    // The fixture's synthesized installed packages carry one.
    let index = LocalIndex::read_for_catalog(&catalog_root()).unwrap();
    assert_eq!(
        index.facts(&name("firefox")).unwrap().install_date,
        Some(1_790_000_000)
    );
}

/// A local `desc` of `zqxpaint` with `extra` sections after its sizes.
fn local_desc(extra: &str) -> String {
    format!(
        "%NAME%\nzqxpaint\n\n%VERSION%\n1.0-1\n\n%DESC%\nPaint\n\n%SIZE%\n42\n\n\
         %INSTALLDATE%\n1790000000\n\n{extra}"
    )
}

#[test]
fn an_installed_entry_gives_its_base() {
    let read = catalog_of(&local_desc("%BASE%\nzqxpaint-src\n\n")).unwrap();
    assert_eq!(read.base, Some(name("zqxpaint-src")));
    let local = read.into_local();
    assert_eq!(local.base, Some(name("zqxpaint-src")));
    assert_eq!(local.install_date, Some(1_790_000_000));
    // Absent: no base, the other facts stay.
    let none = catalog_of(&local_desc("")).unwrap();
    assert_eq!(none.base, None);
    assert_eq!(none.facts.installed_bytes, Some(42));
}

/// `%BASE%` is lenient: whatever is wrong with it is a missing base, never
/// the loss of the other facts, so the root helper's own use of the catalog
/// reading (the sizes of its details) is never changed by it.
#[test]
fn a_faulty_base_is_a_missing_base_and_nothing_else() {
    let long = "a".repeat(MAX_LINE_BYTES + 1);
    let at_bound = "a".repeat(MAX_LINE_BYTES);
    for (what, extra) in [
        ("over the line bound", format!("%BASE%\n{long}\n\n")),
        ("twice", "%BASE%\nzqx\n\n%BASE%\nzqy\n\n".to_string()),
        ("on two lines", "%BASE%\nzqx\nzqy\n\n".to_string()),
        ("not a name", "%BASE%\nbad name\n\n".to_string()),
        ("empty", "%BASE%\n\n".to_string()),
    ] {
        let read = catalog_of(&local_desc(&extra)).unwrap_or_else(|| panic!("{what}: no facts"));
        assert_eq!(read.base, None, "{what}");
        assert_eq!(read.install_date, Some(1_790_000_000), "{what}");
        assert_eq!(read.facts.installed_bytes, Some(42), "{what}");
    }
    // A long line that is not a valid name is a missing base too.
    assert_eq!(
        catalog_of(&local_desc(&format!("%BASE%\n{at_bound}\n\n")))
            .unwrap()
            .base,
        None
    );
    let bytes = {
        let mut bytes = local_desc("%BASE%\n").into_bytes();
        bytes.extend_from_slice(b"\xff\xfe\n\n");
        bytes
    };
    let read = desc::parse_catalog(&bytes).unwrap();
    assert_eq!(read.base, None);
    assert_eq!(read.facts.installed_bytes, Some(42));
    // Too many lines for a list: the same.
    let many = format!("%BASE%\n{}\n", "a\n".repeat(MAX_SECTION_ITEMS + 1));
    let read = catalog_of(&local_desc(&many)).unwrap();
    assert_eq!(read.base, None);
    assert_eq!(read.facts.installed_bytes, Some(42));
}

/// The early check and the helper's details never keep `%BASE%`: their
/// answers are what they were without the section, even when it is bad.
#[test]
fn the_early_and_helper_readings_do_not_see_the_base() {
    let plain = local_desc("");
    let long = "a".repeat(MAX_LINE_BYTES + 1);
    let early = desc::parse(plain.as_bytes()).unwrap().unwrap();
    let helper = details(&plain).unwrap();
    for with_base in [
        local_desc("%BASE%\nzqxpaint-src\n\n"),
        local_desc("%BASE%\nzqx\n\n%BASE%\nzqy\n\n"),
        local_desc(&format!("%BASE%\n{long}\n\n")),
        local_desc("%BASE%\nbad name\n\n"),
    ] {
        let read = desc::parse(with_base.as_bytes()).unwrap().unwrap();
        assert_eq!(read.record, early.record);
        assert_eq!(read.ignored_items, early.ignored_items);
        assert_eq!(details(&with_base).unwrap(), helper);
    }
    // The helper still has the sizes the catalog reading gives it.
    assert_eq!(helper.installed_bytes, Some(42));
}

#[test]
fn a_bad_desc_line_drops_the_facts_not_the_database() {
    let twice = "%NAME%\ntwice\n\n%VERSION%\n1-1\n\n%DESC%\nOne\n\n%DESC%\nTwo\n\n";
    let two_lines = "%NAME%\nlines\n\n%VERSION%\n1-1\n\n%CSIZE%\n1\n2\n\n";
    let fine = "%NAME%\nfine\n\n%VERSION%\n1-1\n\n%DESC%\nStill here\n\n";
    assert!(catalog_of(twice).is_none());
    assert!(catalog_of(two_lines).is_none());
    let sandbox = pacman_sandbox(
        "catalog-bad-desc",
        &[(
            "extra",
            &[
                TestPkg::sync("twice", "1-1", "x").with_desc(twice),
                TestPkg::sync("lines", "1-1", "x").with_desc(two_lines),
                TestPkg::sync("fine", "1-1", "x").with_desc(fine),
            ],
        )],
        &[],
    );
    let copy = RuntimeDbCopy::prepare(&sandbox.runtime(), &sandbox.root).unwrap();
    let index = SyncIndex::read_repo(&copy, &repo("extra")).unwrap();
    // Every package is listed; only the good one has facts.
    assert_eq!(index.len(), 3);
    assert!(index.facts(&pkg("extra/twice")).is_none());
    assert!(index.facts(&pkg("extra/lines")).is_none());
    assert_eq!(
        index
            .facts(&pkg("extra/fine"))
            .unwrap()
            .summary
            .as_ref()
            .unwrap()
            .as_str(),
        "Still here"
    );
}

#[test]
fn the_early_reading_is_unchanged() {
    // The same fixture read without facts gives the same packages, none
    // with facts: the early check and the keyring step read what they did.
    let root = syncdb_root();
    let (_scratch, copy) = {
        let scratch = Scratch::new("catalog-early");
        let runtime = runtime_fixture(&scratch);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        (scratch, copy)
    };
    let plain = SyncIndex::read(&copy).unwrap();
    assert!(plain.with_facts().all(|(_, facts)| facts.is_none()));
    let local = LocalIndex::read(&root).unwrap();
    let with_facts = LocalIndex::read_for_catalog(&root).unwrap();
    assert_eq!(local.len(), with_facts.len());
    assert!(local
        .iter()
        .all(|record| local.facts(&record.name).is_none()));
    assert!(with_facts
        .iter()
        .all(|record| with_facts.facts(&record.name).is_some()));
}

#[test]
fn the_install_reason_reads_zero_one_absent_and_odd() {
    let reason = |text: &str| {
        let read = catalog_of(&format!("%NAME%\np\n\n%VERSION%\n1-1\n\n{text}")).unwrap();
        (read.reason, read.odd_reason)
    };
    assert_eq!(reason(""), (InstallReason::Explicit, false));
    assert_eq!(reason("%REASON%\n0\n\n"), (InstallReason::Explicit, false));
    assert_eq!(
        reason("%REASON%\n1\n\n"),
        (InstallReason::Dependency, false)
    );
    // Anything else is explicit, so an installed package is never hidden, and flagged.
    assert_eq!(reason("%REASON%\n7\n\n"), (InstallReason::Explicit, true));
    assert_eq!(reason("%REASON%\nx\n\n"), (InstallReason::Explicit, true));
}

/// The groups of a `desc`, as text, when its facts are usable.
fn groups_of(lines: &str) -> Option<Vec<String>> {
    let read = catalog_of(&format!("%NAME%\np\n\n%VERSION%\n1-1\n\n{lines}"))?;
    Some(read.facts.groups.iter().map(ToString::to_string).collect())
}

fn group_lines(count: usize) -> String {
    let lines: Vec<String> = (0..count).map(|n| format!("g{n}")).collect();
    format!("%GROUPS%\n{}\n\n", lines.join("\n"))
}

#[test]
fn groups_are_read_for_the_catalog_in_order() {
    assert_eq!(
        groups_of("%GROUPS%\nkde-applications\nkde\n\n").unwrap(),
        ["kde-applications", "kde"]
    );
    // No section, no group; the other facts do not depend on it.
    assert!(groups_of("").unwrap().is_empty());
    let both =
        catalog_of("%NAME%\np\n\n%DESC%\nA tool\n\n%GROUPS%\nbase\n\n%CSIZE%\n7\n\n").unwrap();
    assert_eq!(both.facts.download_bytes, Some(7));
    assert_eq!(both.facts.groups.len(), 1);
    // An installed package's groups are not kept: libalpm reads
    // `IgnoreGroup` against the sync entry.
    assert!(both.into_local().catalog.groups.is_empty());
}

#[test]
fn too_many_or_too_long_groups_drop_the_facts_like_any_other_list() {
    // At each bound, then one past it.
    assert_eq!(
        groups_of(&group_lines(MAX_GROUPS)).unwrap().len(),
        MAX_GROUPS
    );
    assert!(groups_of(&group_lines(MAX_GROUPS + 1)).is_none());
    // The walk's own list bound, far above the groups', gives the same.
    assert!(groups_of(&group_lines(MAX_SECTION_ITEMS + 1)).is_none());
    let long = |len: usize| format!("%GROUPS%\n{}\n\n", "g".repeat(len));
    assert!(groups_of(&long(GROUP_NAME_MAX)).is_some());
    assert!(groups_of(&long(GROUP_NAME_MAX + 1)).is_none());
    // Over the line bound of every kept line.
    assert!(groups_of(&long(MAX_LINE_BYTES + 1)).is_none());
    // Not a group a person could type: a space, non-ASCII, a direction
    // override, a control character, not UTF-8.
    for bad in [
        "two words",
        "caf\u{e9}",
        "\u{202e}rtl",
        "tab\there",
        "esc\u{1b}[0m",
    ] {
        assert!(
            groups_of(&format!("%GROUPS%\n{bad}\n\n")).is_none(),
            "{bad:?}"
        );
    }
    let not_utf8 = [&b"%NAME%\np\n\n%GROUPS%\n"[..], b"\xff\xfe\n\n"].concat();
    assert!(desc::parse_catalog(&not_utf8).is_none());
    // A valid group beside a bad one costs all the facts, never the
    // package, and the section given twice too.
    assert!(groups_of("%GROUPS%\nfine\nbad group\n\n").is_none());
    assert!(groups_of("%GROUPS%\na\n\n%GROUPS%\nb\n\n").is_none());
    // The early reading skips the section whatever it holds.
    let hostile = format!(
        "{}{}",
        desc_text("p", "1-1", &[], &[], &[]),
        group_lines(20_000)
    );
    let early = desc::parse(hostile.as_bytes()).unwrap().unwrap();
    assert_eq!(early.record.name.as_str(), "p");
}

#[test]
fn groups_count_against_the_list_items_of_a_read() {
    let three = TestPkg::sync("p", "1-1", "x").with_groups(&["a", "b", "c"]);
    let tar = Tar::new().package("p", "1-1", &three.desc).finish();
    let read = |items: usize| {
        read_gzip_tar_with(
            gzip(&tar).as_slice(),
            Limits {
                items,
                ..Limits::default()
            },
            true,
        )
    };
    let database = read(3).unwrap();
    assert_eq!(database.items, 3);
    assert!(matches!(read(2), Err(DbReadKind::Bound(Bound::ListItems))));
    // Read without facts, the section is not looked at: nothing counted.
    let early = read_gzip_tar(gzip(&tar).as_slice(), Limits::default()).unwrap();
    assert_eq!(early.items, 0);

    // The index adds them to what the repositories after it have left.
    let sandbox = pacman_sandbox("syncdb-group-items", &[("extra", &[three])], &[]);
    let copy = RuntimeDbCopy::prepare(&sandbox.runtime(), &sandbox.root).unwrap();
    let index = SyncIndex::read_repo(&copy, &repo("extra")).unwrap();
    assert_eq!(index.list_items(), 3);
    let (_, facts) = index.with_facts().next().unwrap();
    assert_eq!(facts.unwrap().groups.len(), 3);
    let err = SyncIndex::read_repo_bounded(&copy, &repo("extra"), MAX_PACKAGES, 2).unwrap_err();
    assert!(matches!(err.kind, DbReadKind::Bound(Bound::ListItems)));
}

/// The licenses of a `desc`, as text, when its facts are usable.
fn licenses_of(lines: &str) -> Option<Vec<String>> {
    let read = catalog_of(&format!("%NAME%\np\n\n%VERSION%\n1-1\n\n{lines}"))?;
    Some(
        read.facts
            .licenses
            .iter()
            .map(|l| l.as_str().to_string())
            .collect(),
    )
}

/// The build date of a `desc`, when its facts are usable.
fn build_date_of(text: &str) -> Option<Option<u64>> {
    let read = catalog_of(&format!(
        "%NAME%\np\n\n%VERSION%\n1-1\n\n%BUILDDATE%\n{text}\n\n"
    ))?;
    Some(read.facts.build_date)
}

fn license_lines(count: usize) -> String {
    let lines: Vec<String> = (0..count).map(|n| format!("L{n}")).collect();
    format!("%LICENSE%\n{}\n\n", lines.join("\n"))
}

#[test]
fn licenses_are_read_for_the_catalog_in_order() {
    assert_eq!(
        licenses_of("%LICENSE%\nGPL-2.0-or-later\nMIT AND (Apache-2.0 OR BSD-3-Clause)\n\n")
            .unwrap(),
        ["GPL-2.0-or-later", "MIT AND (Apache-2.0 OR BSD-3-Clause)"]
    );
    // Spaces inside an entry are an expression, kept as written.
    assert_eq!(
        licenses_of("%LICENSE%\nGPL-2.0-only WITH Classpath-exception-2.0\n\n").unwrap(),
        ["GPL-2.0-only WITH Classpath-exception-2.0"]
    );
    // No section, no license; the other facts do not depend on it.
    assert!(licenses_of("").unwrap().is_empty());
    let both =
        catalog_of("%NAME%\np\n\n%LICENSE%\nMIT\n\n%CSIZE%\n7\n\n%BUILDDATE%\n1700000000\n\n")
            .unwrap();
    assert_eq!(both.facts.download_bytes, Some(7));
    assert_eq!(both.facts.licenses.len(), 1);
    // An installed package keeps both: its own `desc` is what it shows.
    let local = both.into_local();
    assert_eq!(local.catalog.licenses.len(), 1);
    assert_eq!(local.catalog.build_date, Some(1_700_000_000));
}

#[test]
fn too_many_or_too_long_licenses_drop_the_facts_like_any_other_list() {
    // At each bound, then one past it.
    assert_eq!(
        licenses_of(&license_lines(MAX_LICENSES)).unwrap().len(),
        MAX_LICENSES
    );
    assert!(licenses_of(&license_lines(MAX_LICENSES + 1)).is_none());
    assert!(licenses_of(&license_lines(MAX_SECTION_ITEMS + 1)).is_none());
    let long = |len: usize| format!("%LICENSE%\n{}\n\n", "L".repeat(len));
    assert!(licenses_of(&long(MAX_LICENSE_BYTES)).is_some());
    assert!(licenses_of(&long(MAX_LICENSE_BYTES + 1)).is_none());
    assert!(licenses_of(&long(MAX_LINE_BYTES + 1)).is_none());
    // Not a license a person could read: a direction override, a control
    // character, an escape, non-ASCII, a tab, a blank.
    for bad in [
        "\u{202e}GPL",
        "GPL\u{7}",
        "esc\u{1b}[0m",
        "caf\u{e9}",
        "tab\there",
        "   ",
    ] {
        assert!(
            licenses_of(&format!("%LICENSE%\n{bad}\n\n")).is_none(),
            "{bad:?}"
        );
    }
    let not_utf8 = [&b"%NAME%\np\n\n%LICENSE%\n"[..], b"\xff\xfe\n\n"].concat();
    assert!(desc::parse_catalog(&not_utf8).is_none());
    // A valid license beside a bad one costs all the facts, never the
    // package, and the section given twice too.
    assert!(licenses_of("%LICENSE%\nMIT\n\u{202e}\n\n").is_none());
    assert!(licenses_of("%LICENSE%\nMIT\n\n%LICENSE%\nGPL\n\n").is_none());
    // The early reading skips the section whatever it holds.
    let hostile = format!(
        "{}{}",
        desc_text("p", "1-1", &[], &[], &[]),
        license_lines(20_000)
    );
    let early = desc::parse(hostile.as_bytes()).unwrap().unwrap();
    assert_eq!(early.record.name.as_str(), "p");
}

#[test]
fn a_build_date_is_whole_seconds_or_missing() {
    assert_eq!(build_date_of("1700000000"), Some(Some(1_700_000_000)));
    assert_eq!(build_date_of("1"), Some(Some(1)));
    assert_eq!(
        build_date_of(&MAX_BUILD_DATE.to_string()),
        Some(Some(MAX_BUILD_DATE))
    );
    // A value that is not one is a missing date, not a lost package.
    for odd in [
        "yesterday",
        "+5",
        "-5",
        "1.5",
        "1e9",
        "0x10",
        "0",
        "000",
        "",
        " 5",
        &(MAX_BUILD_DATE + 1).to_string(),
        "99999999999999999999",
        "18446744073709551616",
        "18446744073709551615",
        "\u{ff11}\u{ff12}",
    ] {
        assert_eq!(build_date_of(odd), Some(None), "{odd:?}");
    }
    // No section is no date.
    assert_eq!(
        catalog_of("%NAME%\np\n\n%VERSION%\n1-1\n\n")
            .unwrap()
            .facts
            .build_date,
        None
    );
    // Two values or two sections are a fault of the section.
    assert!(build_date_of("1\n2").is_none());
    assert!(catalog_of("%NAME%\np\n\n%BUILDDATE%\n1\n\n%BUILDDATE%\n2\n\n").is_none());
    let not_utf8 = [&b"%NAME%\np\n\n%BUILDDATE%\n"[..], b"\xff\n\n"].concat();
    assert!(desc::parse_catalog(&not_utf8).is_none());
}

#[test]
fn licenses_count_against_the_list_items_of_a_read() {
    let three = TestPkg::sync("p", "1-1", "x").with_licenses(&["MIT", "GPL-2.0-only", "ISC"]);
    let tar = Tar::new().package("p", "1-1", &three.desc).finish();
    let read = |items: usize| {
        read_gzip_tar_with(
            gzip(&tar).as_slice(),
            Limits {
                items,
                ..Limits::default()
            },
            true,
        )
    };
    let database = read(3).unwrap();
    assert_eq!(database.items, 3);
    assert!(matches!(read(2), Err(DbReadKind::Bound(Bound::ListItems))));
    // Read without facts, the section is not looked at: nothing counted.
    let early = read_gzip_tar(gzip(&tar).as_slice(), Limits::default()).unwrap();
    assert_eq!(early.items, 0);

    // The index adds them to what the repositories after it have left.
    let sandbox = pacman_sandbox("syncdb-license-items", &[("extra", &[three])], &[]);
    let copy = RuntimeDbCopy::prepare(&sandbox.runtime(), &sandbox.root).unwrap();
    let index = SyncIndex::read_repo(&copy, &repo("extra")).unwrap();
    assert_eq!(index.list_items(), 3);
    let (_, facts) = index.with_facts().next().unwrap();
    assert_eq!(facts.unwrap().licenses.len(), 3);
    let err = SyncIndex::read_repo_bounded(&copy, &repo("extra"), MAX_PACKAGES, 2).unwrap_err();
    assert!(matches!(err.kind, DbReadKind::Bound(Bound::ListItems)));
}

#[test]
fn licenses_count_against_the_list_items_of_the_local_database() {
    let scratch = Scratch::new("syncdb-local-license-items");
    let desc = format!(
        "{}%LICENSE%\nMIT\nISC\n\n%BUILDDATE%\n1700000000\n\n",
        desc_text("n", "1-1", &[], &[], &[])
    );
    let root = local_root(&scratch, &[("n-1-1", &desc)]);
    let read = |items: usize| LocalIndex::read_inner(&root, items, false, true);
    let index = read(2).unwrap();
    let facts = index.facts(&name("n")).unwrap();
    assert_eq!(facts.catalog.licenses.len(), 2);
    assert_eq!(facts.catalog.build_date, Some(1_700_000_000));
    let err = read(1).unwrap_err();
    assert!(matches!(err.kind, DbReadKind::Bound(Bound::ListItems)));
    // Read for no facts, the licenses are not looked at.
    assert!(LocalIndex::read_inner(&root, 0, false, false).is_ok());
}

#[test]
fn the_upstream_address_is_read_only_for_an_offered_entry() {
    let read = catalog_of(
        "%NAME%\np\n\n%VERSION%\n1-1\n\n%URL%\nhttps://desktop.telegram.org/\n\n%CSIZE%\n7\n\n",
    )
    .unwrap();
    assert_eq!(
        read.facts.url.as_deref(),
        Some("https://desktop.telegram.org/")
    );
    assert_eq!(read.facts.download_bytes, Some(7));
    // An installed copy's address is never compared: not kept.
    assert_eq!(read.into_local().catalog.url, None);
    // A doubled address is dropped alone; the other facts stay.
    let doubled =
        catalog_of("%NAME%\np\n\n%URL%\nhttps://a.org\nhttps://b.org\n\n%CSIZE%\n7\n\n").unwrap();
    assert_eq!(doubled.facts.url, None);
    assert_eq!(doubled.facts.download_bytes, Some(7));
    assert_eq!(catalog_of("%NAME%\np\n\n").unwrap().facts.url, None);
}
