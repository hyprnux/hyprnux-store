use serde_json::json;

use super::*;
use crate::folder::Taken;
use crate::refusal::Refusal;
use crate::testing::{run_text, state_text};

fn id(text: &str) -> EntryId {
    text.parse().expect("a valid id")
}

fn parse(text: &str) -> Option<State> {
    State::parse(text.as_bytes())
}

const EXAMPLE: &str = r#"{"v":1,"seq":17,"run":{"entry":"demo","phase":"downloading","busy":true,"cancellable":true,"error":null},"plans":{"demo":{"state":"ready","downloadMegabytes":13}}}"#;

#[test]
fn the_documented_state_is_read() {
    let state = parse(EXAMPLE).expect("a state");
    let run = state.run.as_ref().expect("a run");
    assert_eq!(run.entry, Some(id("demo")));
    assert_eq!(run.phase, "downloading");
    assert!(run.busy() && run.cancellable());
    assert_eq!(run.error, None);
    assert_eq!(
        state.plans[&id("demo")],
        Plan {
            state: "ready",
            megabytes: Some(13)
        }
    );
    assert!(state.busy());
    assert!(state.cancellable(&id("demo")));
    assert!(!state.cancellable(&id("other")));
}

#[test]
fn a_state_with_no_run_or_a_refused_request_is_read() {
    let state = parse(&state_text("null", "")).unwrap();
    assert!(state.run.is_none() && state.plans.is_empty());
    assert!(!state.busy());
    let refused = run_text("null", "failed", false, false, "\"failed\"");
    let state = parse(&state_text(&refused, "")).unwrap();
    let run = state.run.unwrap();
    assert_eq!(run.entry, None);
    assert_eq!(run.error, Some("failed"));
}

