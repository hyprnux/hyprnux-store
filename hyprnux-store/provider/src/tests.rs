//! The provider's calls, one at a time, in a tree of the test's own.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;

use serde_json::{json, Map, Value};

use super::*;
use crate::testing::{run_text, state_text, Tree};

fn provider(tree: &Tree) -> Provider {
    Provider {
        places: tree.places(),
    }
}

fn with(pairs: &[(&str, &str)]) -> Option<BTreeMap<String, String>> {
    Some(
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect(),
    )
}

fn call(action: &str, with: Option<BTreeMap<String, String>>) -> Invoke {
    Invoke {
        action: action.to_string(),
        list: None,
        row: None,
        args: Map::new(),
        language: "en".to_string(),
        with,
    }
}

fn entry(id: &str) -> Option<BTreeMap<String, String>> {
    with(&[("entry", id)])
}

fn snapshot(tree: &Tree) -> Snapshot {
    provider(tree)
        .snapshot("org.hyprnux.store.demo", "en")
        .unwrap()
}

fn code(result: Result<Done, LiveError>) -> LiveCode {
    result.unwrap_err().code
}

fn busy_state(entry: &str, cancellable: bool) -> String {
    state_text(
        &run_text(
            &format!("\"{entry}\""),
            "downloading",
            true,
            cancellable,
            "null",
        ),
        "",
    )
}

fn request_body(op: &str, entry: &str) -> String {
    format!("{{\"v\":1,\"op\":\"{op}\",\"entry\":\"{entry}\"}}")
}

#[test]
fn the_actions_are_the_three_the_page_declares() {
    let words: Vec<&str> = ACTIONS.iter().map(|(action, _)| *action).collect();
    assert_eq!(words, ["install", "cancel", "plan"]);
    for (action, class) in ACTIONS {
        assert!(Op::of(action).is_some(), "{action}");
        let expected = if action == "plan" { "readOnly" } else { "user" };
        assert_eq!(class, expected);
    }
    for other in ["", "Install", "install ", "uninstall", "copy-id", "request"] {
        assert!(Op::of(other).is_none(), "{other:?}");
    }
    assert_eq!(Op::Install.word(), "install");
    assert_eq!(Op::Cancel.word(), "cancel");
    assert_eq!(Op::Plan.word(), "plan");
}

#[test]
fn a_snapshot_with_no_entry_holds_no_key_and_follows_the_folder() {
    let tree = Tree::new();
    let snapshot = snapshot(&tree);
    assert!(snapshot.values.is_empty());
    assert!(snapshot.lists.is_empty());
    assert_eq!(snapshot.watch, [WATCH]);
    assert!(!snapshot.reload_pages);
}

#[test]
fn a_snapshot_before_the_service_has_written_anything_is_loading() {
    let tree = Tree::new();
    tree.demo("demo");
    let snapshot = snapshot(&tree);
    assert_eq!(snapshot.values.len(), 6);
    assert_eq!(snapshot.values["demo.phase"], json!("idle"));
    assert_eq!(snapshot.values["demo.busy"], json!(false));
    assert_eq!(snapshot.values["demo.plan.state"], json!("loading"));
    assert!(snapshot.to_result().is_ok());
}

#[test]
fn a_snapshot_before_the_service_has_made_its_folder_is_loading() {
    let tree = Tree::new();
    tree.demo("demo");
    tree.set_mountinfo(&[]);
    let snapshot = snapshot(&tree);
    assert_eq!(snapshot.values["demo.plan.state"], json!("loading"));
    // The page still follows the folder: it is told when the folder comes.
    assert_eq!(snapshot.watch, [WATCH]);
    assert!(!snapshot.reload_pages);
}

#[test]
fn a_folder_that_cannot_be_used_is_a_plan_that_failed_not_an_error() {
    let tree = Tree::new();
    tree.demo("demo");
    let other = tree
        .base
        .join("other/.local/state/org.hyprnux.store/activation");
    tree.set_mountinfo(&[tree.folder.clone(), other]);
    let snapshot = snapshot(&tree);
    assert_eq!(snapshot.values["demo.plan.state"], json!("failed"));
    assert_eq!(snapshot.values["demo.phase"], json!("idle"));
}

