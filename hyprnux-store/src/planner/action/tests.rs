//! The transition table, row by row, against every pair of state and input.

use super::*;
use crate::backend::sim::fixtures::{entry, multi_step_plan, pacman_like, two_step_plan};
use crate::backend::sim::{SimBackend, SimCapabilities};
use crate::backend::traits::{Backend, Installer, Updater};
use crate::backend::transaction::Privilege;
use crate::backend::types::CancelToken;
use crate::planner::{confirm, spawn_execute, PasswordStep, Progress, SimRunner};
use std::sync::Arc;

use ActionState as S;

/// A queued action's id, and others that differ.
fn id(n: u8) -> ActionId {
    format!("{n:032x}").parse().unwrap()
}

/// A plan with a root step (`multi_step_plan` is a pacman sim's).
fn root_plan() -> Transaction {
    multi_step_plan(&pacman_like(SimCapabilities::ALL))
}

/// A plan whose only step runs as the user: a Flatpak sim's install.
fn user_plan() -> Transaction {
    let sim = SimBackend::new(SourceId::Flatpak, SimCapabilities::ALL).with_catalog(vec![entry(
        SourceId::Flatpak,
        "vlc",
        "3.0.21",
    )]);
    sim.plan_install(&["vlc".parse().unwrap()], &CancelToken::new())
        .unwrap()
}

const KINDS: [StoreErrorKind; 10] = [
    StoreErrorKind::Backend,
    StoreErrorKind::NotOffered,
    StoreErrorKind::StalePlan,
    StoreErrorKind::Refused,
    StoreErrorKind::Cancelled,
    StoreErrorKind::PasswordDismissed,
    StoreErrorKind::PlanChanged,
    StoreErrorKind::JobLost,
    StoreErrorKind::Thread,
    StoreErrorKind::NotRecorded,
];

/// Every kind of input, each with every payload.
fn inputs() -> Vec<Input> {
    let mut inputs = vec![
        Input::Start,
        Input::Cancel,
        Input::Executing,
        Input::PasswordAsked,
        Input::PasswordGiven,
        Input::PasswordDismissed,
        Input::Cancellable(true),
        Input::Cancellable(false),
        Input::KeyringInstall,
        Input::PlanChanged(Box::new(user_plan())),
        Input::StepEnded,
        Input::Done { problems: false },
        Input::Done { problems: true },
        Input::Lost,
    ];
    inputs.extend(KINDS.map(Input::Failed));
    inputs
}

/// Every state, each with every payload.
fn states() -> Vec<ActionState> {
    let mut states = vec![
        S::Queued,
        S::Planning,
        S::WaitingForPassword,
        S::Running { critical: false },
        S::Running { critical: true },
        S::Cancelling,
        S::Done { problems: false },
        S::Done { problems: true },
        S::Failed(Failure::PlanChanged(user_plan())),
        S::Failed(Failure::Lost {
            changed: Changed::Unknown,
        }),
        S::Failed(Failure::Unsettled),
    ];
    states.extend(KINDS.map(|kind| S::Failed(Failure::Store(kind))));
    states.extend(
        [Changed::Nothing, Changed::Partial, Changed::Unknown]
            .map(|changed| S::Cancelled { changed }),
    );
    states
}

/// One row of the table, for one value of the marks that matter.
#[derive(Debug)]
struct Row {
    from: ActionState,
    ever_critical: bool,
    input: Input,
    to: ActionState,
    after: Marks,
}

/// A row that leaves the marks as they are.
fn row(from: ActionState, ever_critical: bool, input: Input, to: ActionState) -> Row {
    Row {
        from,
        ever_critical,
        input,
        to,
        after: Marks {
            ever_critical,
            ..Marks::default()
        },
    }
}

/// A row that holds whatever the marks are: written for each.
fn any_marks(from: ActionState, input: Input, to: ActionState) -> [Row; 2] {
    [false, true].map(|ever| row(from.clone(), ever, input.clone(), to.clone()))
}

