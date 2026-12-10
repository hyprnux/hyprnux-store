//! This program copies a few words and numbers from the Store's activation
//! service (`src/activation/*.rs`) on purpose: it does not depend on the
//! Store's crate, so that the program that runs in Settings' sandbox is small
//! and a change of the Store cannot move it silently. These tests read the
//! service's source, next to this crate, and fail when a copy and its original
//! no longer say the same. They are skipped when the source is not there (a
//! copy of this crate alone).

use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::entry;
use crate::folder::{CANCEL, REQUEST, REQUEST_BYTES_MAX, STATE, STATE_BYTES_MAX};
use crate::mountinfo::TAIL;
use crate::places::ENTRIES;
use crate::state::{self, BUSY_PHASES, FAILURES, PHASES, PLAN_STATES};

/// The text of `src/activation/<name>` of the Store, without its tests.
fn service(name: &str) -> Option<String> {
    let path: PathBuf = [env!("CARGO_MANIFEST_DIR"), "..", "src", "activation", name]
        .iter()
        .collect();
    let text = std::fs::read_to_string(path).ok()?;
    let end = text.find("\n#[cfg(test)]").unwrap_or(text.len());
    Some(text[..end].to_string())
}

/// The value written in `pub const <name>: <type> = <value>;`.
fn constant(text: &str, name: &str) -> String {
    let start = format!("pub const {name}:");
    let from = text
        .find(&start)
        .unwrap_or_else(|| panic!("no `pub const {name}` in the service"));
    let rest = &text[from..];
    let equals = rest.find('=').expect("a value");
    let end = rest.find(';').expect("a semicolon");
    rest[equals + 1..end].trim().to_string()
}

/// The words of `=> "word"` arms in `text`.
fn arms(text: &str) -> BTreeSet<String> {
    let mut words = BTreeSet::new();
    for line in text.lines() {
        let Some((_, rest)) = line.trim().split_once("=> \"") else {
            continue;
        };
        if let Some((word, tail)) = rest.split_once('"') {
            if tail.trim() == "," {
                words.insert(word.to_string());
            }
        }
    }
    words
}

#[test]
fn the_entry_numbers_are_the_services() {
    let Some(text) = service("entries.rs") else {
        return;
    };
    assert_eq!(constant(&text, "FORMAT"), entry::FORMAT.to_string());
    assert_eq!(
        constant(&text, "ENTRY_BYTES_MAX"),
        entry::ENTRY_BYTES_MAX.to_string()
    );
    assert_eq!(
        constant(&text, "ENTRIES_MAX"),
        entry::ENTRIES_MAX.to_string()
    );
    assert_eq!(constant(&text, "ID_MAX"), entry::ID_MAX.to_string());
    assert_eq!(
        constant(&text, "DIR"),
        format!("\"/{}\"", ENTRIES.join("/"))
    );
}

#[test]
fn the_id_grammar_is_the_services() {
    let Some(text) = service("entries.rs") else {
        return;
    };
    // The grammar is written there as these three tests of a byte; this
    // program has the same three.
    for check in [
        "bytes[0].is_ascii_lowercase()",
        "b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-'",
    ] {
        assert!(text.contains(check), "{check}");
    }
}

#[test]
fn the_files_of_the_folder_are_the_services() {
    let Some(text) = service("folder.rs") else {
        return;
    };
    assert_eq!(constant(&text, "REQUEST"), format!("\"{REQUEST}\""));
    assert_eq!(constant(&text, "CANCEL"), format!("\"{CANCEL}\""));
    assert_eq!(constant(&text, "STATE"), format!("\"{STATE}\""));
    assert_eq!(
        constant(&text, "REQUEST_BYTES_MAX"),
        REQUEST_BYTES_MAX.to_string()
    );
    // The folder is the service's, under the person's `~/.local/state`.
    assert_eq!(
        format!("\"{}\"", TAIL[2]),
        constant(&text, "PARENT"),
        "the parent folder"
    );
    assert_eq!(
        format!("\"{}\"", TAIL[3]),
        constant(&text, "FOLDER"),
        "the folder"
    );
}

#[test]
fn the_reload_marker_is_the_services() {
    let Some(text) = service("folder.rs") else {
        return;
    };
    assert_eq!(
        constant(&text, "RELOAD"),
        format!("\"{}\"", crate::folder::RELOAD)
    );
}

#[test]
fn the_state_numbers_are_the_services() {
    let Some(text) = service("state.rs") else {
        return;
    };
    assert_eq!(constant(&text, "FORMAT"), state::FORMAT.to_string());
    assert_eq!(constant(&text, "STATE_BYTES_MAX"), "64 * 1024");
    assert_eq!(STATE_BYTES_MAX, 64 * 1024);
}

#[test]
fn the_state_words_are_the_services() {
    let Some(text) = service("state.rs") else {
        return;
    };
    let ours: BTreeSet<String> = PHASES
        .iter()
        .chain(FAILURES.iter())
        .chain(PLAN_STATES.iter())
        .map(|word| word.to_string())
        .collect();
    assert_eq!(arms(&text), ours);
    // The busy phases are the ones the service's `busy` lists, in its order.
    let busy = text
        .split("pub fn busy(self)")
        .nth(1)
        .and_then(|rest| rest.split("matches!").nth(1))
        .and_then(|rest| rest.split(')').next())
        .expect("the service's busy phases");
    let theirs: Vec<String> = busy
        .split('|')
        .filter_map(|part| part.split_whitespace().last())
        .filter_map(|token| token.strip_prefix("Self::"))
        .map(str::to_lowercase)
        .collect();
    assert_eq!(theirs, BUSY_PHASES);
}

#[test]
fn the_snapshot_keys_are_the_documented_six() {
    // `docs/activation-service.md` of the Store gives the six keys.
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "..",
        "docs",
        "activation-service.md",
    ]
    .iter()
    .collect();
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    for key in [
        "<id>.phase",
        "<id>.busy",
        "<id>.cancellable",
        "<id>.error",
        "<id>.plan.state",
        "<id>.plan.downloadMegabytes",
    ] {
        assert!(text.contains(key), "{key} is not in the document");
    }
}
