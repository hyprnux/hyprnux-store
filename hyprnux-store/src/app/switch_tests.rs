//! « Changer de version » to the official version through `update`: the
//! question, then the review of the removal, then, only once that action
//! has ended well, the official install's review; and every other end of
//! the change said over the page, none leaving a change behind. The
//! community direction, whose one action removes, is in `aur_flow_tests`.
//! Nothing here runs anything: plans are a sim's, the runner a scripted
//! one, and the events are fed by hand.

use super::action_tests::Bench;
use super::*;
use crate::backend::registry::RegistryError;
use crate::backend::sim::fixtures::name;
use crate::backend::traits::{Installer, Remover};
use crate::backend::types::CancelToken;
use crate::catalog::link::tests::{telegram, TELEGRAM};
use crate::config::{EffectiveConfig, LockState, Problems, StoreConfig};
use crate::planner::engine::Ended;
use crate::planner::pacman_runner::HelperFailure;
use crate::planner::{Progress, StoreError};
use crate::ui::switch::{EndKind, Stage, SwitchEnd, SwitchMsg};

fn app() -> ItemId {
    DocId::App(TELEGRAM.parse().unwrap())
}

/// The settings with the AUR on or off.
fn sources(aur: bool) -> SourcesState {
    let mut config = StoreConfig::default();
    config.sources.aur.enabled = aur;
    SourcesState::Detected(Arc::new(SourcesUpdate {
        config: Arc::new(EffectiveConfig {
            config,
            locks: LockState::Free,
            problems: Problems::default(),
        }),
        config_followed: false,
        sources: Err(RegistryError::Duplicate(SourceId::Pacman)),
    }))
}

/// A window on Telegram installed from `installed`, with the AUR on.
fn window(installed: &str) -> Bench {
    let (mut bench, _script) = Bench::scripted();
    bench.app.catalog = CatalogState::Ready(Arc::new(telegram(Some(installed))));
    bench.app.sources = sources(true);
    bench
}

fn send(bench: &mut Bench, msg: SwitchMsg) {
    bench.send(Message::Switch(msg));
}

/// The intent of the review on screen.
fn reviewed(bench: &Bench) -> Option<Intent> {
    bench.app.reviews.open().map(|open| open.intent().clone())
}

/// How the change ended, as the line over the page says it.
fn ended(bench: &Bench) -> Option<EndKind> {
    bench.app.switch_end.as_ref().map(|end| end.kind)
}

/// The action the change follows.
fn followed(bench: &Bench) -> ActionId {
    bench
        .app
        .switch
        .as_ref()
        .and_then(|switch| switch.action())
        .cloned()
        .expect("the change follows an action")
}

/// Plans and confirms the review on screen with `plan` (any plan stands
/// for the sim's): its action queued. Gives that action.
fn confirm_open(bench: &mut Bench, plan: crate::backend::transaction::Transaction) -> ActionId {
    let review = bench.app.reviews.open().expect("a review").id();
    bench.send(Message::Action(ActionMsg::Planned(
        review,
        Arc::new(Ok(plan)),
    )));
    bench.send(Message::Action(ActionMsg::Confirm(review)));
    followed(bench)
}

fn removal_plan(bench: &Bench) -> crate::backend::transaction::Transaction {
    bench
        .backend
        .plan_remove(
            &[name("gimp")],
            RemoveMode::WithOrphans,
            &CancelToken::new(),
        )
        .unwrap()
}

fn install_plan(bench: &Bench) -> crate::backend::transaction::Transaction {
    bench
        .backend
        .plan_install(&[name("vlc")], &CancelToken::new())
        .unwrap()
}

/// Asks, continues, and confirms the removal's review: the action queued
/// and started.
fn remove(bench: &mut Bench, to: SourceId) -> ActionId {
    send(bench, SwitchMsg::Ask(app(), to));
    assert!(bench.app.switch_asking(), "the question shows first");
    assert_eq!(bench.count(), 0);
    send(bench, SwitchMsg::Proceed);
    let plan = removal_plan(bench);
    let id = confirm_open(bench, plan);
    assert_eq!(bench.count(), 1);
    bench.feed(&id, Event::Progress(Progress::Step { done: 0, total: 1 }));
    id
}