/// The table of the module's documentation, written out independently of
/// the match that implements it.
fn table() -> Vec<Row> {
    let running = |critical| S::Running { critical };
    let cancelled = |ever| S::Cancelled {
        changed: if ever {
            Changed::Partial
        } else {
            Changed::Nothing
        },
    };
    let lost = |ever| {
        S::Failed(Failure::Lost {
            changed: if ever {
                Changed::Unknown
            } else {
                Changed::Nothing
            },
        })
    };
    // A row whose marks end with the point of no return crossed.
    // A cancel refused then is also pending, until the step releases.
    let crossing = |from, ever, input, to, cancel_refused| Row {
        after: Marks {
            ever_critical: true,
            cancel_refused,
            cancel_pending: cancel_refused,
            not_recorded: false,
            download_only: false,
            keyring_only: false,
        },
        ..row(from, ever, input, to)
    };
    let moved = user_plan();
    let mut rows = Vec::new();

    rows.extend(any_marks(S::Queued, Input::Start, S::Planning));
    let nothing = S::Cancelled {
        changed: Changed::Nothing,
    };
    rows.extend(any_marks(S::Queued, Input::Cancel, nothing));

    rows.extend(any_marks(
        S::Planning,
        Input::PasswordAsked,
        S::WaitingForPassword,
    ));
    rows.extend(any_marks(S::Planning, Input::Executing, running(false)));
    rows.extend(any_marks(
        S::Planning,
        Input::PlanChanged(Box::new(moved.clone())),
        S::Failed(Failure::PlanChanged(moved)),
    ));
    rows.extend(any_marks(S::Planning, Input::Cancel, S::Cancelling));

    rows.extend(any_marks(
        S::WaitingForPassword,
        Input::PasswordGiven,
        running(false),
    ));
    for ever in [false, true] {
        let dismissed = Input::PasswordDismissed;
        rows.push(row(S::WaitingForPassword, ever, dismissed, cancelled(ever)));
    }
    rows.extend(any_marks(
        S::WaitingForPassword,
        Input::Cancel,
        S::Cancelling,
    ));

    for ever in [false, true] {
        let cross = Input::Cancellable(false);
        rows.push(crossing(running(false), ever, cross, running(true), false));
        // The keyring's install is a crossing too; it is the only one
        // when nothing crossed before it.
        let keyring = crossing(
            running(false),
            ever,
            Input::KeyringInstall,
            running(true),
            false,
        );
        rows.push(Row {
            after: Marks {
                keyring_only: !ever,
                ..keyring.after
            },
            ..keyring
        });
    }
    rows.extend(any_marks(
        running(true),
        Input::Cancellable(true),
        running(false),
    ));
    // A later step's password, whether or not an earlier step's point of
    // no return was released.
    for from in [running(false), running(true)] {
        rows.extend(any_marks(from, Input::PasswordAsked, S::WaitingForPassword));
    }
    rows.extend(any_marks(running(false), Input::Cancel, S::Cancelling));
    // A report that repeats the state changes nothing.
    rows.extend(any_marks(
        running(true),
        Input::Cancellable(false),
        running(true),
    ));
    rows.extend(any_marks(
        running(true),
        Input::KeyringInstall,
        running(true),
    ));
    rows.extend(any_marks(
        running(false),
        Input::Cancellable(true),
        running(false),
    ));
    for from in [running(false), running(true)] {
        rows.extend(any_marks(from.clone(), Input::Executing, from.clone()));
        rows.extend(any_marks(from.clone(), Input::StepEnded, from));
    }
    // A plan that changed while nothing was applied (no crossing yet) is
    // the plan to review again; past a crossing it is refused (the rows
    // that are not here), unless the crossing guards a download only (the
    // tests below).
    let moved = user_plan();
    rows.push(row(
        running(false),
        false,
        Input::PlanChanged(Box::new(moved.clone())),
        S::Failed(Failure::PlanChanged(moved)),
    ));
    // Too late to cancel: it stays critical, and says so.
    rows.push(crossing(
        running(true),
        true,
        Input::Cancel,
        running(true),
        true,
    ));
    for problems in [false, true] {
        for from in [running(false), running(true), S::Cancelling] {
            let done = Input::Done { problems };
            rows.extend(any_marks(from, done, S::Done { problems }));
        }
    }
    for kind in KINDS {
        let failed = S::Failed(Failure::Store(kind));
        // Cancelled is a choice, not a failure, once Cancel was asked or
        // kept; it is the one end of a step that is not in this loop.
        if kind != StoreErrorKind::Cancelled {
            for from in [S::Planning, S::WaitingForPassword] {
                rows.extend(any_marks(from, Input::Failed(kind), failed.clone()));
            }
        }
        if kind != StoreErrorKind::Cancelled && kind != StoreErrorKind::NotRecorded {
            for from in [running(false), running(true), S::Cancelling] {
                rows.extend(any_marks(from, Input::Failed(kind), failed.clone()));
            }
        }
    }
    // A step stopped before its point of no return, which the journal
    // could not record: Cancelled with what earlier steps changed, and
    // marked so.
    for (from, ever) in [
        (running(false), false),
        (running(false), true),
        (running(true), true),
        (S::Cancelling, false),
        (S::Cancelling, true),
    ] {
        let unrecorded = Input::Failed(StoreErrorKind::NotRecorded);
        rows.push(Row {
            after: Marks {
                ever_critical: ever,
                not_recorded: true,
                ..Marks::default()
            },
            ..row(from, ever, unrecorded, cancelled(ever))
        });
    }
    // A step that stops for the cancel that was asked, or kept while it was
    // critical, is Cancelled with what it changed.
    let stopped = Input::Failed(StoreErrorKind::Cancelled);
    for from in [S::Planning, S::WaitingForPassword] {
        rows.extend(any_marks(
            from,
            stopped.clone(),
            S::Failed(Failure::Store(StoreErrorKind::Cancelled)),
        ));
    }
    for ever in [false, true] {
        rows.push(row(running(false), ever, stopped.clone(), cancelled(ever)));
    }
    rows.push(row(running(true), true, stopped, cancelled(true)));

    // Reports already on their way when Cancel was asked.
    for late in [
        Input::Executing,
        Input::PasswordAsked,
        Input::PasswordGiven,
        Input::Cancellable(true),
        Input::StepEnded,
    ] {
        rows.extend(any_marks(S::Cancelling, late, S::Cancelling));
    }
    // Cancel arrived as the runner crossed its point of no return.
    for ever in [false, true] {
        let dismissed = Input::PasswordDismissed;
        rows.push(row(S::Cancelling, ever, dismissed, cancelled(ever)));
        let cross = Input::Cancellable(false);
        rows.push(crossing(S::Cancelling, ever, cross, running(true), true));
        let keyring = crossing(
            S::Cancelling,
            ever,
            Input::KeyringInstall,
            running(true),
            true,
        );
        rows.push(Row {
            after: Marks {
                keyring_only: !ever,
                ..keyring.after
            },
            ..keyring
        });
        let stopped = Input::Failed(StoreErrorKind::Cancelled);
        rows.push(row(S::Cancelling, ever, stopped, cancelled(ever)));
    }

    for ever in [false, true] {
        for from in [
            S::Queued,
            S::Planning,
            S::WaitingForPassword,
            running(false),
            running(true),
            S::Cancelling,
        ] {
            rows.push(row(from, ever, Input::Lost, lost(ever)));
        }
    }
    rows
}

