use super::*;
use crate::activation::testing::id;

fn running(phase: Phase) -> Run {
    Run {
        entry: Some(id("demo")),
        phase,
        cancellable: true,
        error: None,
    }
}

#[test]
fn the_state_is_written_as_the_documented_object() {
    let mut state = State {
        seq: 17,
        run: Some(running(Phase::Downloading)),
        plans: BTreeMap::new(),
    };
    state.plans.insert(id("demo"), Plan::ready(Some(13)));
    state.plans.insert(id("other"), Plan::LOADING);
    assert_eq!(
        String::from_utf8(state.render()).unwrap(),
        concat!(
            r#"{"v":1,"seq":17,"#,
            r#""run":{"entry":"demo","phase":"downloading","busy":true,"cancellable":true,"error":null},"#,
            r#""plans":{"demo":{"state":"ready","downloadMegabytes":13},"#,
            r#""other":{"state":"loading","downloadMegabytes":null}}}"#
        )
    );
}

#[test]
fn a_state_with_no_run_says_null() {
    assert_eq!(
        String::from_utf8(State::default().render()).unwrap(),
        r#"{"v":1,"seq":0,"run":null,"plans":{}}"#
    );
}

#[test]
fn a_refused_request_is_a_failed_run_of_no_entry() {
    let state = State {
        seq: 3,
        run: Some(Run::failed(None, Failure::Failed)),
        plans: BTreeMap::new(),
    };
    assert_eq!(
        String::from_utf8(state.render()).unwrap(),
        r#"{"v":1,"seq":3,"run":{"entry":null,"phase":"failed","busy":false,"cancellable":false,"error":"failed"},"plans":{}}"#
    );
}

#[test]
fn only_a_busy_run_is_cancellable_on_the_wire() {
    for phase in Phase::ALL {
        let state = State {
            seq: 1,
            run: Some(running(phase)),
            plans: BTreeMap::new(),
        };
        let wire: serde_json::Value = serde_json::from_slice(&state.render()).unwrap();
        assert_eq!(wire["run"]["busy"], phase.busy(), "{phase:?}");
        assert_eq!(wire["run"]["cancellable"], phase.busy(), "{phase:?}");
    }
}

#[test]
fn the_phases_that_are_busy_run_from_authorizing_to_activating() {
    let busy: Vec<&str> = Phase::ALL
        .into_iter()
        .filter(|phase| phase.busy())
        .map(Phase::word)
        .collect();
    assert_eq!(
        busy,
        [
            "authorizing",
            "syncing",
            "downloading",
            "checking",
            "committing",
            "finishing",
            "activating"
        ]
    );
    for phase in [Phase::Idle, Phase::Done, Phase::Failed, Phase::Cancelled] {
        assert!(!phase.busy(), "{phase:?}");
    }
}

#[test]
fn every_word_is_one_of_a_kind_and_reads_back() {
    let phases: Vec<&str> = Phase::ALL.into_iter().map(Phase::word).collect();
    let mut sorted = phases.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), phases.len());
    for phase in Phase::ALL {
        assert_eq!(Phase::from_word(phase.word()), Some(phase));
    }
    assert_eq!(Phase::from_word("paused"), None);
    let failures: Vec<&str> = Failure::ALL.into_iter().map(Failure::word).collect();
    assert_eq!(
        failures,
        [
            "denied",
            "offline",
            "refused",
            "updates-pending",
            "store-busy",
            "unsettled",
            "activate-failed",
            "failed"
        ]
    );
    for failure in Failure::ALL {
        assert_eq!(Failure::from_word(failure.word()), Some(failure));
    }
    assert_eq!(Failure::from_word("broken"), None);
}

#[test]
fn what_is_written_reads_back() {
    let mut state = State {
        seq: 9,
        run: Some(Run::failed(Some(id("demo")), Failure::UpdatesPending)),
        plans: BTreeMap::new(),
    };
    state.plans.insert(id("demo"), Plan::ready(None));
    state.plans.insert(id("other"), Plan::FAILED);
    assert_eq!(State::parse(&state.render()), Some(state));
    // A run that was busy reads back without its cancellability: it is a
    // fact of a live process.
    let busy = State {
        seq: 1,
        run: Some(running(Phase::Syncing)),
        plans: BTreeMap::new(),
    };
    let back = State::parse(&busy.render()).unwrap();
    assert_eq!(back.run.as_ref().unwrap().phase, Phase::Syncing);
    assert!(!back.run.unwrap().cancellable);
}

#[test]
fn a_file_that_is_not_ours_is_not_a_state() {
    for text in [
        "",
        "not json",
        "[]",
        r#"{"v":2,"seq":0,"run":null,"plans":{}}"#,
        r#"{"seq":0,"run":null,"plans":{}}"#,
        r#"{"v":1,"seq":0,"run":null}"#,
        r#"{"v":1,"seq":-1,"run":null,"plans":{}}"#,
        r#"{"v":1,"seq":0,"run":{"entry":"demo","phase":"paused","error":null},"plans":{}}"#,
        r#"{"v":1,"seq":0,"run":{"entry":"Demo!","phase":"done","error":null},"plans":{}}"#,
        r#"{"v":1,"seq":0,"run":{"entry":"demo","phase":"failed","error":"broken"},"plans":{}}"#,
        r#"{"v":1,"seq":0,"run":null,"plans":{"demo":{"state":"maybe","downloadMegabytes":null}}}"#,
        r#"{"v":1,"seq":0,"run":null,"plans":{"BAD id":{"state":"ready","downloadMegabytes":1}}}"#,
    ] {
        assert_eq!(State::parse(text.as_bytes()), None, "{text}");
    }
}

#[test]
fn a_run_that_was_busy_is_settled_as_unsettled_and_nothing_else() {
    for phase in Phase::ALL {
        let mut state = State {
            seq: 1,
            run: Some(running(phase)),
            plans: BTreeMap::new(),
        };
        let before = state.clone();
        let changed = state.settle();
        assert_eq!(changed, phase.busy(), "{phase:?}");
        if phase.busy() {
            let run = state.run.unwrap();
            assert_eq!(run.phase, Phase::Failed);
            assert_eq!(run.error, Some(Failure::Unsettled));
            assert!(!run.cancellable);
            assert_eq!(run.entry, Some(id("demo")));
        } else {
            assert_eq!(state, before);
        }
    }
    let mut none = State::default();
    assert!(!none.settle());
}

#[test]
fn the_plans_follow_the_entries() {
    let mut state = State::default();
    state.plans.insert(id("gone"), Plan::ready(Some(4)));
    state.plans.insert(id("kept"), Plan::ready(Some(2)));
    let (kept, fresh) = (id("kept"), id("fresh"));
    assert!(state.align([&kept, &fresh]));
    assert_eq!(state.plans.get(&kept), Some(&Plan::ready(Some(2))));
    assert_eq!(state.plans.get(&fresh), Some(&Plan::LOADING));
    assert!(!state.plans.contains_key(&id("gone")));
    // Nothing to change the second time.
    assert!(!state.align([&kept, &fresh]));
}

#[test]
fn the_most_entries_still_fit_the_size_cap() {
    let mut state = State {
        seq: u64::MAX,
        run: Some(running(Phase::Downloading)),
        plans: BTreeMap::new(),
    };
    for number in 0..64 {
        let name = format!("entry-{number:02}-{}", "x".repeat(20));
        state.plans.insert(id(&name), Plan::ready(Some(u64::MAX)));
    }
    assert!((state.render().len() as u64) < STATE_BYTES_MAX);
}