/// The removal ended well: the official install's review is open.
fn removed(bench: &mut Bench) -> ActionId {
    let action = remove(bench, SourceId::Pacman);
    bench.feed(&action, done());
    assert_eq!(
        reviewed(bench),
        Some(Intent::Install(vec![name("telegram-desktop")]))
    );
    action
}

/// Another action, queued first on the same lane, that never ends here.
fn busy(bench: &mut Bench) -> ActionId {
    let subject = Subject {
        origin: Origin::System,
        intent: Intent::Install(vec![name("vlc")]),
        planner: bench.app.planner.clone().unwrap(),
    };
    let plan = install_plan(bench);
    let review = bench
        .app
        .reviews
        .start_ready("VLC".into(), Level::Basic, subject, plan);
    bench.send(Message::Action(ActionMsg::Confirm(review)));
    bench.send(Message::Action(ActionMsg::CloseReview));
    let id = bench
        .app
        .actions
        .view()
        .actions()
        .next()
        .expect("the other action")
        .id()
        .clone();
    bench.feed(&id, Event::Progress(Progress::Step { done: 0, total: 1 }));
    id
}

fn done() -> Event<Ended> {
    Event::Done(Ok(Ended::default()))
}

#[test]
fn back_to_the_official_version_removes_then_installs_it() {
    let mut bench = window("telegram-desktop-bin");
    let action = remove(&mut bench, SourceId::Pacman);
    // The review asked to remove the community version, and nothing else
    // is under way while it runs.
    assert!(matches!(
        bench.app.switch.as_ref().map(|switch| &switch.stage),
        Some(Stage::Removing {
            action: Some(_),
            ..
        })
    ));
    bench.feed(&action, done());
    assert_eq!(
        reviewed(&bench),
        Some(Intent::Install(vec![name("telegram-desktop")]))
    );
    assert!(matches!(
        bench.app.switch.as_ref().map(|switch| &switch.stage),
        Some(Stage::Installing { action: None, .. })
    ));
    // The install confirmed and ended well: the change is over, with
    // nothing to say.
    let plan = install_plan(&bench);
    let install = confirm_open(&mut bench, plan);
    assert_ne!(install, action);
    bench.feed(
        &install,
        Event::Progress(Progress::Step { done: 0, total: 1 }),
    );
    bench.feed(&install, done());
    assert!(bench.app.switch.is_none());
    assert_eq!(ended(&bench), None);
}

#[test]
fn the_removal_reviewed_is_the_installed_version() {
    let mut bench = window("telegram-desktop-bin");
    send(&mut bench, SwitchMsg::Ask(app(), SourceId::Pacman));
    send(&mut bench, SwitchMsg::Proceed);
    assert_eq!(
        reviewed(&bench),
        Some(Intent::Remove(
            vec![name("telegram-desktop-bin")],
            RemoveMode::TargetsOnly
        ))
    );
}

#[test]
fn a_failed_or_cancelled_removal_installs_nothing_and_says_so() {
    for (end, kind) in [
        // Cancelled before the commit: nothing changed.
        (Event::Done(Err(StoreError::Cancelled)), EndKind::Kept),
        (Event::Done(Err(StoreError::JobLost)), EndKind::Stopped),
    ] {
        let mut bench = window("telegram-desktop-bin");
        let action = remove(&mut bench, SourceId::Pacman);
        bench.feed(&action, end);
        assert!(reviewed(&bench).is_none());
        assert!(bench.app.aur_pick.is_none());
        assert!(bench.app.switch.is_none());
        // Never silent: a line says how it ended.
        assert_eq!(ended(&bench), Some(kind));
    }
}

/// The rule of the Updates screen's queue too: a password refused before
/// any point of no return left the app as it was; after one, the removal
/// may have run.
#[test]
fn a_password_refused_before_the_removal_ran_keeps_the_app() {
    for (crossed, kind) in [(false, EndKind::Kept), (true, EndKind::Stopped)] {
        let mut bench = window("telegram-desktop-bin");
        let action = remove(&mut bench, SourceId::Pacman);
        if crossed {
            bench.feed(&action, Event::Progress(Progress::Cancellable(false)));
        }
        bench.feed(
            &action,
            Event::Done(Err(StoreError::Helper(HelperFailure::AuthFailed))),
        );
        assert!(reviewed(&bench).is_none());
        assert!(bench.app.switch.is_none());
        assert_eq!(ended(&bench), Some(kind), "crossed: {crossed}");
    }
}