/// A state and marks that can happen: a critical step is one that was
/// crossed.
fn possible(state: &ActionState, ever_critical: bool) -> bool {
    ever_critical || *state != S::Running { critical: true }
}

fn marks(ever_critical: bool) -> Marks {
    Marks {
        ever_critical,
        ..Marks::default()
    }
}

#[test]
fn every_listed_transition_is_taken_with_the_marks_it_leaves() {
    let rows = table();
    assert!(rows.len() > 100, "the table is written out: {}", rows.len());
    for row in &rows {
        if !possible(&row.from, row.ever_critical) {
            continue;
        }
        assert_eq!(
            row.from.next(marks(row.ever_critical), &row.input),
            Ok((row.to.clone(), row.after)),
            "{row:?}"
        );
    }
}

/// Each pair of state and input is in the table once, or refused.
#[test]
fn every_transition_outside_the_table_is_refused() {
    let rows = table();
    let mut refused = 0;
    for state in states() {
        for ever_critical in [false, true] {
            if !possible(&state, ever_critical) {
                continue;
            }
            for input in inputs() {
                let listed = rows
                    .iter()
                    .filter(|row| {
                        row.from == state
                            && row.ever_critical == ever_critical
                            && row.input == input
                    })
                    .count();
                assert!(listed <= 1, "{state:?} {input:?} is listed twice");
                if listed == 0 {
                    refused += 1;
                    assert_eq!(
                        state.next(marks(ever_critical), &input),
                        Err(Refused),
                        "{state:?} {input:?} (ever critical: {ever_critical})"
                    );
                }
            }
        }
    }
    // The sweep is not vacuous: most pairs are not in the table.
    assert!(refused > 500, "{refused}");
}