#[test]
fn a_snapshot_shows_the_state_of_each_entry() {
    let tree = Tree::new();
    tree.demo("demo");
    tree.demo("other");
    let plans = r#""demo":{"state":"ready","downloadMegabytes":13}"#;
    tree.state(&state_text(
        &run_text("\"demo\"", "downloading", true, true, "null"),
        plans,
    ));
    let snapshot = snapshot(&tree);
    assert_eq!(snapshot.values.len(), 12);
    assert_eq!(snapshot.values["demo.phase"], json!("downloading"));
    assert_eq!(snapshot.values["demo.busy"], json!(true));
    assert_eq!(snapshot.values["demo.cancellable"], json!(true));
    assert_eq!(snapshot.values["demo.plan.state"], json!("ready"));
    assert_eq!(snapshot.values["demo.plan.downloadMegabytes"], json!(13));
    assert_eq!(snapshot.values["other.phase"], json!("idle"));
    assert_eq!(snapshot.values["other.busy"], json!(false));
    assert_eq!(snapshot.values["other.plan.state"], json!("loading"));
    assert!(!snapshot.reload_pages);
}

#[test]
fn a_state_that_is_not_the_services_is_a_plan_that_failed() {
    let tree = Tree::new();
    tree.demo("demo");
    for text in ["not json", "{}", r#"{"v":2,"seq":1,"run":null,"plans":{}}"#] {
        tree.state(text);
        assert_eq!(
            snapshot(&tree).values["demo.plan.state"],
            json!("failed"),
            "{text}"
        );
    }
    // A link, or a file others can write, is not read either.
    fs::remove_file(tree.folder.join("state.json")).unwrap();
    std::os::unix::fs::symlink(tree.base.join("elsewhere"), tree.folder.join("state.json"))
        .unwrap();
    assert_eq!(snapshot(&tree).values["demo.plan.state"], json!("failed"));
    fs::remove_file(tree.folder.join("state.json")).unwrap();
    let path = tree.state(&state_text("null", ""));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
    assert_eq!(snapshot(&tree).values["demo.plan.state"], json!("failed"));
}

#[test]
fn the_reload_is_asked_once() {
    let tree = Tree::new();
    tree.demo("demo");
    tree.put(RELOAD, "");
    assert!(snapshot(&tree).reload_pages);
    assert!(tree.read(RELOAD).is_none(), "the marker is consumed");
    assert!(!snapshot(&tree).reload_pages);
    assert!(!snapshot(&tree).reload_pages);
}

#[test]
fn the_reload_does_not_wait_for_a_state_or_an_entry() {
    let tree = Tree::new();
    tree.put(RELOAD, "");
    let snapshot = snapshot(&tree);
    assert!(snapshot.reload_pages);
    assert!(snapshot.values.is_empty());
}

#[test]
fn the_reload_is_never_asked_without_the_marker() {
    let tree = Tree::new();
    tree.demo("demo");
    // A finished run says nothing of the sort: only the marker asks.
    let run = run_text("\"demo\"", "done", false, false, "null");
    tree.state(&state_text(&run, ""));
    assert!(!snapshot(&tree).reload_pages);
}

#[test]
fn a_marker_that_is_not_a_file_is_left_alone() {
    let tree = Tree::new();
    fs::create_dir(tree.folder.join(RELOAD)).unwrap();
    assert!(!snapshot(&tree).reload_pages);
    assert_eq!(tree.names(), [RELOAD]);
}

#[test]
fn an_install_writes_the_request_and_answers_at_once() {
    let tree = Tree::new();
    tree.demo("demo");
    let done = provider(&tree)
        .invoke(&call("install", entry("demo")))
        .unwrap();
    assert_eq!(done, Done::default());
    assert_eq!(
        tree.read("request.json").unwrap(),
        request_body("install", "demo")
    );
    assert_eq!(tree.names(), ["request.json"]);
}

#[test]
fn a_plan_writes_the_same_file_with_its_own_op() {
    let tree = Tree::new();
    tree.demo("demo");
    provider(&tree)
        .invoke(&call("plan", entry("demo")))
        .unwrap();
    assert_eq!(
        tree.read("request.json").unwrap(),
        request_body("plan", "demo")
    );
}

#[test]
fn the_request_is_the_services_grammar() {
    let tree = Tree::new();
    tree.demo("demo");
    provider(&tree)
        .invoke(&call("install", entry("demo")))
        .unwrap();
    let text = tree.read("request.json").unwrap();
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value, json!({"v": 1, "op": "install", "entry": "demo"}));
    assert!(text.len() as u64 <= crate::folder::REQUEST_BYTES_MAX);
}