#[test]
fn a_run_without_the_optional_keys_is_read() {
    let state = parse(
        r#"{"v":1,"seq":1,"run":{"phase":"idle","cancellable":false},"plans":{"a":{"state":"loading"}}}"#,
    )
    .unwrap();
    let run = state.run.unwrap();
    assert_eq!((run.entry, run.error), (None, None));
    assert_eq!(state.plans[&id("a")].megabytes, None);
    // No `run` at all is no run.
    assert!(parse(r#"{"v":1,"seq":1,"plans":{}}"#)
        .unwrap()
        .run
        .is_none());
}

#[test]
fn every_phase_and_every_failure_is_read_and_only_these() {
    for phase in PHASES {
        let run = run_text("\"demo\"", phase, false, true, "null");
        let state = parse(&state_text(&run, "")).unwrap_or_else(|| panic!("{phase}"));
        let run = state.run.unwrap();
        assert_eq!(run.phase, phase);
        assert_eq!(run.busy(), BUSY_PHASES.contains(&phase), "{phase}");
        // Only a busy run is cancellable, whatever the file says.
        assert_eq!(run.cancellable(), run.busy(), "{phase}");
    }
    for failure in FAILURES {
        let run = run_text(
            "\"demo\"",
            "failed",
            false,
            false,
            &format!("\"{failure}\""),
        );
        let state = parse(&state_text(&run, "")).unwrap_or_else(|| panic!("{failure}"));
        assert_eq!(state.run.unwrap().error, Some(failure));
    }
    for state in PLAN_STATES {
        let plans = format!("\"demo\":{{\"state\":\"{state}\",\"downloadMegabytes\":null}}");
        assert!(parse(&state_text("null", &plans)).is_some(), "{state}");
    }
    assert_eq!(BUSY_PHASES, PHASES[1..8]);
}

#[test]
fn a_file_that_is_not_what_the_service_wrote_is_not_read() {
    let run = |entry: &str, phase: &str, cancellable: &str, error: &str| {
        format!(
            "{{\"v\":1,\"seq\":1,\"run\":{{\"entry\":{entry},\"phase\":{phase},\"cancellable\":{cancellable},\"error\":{error}}},\"plans\":{{}}}}"
        )
    };
    let plan = |id: &str, plan: &str| {
        format!("{{\"v\":1,\"seq\":1,\"run\":null,\"plans\":{{\"{id}\":{plan}}}}}")
    };
    let bad = [
        String::new(),
        "not json".to_string(),
        "[]".to_string(),
        "null".to_string(),
        "{}".to_string(),
        // The format and the counter.
        r#"{"v":2,"seq":1,"run":null,"plans":{}}"#.to_string(),
        r#"{"v":"1","seq":1,"run":null,"plans":{}}"#.to_string(),
        r#"{"seq":1,"run":null,"plans":{}}"#.to_string(),
        r#"{"v":1,"run":null,"plans":{}}"#.to_string(),
        r#"{"v":1,"seq":"1","run":null,"plans":{}}"#.to_string(),
        r#"{"v":1,"seq":-1,"run":null,"plans":{}}"#.to_string(),
        // The plans.
        r#"{"v":1,"seq":1,"run":null}"#.to_string(),
        r#"{"v":1,"seq":1,"run":null,"plans":[]}"#.to_string(),
        r#"{"v":1,"seq":1,"run":null,"plans":null}"#.to_string(),
        plan("Demo", r#"{"state":"ready"}"#),
        plan("", r#"{"state":"ready"}"#),
        plan("demo", r#"{"state":"done"}"#),
        plan("demo", r#"{"state":"READY"}"#),
        plan("demo", "{}"),
        plan("demo", "null"),
        plan("demo", r#"{"state":"ready","downloadMegabytes":-1}"#),
        plan("demo", r#"{"state":"ready","downloadMegabytes":1.5}"#),
        plan("demo", r#"{"state":"ready","downloadMegabytes":"3"}"#),
        // The run.
        r#"{"v":1,"seq":1,"run":"demo","plans":{}}"#.to_string(),
        r#"{"v":1,"seq":1,"run":[],"plans":{}}"#.to_string(),
        run("\"demo\"", "\"unknown\"", "false", "null"),
        run("\"demo\"", "\"Done\"", "false", "null"),
        run("\"demo\"", "7", "false", "null"),
        run("\"Demo\"", "\"idle\"", "false", "null"),
        run("7", "\"idle\"", "false", "null"),
        run("\"demo\"", "\"failed\"", "false", "\"boom\""),
        run("\"demo\"", "\"failed\"", "false", "7"),
        run("\"demo\"", "\"idle\"", "\"no\"", "null"),
        run("\"demo\"", "\"idle\"", "null", "null"),
    ];
    for text in &bad {
        assert_eq!(parse(text), None, "{text}");
    }
    // The same shapes, whole, are read: the table above is not too strict.
    assert!(parse(&run("\"demo\"", "\"idle\"", "false", "null")).is_some());
    assert!(parse(&plan("demo", r#"{"state":"ready","downloadMegabytes":3}"#)).is_some());
    // No `phase` or `state` at all.
    assert_eq!(
        parse(r#"{"v":1,"seq":1,"run":{"entry":null,"cancellable":false},"plans":{}}"#),
        None
    );
}

#[test]
fn a_reading_is_what_the_folder_gave() {
    assert_eq!(Reading::of(Taken::Absent), Reading::Absent);
    for why in [
        Refusal::Link,
        Refusal::TooLarge,
        Refusal::Owner,
        Refusal::Io(5),
    ] {
        assert_eq!(Reading::of(Taken::Refused(why)), Reading::Unreadable);
    }
    assert_eq!(
        Reading::of(Taken::Bytes(b"nope".to_vec())),
        Reading::Unreadable
    );
    let read = Reading::of(Taken::Bytes(EXAMPLE.as_bytes().to_vec()));
    assert!(read.state().is_some());
    assert!(Reading::Absent.state().is_none() && Reading::Unreadable.state().is_none());
}

#[test]
fn a_snapshot_lists_at_most_what_its_keys_allow() {
    assert_eq!(KEYS_PER_ENTRY, 6);
    assert_eq!(LISTED_MAX, 42);
    const { assert!(LISTED_MAX * KEYS_PER_ENTRY <= 256) };
}

fn names(ids: &[EntryId]) -> Vec<String> {
    values(ids, &Reading::Absent).into_keys().collect()
}

#[test]
fn each_entry_has_its_six_keys() {
    assert_eq!(
        names(&[id("demo")]),
        [
            "demo.busy",
            "demo.cancellable",
            "demo.error",
            "demo.phase",
            "demo.plan.downloadMegabytes",
            "demo.plan.state"
        ]
    );
    assert_eq!(names(&[id("a"), id("b-2")]).len(), 12);
    assert!(names(&[]).is_empty());
}

#[test]
fn with_nothing_to_read_every_entry_is_idle() {
    let ids = [id("demo"), id("other")];
    for (reading, plan) in [
        (Reading::Absent, "loading"),
        (Reading::Unreadable, "failed"),
    ] {
        let values = values(&ids, &reading);
        for name in ["demo", "other"] {
            assert_eq!(values[&format!("{name}.phase")], json!("idle"));
            assert_eq!(values[&format!("{name}.busy")], json!(false));
            assert_eq!(values[&format!("{name}.cancellable")], json!(false));
            assert_eq!(values[&format!("{name}.error")], json!(null));
            assert_eq!(values[&format!("{name}.plan.state")], json!(plan));
            assert_eq!(
                values[&format!("{name}.plan.downloadMegabytes")],
                json!(null)
            );
        }
    }
}

#[test]
fn the_run_shows_on_its_own_entry_alone() {
    let ids = [id("demo"), id("other")];
    let plans = r#""demo":{"state":"ready","downloadMegabytes":13},"other":{"state":"failed","downloadMegabytes":null}"#;
    let run = run_text("\"demo\"", "downloading", true, true, "null");
    let state = parse(&state_text(&run, plans)).unwrap();
    let values = values(&ids, &Reading::State(state));
    assert_eq!(values["demo.phase"], json!("downloading"));
    assert_eq!(values["demo.busy"], json!(true));
    assert_eq!(values["demo.cancellable"], json!(true));
    assert_eq!(values["demo.error"], json!(null));
    assert_eq!(values["demo.plan.state"], json!("ready"));
    assert_eq!(values["demo.plan.downloadMegabytes"], json!(13));
    // Not its run: idle, whatever the other one is doing; its plan is its own.
    assert_eq!(values["other.phase"], json!("idle"));
    assert_eq!(values["other.busy"], json!(false));
    assert_eq!(values["other.cancellable"], json!(false));
    assert_eq!(values["other.error"], json!(null));
    assert_eq!(values["other.plan.state"], json!("failed"));
    assert_eq!(values["other.plan.downloadMegabytes"], json!(null));
}

#[test]
fn a_failed_run_shows_its_error_and_is_not_busy() {
    let run = run_text("\"demo\"", "failed", false, true, "\"updates-pending\"");
    let state = parse(&state_text(&run, "")).unwrap();
    let values = values(&[id("demo")], &Reading::State(state));
    assert_eq!(values["demo.phase"], json!("failed"));
    assert_eq!(values["demo.error"], json!("updates-pending"));
    assert_eq!(values["demo.busy"], json!(false));
    // A file that says a finished run is cancellable is not believed.
    assert_eq!(values["demo.cancellable"], json!(false));
}

#[test]
fn a_run_that_belongs_to_no_entry_shows_on_none() {
    let run = run_text("null", "failed", false, false, "\"failed\"");
    let state = parse(&state_text(&run, "")).unwrap();
    let values = values(&[id("demo")], &Reading::State(state));
    assert_eq!(values["demo.phase"], json!("idle"));
    assert_eq!(values["demo.error"], json!(null));
}

#[test]
fn an_entry_with_no_plan_yet_is_loading() {
    let state = parse(&state_text("null", "")).unwrap();
    let values = values(&[id("demo")], &Reading::State(state));
    assert_eq!(values["demo.plan.state"], json!("loading"));
    assert_eq!(values["demo.plan.downloadMegabytes"], json!(null));
}

#[test]
fn every_phase_is_shown_as_it_is_written() {
    for phase in PHASES {
        let run = run_text("\"demo\"", phase, false, false, "null");
        let state = parse(&state_text(&run, "")).unwrap();
        let values = values(&[id("demo")], &Reading::State(state));
        assert_eq!(values["demo.phase"], json!(phase));
        assert_eq!(values["demo.busy"], json!(BUSY_PHASES.contains(&phase)));
    }
}