#[test]
fn a_final_state_takes_nothing() {
    for state in states().into_iter().filter(ActionState::is_final) {
        for ever_critical in [false, true] {
            for input in inputs() {
                assert_eq!(
                    state.next(marks(ever_critical), &input),
                    Err(Refused),
                    "{state:?} {input:?}"
                );
            }
        }
    }
    let live: Vec<_> = states().into_iter().filter(|s| !s.is_final()).collect();
    assert_eq!(live.len(), 6);
}

#[test]
fn next_changes_nothing_it_is_given() {
    let before = S::Running { critical: false };
    let given = marks(false);
    let _ = before.next(given, &Input::Cancellable(false));
    assert_eq!(before, S::Running { critical: false });
    assert_eq!(given, marks(false));
}

#[test]
fn a_stop_says_nothing_changed_only_before_a_point_of_no_return() {
    // Dismissed at the first password: nothing was modified.
    let mut first = Action::new(id(1), Intent::Install(vec![]), root_plan());
    for input in [Input::Start, Input::PasswordAsked, Input::PasswordDismissed] {
        first.apply(&input).unwrap();
    }
    assert_eq!(
        first.state(),
        &S::Cancelled {
            changed: Changed::Nothing
        }
    );

    // Dismissed at the second step's password, after the first committed:
    // part of it is applied, and so it is said.
    let mut second = Action::new(id(2), Intent::Install(vec![]), root_plan());
    for input in [
        Input::Start,
        Input::PasswordAsked,
        Input::PasswordGiven,
        Input::Cancellable(false),
        Input::Cancellable(true),
        Input::PasswordAsked,
        Input::PasswordDismissed,
    ] {
        second.apply(&input).unwrap();
    }
    assert_eq!(
        second.state(),
        &S::Cancelled {
            changed: Changed::Partial
        }
    );
    assert!(second.marks().ever_critical);
}

#[test]
fn a_cancel_that_wins_the_race_with_a_commit_is_refused_and_it_finishes() {
    let mut action = Action::new(id(1), Intent::Install(vec![]), root_plan());
    for input in [
        Input::Start,
        Input::Executing,
        Input::Cancel,
        Input::Cancellable(false),
    ] {
        action.apply(&input).unwrap();
    }
    assert_eq!(action.state(), &S::Running { critical: true });
    assert_eq!(
        action.marks(),
        Marks {
            ever_critical: true,
            cancel_refused: true,
            cancel_pending: true,
            not_recorded: false,
            download_only: false,
            keyring_only: false,
        }
    );
    action.apply(&Input::Done { problems: true }).unwrap();
    assert_eq!(action.state(), &S::Done { problems: true });
}