#[test]
fn a_second_request_is_dropped_not_replaced() {
    let tree = Tree::new();
    tree.demo("demo");
    provider(&tree)
        .invoke(&call("install", entry("demo")))
        .unwrap();
    provider(&tree)
        .invoke(&call("plan", entry("demo")))
        .unwrap();
    assert_eq!(
        tree.read("request.json").unwrap(),
        request_body("install", "demo")
    );
    assert_eq!(tree.names(), ["request.json"]);
}

#[test]
fn nothing_is_written_while_a_run_is_going_on() {
    let tree = Tree::new();
    tree.demo("demo");
    tree.demo("other");
    tree.state(&busy_state("other", true));
    for action in ["install", "plan"] {
        for id in ["demo", "other"] {
            provider(&tree).invoke(&call(action, entry(id))).unwrap();
        }
    }
    assert_eq!(tree.names(), ["state.json"]);
}

#[test]
fn a_request_goes_through_when_the_state_cannot_be_read() {
    let tree = Tree::new();
    tree.demo("demo");
    tree.state("garbage");
    provider(&tree)
        .invoke(&call("install", entry("demo")))
        .unwrap();
    assert_eq!(
        tree.read("request.json").unwrap(),
        request_body("install", "demo")
    );
}

#[test]
fn a_request_goes_through_after_a_finished_run() {
    let tree = Tree::new();
    tree.demo("demo");
    tree.state(&state_text(
        &run_text("\"demo\"", "failed", false, false, "\"offline\""),
        "",
    ));
    provider(&tree)
        .invoke(&call("install", entry("demo")))
        .unwrap();
    assert_eq!(
        tree.read("request.json").unwrap(),
        request_body("install", "demo")
    );
}

#[test]
fn a_cancellation_is_written_for_the_run_that_is_this_entrys() {
    let tree = Tree::new();
    tree.demo("demo");
    tree.state(&busy_state("demo", true));
    provider(&tree)
        .invoke(&call("cancel", entry("demo")))
        .unwrap();
    assert_eq!(
        tree.read("cancel.json").unwrap(),
        request_body("cancel", "demo")
    );
    assert_eq!(tree.names(), ["cancel.json", "state.json"]);
}

#[test]
fn a_cancellation_is_not_written_when_there_is_nothing_to_cancel() {
    let tree = Tree::new();
    tree.demo("demo");
    tree.demo("other");
    // No state.
    provider(&tree)
        .invoke(&call("cancel", entry("demo")))
        .unwrap();
    assert_eq!(tree.names(), Vec::<String>::new());
    // Another entry's run.
    tree.state(&busy_state("other", true));
    provider(&tree)
        .invoke(&call("cancel", entry("demo")))
        .unwrap();
    // A run that cannot be cancelled.
    tree.state(&busy_state("demo", false));
    provider(&tree)
        .invoke(&call("cancel", entry("demo")))
        .unwrap();
    // A run that is over.
    tree.state(&state_text(
        &run_text("\"demo\"", "done", false, true, "null"),
        "",
    ));
    provider(&tree)
        .invoke(&call("cancel", entry("demo")))
        .unwrap();
    // A state that is not read.
    tree.state("garbage");
    provider(&tree)
        .invoke(&call("cancel", entry("demo")))
        .unwrap();
    assert_eq!(tree.names(), ["state.json"]);
}

#[test]
fn an_answer_carries_nothing_but_ok() {
    let tree = Tree::new();
    tree.demo("demo");
    for action in ["install", "plan", "cancel"] {
        let done = provider(&tree)
            .invoke(&call(action, entry("demo")))
            .unwrap();
        assert!(done.notice.is_none() && done.copy.is_none() && !done.reload_pages);
    }
}

#[test]
fn the_list_the_row_and_the_arguments_change_nothing() {
    let tree = Tree::new();
    tree.demo("demo");
    let mut call = call("install", entry("demo"));
    call.list = Some("rows".into());
    call.row = Some("../../etc".into());
    call.args.insert("entry".into(), json!("other"));
    provider(&tree).invoke(&call).unwrap();
    assert_eq!(
        tree.read("request.json").unwrap(),
        request_body("install", "demo")
    );
}

