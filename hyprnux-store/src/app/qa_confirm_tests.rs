//! `--qa-confirm-review` through `update`: the review `--qa-open-review`
//! opened is confirmed once its plan is made, only in a simulation, once.
//! The runners are a simulation's, scripted ones or refusing ones: nothing
//! here can start a process.

use std::path::Path;

use super::action_tests::Bench;
use super::*;
use crate::backend::sim::fixtures::name;
use crate::elevation::Elevation;
use crate::private_dir::RuntimeDir;
use crate::runners::sim_script::SimKit;
use crate::ui::review::Plan;

/// A simulation whose fixture holds nothing (no runtime folder needed).
fn simulation() -> Runners {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sim/stale.json");
    Runners::Sim(SimKit::load(&path, RuntimeDir::from_env).expect("a usable fixture"))
}

/// An app of the catalog whose install a review opens for.
fn installable(bench: &Bench) -> (AppId, ItemId) {
    let Catalog::Ready(snapshot) = bench.app.catalog.view() else {
        unreachable!("the bench's catalog is ready");
    };
    snapshot
        .items
        .iter()
        .find_map(|item| match &item.id {
            DocId::App(app) => {
                review::install_targets(item, None).map(|_| (app.clone(), item.id.clone()))
            }
            DocId::Package(_) => None,
        })
        .expect("an installable app in the fixtures")
}

/// A window started as `--qa-open-review <an app>` (with
/// `--qa-confirm-review` when `confirm`), its review opened.
fn opened(runners: Runners, confirm: bool) -> (Bench, ReviewId, ItemId) {
    let mut bench = Bench::new(runners);
    let (app, item) = installable(&bench);
    bench.app.qa_review = Some(app);
    bench.app.qa_confirm_wanted = confirm;
    let _ = bench.app.open_qa_review();
    let id = bench.app.reviews.open().expect("the review opened").id();
    (bench, id, item)
}

/// The plan of review `id` arrives.
fn plan_arrives(bench: &mut Bench, id: ReviewId) {
    let plan = Arc::new(Ok(bench.plan()));
    bench.send(Message::Action(ActionMsg::Planned(id, plan)));
}

fn review_stays_open_with_its_plan(bench: &Bench, id: ReviewId) {
    let open = bench.app.reviews.open().expect("the review stays open");
    assert_eq!(open.id(), id);
    assert!(matches!(open.plan(), Plan::Done(_)));
}

/// Nothing is confirmed before the plan is made; once it is, the install
/// starts, as a press of « Installer » starts it. Fails without the confirm
/// on the plan's arrival.
#[test]
fn the_flag_confirms_the_review_once_its_plan_is_made() {
    let (mut bench, id, item) = opened(simulation(), true);
    assert_eq!(bench.count(), 0);
    plan_arrives(&mut bench, id);
    assert_eq!(bench.count(), 1);
    assert!(bench.app.actions.of_item(&item).is_some());
    assert!(bench.app.actions.any_live());
}

/// It fires once: the same plan again, another review of the same app, and
/// the open itself again confirm nothing. Fails if the open can happen twice.
#[test]
fn the_confirm_is_never_armed_again() {
    let (mut bench, id, item) = opened(simulation(), true);
    plan_arrives(&mut bench, id);
    assert_eq!(bench.count(), 1);
    assert!(bench.app.qa_confirm_for.is_none());
    plan_arrives(&mut bench, id);
    assert_eq!(bench.count(), 1);

    let sheet = bench.app.reviews.open().map(|review| review.id());
    let _ = bench.app.open_qa_review();
    assert_eq!(bench.app.reviews.open().map(|review| review.id()), sheet);
    let _ = bench.app.action(ActionMsg::Review(
        Intent::Install(vec![name("vlc")]),
        Origin::Item(item),
    ));
    let later = bench.app.reviews.open().expect("a later review").id();
    assert_ne!(later, id);
    plan_arrives(&mut bench, later);
    assert_eq!(bench.count(), 1);
    review_stays_open_with_its_plan(&bench, later);
}

/// A review replaced before its plan arrived is not confirmed, nor is the
/// one that replaced it.
#[test]
fn a_replaced_review_is_not_confirmed() {
    let (mut bench, first, item) = opened(simulation(), true);
    let _ = bench.app.action(ActionMsg::Review(
        Intent::Install(vec![name("vlc")]),
        Origin::Item(item),
    ));
    let second = bench.app.reviews.open().expect("the second review").id();
    assert_ne!(first, second);
    plan_arrives(&mut bench, first);
    plan_arrives(&mut bench, second);
    assert_eq!(bench.count(), 0);
    review_stays_open_with_its_plan(&bench, second);
}

/// Without the flag a simulation's review is only opened.
#[test]
fn without_the_flag_nothing_is_confirmed() {
    let (mut bench, id, _) = opened(simulation(), false);
    plan_arrives(&mut bench, id);
    assert_eq!(bench.count(), 0);
    review_stays_open_with_its_plan(&bench, id);
}

/// Anything but the simulation refuses: the review stays open with its
/// plan and nothing is queued, a scripted runner and a real elevation
/// included (the confirm would otherwise have queued). Fails without the
/// check of the runners at the moment of confirming.
#[test]
fn only_a_simulation_is_confirmed() {
    let others = [
        Runners::Refuse,
        Runners::Real(Elevation::Helper {
            program: "/nonexistent/fake-pkexec".into(),
            sandbox: "/nonexistent/root".into(),
        }),
        Bench::scripted().0.app.runners.clone(),
    ];
    for runners in others {
        let label = format!("{runners:?}");
        let (mut bench, id, _) = opened(runners, true);
        plan_arrives(&mut bench, id);
        assert_eq!(bench.count(), 0, "{label}");
        review_stays_open_with_its_plan(&bench, id);
        assert!(bench.app.qa_confirm_for.is_none(), "{label}");
    }
}