#[test]
fn a_refused_input_leaves_the_action_as_it_was() {
    let mut action = Action::new(
        id(1),
        Intent::Remove(vec![], RemoveMode::WithOrphans),
        user_plan(),
    );
    assert_eq!(action.state(), &S::Queued);
    assert_eq!(action.apply(&Input::Executing), Err(Refused));
    assert_eq!(action.state(), &S::Queued);
    assert_eq!(action.marks(), Marks::default());
    action.apply(&Input::Start).unwrap();
    assert_eq!(action.state(), &S::Planning);
}

#[test]
fn a_lost_worker_is_unknown_only_after_a_point_of_no_return() {
    let mut early = Action::new(id(1), Intent::Install(vec![]), user_plan());
    for input in [Input::Start, Input::Executing, Input::Lost] {
        early.apply(&input).unwrap();
    }
    assert_eq!(
        early.state(),
        &S::Failed(Failure::Lost {
            changed: Changed::Nothing
        })
    );
    let mut late = Action::new(id(2), Intent::Install(vec![]), user_plan());
    for input in [
        Input::Start,
        Input::Executing,
        Input::Cancellable(false),
        Input::Lost,
    ] {
        late.apply(&input).unwrap();
    }
    assert_eq!(
        late.state(),
        &S::Failed(Failure::Lost {
            changed: Changed::Unknown
        })
    );
}

#[test]
fn an_action_is_queued_in_its_plans_lane_with_what_was_asked() {
    let root = root_plan();
    let action = Action::new(id(7), Intent::Update(UpdateScope::All), root.clone());
    assert_eq!(action.id(), &id(7));
    assert_eq!(action.lane(), Lane::Root);
    assert_eq!(action.intent(), &Intent::Update(UpdateScope::All));
    assert_eq!(action.reviewed(), Some(&root));
    assert_eq!(action.state(), &S::Queued);
    assert_eq!(action.marks(), Marks::default());
}

#[test]
fn an_aur_action_is_queued_on_the_root_lane_with_no_plan() {
    let action = Action::aur(id(8), Intent::Install(vec![]));
    assert_eq!(action.lane(), Lane::Root);
    assert_eq!(action.intent(), &Intent::Install(vec![]));
    assert_eq!(action.reviewed(), None);
    assert_eq!(action.state(), &S::Queued);
}

#[test]
fn a_plan_with_a_root_step_is_in_the_root_lane_whatever_its_source() {
    assert_eq!(Lane::of(&root_plan()), Lane::Root);
    assert_eq!(Lane::of(&user_plan()), Lane::User(SourceId::Flatpak));
    // A plan with no step has nothing to run as root.
    let empty = SimBackend::new(SourceId::Flatpak, SimCapabilities::ALL);
    let nothing = empty
        .plan_update(&UpdateScope::All, &CancelToken::new())
        .unwrap();
    assert!(nothing.is_empty());
    assert_eq!(Lane::of(&nothing), Lane::User(SourceId::Flatpak));
    // Lanes sort, so the engine can key a map by them.
    assert!(Lane::Root < Lane::User(SourceId::Pacman));
}

#[test]
fn every_store_error_has_its_word() {
    let sim = SimBackend::new(SourceId::Pacman, SimCapabilities::NONE);
    let not_offered = (&sim as &dyn Backend).require_installer().err().unwrap();
    let cases = [
        (
            StoreError::Backend(crate::backend::types::BackendError::Refused("x".into())),
            StoreErrorKind::Backend,
        ),
        (
            StoreError::NotOffered(not_offered),
            StoreErrorKind::NotOffered,
        ),
        (StoreError::StalePlan, StoreErrorKind::StalePlan),
        (StoreError::Refused("x".into()), StoreErrorKind::Refused),
        (StoreError::Cancelled, StoreErrorKind::Cancelled),
        (
            StoreError::PasswordDismissed,
            StoreErrorKind::PasswordDismissed,
        ),
        (
            StoreError::PlanChanged(Box::new(user_plan())),
            StoreErrorKind::PlanChanged,
        ),
        (StoreError::JobLost, StoreErrorKind::JobLost),
        (
            StoreError::Thread(std::io::Error::other("x")),
            StoreErrorKind::Thread,
        ),
        (StoreError::NotRecorded, StoreErrorKind::NotRecorded),
    ];
    assert_eq!(cases.len(), KINDS.len());
    for (error, kind) in &cases {
        assert_eq!(StoreErrorKind::from(error), *kind);
    }
}

