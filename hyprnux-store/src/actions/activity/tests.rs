//! What the indicator and the Activity screen make of the session's
//! actions, driven by sim backends and scripted runners as the engine's
//! own tests are: no pacman, no pkexec, no disk.

use super::*;
use crate::actions::tests::{vlc, Bench};
use crate::backend::sim::fixtures::name;
use crate::backend::traits::Installer;
use crate::backend::types::CancelToken;
use crate::catalog::search::DocId;
use crate::planner::action::{ActionState, Changed, Failure};
use crate::planner::engine::{CancelVerdict, Ended};
use crate::planner::job::Event;
use crate::planner::test_runner::Script;
use crate::planner::{StepEnd, StoreError};

use ActionState as S;

/// Another app, so that two clicks are two actions of the same lane.
fn gimp() -> crate::catalog::snapshot::ItemId {
    DocId::App("org.gimp.GIMP".parse().unwrap())
}

fn parts(bench: &Bench) -> Vec<Part> {
    bench.actions.summary().parts()
}

/// A click whose helper run failed.
fn failed(bench: &mut Bench) -> ActionId {
    let (id, _script) = bench.click();
    bench.fail(&id);
    assert!(matches!(bench.state(&id), S::Failed(_)));
    id
}

/// A click that ended well.
fn finished(bench: &mut Bench) -> ActionId {
    let (id, script) = bench.click();
    bench.reach_critical(&id, &script);
    script.finish();
    bench.pump_to_end(&id);
    assert_eq!(bench.state(&id), S::Done { problems: false });
    id
}

/// A click whose action is past its password and at work.
fn running(bench: &mut Bench) -> (ActionId, Script) {
    let (id, script) = bench.click();
    script.ask_password();
    bench.pump_until(&id, S::WaitingForPassword);
    script.give_password();
    bench.pump_until(&id, S::Running { critical: false });
    (id, script)
}

/// A step that changed something, and one that changed nothing.
fn some_changed() -> Ended {
    Ended {
        problems: false,
        steps: vec![
            StepEnd {
                changed: vec![name("vlc")],
                ..StepEnd::default()
            },
            StepEnd::default(),
        ],
    }
}

#[test]
fn a_session_with_nothing_to_say_shows_no_indicator() {
    let bench = Bench::new();
    let summary = bench.actions.summary();
    assert_eq!(summary.parts(), []);
    assert_eq!(summary.lead(), None);
    assert_eq!(summary.pending(), 0);
}

#[test]
fn an_action_under_way_counts_as_one_running() {
    let mut bench = Bench::new();
    let (id, _script) = bench.click();
    assert!(!bench.state(&id).is_final());
    assert_eq!(parts(&bench), [Part::Running(1)]);
    assert_eq!(bench.actions.summary().lead(), Some(Part::Running(1)));
    assert_eq!(bench.actions.summary().pending(), 1);
}

#[test]
fn the_queue_is_counted_beside_what_runs() {
    let mut bench = Bench::new();
    let (first, _script) = bench.click();
    let (second, _other) = bench.click_for(gimp());
    let (third, _more) = bench.click_for(gimp());
    assert!(!bench.state(&first).is_final());
    assert_eq!(bench.state(&second), S::Queued);
    assert_eq!(bench.state(&third), S::Queued);
    assert_eq!(parts(&bench), [Part::Running(1), Part::Queued(2)]);
    // Everything not over, for the number the indicator carries.
    assert_eq!(bench.actions.summary().pending(), 3);
}

#[test]
fn a_wait_for_the_password_leads_over_the_rest() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    let (_queued, _other) = bench.click_for(gimp());
    script.ask_password();
    bench.pump_until(&id, S::WaitingForPassword);
    assert_eq!(
        parts(&bench),
        [Part::Password, Part::Queued(1)],
        "the action that asks is not also counted as running"
    );
    assert_eq!(bench.actions.summary().lead(), Some(Part::Password));
    assert_eq!(bench.actions.summary().pending(), 2);
}

#[test]
fn a_failure_stays_until_it_is_seen() {
    let mut bench = Bench::new();
    let id = failed(&mut bench);
    let other = failed(&mut bench);
    assert_eq!(parts(&bench), [Part::Failed(2)]);
    // Reading what the session holds does not see anything.
    let listed = bench.actions.session().count();
    for id in [&id, &other] {
        assert!(bench.actions.origin_of(id).is_some());
    }
    assert_eq!(listed, 2);
    assert_eq!(parts(&bench), [Part::Failed(2)]);
    assert_eq!(bench.actions.summary().pending(), 0);
    // Seeing one end sees that one only.
    bench.actions.see(&id);
    assert_eq!(parts(&bench), [Part::Failed(1)]);
    bench.actions.see(&other);
    assert_eq!(parts(&bench), []);
    assert_eq!(bench.actions.summary().lead(), None);
}

#[test]
fn a_success_stays_until_it_is_seen_and_then_goes() {
    let mut bench = Bench::new();
    let id = finished(&mut bench);
    assert_eq!(parts(&bench), [Part::Done(1)]);
    bench.actions.see(&id);
    assert_eq!(parts(&bench), []);
}

#[test]
fn a_failure_leads_over_the_work_that_goes_on() {
    let mut bench = Bench::new();
    let (first, _script) = bench.click();
    let (_second, _other) = bench.click_for(gimp());
    bench.fail(&first);
    // The queue moved on by itself: the second action runs now.
    assert_eq!(parts(&bench), [Part::Failed(1), Part::Running(1)]);
    assert_eq!(bench.actions.summary().lead(), Some(Part::Failed(1)));
}

