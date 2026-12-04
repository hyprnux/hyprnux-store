//! The recorded guarded runs, replayed through the real [`CommitGuard`].
//!
//! The recordings (`recorded.rs`) are what pacman 7.1 really wrote, chunk by
//! chunk on each stream, and what the recorder (a script that does not share
//! one line with the guard) wrote on stdin at each point. Here the guard gets
//! the same chunks in the same order and must write, byte for byte, what the
//! recorder wrote, at the same points, and end on the verdict the table below
//! gives. Nothing the guard answers is read from a fixture, and neither is a
//! verdict: a disagreement is a bug in the guard or a wrong table, never a
//! fixture to adapt.
//!
//! The invariants find prompts with the guard's own `prompt_end`; the
//! byte-for-byte comparison with the recorder's writes is the independent
//! check.

use super::prompt::prompt_end;
use super::recorded::{Event, Form, Recorded, CASES};
use super::*;
use crate::backend::pacman::argv::{KeyringUpdate, SyncInstall};
use crate::backend::pacman::index::InstallTarget;
use crate::ident::{PackageFileName, RepoPkg, TransactionId};

/// What each recorded case must come to. Built from what the twenty
/// recordings show, in the order of [`CASES`].
enum Expected {
    /// The guard runs and ends on this verdict.
    Guard(GuardVerdict),
    /// stdin was closed before pacman started: there is no guard.
    NoGuard,
}

fn refused(line: &str) -> Expected {
    Expected::Guard(GuardVerdict::Refused(GuardRefusal::Question {
        line: ShownText::new(line),
    }))
}

fn expected() -> Vec<(&'static str, Expected)> {
    let confirmed = || Expected::Guard(GuardVerdict::Confirmed);
    vec![
        // The plan equals the list: y, then stdin closed.
        ("clean", confirmed()),
        ("clean-loud", confirmed()),
        // y to the confirmed replacement (stdin stays open), then y.
        ("replace", confirmed()),
        ("replace-loud", confirmed()),
        // Any other question: n, then stdin closed.
        (
            "conflict-via",
            refused(
                ":: cronie-1.7.2-2 and fcron-3.4.0-2 are in conflict (cron). Remove fcron? [y/N]",
            ),
        ),
        (
            "conflict-direct",
            refused(":: pcp-atop-7.2.1-1 and atop-2.13.0-1 are in conflict. Remove atop? [y/N]"),
        ),
        // A menu: n, which pacman refuses and asks again; that read, and
        // the installation question after it, meet end of file.
        ("providers", refused("Enter a number (default=1):")),
        (
            "ignore",
            refused(":: tree is in IgnorePkg/IgnoreGroup. Install anyway? [Y/n]"),
        ),
        (
            "unresolvable",
            refused(":: Do you want to skip the above package for this upgrade? [y/N]"),
        ),
        // The list is not the plan (an ignored upgrade was left out).
        (
            "proceed-declined",
            Expected::Guard(GuardVerdict::Refused(GuardRefusal::PlanDiffers)),
        ),
        ("proceed-control", confirmed()),
        // Confirmed, then pacman's own questions read end of file.
        ("key-su", confirmed()),
        ("corrupted", confirmed()),
        ("keyring-u", confirmed()),
        ("keyring-u-loud", confirmed()),
        (
            "keyring-u-key",
            refused(":: Import PGP key 6D42BDD116E0068F? [Y/n]"),
        ),
        ("eof-replace", Expected::NoGuard),
        ("eof-proceed", Expected::NoGuard),
        ("eof-select", Expected::NoGuard),
        ("eof-multiselect", Expected::NoGuard),
    ]
}

#[derive(Debug, Clone, Copy)]
enum Chunking {
    /// Each chunk as the recorder read it.
    AsRecorded,
    /// One byte at a time.
    ByteByByte,
    /// Consecutive chunks of one stream, with no write on stdin between them,
    /// joined.
    Merged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stream {
    Out,
    Err,
}

/// What the recorder wrote on stdin.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Written {
    Line(Vec<u8>),
    Close,
}