/// Whether the report changes where an action is, as the engine reads it.
/// `Step` is the start of a step: a user step is an `Executing`; a root
/// step says nothing yet, and the password reports that follow it (the sim
/// runner makes them, asked and given at once) are the inputs.
fn inputs_of(plan: &Transaction, progress: &[Progress]) -> Vec<Input> {
    let mut inputs = vec![Input::Start];
    for report in progress {
        match report {
            Progress::Step { done, .. } => {
                if plan.steps()[*done].privilege() == Privilege::User {
                    inputs.push(Input::Executing);
                }
            }
            Progress::Password(PasswordStep::Asked) => inputs.push(Input::PasswordAsked),
            Progress::Password(PasswordStep::Given) => inputs.push(Input::PasswordGiven),
            Progress::Cancellable(can) => inputs.push(Input::Cancellable(*can)),
            Progress::KeyringInstall => inputs.push(Input::KeyringInstall),
            Progress::Phase(_)
            | Progress::Bytes { .. }
            | Progress::Line(_)
            | Progress::OutputTruncated
            | Progress::WaitingForLock
            | Progress::KeyringOffer { .. }
            | Progress::Accepted(_)
            | Progress::Aur(_)
            | Progress::Local(_)
            | Progress::Helper(_) => {}
        }
    }
    inputs
}

/// The reports the sim runner really emits for `plan`, as inputs, ending
/// with the result. A pacman with a keyring release is added by hand: the
/// sim runner never releases a point of no return.
fn sequences() -> Vec<(&'static str, Vec<Input>)> {
    let run = |privilege| {
        let sim = Arc::new(pacman_like(SimCapabilities::ALL));
        let plan = two_step_plan(&sim, privilege);
        let confirmed = confirm(plan.clone(), sim.as_ref()).unwrap();
        let (progress, result) = spawn_execute(confirmed, SimRunner(Arc::clone(&sim)))
            .unwrap()
            .wait();
        result.unwrap();
        let mut inputs = inputs_of(&plan, &progress);
        inputs.push(Input::Done { problems: false });
        inputs
    };
    vec![
        ("two user steps", run(Privilege::User)),
        ("two root steps", run(Privilege::Root)),
        (
            // What pacman's runner reports with the keyring pre-step: its
            // `-U` is a point of no return that is released, the commit
            // one that is not.
            "root step with the keyring release",
            vec![
                Input::Start,
                Input::PasswordAsked,
                Input::PasswordGiven,
                Input::KeyringInstall,
                Input::Cancellable(false),
                Input::Cancellable(true),
                Input::Cancellable(false),
                Input::Done { problems: true },
            ],
        ),
    ]
}

#[test]
fn what_the_sim_runner_reports_is_taken_from_start_to_done() {
    for (what, inputs) in sequences() {
        let mut action = Action::new(id(1), Intent::Update(UpdateScope::All), user_plan());
        for input in &inputs {
            assert_eq!(action.apply(input), Ok(()), "{what}: {input:?}");
        }
        assert!(
            matches!(action.state(), S::Done { .. }),
            "{what}: {:?}",
            action.state()
        );
        // Each sequence crosses a point of no return and says so.
        assert!(action.marks().ever_critical, "{what}");
    }
}