#[test]
fn an_action_that_is_not_over_cannot_be_seen() {
    let mut bench = Bench::new();
    let (id, _script) = bench.click();
    bench.actions.see(&id);
    bench.actions.see_finished();
    bench.fail(&id);
    assert_eq!(
        parts(&bench),
        [Part::Failed(1)],
        "seeing before the end does not see the end"
    );
}

#[test]
fn the_activity_screen_sees_every_end_at_once() {
    let mut bench = Bench::new();
    failed(&mut bench);
    finished(&mut bench);
    assert_eq!(parts(&bench), [Part::Failed(1), Part::Done(1)]);
    bench.actions.see_finished();
    assert_eq!(parts(&bench), []);
}

#[test]
fn a_cancel_that_changed_nothing_is_not_worth_a_look() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    script.ask_password();
    bench.pump_until(&id, S::WaitingForPassword);
    script.dismiss();
    bench.pump_to_end(&id);
    assert_eq!(
        bench.state(&id),
        S::Cancelled {
            changed: Changed::Nothing
        }
    );
    assert_eq!(parts(&bench), []);
}

/// The indicator weighs an end as the action's own panel does
/// (`EndText`): a plan that changed is Info, which says nothing.
#[test]
fn a_plan_that_changed_is_not_a_failure() {
    let mut bench = Bench::new();
    // Found at the head of the queue, while the action plans.
    let (id, _script) = bench.click();
    let fresh = bench
        .backend
        .plan_install(&[name("vlc")], &CancelToken::new())
        .unwrap();
    bench.feed(
        &id,
        Event::Done(Err(StoreError::PlanChanged(Box::new(fresh)))),
    );
    assert!(matches!(
        bench.state(&id),
        S::Failed(Failure::PlanChanged(_))
    ));
    assert_eq!(parts(&bench), []);
}

/// Some steps changed something and others nothing: the panel says
/// « partly finished » (Warning), so the indicator does not say it went well.
#[test]
fn a_partly_finished_end_needs_a_look_and_is_no_success() {
    let mut bench = Bench::new();
    let (id, _script) = running(&mut bench);
    bench.feed(&id, Event::Done(Ok(some_changed())));
    assert_eq!(bench.state(&id), S::Done { problems: false });
    assert_eq!(parts(&bench), [Part::Attention(1)]);
}

#[test]
fn an_end_with_problems_needs_a_look() {
    let mut bench = Bench::new();
    let (id, _script) = running(&mut bench);
    bench.feed(
        &id,
        Event::Done(Ok(Ended {
            problems: true,
            ..Ended::default()
        })),
    );
    assert_eq!(bench.state(&id), S::Done { problems: true });
    assert_eq!(parts(&bench), [Part::Attention(1)]);
}

/// A cancel that got part of it done is a Warning of the panel, not a
/// failure.
#[test]
fn a_cancel_that_did_part_of_it_needs_a_look_and_is_no_failure() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    bench.reach_critical(&id, &script);
    script.release_pnr();
    bench.pump_until(&id, S::Running { critical: false });
    assert_eq!(bench.actions.cancel(&id), CancelVerdict::Requested);
    bench.pump_to_end(&id);
    assert_eq!(
        bench.state(&id),
        S::Cancelled {
            changed: Changed::Partial
        }
    );
    assert_eq!(parts(&bench), [Part::Attention(1)]);
}

#[test]
fn an_end_that_went_wrong_is_a_failure_before_one_to_look_at() {
    let mut bench = Bench::new();
    let (partly, _script) = running(&mut bench);
    bench.feed(&partly, Event::Done(Ok(some_changed())));
    failed(&mut bench);
    assert_eq!(parts(&bench), [Part::Failed(1), Part::Attention(1)]);
}

#[test]
fn an_action_belongs_to_the_group_its_state_says() {
    for (state, group) in [
        (S::Queued, Group::Waiting),
        (S::Planning, Group::Running),
        (S::WaitingForPassword, Group::Running),
        (S::Running { critical: false }, Group::Running),
        (S::Running { critical: true }, Group::Running),
        (S::Cancelling, Group::Running),
        (S::Done { problems: false }, Group::Finished),
        (S::Done { problems: true }, Group::Finished),
        (
            S::Failed(crate::planner::action::Failure::Unsettled),
            Group::Finished,
        ),
        (
            S::Cancelled {
                changed: Changed::Nothing,
            },
            Group::Finished,
        ),
    ] {
        assert_eq!(Group::of(&state), group, "{state:?}");
    }
}

#[test]
fn the_session_lists_its_actions_in_the_order_of_the_clicks_with_where_they_belong() {
    let mut bench = Bench::new();
    let (first, _script) = bench.click();
    let (second, _other) = bench.click_for(gimp());
    let listed: Vec<ActionId> = bench
        .actions
        .session()
        .map(|shown| shown.action.id().clone())
        .collect();
    assert_eq!(listed, [first.clone(), second.clone()]);
    assert_eq!(
        bench.actions.origin_of(&first),
        Some(crate::actions::Origin::Item(vlc()))
    );
    assert_eq!(
        bench.actions.origin_of(&second),
        Some(crate::actions::Origin::Item(gimp()))
    );
}