/// A removal under way whose action is no longer listed may have run:
/// only a cancel that took it out of its lane says nothing changed.
#[test]
fn a_removal_whose_action_is_gone_is_never_said_untouched() {
    let mut bench = window("telegram-desktop-bin");
    remove(&mut bench, SourceId::Pacman);
    let gone: ActionId = "0123456789abcdef0123456789abcdef".parse().unwrap();
    let Some(Stage::Removing { action, .. }) =
        bench.app.switch.as_mut().map(|switch| &mut switch.stage)
    else {
        panic!("the removal runs: {:?}", bench.app.switch);
    };
    *action = Some(gone);
    // Any message: the change is found over.
    bench.send(Message::NoticeClosed);
    assert!(bench.app.switch.is_none());
    assert_eq!(ended(&bench), Some(EndKind::Stopped));
}

#[test]
fn a_review_closed_unconfirmed_ends_the_change_and_says_nothing_changed() {
    let mut bench = window("telegram-desktop-bin");
    send(&mut bench, SwitchMsg::Ask(app(), SourceId::Pacman));
    send(&mut bench, SwitchMsg::Proceed);
    assert!(bench.app.switch.is_some());
    bench.send(Message::Action(ActionMsg::CloseReview));
    assert!(bench.app.switch.is_none());
    assert_eq!(ended(&bench), Some(EndKind::Kept));
}

/// A removal queued behind another action and cancelled before it
/// started has no end of its own: the change ends at the cancel, and the
/// next change is taken.
#[test]
fn cancelling_a_queued_removal_ends_the_change_and_a_new_one_is_taken() {
    let mut bench = window("telegram-desktop-bin");
    let other = busy(&mut bench);
    send(&mut bench, SwitchMsg::Ask(app(), SourceId::Pacman));
    send(&mut bench, SwitchMsg::Proceed);
    let plan = removal_plan(&bench);
    let removal = confirm_open(&mut bench, plan);
    assert_ne!(removal, other);
    assert!(matches!(
        bench
            .app
            .actions
            .get(&removal)
            .map(|shown| shown.action.state()),
        Some(ActionState::Queued)
    ));
    bench.send(Message::Action(ActionMsg::Cancel(removal)));
    assert!(bench.app.switch.is_none());
    assert_eq!(ended(&bench), Some(EndKind::Kept));
    // A new change is asked again.
    send(&mut bench, SwitchMsg::Ask(app(), SourceId::Pacman));
    assert!(bench.app.switch_asking());
}

#[test]
fn leaving_the_page_ends_the_question_and_the_removal_s_review() {
    // The question goes with the page.
    let mut bench = window("telegram-desktop-bin");
    send(&mut bench, SwitchMsg::Ask(app(), SourceId::Pacman));
    bench.send(Message::Left(Move::To(Route::Discover, None), None));
    assert!(bench.app.switch.is_none());
    assert_eq!(ended(&bench), None, "nothing was started");

    // The removal's review too: nothing was removed, and that is said.
    send(&mut bench, SwitchMsg::Ask(app(), SourceId::Pacman));
    send(&mut bench, SwitchMsg::Proceed);
    assert!(reviewed(&bench).is_some());
    bench.send(Message::Left(Move::To(Route::Discover, None), None));
    assert!(reviewed(&bench).is_none());
    assert!(bench.app.switch.is_none());
    assert_eq!(ended(&bench), Some(EndKind::Kept));
}

#[test]
fn after_the_removal_every_end_short_of_the_install_says_the_app_is_not_installed() {
    // The install's review closed.
    let mut bench = window("telegram-desktop-bin");
    removed(&mut bench);
    bench.send(Message::Action(ActionMsg::CloseReview));
    assert!(bench.app.switch.is_none());
    assert_eq!(ended(&bench), Some(EndKind::NotReplacedOfficial));

    // The install confirmed, then failed.
    let mut bench = window("telegram-desktop-bin");
    removed(&mut bench);
    let plan = install_plan(&bench);
    let install = confirm_open(&mut bench, plan);
    bench.feed(
        &install,
        Event::Progress(Progress::Step { done: 0, total: 1 }),
    );
    bench.feed(&install, Event::Done(Err(StoreError::JobLost)));
    assert!(bench.app.switch.is_none());
    assert_eq!(ended(&bench), Some(EndKind::NotReplacedOfficial));
}