/// Cancel at every position of every sequence, with what the runner does
/// next: before its first point of no return it stops; after, the reports
/// already on their way arrive, and it ends as it was going to or, if it
/// had been cancellable, stops. Never a refused input.
#[test]
fn a_cancel_at_any_position_is_never_refused_and_ends_by_the_point_of_no_return() {
    for (what, inputs) in sequences() {
        let first_crossing = inputs
            .iter()
            .position(|input| matches!(input, Input::Cancellable(false) | Input::KeyringInstall))
            .unwrap();
        // The last input is the result, which a cancel comes before.
        for at in 0..inputs.len() {
            let mut action = Action::new(id(1), Intent::Update(UpdateScope::All), user_plan());
            let place = format!("{what}, cancel before input {at}");
            for input in &inputs[..at] {
                assert_eq!(action.apply(input), Ok(()), "{place}: {input:?}");
            }
            assert_eq!(action.apply(&Input::Cancel), Ok(()), "{place}");
            if at <= first_crossing {
                // Stopped by the cancel: nothing was changed.
                if !action.state().is_final() {
                    assert_eq!(
                        action.apply(&Input::Failed(StoreErrorKind::Cancelled)),
                        Ok(()),
                        "{place}"
                    );
                }
                assert_eq!(
                    action.state(),
                    &S::Cancelled {
                        changed: Changed::Nothing
                    },
                    "{place}"
                );
                continue;
            }
            // Late reports, then the end.
            for input in &inputs[at..inputs.len() - 1] {
                assert_eq!(action.apply(input), Ok(()), "{place}: {input:?}");
            }
            let end = match action.state() {
                S::Running { .. } => Input::Done { problems: false },
                _ => Input::Failed(StoreErrorKind::Cancelled),
            };
            assert_eq!(action.apply(&end), Ok(()), "{place}");
            assert!(
                matches!(
                    action.state(),
                    S::Done { .. }
                        | S::Cancelled {
                            changed: Changed::Partial
                        }
                ),
                "{place}: {:?}",
                action.state()
            );
        }
    }
}

#[test]
fn a_second_cancel_after_the_refusal_changes_nothing() {
    let refused = Marks {
        ever_critical: true,
        cancel_refused: true,
        cancel_pending: true,
        not_recorded: false,
        download_only: false,
        keyring_only: false,
    };
    assert_eq!(
        S::Running { critical: true }.next(refused, &Input::Cancel),
        Ok((S::Running { critical: true }, refused))
    );
}

/// The cancel kept during a critical step is taken by the move to
/// `Cancelling` that applies it: pending no more, refused still (the UI
/// keeps saying it came too late).
#[test]
fn a_pending_cancel_is_taken_by_the_move_to_cancelling() {
    let kept = Marks {
        ever_critical: true,
        cancel_refused: true,
        cancel_pending: true,
        not_recorded: false,
        download_only: false,
        keyring_only: false,
    };
    let taken = Marks {
        cancel_pending: false,
        ..kept
    };
    assert_eq!(
        S::Running { critical: false }.next(kept, &Input::Cancel),
        Ok((S::Cancelling, taken))
    );
    // Any other move keeps it.
    assert_eq!(
        S::Running { critical: false }.next(kept, &Input::PasswordAsked),
        Ok((S::WaitingForPassword, kept))
    );
}

/// Each end word of the journal is the one the table uses.
#[test]
fn the_journal_words_are_snake_case() {
    for (kind, word) in [
        (StoreErrorKind::NotRecorded, "\"not_recorded\""),
        (StoreErrorKind::PasswordDismissed, "\"password_dismissed\""),
        (StoreErrorKind::JobLost, "\"job_lost\""),
    ] {
        assert_eq!(serde_json::to_string(&kind).unwrap(), word);
        assert_eq!(serde_json::from_str::<StoreErrorKind>(word).unwrap(), kind);
    }
    assert_eq!(
        serde_json::to_string(&Changed::Partial).unwrap(),
        "\"partial\""
    );
    assert!(serde_json::from_str::<Changed>("\"Partial\"").is_err());
}