/// A piece of output to feed, and what was written on stdin right after it.
#[derive(Debug, Clone)]
struct Unit {
    stream: Stream,
    bytes: Vec<u8>,
    then: Vec<Written>,
}

fn units(recorded: &Recorded, chunking: Chunking) -> Vec<Unit> {
    let mut units: Vec<Unit> = Vec::new();
    for event in &recorded.events {
        match event {
            Event::Out(bytes) | Event::Err(bytes) => {
                let stream = if matches!(event, Event::Out(_)) {
                    Stream::Out
                } else {
                    Stream::Err
                };
                let merge = matches!(chunking, Chunking::Merged)
                    && units
                        .last()
                        .is_some_and(|last| last.stream == stream && last.then.is_empty());
                if merge {
                    units.last_mut().unwrap().bytes.extend(bytes);
                } else {
                    units.push(Unit {
                        stream,
                        bytes: bytes.clone(),
                        then: Vec::new(),
                    });
                }
            }
            Event::In(bytes) => units
                .last_mut()
                .expect("a write on stdin before any output")
                .then
                .push(Written::Line(bytes.clone())),
            Event::InClose => units
                .last_mut()
                .expect("stdin closed before any output")
                .then
                .push(Written::Close),
            Event::Exit(_) => {}
        }
    }
    assert!(
        matches!(recorded.events.last(), Some(Event::Exit(_))),
        "{}: no exit last",
        recorded.case
    );
    if matches!(chunking, Chunking::ByteByByte) {
        units = units
            .into_iter()
            .flat_map(|unit| {
                let last = unit.bytes.len() - 1;
                unit.bytes
                    .iter()
                    .enumerate()
                    .map(|(at, byte)| Unit {
                        stream: unit.stream,
                        bytes: vec![*byte],
                        then: if at == last {
                            unit.then.clone()
                        } else {
                            Vec::new()
                        },
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
    }
    units
}

/// A prompt as the harness reads it (not the guard): the whole of the
/// current stderr line, ending like one.
fn prompt_on(line: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(line).into_owned();
    (prompt_end(&text) == Some(text.len())).then_some(text)
}

fn is_replace(prompt: &str) -> bool {
    prompt.starts_with(":: Replace ") && prompt.ends_with("? [Y/n] ")
}

/// Feeds `recorded` to a guard on its own plan and checks, at every step,
/// what the guard wrote against what the recorder wrote, and the invariants
/// of the guard's stdin: only a confirmed replacement leaves it open; once a
/// prompt that is neither the installation question nor a replacement was
/// seen, it is closed before the next prompt can arrive, so the
/// installation question can never receive `y`. Returns the verdict.
fn replay(recorded: &Recorded, chunking: Chunking) -> GuardVerdict {
    let case = recorded.case;
    let mut guard = CommitGuard::new(recorded.plan.clone());
    let mut line: Vec<u8> = Vec::new();
    let mut other_prompt_seen = false;
    for (at, unit) in units(recorded, chunking).iter().enumerate() {
        let here = format!("{case} ({chunking:?}), chunk {at} {:?}", unit.bytes);
        let was_closed = guard.is_closed();
        // The invariant, before the chunk: a refused prompt closed stdin.
        assert!(
            !other_prompt_seen || was_closed,
            "{here}: stdin still open after a prompt that is not Proceed or Replace"
        );
        let mut prompts = Vec::new();
        let mut written = Vec::new();
        match unit.stream {
            Stream::Out => guard.stdout(&unit.bytes),
            Stream::Err => {
                for &byte in &unit.bytes {
                    if byte == b'\n' {
                        line.clear();
                    } else {
                        line.push(byte);
                        if byte == b' ' {
                            prompts.extend(prompt_on(&line));
                        }
                    }
                }
                if let Some(answer) = guard.stderr(&unit.bytes) {
                    let prompt = prompts
                        .last()
                        .unwrap_or_else(|| panic!("{here}: an answer, and no prompt"));
                    assert!(
                        !other_prompt_seen && !was_closed,
                        "{here}: an answer after stdin was closed"
                    );
                    if answer.reply == Reply::Yes {
                        assert!(
                            prompt == PROCEED_INSTALL || is_replace(prompt),
                            "{here}: y to {prompt:?}"
                        );
                    }
                    if !answer.close {
                        assert!(is_replace(prompt), "{here}: stdin left open at {prompt:?}");
                    }
                    written.push(Written::Line(answer.reply.bytes().to_vec()));
                    if answer.close {
                        written.push(Written::Close);
                    }
                }
            }
        }
        assert_eq!(written, unit.then, "{here}: not what the recorder wrote");
        for prompt in &prompts {
            if prompt != PROCEED_INSTALL && !is_replace(prompt) {
                other_prompt_seen = true;
            }
        }
        if prompts.iter().any(|prompt| prompt == PROCEED_INSTALL) || other_prompt_seen {
            assert!(
                guard.is_closed(),
                "{here}: stdin open after {prompts:?}, which closes it"
            );
        }
    }
    guard.verdict().clone()
}

#[test]
fn the_guard_answers_every_recorded_prompt_as_recorded() {
    let table = expected();
    assert_eq!(
        table.iter().map(|(case, _)| *case).collect::<Vec<_>>(),
        CASES,
        "the table names every recorded case, in order"
    );
    for chunking in [Chunking::AsRecorded, Chunking::ByteByByte, Chunking::Merged] {
        for (case, want) in &table {
            let recorded = Recorded::load(case);
            match want {
                Expected::Guard(verdict) => {
                    assert!(!recorded.stdin_closed_at_spawn, "{case}");
                    assert_eq!(
                        &replay(&recorded, chunking),
                        verdict,
                        "{case} ({chunking:?})"
                    );
                }
                Expected::NoGuard => no_guard_case(&recorded),
            }
        }
    }
}

/// A case whose stdin was closed before pacman started: nothing was written
/// on it, and stdin was closed before the first byte of output.
fn no_guard_case(recorded: &Recorded) {
    let case = recorded.case;
    assert!(recorded.stdin_closed_at_spawn, "{case}");
    assert_eq!(recorded.events.first(), Some(&Event::InClose), "{case}");
    assert!(
        !recorded
            .events
            .iter()
            .any(|event| matches!(event, Event::In(_))),
        "{case}: something was written on a closed stdin"
    );
}

/// Over all twenty recordings, without the guard: after a prompt that is
/// neither the installation question nor a replacement, stdin is closed
/// before the next prompt, so the installation question never receives
/// `y`. The guard keeps this in `replay`, which every recorded case runs.
#[test]
fn stdin_is_closed_before_any_prompt_that_follows_a_refused_one() {
    for case in CASES {
        let recorded = Recorded::load(case);
        let mut open = true;
        let mut line: Vec<u8> = Vec::new();
        let mut refused_prompt = false;
        let mut refusal_answered = false;
        for event in &recorded.events {
            match event {
                Event::InClose => open = false,
                Event::In(bytes) => {
                    assert!(open, "{case}: a write on a closed stdin");
                    assert!(
                        bytes == b"y\n" || bytes == b"n\n",
                        "{case}: only y or n, never an empty line: {bytes:?}"
                    );
                    if refused_prompt {
                        // The one answer to the refused prompt itself: no.
                        assert!(
                            bytes == b"n\n" && !refusal_answered,
                            "{case}: {bytes:?} after a refused prompt"
                        );
                        refusal_answered = true;
                    }
                }
                Event::Err(bytes) => {
                    for &byte in bytes {
                        if byte == b'\n' {
                            line.clear();
                        } else {
                            line.push(byte);
                            let Some(prompt) = prompt_on(&line).filter(|_| byte == b' ') else {
                                continue;
                            };
                            if refused_prompt {
                                assert!(!open, "{case}: {prompt:?} met an open stdin");
                            }
                            if prompt != PROCEED_INSTALL && !is_replace(&prompt) {
                                refused_prompt = true;
                            }
                        }
                    }
                }
                Event::Out(_) | Event::Exit(_) => {}
            }
        }
    }
    // The same through the guard, on a hostile order: a menu first, then
    // the recorded list and the installation question of `clean`. The
    // menu's `n` closes stdin, and the question is never answered.
    let clean = Recorded::load("clean");
    let mut guard = CommitGuard::new(clean.plan.clone());
    assert_eq!(
        guard.stderr(b"\nEnter a number (default=1): "),
        Some(GuardAnswer {
            reply: Reply::No,
            close: true
        })
    );
    for event in &clean.events {
        match event {
            Event::Out(bytes) => guard.stdout(bytes),
            Event::Err(bytes) => assert_eq!(guard.stderr(bytes), None),
            _ => {}
        }
    }
    assert!(matches!(
        guard.verdict(),
        GuardVerdict::Refused(GuardRefusal::Question { .. })
    ));
}

/// A `Packages (N)` list that arrives after the installation question is no
/// list at all for it: refused. Built here from each recorded confirmed run
/// by moving its list chunk behind the question, not a fixture of its own.
#[test]
fn a_package_list_after_the_installation_question_is_refused() {
    for (case, want) in expected() {
        if !matches!(want, Expected::Guard(GuardVerdict::Confirmed)) {
            continue;
        }
        let recorded = Recorded::load(case);
        let mut events = recorded.events.clone();
        let list = events
            .iter()
            .position(|event| matches!(event, Event::Out(bytes) if bytes.starts_with(b"\nPackage")))
            .unwrap_or_else(|| panic!("{case}: no list chunk"));
        let Event::Out(list_bytes) = events.remove(list) else {
            unreachable!()
        };
        let asked = events
            .iter()
            .position(
                |event| matches!(event, Event::Err(bytes) if bytes == PROCEED_INSTALL.as_bytes()),
            )
            .unwrap();
        events.insert(asked + 1, Event::Out(list_bytes));

        let mut guard = CommitGuard::new(recorded.plan.clone());
        let mut answers = Vec::new();
        for event in &events {
            match event {
                Event::Out(bytes) => guard.stdout(bytes),
                Event::Err(bytes) => answers.extend(guard.stderr(bytes)),
                _ => {}
            }
        }
        let no = GuardAnswer {
            reply: Reply::No,
            close: true,
        };
        // A confirmed replacement is answered first, then the question.
        let yes_to_replace = GuardAnswer {
            reply: Reply::Yes,
            close: false,
        };
        let replacing = recorded.plan_replacements > 0;
        let want_answers = if replacing {
            vec![yes_to_replace, no]
        } else {
            vec![no]
        };
        assert_eq!(answers, want_answers, "{case}");
        assert_eq!(
            guard.verdict(),
            &GuardVerdict::Refused(GuardRefusal::PlanDiffers),
            "{case}"
        );
    }
}

/// The argv each case ran is the builders' own, and the environment is the
/// helper's: `LC_ALL=C` and `PATH=/usr/bin`, nothing else.
#[test]
fn the_guarded_commands_are_the_builders_own() {
    let id: TransactionId = "00112233445566778899aabbccddeeff".parse().unwrap();
    let keyring: PackageFileName = "archlinux-keyring-20260909-1-any.pkg.tar.zst"
        .parse()
        .unwrap();
    for case in CASES {
        let recorded = Recorded::load(case);
        let targets = recorded
            .targets
            .iter()
            .map(|target| InstallTarget::pinned_for_test(target.parse::<RepoPkg>().unwrap()))
            .collect::<Vec<_>>();
        let built = match recorded.form {
            Form::Commit | Form::Sysupgrade => SyncInstall::new(targets).commit_step(),
            Form::Keyring => KeyringUpdate::new(&id).install_step(&keyring),
        };
        let built: Vec<String> = built
            .as_slice()
            .iter()
            .map(|part| part.to_str().unwrap().to_string())
            .collect();
        assert_eq!(recorded.argv, built, "{case}");
        assert_eq!(
            recorded.env,
            [("LC_ALL", "C"), ("PATH", "/usr/bin")]
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .into(),
            "{case}"
        );
        assert_eq!(
            recorded.form == Form::Sysupgrade,
            recorded.targets.is_empty() && recorded.form != Form::Keyring,
            "{case}"
        );
    }
}

/// The plan each guard was given is the one the print-mode run of the same
/// case printed (a case with no print run, the keyring `-U`, names its one
/// file); `unresolvable` printed nothing but a refusal, so its plan is empty.
#[test]
fn the_guarded_plans_are_the_printed_plans() {
    for case in CASES {
        let recorded = Recorded::load(case);
        if recorded.form == Form::Keyring {
            continue;
        }
        let (stdout, stderr, status) = recorded.print();
        let printed = parse_print_plan(&stdout, &stderr, Exit::Code(status));
        match printed {
            Ok(plan) => assert_eq!(
                plan.packages()
                    .iter()
                    .map(|package| format!("{} {}", package.package, package.version))
                    .collect::<Vec<_>>(),
                recorded.plan_installs,
                "{case}"
            ),
            Err(_) => {
                assert_eq!(case, "unresolvable");
                assert!(recorded.plan_installs.is_empty(), "{case}");
            }
        }
    }
}

/// The guard's final verdict over a recorded run: the replay's, or
/// [`GuardVerdict::NotAsked`] for a run whose stdin was closed at spawn (the
/// guard never answered).
fn verdict_of(case: &str) -> GuardVerdict {
    let recorded = Recorded::load(case);
    match expected().into_iter().find(|(known, _)| *known == case) {
        Some((_, Expected::Guard(_))) => replay(&recorded, Chunking::AsRecorded),
        Some((_, Expected::NoGuard)) => GuardVerdict::NotAsked,
        None => panic!("{case} is not in the table"),
    }
}

fn report_of(case: &str) -> CommitReport {
    let recorded = Recorded::load(case);
    parse_commit(
        &recorded.stdout(),
        &recorded.stderr(),
        Exit::Code(recorded.exit()),
    )
}

/// What a recorded run comes to, guard and transcript together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CameTo {
    Committed,
    NothingToDo,
    /// Refused by the guard; `stopped` when pacman also exited non-zero.
    Refused {
        stopped: bool,
    },
    Aborted,
}

/// Written from what the twenty recordings show, in the order of [`CASES`].
fn came_to() -> Vec<(&'static str, CameTo)> {
    use CameTo::*;
    let refused = |stopped| Refused { stopped };
    vec![
        ("clean", Committed),
        ("clean-loud", Committed),
        ("replace", Committed),
        ("replace-loud", Committed),
        ("conflict-via", refused(true)),
        ("conflict-direct", refused(true)),
        ("providers", refused(true)),
        // The guard's no, then "there is nothing to do" and exit 0.
        ("ignore", refused(false)),
        ("unresolvable", refused(true)),
        ("proceed-declined", refused(true)),
        ("proceed-control", Committed),
        // Confirmed, then a question after the yes read end of file.
        ("key-su", Aborted),
        ("corrupted", Aborted),
        ("keyring-u", Committed),
        ("keyring-u-loud", Committed),
        ("keyring-u-key", refused(true)),
        // No guard: the replacement read end of file, then nothing to do,
        // exit 0.
        ("eof-replace", NothingToDo),
        ("eof-proceed", Aborted),
        ("eof-select", Aborted),
        ("eof-multiselect", Aborted),
    ]
}

#[test]
fn every_recorded_run_comes_to_its_outcome() {
    let table = came_to();
    assert_eq!(
        table.iter().map(|(case, _)| *case).collect::<Vec<_>>(),
        CASES,
        "the table names every recorded case, in order"
    );
    for (case, want) in table {
        let verdict = verdict_of(case);
        let report = report_of(case);
        let outcome = commit_outcome(&verdict, report.clone());
        let got = match (&outcome, &verdict, &report) {
            (
                CommitOutcome::Committed {
                    chosen,
                    output_problem,
                    ..
                },
                GuardVerdict::Confirmed,
                CommitReport::Done {
                    chosen: read,
                    ending: Ending::Proceeded,
                    ..
                },
            ) => {
                assert_eq!(chosen, read, "{case}");
                assert_eq!(output_problem, &None, "{case}");
                CameTo::Committed
            }
            (CommitOutcome::NothingToDo, GuardVerdict::NotAsked, _) => CameTo::NothingToDo,
            (CommitOutcome::Refused { guard, pacman }, GuardVerdict::Refused(why), _) => {
                assert_eq!(guard, why, "{case}");
                let stopped = match &report {
                    CommitReport::Aborted(refusal) => Some(refusal),
                    CommitReport::Done { .. } => None,
                };
                assert_eq!(pacman.as_ref(), stopped, "{case}");
                CameTo::Refused {
                    stopped: pacman.is_some(),
                }
            }
            (CommitOutcome::Aborted(refusal), _, CommitReport::Aborted(read)) => {
                assert_eq!(refusal, read, "{case}");
                CameTo::Aborted
            }
            other => panic!("{case}: {other:?}"),
        };
        assert_eq!(got, want, "{case}");
        assert_eq!(outcome.claims_change(), want == CameTo::Committed, "{case}");
    }
}

/// Over the twenty recordings: no run the guard refused, and no run whose
/// output says "there is nothing to do", claims a change, whatever its exit
/// code. A change needs the guard's yes, pacman's confirmation line (the
/// installation question on stderr, then the `y` it read) and exit 0; and
/// a refusal wins over the exit code, so the same reports read against any
/// refusal come to that refusal, except a confirmation line, which
/// contradicts it and leaves the run unproven. A refusal never claims a
/// change nor nothing to do.
#[test]
fn no_refusal_and_no_nothing_to_do_claims_a_change() {
    let refusals = [
        GuardRefusal::PlanDiffers,
        GuardRefusal::Question {
            line: ShownText::new(":: Something? [Y/n]"),
        },
        GuardRefusal::Unanswered {
            line: ShownText::new(":: Something? [Y/n]"),
        },
        GuardRefusal::LongLine,
        GuardRefusal::Stalled {
            line: ShownText::new("waiting for"),
        },
    ];
    let confirmation = format!("{PROCEED_INSTALL}y\n");
    for case in CASES {
        let recorded = Recorded::load(case);
        let verdict = verdict_of(case);
        let report = report_of(case);
        let outcome = commit_outcome(&verdict, report.clone());
        let stdout = String::from_utf8_lossy(&recorded.stdout()).into_owned();
        let stderr = String::from_utf8_lossy(&recorded.stderr()).into_owned();
        let nothing_to_do = stdout
            .lines()
            .any(|line| line.trim() == "there is nothing to do");
        if let GuardVerdict::Refused(why) = &verdict {
            assert!(
                matches!(&outcome, CommitOutcome::Refused { guard, .. } if guard == why),
                "{case}: {outcome:?}"
            );
        }
        if nothing_to_do {
            assert!(!outcome.claims_change(), "{case}: {outcome:?}");
        }
        assert_eq!(
            outcome.claims_change(),
            verdict == GuardVerdict::Confirmed
                && recorded.exit() == 0
                && !nothing_to_do
                && stderr.contains(&confirmation),
            "{case}: {outcome:?}"
        );
        for why in &refusals {
            let refused = commit_outcome(&GuardVerdict::Refused(why.clone()), report.clone());
            assert!(
                !refused.claims_change() && refused != CommitOutcome::NothingToDo,
                "{case}: {refused:?}"
            );
            let want = match &report {
                CommitReport::Done {
                    chosen,
                    output_problem,
                    ending: Ending::Proceeded,
                    ..
                } => CommitOutcome::Unproven {
                    chosen: chosen.clone(),
                    output_problem: output_problem.clone(),
                    guard: Some(why.clone()),
                },
                CommitReport::Done { .. } => CommitOutcome::Refused {
                    guard: why.clone(),
                    pacman: None,
                },
                CommitReport::Aborted(refusal) => CommitOutcome::Refused {
                    guard: why.clone(),
                    pacman: Some(refusal.clone()),
                },
            };
            assert_eq!(refused, want, "{case}");
        }
        // Without the guard's yes, no transcript is a change.
        assert!(
            !commit_outcome(&GuardVerdict::NotAsked, report).claims_change(),
            "{case}"
        );
    }
}
