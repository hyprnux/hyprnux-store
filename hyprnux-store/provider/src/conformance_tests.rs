//! The Store's vectors file (`tests/vectors/activation-live.json`) replayed:
//! each case sets the entries, the state and the marker it names in a tree of
//! the test's own, sends its request line to the provider through
//! [`serve_live`] (the same loop `main` runs), and compares the answer line
//! and the files the call left, as the file's `about` says.
//!
//! The same file is what another implementation of this provider, or a
//! change of the toolkit, is held to.

use std::fs;
use std::path::Path;

use serde_json::Value;

use super::*;
use crate::folder::{CANCEL, RELOAD, REQUEST, STATE};
use crate::testing::Tree;

const VECTORS: &str = include_str!("../tests/vectors/activation-live.json");

/// Whether `got` holds everything `want` lists (the standard's rule).
fn holds(want: &Value, got: &Value) -> bool {
    match (want, got) {
        (Value::Object(want), Value::Object(got)) => want
            .iter()
            .all(|(key, want)| got.get(key).is_some_and(|got| holds(want, got))),
        (Value::Array(want), Value::Array(got)) => want
            .iter()
            .all(|want| got.iter().any(|got| holds(want, got))),
        (want, got) => want == got,
    }
}

/// Whether the dotted `path` leads to a value of `value`.
fn has(value: &Value, path: &str) -> bool {
    path.split('.')
        .try_fold(value, |node, part| node.get(part))
        .is_some()
}

fn remove(path: &Path) {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => {}
        Err(why) => panic!("{}: {why}", path.display()),
    }
}

/// What a case says it needs before its request.
fn set_up(tree: &Tree, case: &Value) {
    if let Some(ids) = case.get("entries") {
        for item in fs::read_dir(&tree.entries).unwrap() {
            remove(&item.unwrap().path());
        }
        for id in ids.as_array().expect("entries is a list") {
            tree.demo(id.as_str().expect("an id"));
        }
    }
    match case.get("state") {
        None => {}
        Some(Value::Null) => remove(&tree.folder.join(STATE)),
        Some(state) => {
            tree.put(STATE, &state.to_string());
        }
    }
    match case.get("marker").and_then(Value::as_bool) {
        None => {}
        Some(true) => {
            tree.put(RELOAD, "");
        }
        Some(false) => remove(&tree.folder.join(RELOAD)),
    }
    if case.get("takeRequest") == Some(&Value::Bool(true)) {
        remove(&tree.folder.join(REQUEST));
        remove(&tree.folder.join(CANCEL));
    }
}

#[test]
fn the_provider_answers_every_case_of_the_vectors_file() {
    let file: Value = serde_json::from_str(VECTORS).expect("the vectors file is JSON");
    let cases = file["cases"].as_array().expect("cases");
    assert!(cases.len() >= 10);
    // The folder the file says to follow is the one `main` names.
    assert_eq!(file["watch"], WATCH);
    let tree = Tree::new();
    for case in cases {
        let name = case["name"].as_str().expect("a name");
        set_up(&tree, case);
        let mut input = case["request"]
            .as_str()
            .expect("a request line")
            .to_string();
        input.push('\n');
        let mut provider = Provider {
            places: tree.places(),
        };
        let mut out = Vec::new();
        serve_live(
            input.as_bytes(),
            &mut out,
            "hyprnux-store-activation",
            "1.0.0",
            &mut provider,
        )
        .unwrap_or_else(|why| panic!("{name}: {why}"));
        let text = String::from_utf8(out).expect("UTF-8");
        let mut lines = text.lines();
        let answer: Value = serde_json::from_str(lines.next().expect("an answer"))
            .unwrap_or_else(|why| panic!("{name}: {why}"));
        assert!(lines.next().is_none(), "{name}: one answer per request");
        assert!(
            holds(&case["answer"], &answer),
            "{name}: wanted {}, got {answer}",
            case["answer"]
        );
        for path in case["absent"].as_array().into_iter().flatten() {
            let path = path.as_str().expect("a path");
            assert!(!has(&answer, path), "{name}: {path} in {answer}");
        }
        if let Some(files) = case.get("folder") {
            let files = files.as_object().expect("folder is an object");
            let mut left: Vec<String> = tree
                .names()
                .into_iter()
                .filter(|name| name == REQUEST || name == CANCEL)
                .collect();
            left.sort();
            let mut wanted: Vec<&str> = files.keys().map(String::as_str).collect();
            wanted.sort();
            assert_eq!(left, wanted, "{name}: the files left");
            for (file, content) in files {
                let text = tree.read(file).expect("a file left");
                let got: Value = serde_json::from_str(&text).expect("JSON");
                assert_eq!(&got, content, "{name}: {file}");
            }
        }
        if let Some(left) = case.get("markerAfter").and_then(Value::as_bool) {
            assert_eq!(tree.read(RELOAD).is_some(), left, "{name}: the marker");
        }
        // Nothing else is ever left behind: no temporary name.
        for left in tree.names() {
            assert!(
                [REQUEST, CANCEL, STATE, RELOAD].contains(&left.as_str()),
                "{name}: {left} left in the folder"
            );
        }
    }
}

#[test]
fn the_vectors_cover_every_action_and_every_refusal_code() {
    let file: Value = serde_json::from_str(VECTORS).unwrap();
    let requests: String = file["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|case| case["request"].as_str())
        .collect();
    for (action, _) in ACTIONS {
        assert!(
            requests.contains(&format!("\"action\":\"{action}\"")),
            "{action}"
        );
    }
    let codes: String = file["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|case| case["answer"]["error"]["code"].as_str())
        .collect::<Vec<_>>()
        .join(" ");
    for code in [
        "action.unknown",
        "unavailable",
        "internal",
        "op.unsupported",
    ] {
        assert!(codes.contains(code), "{code}");
    }
}