/// A Flatpak install crosses its point of no return to download, and only
/// deploys after it checked what it got: until a step ends, a plan that
/// changed is still the plan to review again. A pacman step (or any step
/// after one that ended) that crossed has applied something: refused.
#[test]
fn a_download_only_crossing_does_not_stop_a_plan_that_changed_being_reviewed() {
    let moved = user_plan();
    let changed = Input::PlanChanged(Box::new(moved.clone()));
    let crossed = |download_only| Marks {
        ever_critical: true,
        download_only,
        ..Marks::default()
    };
    for critical in [false, true] {
        let from = S::Running { critical };
        assert_eq!(
            from.next(crossed(true), &changed),
            Ok((
                S::Failed(Failure::PlanChanged(moved.clone())),
                crossed(true)
            )),
            "critical: {critical}"
        );
        assert_eq!(from.next(crossed(false), &changed), Err(Refused));
    }
    // Not before the point of no return either way.
    assert!(!crossed(false).unapplied());
    assert!(crossed(true).unapplied() && Marks::default().unapplied());
}

/// The keyring's install the person consented to comes before the helper
/// plans again: a plan that changed after it (released or not) is the plan
/// to review again, never a failure. Once the plan's own point of no return
/// is crossed, or if one was crossed before the keyring's, it is refused.
/// Fails if the keyring's crossing counts as an applied plan, or if it
/// excuses a crossing of the plan itself.
#[test]
fn the_keyrings_install_alone_does_not_stop_a_plan_that_changed_being_reviewed() {
    let moved = user_plan();
    let changed = Input::PlanChanged(Box::new(moved.clone()));
    let update = || {
        let mut action = Action::new(id(1), Intent::Update(UpdateScope::All), root_plan());
        for input in [Input::Start, Input::PasswordAsked, Input::PasswordGiven] {
            action.apply(&input).unwrap();
        }
        action
    };
    for released in [false, true] {
        let mut action = update();
        action.apply(&Input::KeyringInstall).unwrap();
        action.apply(&Input::Cancellable(false)).unwrap();
        if released {
            action.apply(&Input::Cancellable(true)).unwrap();
        }
        assert!(action.marks().keyring_only && action.marks().unapplied());
        assert_eq!(action.apply(&changed), Ok(()), "released: {released}");
        assert_eq!(
            action.state(),
            &S::Failed(Failure::PlanChanged(moved.clone()))
        );
    }
    // The plan's own crossing, after the keyring's: applied.
    let mut action = update();
    for input in [
        Input::KeyringInstall,
        Input::Cancellable(false),
        Input::Cancellable(true),
        Input::Cancellable(false),
    ] {
        action.apply(&input).unwrap();
    }
    assert!(!action.marks().keyring_only && !action.marks().unapplied());
    assert_eq!(action.apply(&changed), Err(Refused));
    // A crossing before the keyring's: the keyring's does not excuse it.
    let mut action = update();
    for input in [
        Input::Cancellable(false),
        Input::Cancellable(true),
        Input::KeyringInstall,
    ] {
        action.apply(&input).unwrap();
    }
    assert!(!action.marks().keyring_only);
    assert_eq!(action.apply(&changed), Err(Refused));
}

#[test]
fn a_step_that_ended_ends_the_downloads_excuse() {
    let moved = user_plan();
    let mut action = Action::new(id(1), Intent::Install(vec![]), user_plan());
    assert!(action.marks().download_only, "a Flatpak install");
    for input in [
        Input::Start,
        Input::Executing,
        Input::Cancellable(false),
        Input::StepEnded,
    ] {
        action.apply(&input).unwrap();
    }
    assert!(!action.marks().download_only && action.marks().ever_critical);
    assert_eq!(
        action.apply(&Input::PlanChanged(Box::new(moved))),
        Err(Refused)
    );
    assert_eq!(action.state(), &S::Running { critical: true });
}

#[test]
fn only_a_flatpak_install_downloads_before_it_applies() {
    let download_only = |intent, plan| Action::new(id(1), intent, plan).marks().download_only;
    assert!(download_only(Intent::Install(vec![]), user_plan()));
    assert!(!download_only(
        Intent::Remove(vec![], RemoveMode::WithOrphans),
        user_plan()
    ));
    assert!(!download_only(
        Intent::Update(UpdateScope::All),
        user_plan()
    ));
    assert!(!download_only(Intent::Install(vec![]), root_plan()));
}
