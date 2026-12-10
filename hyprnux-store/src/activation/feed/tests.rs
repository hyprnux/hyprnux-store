use super::*;
use crate::activation::testing::id;
use crate::headless::line::{render, Line};

fn fresh() -> (Feed, Run) {
    (Feed::new(), Run::started(id("demo")))
}

/// The lines in `text` (one per line) fed in order; the run after each.
fn feed_all(text: &[&str]) -> (Feed, Run, Vec<Run>) {
    let (mut feed, mut run) = fresh();
    let mut seen = Vec::new();
    for line in text {
        feed.line(format!("{line}\n").as_bytes(), &mut run);
        seen.push(run.clone());
    }
    (feed, run, seen)
}

#[test]
fn a_whole_install_walks_the_phases_in_order() {
    let (feed, run, seen) = feed_all(&[
        r#"{"t":"hello","protocol":"headless.1","store":"0.1.0"}"#,
        r#"{"t":"waiting_for_lock"}"#,
        r#"{"t":"password","state":"asked"}"#,
        r#"{"t":"password","state":"given"}"#,
        r#"{"t":"cancellable","value":true}"#,
        r#"{"t":"accepted","id":"abc"}"#,
        r#"{"t":"phase","phase":"syncing"}"#,
        r#"{"t":"phase","phase":"downloading"}"#,
        r#"{"t":"phase","phase":"checking"}"#,
        r#"{"t":"outcome","data":1}"#,
        r#"{"t":"confirm","hash":"00"}"#,
        r#"{"t":"cancellable","value":false}"#,
        r#"{"t":"phase","phase":"committing"}"#,
        r#"{"t":"phase","phase":"finishing"}"#,
        r#"{"t":"result","status":"done","changed":[],"pacnew":[],"hook_failures":[],"store_updated":false}"#,
    ]);
    let phases: Vec<(Phase, bool)> = seen
        .iter()
        .map(|run| (run.phase, run.cancellable))
        .collect();
    assert_eq!(
        phases,
        [
            // hello: cancellable from the start.
            (Phase::Authorizing, true),
            (Phase::Authorizing, true),
            (Phase::Authorizing, true),
            // password given: the sync begins.
            (Phase::Syncing, true),
            (Phase::Syncing, true),
            (Phase::Syncing, true),
            (Phase::Syncing, true),
            (Phase::Downloading, true),
            (Phase::Checking, true),
            (Phase::Checking, true),
            // the point of no return.
            (Phase::Checking, false),
            (Phase::Checking, false),
            (Phase::Committing, false),
            (Phase::Finishing, false),
            (Phase::Finishing, false),
        ]
    );
    assert_eq!(feed.end(), End::Done);
    assert_eq!(run.error, None);
    assert_eq!(run.entry, Some(id("demo")));
}

#[test]
fn nothing_cancels_after_the_crossing_whatever_the_stream_says_next() {
    let (_, run, _) = feed_all(&[
        r#"{"t":"hello","protocol":"headless.1","store":"0.1.0"}"#,
        r#"{"t":"confirm","hash":"00"}"#,
        r#"{"t":"cancellable","value":true}"#,
        r#"{"t":"hello","protocol":"headless.1","store":"0.1.0"}"#,
    ]);
    assert!(!run.cancellable);
}

