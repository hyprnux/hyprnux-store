//! `docs/updates-json-vectors.json`: the format's rules as cases, shared
//! with the readers elsewhere (the desktop's badge). The reader here is
//! checked against every case, and everything the writer produces is
//! checked to read back as valid with its own counts. A change of the
//! reader or the writer that the vectors do not follow fails here.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use serde::Deserialize;

use super::file::{CheckState, Found, UpdatesFile, MAX_UPDATES, NAME};
use super::ready::{DesktopEntryLookup, NoLaunchers, Ready};
use crate::backend::types::{AvailableUpdate, Origin, PackageKind};
use crate::ident::{PackageName, SourceId};
use crate::state_dir::{StateDir, StateFolder};
use crate::test_support::Scratch;

#[derive(Deserialize)]
struct Vectors {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    name: String,
    content: String,
    valid: bool,
    ready: Option<Ready>,
    #[allow(dead_code)]
    note: Option<String>,
}

fn vectors() -> Vec<Case> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/updates-json-vectors.json");
    let text = fs::read_to_string(&path).expect("the shared vectors are in the package");
    serde_json::from_str::<Vectors>(&text)
        .expect("the vectors are well formed")
        .cases
}

fn folder(scratch: &Scratch) -> StateFolder {
    StateDir::Sandbox(scratch.path().join("state"))
        .open()
        .unwrap()
        .unwrap()
}

/// `bytes` as the state folder's file, closed to others, then read.
fn read_as_file(folder: &StateFolder, bytes: &[u8]) -> Option<UpdatesFile> {
    let path = folder.path().join(NAME);
    let _ = fs::remove_file(&path);
    fs::write(&path, bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    UpdatesFile::read(folder)
}

#[test]
fn the_reader_agrees_with_every_vector() {
    let scratch = Scratch::new("updates-vectors-reader");
    let folder = folder(&scratch);
    let mut wrong = Vec::new();
    for case in vectors() {
        let read = read_as_file(&folder, case.content.as_bytes());
        match (case.valid, &case.ready, &read) {
            (true, Some(ready), Some(file)) if file.ready == *ready => {}
            (false, None, None) => {}
            _ => wrong.push(case.name),
        }
    }
    assert!(wrong.is_empty(), "the reader drifted from: {wrong:?}");
}

#[test]
fn the_vectors_say_ready_only_for_the_cases_a_reader_accepts() {
    for case in vectors() {
        assert_eq!(case.ready.is_some(), case.valid, "{}", case.name);
    }
}

#[test]
fn the_vectors_cover_what_the_format_asks_of_a_reader() {
    let cases = vectors();
    let names: BTreeSet<&str> = cases.iter().map(|case| case.name.as_str()).collect();
    assert_eq!(names.len(), cases.len(), "two cases share a name");
    for must in [
        "minimal valid file",
        "full valid file",
        "version 1 is refused",
        "ready missing",
        "ready.apps negative",
        "ready.apps over the bound",
        "ready.apps not an integer",
        "unknown state",
        "a truncated file keeps its counts",
        "unknown fields are accepted and ignored",
        "the file cut in the middle",
        "an empty file",
        "a non-ASCII letter in a package name",
    ] {
        assert!(names.contains(must), "no case named {must:?}");
    }
    assert!(cases.iter().any(|case| case.valid));
    assert!(cases.iter().any(|case| !case.valid));
}

/// A lookup that calls every package whose name starts with `app` an app.
struct AppPrefix;

impl DesktopEntryLookup for AppPrefix {
    fn provides_launcher(&self, name: &PackageName, _: &str) -> bool {
        name.as_str().starts_with("app")
    }
}

fn update(name: &str) -> AvailableUpdate {
    AvailableUpdate {
        name: name.parse().unwrap(),
        source: SourceId::Pacman,
        from: "1-1".into(),
        to: "2-1".into(),
        kind: PackageKind::Unknown,
        origin: Origin::Repo("core".parse().unwrap()),
    }
}

fn found(updates: Option<Vec<AvailableUpdate>>) -> Found {
    Found {
        state: CheckState::Ok,
        cause: None,
        copy_as_of: Some(5),
        repos: Vec::new(),
        updates,
    }
}

#[test]
fn everything_the_writer_makes_reads_back_valid_with_the_same_counts() {
    let scratch = Scratch::new("updates-vectors-writer");
    let folder = folder(&scratch);
    let many: Vec<AvailableUpdate> = (0..MAX_UPDATES + 50)
        .map(|n| update(&format!("{}{n}", if n % 3 == 0 { "app" } else { "lib" })))
        .collect();
    // So long that the byte bound cuts the list before the entry bound.
    let heavy: Vec<AvailableUpdate> = (0..MAX_UPDATES)
        .map(|n| update(&format!("app{n}-{}", "x".repeat(200))))
        .collect();
    let lists = [
        Vec::new(),
        vec![update("app1")],
        vec![update("lib1")],
        vec![update("app1"), update("lib1"), update("lib2")],
        // One entry out of the rules is left out of the list, not of the count.
        vec![
            update("app1"),
            AvailableUpdate {
                from: "not valid".into(),
                ..update("lib9")
            },
        ],
        many,
        heavy,
    ];
    let mut truncated = 0;
    for list in lists {
        let expected = super::ready::ready_counts(&list, &AppPrefix);
        let mut file = UpdatesFile::next(None, found(Some(list)), 100, &AppPrefix);
        assert_eq!(file.ready, expected);
        file.write(&folder).unwrap();
        let bytes = fs::read(folder.path().join(NAME)).unwrap();
        let read = read_as_file(&folder, &bytes).expect("what the writer made reads as valid");
        assert_eq!(read.ready, expected);
        assert_eq!(read.version, 2);
        truncated += usize::from(read.truncated);
    }
    assert_eq!(
        truncated, 2,
        "the lists past a bound were cut, their counts not"
    );
}

#[test]
fn a_cut_list_keeps_the_whole_lists_counts() {
    let list: Vec<AvailableUpdate> = (0..MAX_UPDATES + 10)
        .map(|n| update(&format!("app{n}")))
        .collect();
    let file = UpdatesFile::next(None, found(Some(list)), 100, &AppPrefix);
    assert!(file.truncated);
    assert_eq!(file.updates.len(), MAX_UPDATES);
    assert_eq!(
        file.ready,
        Ready {
            apps: MAX_UPDATES as u32,
            system: 0
        }
    );
}

#[test]
fn a_check_with_no_list_keeps_the_previous_counts() {
    let previous = UpdatesFile::next(None, found(Some(vec![update("app1")])), 100, &AppPrefix);
    let next = UpdatesFile::next(Some(&previous), found(None), 200, &NoLaunchers);
    assert_eq!(next.ready, Ready { apps: 1, system: 0 });
    let first = UpdatesFile::next(None, found(None), 200, &NoLaunchers);
    assert_eq!(first.ready, Ready::default());
}

#[test]
fn the_writer_makes_the_fields_the_vectors_name() {
    let file = UpdatesFile::next(None, found(Some(vec![update("app1")])), 100, &AppPrefix);
    let json: serde_json::Value = serde_json::to_value(&file).unwrap();
    assert_eq!(json["version"], 2);
    assert_eq!(json["ready"]["apps"], 1);
    assert_eq!(json["ready"]["system"], 0);
}