/// The removal ended well but the install's review cannot open (here, no
/// planner left): the change does not end in silence.
#[test]
fn an_install_review_that_cannot_open_after_the_removal_says_so() {
    let mut bench = window("telegram-desktop-bin");
    let action = remove(&mut bench, SourceId::Pacman);
    bench.app.planner = None;
    bench.feed(&action, done());
    assert!(reviewed(&bench).is_none());
    assert!(bench.app.switch.is_none());
    assert_eq!(ended(&bench), Some(EndKind::NotReplacedOfficial));
}

#[test]
fn the_end_is_drawn_over_the_page_until_closed() {
    let mut bench = window("telegram-desktop-bin");
    removed(&mut bench);
    bench.send(Message::Action(ActionMsg::CloseReview));
    let text = SwitchEnd {
        name: "telegram-desktop".into(),
        kind: EndKind::NotReplacedOfficial,
    }
    .text(&bench.app.i18n);
    assert!(text.contains("telegram-desktop"), "{text}");
    {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1200.0, 900.0),
            bench.app.view(bench.app.window_id),
        );
        assert!(ui.find(text.as_str()).is_ok());
    }
    send(&mut bench, SwitchMsg::EndClosed);
    assert_eq!(ended(&bench), None);
}

#[test]
fn dismissing_the_question_starts_nothing() {
    let mut bench = window("telegram-desktop-bin");
    send(&mut bench, SwitchMsg::Ask(app(), SourceId::Pacman));
    send(&mut bench, SwitchMsg::Dismiss);
    assert!(bench.app.switch.is_none());
    send(&mut bench, SwitchMsg::Proceed);
    assert!(reviewed(&bench).is_none());
    assert_eq!(bench.count(), 0);
    assert_eq!(ended(&bench), None);
}

#[test]
fn no_change_to_the_version_installed_or_without_the_aur() {
    // The version installed is no change.
    let mut bench = window("telegram-desktop");
    send(&mut bench, SwitchMsg::Ask(app(), SourceId::Pacman));
    assert!(bench.app.switch.is_none());
    // The community version while the AUR is off: no question.
    bench.app.sources = sources(false);
    send(&mut bench, SwitchMsg::Ask(app(), SourceId::Aur));
    assert!(bench.app.switch.is_none());
}

#[test]
fn another_actions_end_never_installs() {
    let mut bench = window("telegram-desktop-bin");
    let action = remove(&mut bench, SourceId::Pacman);
    let stranger: ActionId = "0123456789abcdef0123456789abcdef".parse().unwrap();
    bench.feed(&stranger, done());
    assert!(matches!(
        bench.app.switch.as_ref().map(|switch| &switch.stage),
        Some(Stage::Removing {
            action: Some(_),
            ..
        })
    ));
    // Its own end still does.
    bench.feed(&action, done());
    assert!(reviewed(&bench).is_some());
}

#[test]
fn a_change_under_way_holds_against_another_question() {
    let mut bench = window("telegram-desktop-bin");
    let _action = remove(&mut bench, SourceId::Pacman);
    send(&mut bench, SwitchMsg::Ask(app(), SourceId::Pacman));
    assert!(!bench.app.switch_asking());
    assert!(matches!(
        bench.app.switch.as_ref().map(|switch| &switch.stage),
        Some(Stage::Removing {
            action: Some(_),
            ..
        })
    ));
}

/// What the community version is, under the choice, stays short, in each
/// language.
#[test]
fn the_community_note_is_short() {
    for tag in ["en", "fr"] {
        let note = I18n::builtin_for(tag).t(keys::APP_VERSION_ABOUT_COMMUNITY);
        assert!(note.chars().count() <= 60, "{tag}: {note}");
    }
    assert_eq!(
        I18n::builtin_for("fr").t(keys::APP_VERSION_ABOUT_COMMUNITY),
        "non vérifiée par Hyprnux"
    );
}