#[test]
fn a_line_that_changes_nothing_says_so() {
    let (mut feed, mut run) = fresh();
    assert!(feed.line(br#"{"t":"hello","store":"x"}"#, &mut run));
    assert!(!feed.line(br#"{"t":"hello","store":"x"}"#, &mut run));
    assert!(!feed.line(br#"{"t":"waiting_for_lock"}"#, &mut run));
    assert!(!feed.line(br#"{"t":"password","state":"asked"}"#, &mut run));
    assert!(!feed.line(br#"{"t":"accepted","id":"x"}"#, &mut run));
    assert!(!feed.line(br#"{"t":"outcome"}"#, &mut run));
    assert!(feed.line(br#"{"t":"phase","phase":"syncing"}"#, &mut run));
    assert!(!feed.line(br#"{"t":"phase","phase":"syncing"}"#, &mut run));
}

#[test]
fn a_line_that_is_not_one_of_the_stream_is_ignored() {
    let (mut feed, mut run) = fresh();
    for line in [
        &b""[..],
        b"\n",
        b"not json\n",
        b"[1,2]\n",
        b"\"hello\"\n",
        b"{\"t\":7}\n",
        b"{\"x\":\"hello\"}\n",
        b"{\"t\":\"surprise\"}\n",
        b"{\"t\":\"phase\",\"phase\":\"dancing\"}\n",
        b"{\"t\":\"phase\"}\n",
        b"{\"t\":\"password\",\"state\":7}\n",
        b"\xff\xfe\n",
    ] {
        assert!(!feed.line(line, &mut run), "{line:?}");
    }
    assert_eq!(run, Run::started(id("demo")));
    // Nothing was read as a hello: a return now is a failure to begin.
    assert_eq!(feed.end(), End::Failed(Failure::Failed));
}

#[test]
fn the_lines_the_store_writes_itself_are_read_as_written() {
    let (mut feed, mut run) = fresh();
    let lines = [
        render(&Line::Hello { store: "0.1.0" }),
        render(&Line::Password(crate::planner::PasswordStep::Given)),
        render(&Line::Cancellable(true)),
        render(&Line::Phase(crate::helper::protocol::Phase::Downloading)),
        render(&Line::Confirm("ab")),
        render(&Line::Result {
            problems: true,
            changed: &[],
            pacnew: &[],
            hook_failures: &[],
            store_updated: false,
        }),
    ];
    for line in &lines {
        feed.line(line, &mut run);
    }
    assert_eq!(run.phase, Phase::Downloading);
    assert!(!run.cancellable);
    assert_eq!(feed.end(), End::Done);
}

#[test]
fn done_with_problems_is_done() {
    let (feed, _, _) = feed_all(&[
        r#"{"t":"hello","store":"x"}"#,
        r#"{"t":"result","status":"done_with_problems"}"#,
    ]);
    assert_eq!(feed.end(), End::Done);
}

#[test]
fn a_result_with_another_status_is_a_failure() {
    let (feed, run, _) = feed_all(&[
        r#"{"t":"hello","store":"x"}"#,
        r#"{"t":"result","status":"partly"}"#,
    ]);
    assert_eq!(feed.end(), End::Failed(Failure::Failed));
    assert!(!run.cancellable);
}

#[test]
fn a_cancelled_line_ends_cancelled() {
    let (feed, run, _) = feed_all(&[r#"{"t":"hello","store":"x"}"#, r#"{"t":"cancelled"}"#]);
    assert_eq!(feed.end(), End::Cancelled);
    assert!(!run.cancellable);
}

#[test]
fn an_install_that_returns_without_a_last_line_is_unsettled_or_failed() {
    let (feed, _, _) = feed_all(&[
        r#"{"t":"hello","store":"x"}"#,
        r#"{"t":"phase","phase":"committing"}"#,
    ]);
    assert_eq!(feed.end(), End::Failed(Failure::Unsettled));
    // Never began.
    assert_eq!(Feed::new().end(), End::Failed(Failure::Failed));
    let (feed, _, _) = feed_all(&[r#"{"t":"waiting_for_lock"}"#]);
    assert_eq!(feed.end(), End::Failed(Failure::Failed));
}

fn refused(code: &str, reason: Option<&str>) -> String {
    match reason {
        Some(reason) => {
            format!(r#"{{"t":"refused","code":"{code}","detail":{{"reason":"{reason}"}}}}"#)
        }
        None => format!(r#"{{"t":"refused","code":"{code}","detail":{{}}}}"#),
    }
}

fn ends_with(line: &str) -> End {
    let (feed, run, _) = feed_all(&[r#"{"t":"hello","store":"x"}"#, line]);
    assert!(!run.cancellable, "{line}");
    feed.end()
}

#[test]
fn each_refusal_has_the_word_the_page_shows() {
    for (code, reason, expected) in [
        ("password_dismissed", None, Failure::Denied),
        ("password_refused", None, Failure::Denied),
        ("not_admin", None, Failure::Denied),
        ("offline", None, Failure::Offline),
        ("rule", Some("updates_pending"), Failure::UpdatesPending),
        ("rule", Some("other_repo"), Failure::Refused),
        ("rule", Some("removal"), Failure::Refused),
        ("rule", None, Failure::Refused),
        ("busy", None, Failure::StoreBusy),
        ("locked", None, Failure::StoreBusy),
        ("incomplete", None, Failure::Unsettled),
        ("unsettled", None, Failure::Unsettled),
        ("failed", None, Failure::Failed),
        ("internal", None, Failure::Failed),
        ("timeout", None, Failure::Failed),
    ] {
        assert_eq!(
            ends_with(&refused(code, reason)),
            End::Failed(expected),
            "{code} {reason:?}"
        );
    }
}

#[test]
fn the_reason_counts_only_for_a_rule() {
    // The same reason on another code is no `updates-pending`.
    assert_eq!(
        failure_of(Some("failed"), Some("updates_pending")),
        Failure::Failed
    );
    assert_eq!(
        failure_of(Some("busy"), Some("updates_pending")),
        Failure::StoreBusy
    );
}

#[test]
fn every_code_of_the_store_is_classed() {
    // `failure_of` is an exhaustive `match`: this holds the table too.
    for code in Code::ALL {
        let word = code.word();
        let failure = failure_of(Some(word), None);
        let expected = match word {
            "password_dismissed" | "password_refused" | "not_admin" => Failure::Denied,
            "offline" => Failure::Offline,
            "rule" => Failure::Refused,
            "busy" | "locked" => Failure::StoreBusy,
            "incomplete" | "unsettled" => Failure::Unsettled,
            _ => Failure::Failed,
        };
        assert_eq!(failure, expected, "{word}");
    }
    assert_eq!(Code::ALL.len(), 23);
}

#[test]
fn a_code_that_is_not_one_is_a_plain_failure() {
    for code in [None, Some(""), Some("novel"), Some("OFFLINE")] {
        assert_eq!(failure_of(code, None), Failure::Failed, "{code:?}");
    }
    assert_eq!(
        ends_with(r#"{"t":"refused"}"#),
        End::Failed(Failure::Failed)
    );
    assert_eq!(
        ends_with(r#"{"t":"refused","code":7}"#),
        End::Failed(Failure::Failed)
    );
}