#[test]
fn an_action_that_is_not_declared_is_unknown() {
    let tree = Tree::new();
    tree.demo("demo");
    for action in ["", "Install", "remove", "uninstall", "request", "copy-id"] {
        assert_eq!(
            code(provider(&tree).invoke(&call(action, entry("demo")))),
            LiveCode::ActionUnknown,
            "{action:?}"
        );
    }
    assert!(tree.names().is_empty());
}

#[test]
fn a_with_that_is_not_exactly_the_entry_is_refused() {
    let tree = Tree::new();
    tree.demo("demo");
    let bad = [
        None,
        with(&[]),
        with(&[("Entry", "demo")]),
        with(&[("entry ", "demo")]),
        with(&[("id", "demo")]),
        with(&[("entry", "demo"), ("extra", "x")]),
        with(&[("entry", "demo"), ("package", "pkg")]),
        with(&[("other", "demo"), ("extra", "demo")]),
    ];
    for with in bad {
        for action in ["install", "plan", "cancel"] {
            assert_eq!(
                code(provider(&tree).invoke(&call(action, with.clone()))),
                LiveCode::ActionUnknown,
                "{action} {with:?}"
            );
        }
    }
    assert!(tree.names().is_empty());
}

#[test]
fn an_entry_that_is_not_an_id_is_refused() {
    let tree = Tree::new();
    tree.demo("demo");
    let long = "a".repeat(33);
    for text in [
        "",
        "Demo",
        "1demo",
        "-demo",
        "de_mo",
        "de mo",
        "demo.json",
        "../demo",
        "demo/x",
        "demo\n",
        "démo",
        "/etc/passwd",
        "demo\0",
        long.as_str(),
    ] {
        assert_eq!(
            code(provider(&tree).invoke(&call("install", entry(text)))),
            LiveCode::ActionUnknown,
            "{text:?}"
        );
    }
    assert!(tree.names().is_empty());
}

#[test]
fn an_entry_that_is_not_there_is_unavailable() {
    let tree = Tree::new();
    tree.demo("demo");
    assert_eq!(
        code(provider(&tree).invoke(&call("install", entry("other")))),
        LiveCode::Unavailable
    );
    assert!(tree.names().is_empty());
}

#[test]
fn an_entry_that_is_not_as_it_must_be_is_unavailable() {
    let tree = Tree::new();
    let path = tree.demo("demo");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
    assert_eq!(
        code(provider(&tree).invoke(&call("install", entry("demo")))),
        LiveCode::Unavailable
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    tree.entry("demo.json", r#"{"v":1,"id":"other"}"#);
    assert_eq!(
        code(provider(&tree).invoke(&call("plan", entry("demo")))),
        LiveCode::Unavailable
    );
    assert!(tree.names().is_empty());
}

#[test]
fn a_folder_that_is_not_there_or_cannot_be_used_is_unavailable() {
    let tree = Tree::new();
    tree.demo("demo");
    tree.set_mountinfo(&[]);
    assert_eq!(
        code(provider(&tree).invoke(&call("install", entry("demo")))),
        LiveCode::Unavailable
    );
    tree.set_mountinfo(std::slice::from_ref(&tree.folder));
    fs::set_permissions(&tree.folder, fs::Permissions::from_mode(0o770)).unwrap();
    assert_eq!(
        code(provider(&tree).invoke(&call("install", entry("demo")))),
        LiveCode::Unavailable
    );
}

#[test]
fn nothing_is_ever_started_or_written_but_the_two_requests() {
    let tree = Tree::new();
    tree.demo("demo");
    tree.state(&state_text("null", ""));
    tree.put(RELOAD, "");
    let mut provider = provider(&tree);
    provider.invoke(&call("install", entry("demo"))).unwrap();
    provider.invoke(&call("cancel", entry("demo"))).unwrap();
    // The state is as it was, and so is the marker: only a snapshot takes it.
    assert_eq!(
        tree.names(),
        ["reload.pending", "request.json", "state.json"]
    );
    assert_eq!(tree.read("state.json").unwrap(), state_text("null", ""));
}

#[test]
fn a_full_snapshot_fits_the_protocols_bounds() {
    let tree = Tree::new();
    for number in 0..64 {
        tree.demo(&format!("e{number:02}"));
    }
    let snapshot = snapshot(&tree);
    assert_eq!(snapshot.values.len(), 42 * 6);
    assert!(snapshot.to_result().is_ok());
}
