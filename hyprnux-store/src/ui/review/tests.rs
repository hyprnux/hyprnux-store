//! The review, read as a person reads it: its state, its words in both
//! languages and both levels, and what its buttons and keys can send.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hyprnux_ui::theme::HyprnuxTheme;
use iced::keyboard::key::Named;
use iced_test::Simulator;

use super::facts::{Facts, Row};
use super::view::{around, Env};
use super::*;
use crate::actions::{ActionsState, Origin, Planner, Subject};
use crate::backend::sim::fixtures::{entry, name, pacman_like};
use crate::backend::sim::{SimBackend, SimCapabilities};
use crate::backend::traits::{Backend, Installer, Remover, Updater};
use crate::backend::transaction::Transaction;
use crate::backend::types::{BackendError, CancelToken};
use crate::catalog::search::DocId;
use crate::i18n::wording::forbidden_words;
use crate::i18n::{french_typography, I18n};
use crate::planner::action::Intent;
use crate::planner::StoreError;
use crate::runners::{ConfirmBlocked, Runners};
use crate::ui::shortcuts::Shortcut;

const ALLOWED: Result<(), ConfirmBlocked> = Ok(());
const BLOCKED: Result<(), ConfirmBlocked> = Err(ConfirmBlocked::NoRunner);

fn sim() -> Arc<dyn Backend> {
    Arc::new(pacman_like(SimCapabilities::ALL))
}

/// A sim that can install `names`, none of them installed.
fn sim_with(names: &[&str]) -> Arc<dyn Backend> {
    Arc::new(
        SimBackend::new(SourceId::Pacman, SimCapabilities::ALL).with_catalog(
            names
                .iter()
                .map(|n| entry(SourceId::Pacman, n, "1.0-1"))
                .collect(),
        ),
    )
}

fn plan_of(backend: &Arc<dyn Backend>, names: &[&str]) -> Transaction {
    let targets = names.iter().map(|n| name(n)).collect();
    crate::planner::engine::plan_again(&Intent::Install(targets), backend, &CancelToken::new())
        .unwrap()
}

/// What the reviews of these tests are about: VLC on a sim.
fn subject() -> Subject {
    Subject {
        origin: Origin::Item(DocId::App("org.videolan.VLC".parse().unwrap())),
        intent: Intent::Install(vec![name("vlc")]),
        planner: Planner {
            backend: sim(),
            pacman: None,
        },
    }
}

fn done(result: PlanResult) -> Arc<PlanResult> {
    Arc::new(result)
}

/// A review of "Fixture" at `level` whose plan is `result`.
fn reviewed(result: PlanResult, level: Level) -> Reviews {
    let mut reviews = Reviews::default();
    let (id, _) = reviews.start("Fixture".into(), level, subject());
    assert!(reviews.planned(id, done(result)));
    reviews
}

fn facts(reviews: &Reviews, tag: &str, confirm: Result<(), ConfirmBlocked>) -> Facts {
    Facts::of(reviews.open().unwrap(), &I18n::builtin_for(tag), confirm)
}

/// Everything a person reads in Basic, once.
fn basic_texts(facts: &Facts) -> Vec<&str> {
    let mut texts = vec![
        facts.title.as_str(),
        facts.subtitle.as_str(),
        facts.headline.as_str(),
        facts.cancel.as_str(),
        facts.confirm.as_str(),
    ];
    texts.extend(facts.notes.iter().map(String::as_str));
    texts.extend(facts.password.as_deref());
    texts.extend(facts.details_title.as_deref());
    texts.extend(facts.reason.as_deref());
    texts.extend(facts.see_page.as_ref().map(|(label, _)| label.as_str()));
    texts
}

// --- the state ---

#[test]
fn a_review_stops_the_plan_of_the_one_it_replaces() {
    let mut reviews = Reviews::default();
    let (first, first_cancel) = reviews.start("One".into(), Level::Basic, subject());
    let (second, second_cancel) = reviews.start("Two".into(), Level::Basic, subject());
    assert_ne!(first, second);
    assert!(first_cancel.is_cancelled());
    assert!(!second_cancel.is_cancelled());
}

#[test]
fn stale_planned_reply_dropped() {
    let backend = sim();
    let mut reviews = Reviews::default();
    let (first, _) = reviews.start("One".into(), Level::Basic, subject());
    let (second, _) = reviews.start("Two".into(), Level::Basic, subject());

    // The plan of the first review arrives after the second opened.
    assert!(!reviews.planned(first, done(Ok(plan_of(&backend, &["vlc"])))));
    assert!(matches!(reviews.open().unwrap().plan, Plan::Planning));

    assert!(reviews.planned(second, done(Ok(plan_of(&backend, &["vlc"])))));
    assert!(matches!(reviews.open().unwrap().plan, Plan::Done(_)));

    // A second answer for the same review changes nothing.
    assert!(!reviews.planned(second, done(Err(StoreError::JobLost))));
    assert!(matches!(&reviews.open().unwrap().plan, Plan::Done(r) if r.is_ok()));
}

#[test]
fn a_plan_for_a_closed_review_is_dropped() {
    let backend = sim();
    let mut reviews = Reviews::default();
    let (id, cancel) = reviews.start("One".into(), Level::Basic, subject());
    reviews.close();
    assert!(cancel.is_cancelled());
    assert!(!reviews.planned(id, done(Ok(plan_of(&backend, &["vlc"])))));
    assert!(!reviews.is_open());
}

#[test]
fn a_closing_sheet_keeps_what_it_shows_until_it_is_out() {
    let mut reviews = Reviews::default();
    reviews.start("One".into(), Level::Basic, subject());
    reviews.close();
    assert!(!reviews.is_open());
    assert_eq!(reviews.shown().map(|s| s.name.as_str()), Some("One"));
    reviews.finish_closing();
    assert!(reviews.shown().is_none());
}

#[test]
fn advanced_opens_the_details_and_basic_waits_for_the_press() {
    let basic = reviewed(Ok(plan_of(&sim(), &["vlc"])), Level::Basic);
    assert!(facts(&basic, "en", ALLOWED).details.is_none());

    let advanced = reviewed(Ok(plan_of(&sim(), &["vlc"])), Level::Advanced);
    assert!(facts(&advanced, "en", ALLOWED).details.is_some());

    let mut pressed = basic;
    pressed.toggle_details();
    assert!(facts(&pressed, "en", ALLOWED).details.is_some());
    pressed.toggle_details();
    assert!(facts(&pressed, "en", ALLOWED).details.is_none());
}

// --- planning ---

/// A backend whose plan waits for the test to let it go.
struct Gated {
    inner: SimBackend,
    gate: Mutex<mpsc::Receiver<()>>,
}

impl Backend for Gated {
    fn source(&self) -> SourceId {
        self.inner.source()
    }
    fn installed(&self) -> Result<Vec<crate::backend::types::InstalledPackage>, BackendError> {
        self.inner.installed()
    }
    fn fingerprint(&self) -> Result<crate::backend::transaction::DbFingerprint, BackendError> {
        self.inner.fingerprint()
    }
    fn installer(&self) -> Option<&dyn Installer> {
        Some(self)
    }
    fn updater(&self) -> Option<&dyn Updater> {
        None
    }
    fn remover(&self) -> Option<&dyn Remover> {
        None
    }
}

impl Installer for Gated {
    fn plan_install(
        &self,
        targets: &[PackageName],
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        self.gate.lock().unwrap().recv().unwrap();
        self.inner.plan_install(targets, cancel)
    }
}

#[test]
fn review_plans_off_thread() {
    let (release, gate) = mpsc::channel();
    let backend: Arc<dyn Backend> = Arc::new(Gated {
        inner: pacman_like(SimCapabilities::ALL),
        gate: Mutex::new(gate),
    });
    // The call must come back while the plan is blocked: the caller (the
    // window's update) is not made to wait for it. It is asked from a
    // thread of the test so that a call that does wait fails instead of
    // hanging.
    let (back, returned) = mpsc::channel();
    let caller = std::thread::spawn(move || {
        let reply = planning::spawn(
            backend,
            Intent::Install(vec![name("vlc")]),
            CancelToken::new(),
            None,
        );
        let _ = back.send(());
        reply
    });
    let came_back = returned.recv_timeout(Duration::from_secs(10)).is_ok();
    // Let the plan go whatever happened, so no thread is left waiting.
    release.send(()).unwrap();
    assert!(came_back, "planning made the caller wait for the plan");
    let reply = caller.join().unwrap().expect("the thread starts");
    let plan = iced_test::futures::futures::executor::block_on(reply).expect("an answer");
    assert_eq!(plan.unwrap().changes().len(), 1);
}

#[test]
fn a_cancelled_plan_answers_with_the_cancel() {
    let cancel = CancelToken::new();
    cancel.cancel();
    let reply = planning::spawn(sim(), Intent::Install(vec![name("vlc")]), cancel, None).unwrap();
    let answer = iced_test::futures::futures::executor::block_on(reply).unwrap();
    assert!(matches!(
        answer,
        Err(StoreError::Backend(BackendError::Cancelled))
    ));
}

#[test]
fn planning_waits_for_nobody_when_the_source_cannot_install() {
    let backend: Arc<dyn Backend> = Arc::new(pacman_like(SimCapabilities {
        install: false,
        ..SimCapabilities::ALL
    }));
    let reply = planning::spawn(
        backend,
        Intent::Install(vec![name("vlc")]),
        CancelToken::new(),
        None,
    )
    .unwrap();
    let answer = iced_test::futures::futures::executor::block_on(reply).unwrap();
    assert!(matches!(answer, Err(StoreError::NotOffered(_))));
}

// --- the words ---

#[test]
fn the_count_follows_the_plan_in_both_languages() {
    let backend = sim_with(&["vlc", "mpv", "babl"]);
    let one = reviewed(Ok(plan_of(&backend, &["vlc"])), Level::Basic);
    let three = reviewed(Ok(plan_of(&backend, &["vlc", "mpv", "babl"])), Level::Basic);

    assert_eq!(
        facts(&one, "en", ALLOWED).headline,
        "1 item will be installed · 1.0 MB"
    );
    assert_eq!(
        facts(&three, "en", ALLOWED).headline,
        "3 items will be installed · 3.1 MB"
    );
    assert_eq!(
        facts(&one, "fr", ALLOWED).headline,
        "1 élément sera installé · 1,0 Mo"
    );
    assert_eq!(
        facts(&three, "fr", ALLOWED).headline,
        "3 éléments seront installés · 3,1 Mo"
    );
}

#[test]
fn the_password_is_announced_when_a_step_runs_as_root() {
    let reviews = reviewed(Ok(plan_of(&sim(), &["vlc"])), Level::Basic);
    assert_eq!(
        facts(&reviews, "en", ALLOWED).password.as_deref(),
        Some("You may be asked for your password.")
    );
    assert_eq!(
        facts(&reviews, "fr", ALLOWED).password.as_deref(),
        Some("Votre mot de passe peut vous être demandé.")
    );
}

/// A kept polkit grant (`update`) asks nothing the second time: the review
/// of an update, like any other, never promises a prompt.
#[test]
fn the_update_review_makes_no_promise_of_a_prompt() {
    let reviews = update_reviewed(Ok(update_plan(&sim())), Level::Basic);
    for (tag, promise) in [("en", "You’ll be asked"), ("fr", "vous sera demandé")] {
        let facts = facts(&reviews, tag, ALLOWED);
        let password = facts.password.as_deref().expect("a root step");
        assert!(
            !password.to_lowercase().contains(&promise.to_lowercase()),
            "{tag}: {password}"
        );
    }
}

/// An install whose plan updates the system too says what it counts, in a
/// few words and no command: « Flatpak et 32 mises à jour du
/// système ». Fails on the sentence that only said the system is updated.
#[test]
fn an_install_with_system_updates_counts_them_in_a_few_words() {
    let backend = pacman_like(SimCapabilities::ALL);
    let with = |upgrades| {
        let plan = crate::backend::sim::fixtures::install_with_updates_plan(
            &backend,
            &["flatpak", "ostree"],
            upgrades,
            1_000,
        );
        let mut reviews = Reviews::default();
        let (id, _) = reviews.start("Flatpak".into(), Level::Basic, subject());
        assert!(reviews.planned(id, done(Ok(plan))));
        reviews
    };
    for (tag, upgrades, said) in [
        ("fr", 32, "Flatpak et 32 mises à jour du système"),
        ("fr", 1, "Flatpak et 1 mise à jour du système"),
        ("en", 32, "Flatpak and 32 system updates"),
        ("en", 1, "Flatpak and 1 system update"),
    ] {
        let facts = facts(&with(upgrades), tag, ALLOWED);
        assert!(
            facts.notes.iter().any(|note| note == said),
            "{tag}: {:?}",
            facts.notes
        );
        for note in &facts.notes {
            assert!(note.split_whitespace().count() <= 10, "{tag}: {note}");
            assert!(forbidden_words(note).is_empty(), "{tag}: {note}");
        }
    }
    // Nothing to update with it: nothing said.
    let alone = reviewed(Ok(plan_of(&sim(), &["vlc"])), Level::Basic);
    assert!(facts(&alone, "fr", ALLOWED).notes.is_empty());
}

#[test]
fn basic_review_has_no_forbidden_words() {
    let failed = || {
        reviewed(
            Err(StoreError::Backend(BackendError::NotFound(name("vlc")))),
            Level::Basic,
        )
    };
    let all = [
        reviewed(Ok(plan_of(&sim(), &["vlc"])), Level::Basic),
        reviewed(Ok(plan_of(&sim(), &["gimp"])), Level::Basic),
        failed(),
        {
            let mut busy = Reviews::default();
            busy.start("Fixture".into(), Level::Basic, subject());
            busy
        },
    ];
    for tag in ["en", "fr"] {
        for reviews in &all {
            for confirm in [ALLOWED, BLOCKED] {
                let facts = facts(reviews, tag, confirm);
                for text in basic_texts(&facts) {
                    assert!(
                        forbidden_words(text.replace("Fixture", "").as_str()).is_empty(),
                        "{tag}: {text:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn an_empty_plan_says_there_is_nothing_and_confirms_nothing() {
    // `gimp` is installed already: nothing to do.
    let reviews = reviewed(Ok(plan_of(&sim(), &["gimp"])), Level::Basic);
    let facts = facts(&reviews, "en", ALLOWED);
    assert_eq!(facts.headline, "There is nothing to install.");
    assert!(!facts.can_confirm && facts.password.is_none());
}

#[test]
fn a_failed_plan_says_nothing_changed() {
    let reviews = reviewed(Err(StoreError::JobLost), Level::Basic);
    let facts = facts(&reviews, "en", ALLOWED);
    assert!(facts.failed && !facts.can_confirm);
    assert_eq!(facts.notes, ["Nothing was changed."]);
}

// --- the Advanced facts ---

#[test]
fn advanced_review_shows_exact_command() {
    let plan = plan_of(&sim(), &["vlc"]);
    let written: Vec<String> = plan
        .steps()
        .iter()
        .map(|s| s.display_for_reading())
        .collect();
    assert!(!written.is_empty());
    let reviews = reviewed(Ok(plan), Level::Advanced);
    let facts = facts(&reviews, "en", ALLOWED);
    let shown: Vec<String> = facts
        .details
        .as_ref()
        .unwrap()
        .sections
        .iter()
        .flat_map(|section| &section.rows)
        .filter_map(|row| match row {
            Row::Command { command, .. } => Some(command.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(shown, written);
    let texts = facts.details.unwrap().texts().join("\n");
    assert!(texts.contains("vlc") && texts.contains("3.0.21-8"));
}

#[test]
fn basic_closed_details_carry_no_command() {
    let reviews = reviewed(Ok(plan_of(&sim(), &["vlc"])), Level::Basic);
    for tag in ["en", "fr"] {
        let facts = facts(&reviews, tag, ALLOWED);
        assert!(facts.details.is_none());
        for text in basic_texts(&facts) {
            assert!(!text.contains("/nonexistent"), "{text}");
            assert!(!text.contains("vlc"), "{text}");
        }
    }
}

// --- the buttons and the keys ---

fn env<'a>(
    i18n: &'a I18n,
    actions: &'a ActionsState,
    layout: Layout,
    confirm: Result<(), ConfirmBlocked>,
) -> Env<'a> {
    Env {
        layout,
        i18n,
        confirm,
        actions,
        level: Level::Basic,
        sweep: 0.0,
    }
}

fn simulate<'a>(
    reviews: &Reviews,
    i18n: &'a I18n,
    layout: Layout,
    confirm: Result<(), ConfirmBlocked>,
    theme: &'a HyprnuxTheme,
) -> Simulator<'a, crate::app::Message> {
    Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1000.0, 800.0),
        around(
            iced::widget::text("The page").into(),
            reviews,
            &env(i18n, &ActionsState::default(), layout, confirm),
            theme,
        ),
    )
}

fn confirms(ui: Simulator<'_, crate::app::Message>) -> usize {
    ui.into_messages()
        .filter(|m| matches!(m, crate::app::Message::Action(ActionMsg::Confirm(_))))
        .count()
}

#[test]
fn confirm_disabled_when_refuse() {
    let i18n = I18n::builtin_for("en");
    let theme = HyprnuxTheme::new(false);
    let reviews = reviewed(Ok(plan_of(&sim(), &["vlc"])), Level::Basic);
    {
        let layout = Layout::Sheet;
        let mut ui = simulate(&reviews, &i18n, layout, BLOCKED, &theme);
        assert!(ui
            .find("Installing isn’t available in this version.")
            .is_ok());
        ui.click("Install").unwrap();
        assert_eq!(confirms(ui), 0, "{layout:?}");

        // The same review where a runner is allowed does send it.
        let mut ui = simulate(&reviews, &i18n, layout, ALLOWED, &theme);
        assert!(ui
            .find("Installing isn’t available in this version.")
            .is_err());
        ui.click("Install").unwrap();
        assert_eq!(confirms(ui), 1, "{layout:?}");
    }
}

/// The real pkexec without its helper, on screen: an install's review and
/// a removal's say the install assistant is not installed, in French and in
/// English, and a click on Install or Remove sends nothing. Fails while
/// either can be clicked or the text is another.
#[test]
fn install_and_remove_stay_off_without_the_helper() {
    let theme = HyprnuxTheme::new(false);
    let blocked = Runners::with_helper(crate::elevation::Elevation::Pkexec, || false).can_confirm();
    for (tag, text) in [
        ("fr", "L’assistant d’installation n’est pas installé."),
        ("en", "The install assistant is not installed."),
    ] {
        let i18n = I18n::builtin_for(tag);
        for (reviews, verb) in [
            (
                reviewed(Ok(plan_of(&sim(), &["vlc"])), Level::Basic),
                crate::i18n::keys::ACTION_VERB_INSTALL,
            ),
            (
                removal_reviewed(Ok(removal_plan()), Level::Basic),
                crate::i18n::keys::ACTION_VERB_REMOVE,
            ),
        ] {
            let verb = i18n.t(verb);
            let mut ui = simulate(&reviews, &i18n, Layout::Sheet, blocked, &theme);
            assert!(ui.find(text).is_ok(), "{tag} {verb}");
            ui.click(verb.as_str())
                .unwrap_or_else(|why| panic!("{tag} {verb}: {why:?}"));
            assert_eq!(confirms(ui), 0, "{tag} {verb}");

            // The same review where a runner is allowed does send it,
            // without the text.
            let mut ui = simulate(&reviews, &i18n, Layout::Sheet, ALLOWED, &theme);
            assert!(ui.find(text).is_err(), "{tag} {verb}");
            ui.click(verb.as_str())
                .unwrap_or_else(|why| panic!("{tag} {verb}: {why:?}"));
            assert_eq!(confirms(ui), 1, "{tag} {verb}");
        }
    }
}

#[test]
fn confirm_follows_the_runners_of_the_build() {
    assert_eq!(
        Runners::of(crate::elevation::Elevation::Refuse).can_confirm(),
        BLOCKED
    );
    let reviews = reviewed(Ok(plan_of(&sim(), &["vlc"])), Level::Basic);
    let refused = facts(
        &reviews,
        "en",
        Runners::of(crate::elevation::Elevation::Refuse).can_confirm(),
    );
    assert!(!refused.can_confirm && refused.reason.is_some());
}

/// The real pkexec without its helper: Install, Remove and « Mettre à jour
/// le système » stay off, and the review says the install assistant is
/// missing, in both languages and both levels. Fails while it says the
/// build cannot install, remove or update.
#[test]
fn a_missing_helper_keeps_install_and_remove_off_and_says_so() {
    let blocked = Runners::with_helper(crate::elevation::Elevation::Pkexec, || false).can_confirm();
    assert_eq!(blocked, Err(ConfirmBlocked::NoHelper));
    for (tag, basic, detail) in [
        (
            "en",
            "The install assistant is not installed.",
            "The hyprnux-store-helper package is not installed",
        ),
        (
            "fr",
            "L’assistant d’installation n’est pas installé.",
            "Le paquet hyprnux-store-helper n’est pas installé",
        ),
    ] {
        // An install, a removal and the system update: all go through
        // the helper.
        let review = |level| {
            [
                reviewed(Ok(plan_of(&sim(), &["vlc"])), level),
                removal_reviewed(Ok(removal_plan()), level),
                update_reviewed(Ok(update_plan(&sim())), level),
            ]
        };
        for reviews in review(Level::Basic) {
            let shown = facts(&reviews, tag, blocked);
            assert!(!shown.can_confirm, "{tag}");
            assert_eq!(shown.reason.as_deref(), Some(basic), "{tag}");
            assert!(shown.details.is_none());
        }
        for reviews in review(Level::Advanced) {
            let shown = facts(&reviews, tag, blocked);
            assert!(!shown.can_confirm, "{tag}");
            let texts = shown.details.unwrap().texts().join("\n");
            assert!(texts.contains(detail), "{tag}: {texts}");
        }
    }
}

#[test]
fn enter_does_not_confirm_review() {
    let i18n = I18n::builtin_for("en");
    let theme = HyprnuxTheme::new(false);
    let reviews = reviewed(Ok(plan_of(&sim(), &["vlc"])), Level::Basic);
    for layout in [Layout::Sheet, Layout::Dialog] {
        // Even where Install works, no focus is on it when the review
        // opens: Enter reaches nothing.
        let mut ui = simulate(&reviews, &i18n, layout, ALLOWED, &theme);
        ui.tap_key(Named::Enter);
        ui.tap_key(Named::Space);
        assert_eq!(confirms(ui), 0, "{layout:?}");
    }
    // And no shortcut of the window is Enter, or turns into the confirm.
    let enter = iced::keyboard::Key::Named(Named::Enter);
    assert_eq!(
        Shortcut::of(
            &enter,
            iced::keyboard::key::Physical::Code(iced::keyboard::key::Code::Enter),
            iced::keyboard::Modifiers::empty(),
        ),
        None
    );
    for shortcut in [
        Shortcut::FocusSearch,
        Shortcut::Back,
        Shortcut::Forward,
        Shortcut::Escape,
        Shortcut::Open(crate::ui::shortcuts::MainScreen::Discover),
        Shortcut::Open(crate::ui::shortcuts::MainScreen::Installed),
    ] {
        assert!(!matches!(key(shortcut), Some(ActionMsg::Confirm(_))));
    }
    assert!(matches!(
        key(Shortcut::Escape),
        Some(ActionMsg::CloseReview)
    ));
    assert!(key(Shortcut::Back).is_none());
}

#[test]
fn a_sheet_that_is_closed_draws_no_review() {
    let i18n = I18n::builtin_for("en");
    let theme = HyprnuxTheme::new(false);
    let mut ui = simulate(&Reviews::default(), &i18n, Layout::Sheet, ALLOWED, &theme);
    assert!(ui.find("The page").is_ok());
    assert!(ui.find("Before you continue").is_err());
}

#[test]
fn an_open_review_is_drawn_over_the_page() {
    let i18n = I18n::builtin_for("en");
    let theme = HyprnuxTheme::new(false);
    let reviews = reviewed(Ok(plan_of(&sim(), &["vlc"])), Level::Basic);
    for layout in [Layout::Sheet, Layout::Dialog] {
        let mut ui = simulate(&reviews, &i18n, layout, ALLOWED, &theme);
        assert!(ui.find("Fixture").is_ok(), "{layout:?}");
        if layout == Layout::Sheet {
            assert!(ui.find("Before you continue").is_ok());
            assert!(ui.find("1 item will be installed · 1.0 MB").is_ok());
        }
    }
}

// --- who gets the button ---

#[test]
fn install_hidden_without_capability() {
    let snapshot = crate::ui::test_snapshot("en");
    let item = snapshot
        .items
        .iter()
        .find(|item| item.card == Card::Install && !item.kind.is_system())
        .expect("an app to install in the fixtures");
    assert_eq!(
        crate::ui::cards::pill_for(item, crate::ui::cards::Pill::Page, false),
        crate::ui::cards::Pill::Hidden
    );
    assert_ne!(
        crate::ui::cards::pill_for(item, crate::ui::cards::Pill::Page, true),
        crate::ui::cards::Pill::Hidden
    );
    assert!(press(item, None, false).is_none());
}

#[test]
fn pressing_install_asks_for_the_review_of_the_apps_packages() {
    let snapshot = crate::ui::test_snapshot("en");
    let pressed = snapshot
        .items
        .iter()
        .filter(|item| item.card == Card::Install)
        .filter_map(|item| press(item, None, true).map(|message| (item, message)))
        .next()
        .expect("an installable app in the fixtures");
    match pressed.1 {
        crate::app::Message::Action(ActionMsg::Review(Intent::Install(targets), id)) => {
            assert!(!targets.is_empty());
            assert_eq!(id, Origin::Item(pressed.0.id.clone()));
        }
        other => panic!("{other:?}"),
    }
    // An app that is installed already has no review to open.
    let installed = snapshot
        .items
        .iter()
        .find(|item| item.card == Card::Open)
        .expect("an installed app");
    assert!(press(installed, None, true).is_none());
}

#[test]
fn the_review_variant_defaults_to_the_sheet() {
    assert_eq!(Layout::from_variant(None), Layout::Sheet);
    assert_eq!(Layout::from_variant(Some("nonsense")), Layout::Sheet);
    assert_eq!(Layout::from_variant(Some("dialog")), Layout::Dialog);
    assert_eq!(Layout::from_variant(Some("progress")), Layout::Progress);
    #[cfg(debug_assertions)]
    assert_eq!(Layout::VARIANTS[0], "sheet");
    // Only the progress sheet stays to follow the action it queued.
    let follows: Vec<bool> = [Layout::Sheet, Layout::Dialog, Layout::Progress]
        .map(Layout::follows_the_action)
        .to_vec();
    assert_eq!(follows, [false, false, true]);
}

// --- a removal ---

/// What the removal reviews of these tests are about: VLC's packages,
/// `gimp` and `babl` on the pacman-like sim, where both are installed.
fn removal_subject() -> Subject {
    Subject {
        intent: Intent::Remove(vec![name("gimp"), name("babl")], RemoveMode::WithOrphans),
        ..subject()
    }
}

fn removal_plan() -> Transaction {
    crate::planner::engine::plan_again(
        &Intent::Remove(vec![name("gimp"), name("babl")], RemoveMode::WithOrphans),
        &sim(),
        &CancelToken::new(),
    )
    .unwrap()
}

/// A removal review of "Fixture" at `level` whose plan is `result`.
fn removal_reviewed(result: PlanResult, level: Level) -> Reviews {
    let mut reviews = Reviews::default();
    let (id, _) = reviews.start("Fixture".into(), level, removal_subject());
    assert!(reviews.planned(id, done(result)));
    reviews
}

/// The review of a removal goes as an install's does: planning, made,
/// confirmed once into the action of the same intent. Fails if a removal
/// is confirmed as anything else, or twice.
#[test]
fn a_removal_review_is_planned_and_confirmed_once_as_a_removal() {
    let mut reviews = Reviews::default();
    let (id, _) = reviews.start("Fixture".into(), Level::Basic, removal_subject());
    assert!(matches!(reviews.open().unwrap().plan, Plan::Planning));
    assert!(facts(&reviews, "en", ALLOWED).busy);
    assert!(reviews.planned(id, done(Ok(removal_plan()))));
    let (subject, plan) = reviews.take_confirmed(id).expect("the plan, once");
    assert_eq!(
        subject.intent,
        Intent::Remove(vec![name("gimp"), name("babl")], RemoveMode::WithOrphans)
    );
    assert_eq!(plan.changes().len(), 2);
    assert!(reviews.take_confirmed(id).is_none());
}

/// « Retirer VLC »: what goes, in a count with the room it frees; the
/// destructive « Retirer »; the names only in the details.
#[test]
fn a_removal_says_what_goes_and_what_it_frees() {
    let reviews = removal_reviewed(Ok(removal_plan()), Level::Basic);
    let en = facts(&reviews, "en", ALLOWED);
    assert_eq!(en.title, "Remove Fixture");
    assert_eq!(en.subtitle, "Before you continue");
    assert_eq!(en.headline, "2 items will be removed · 2.1 MB freed");
    assert_eq!(en.confirm, "Remove");
    assert!(en.destructive && en.can_confirm);
    let fr = facts(&reviews, "fr", ALLOWED);
    assert_eq!(fr.title, "Retirer Fixture");
    assert_eq!(fr.headline, "2 éléments seront retirés · 2,1 Mo libérés");
    assert_eq!(fr.confirm, "Retirer");
    for tag in ["en", "fr"] {
        for confirm in [ALLOWED, BLOCKED] {
            let facts = facts(&reviews, tag, confirm);
            for text in basic_texts(&facts) {
                assert!(!text.contains("gimp") && !text.contains("babl"), "{text}");
                assert!(
                    forbidden_words(text.replace("Fixture", "").as_str()).is_empty(),
                    "{tag}: {text:?}"
                );
            }
        }
    }
    // An install is not destructive.
    let install = reviewed(Ok(plan_of(&sim(), &["vlc"])), Level::Basic);
    assert!(!facts(&install, "en", ALLOWED).destructive);
}

/// Where no runner may run, the removal's own reason; its details say the
/// exact helper verb and names.
#[test]
fn a_blocked_removal_says_why_and_details_name_the_helper_request() {
    let reviews = removal_reviewed(Ok(removal_plan()), Level::Advanced);
    let facts = facts(&reviews, "en", BLOCKED);
    assert!(!facts.can_confirm);
    assert_eq!(
        facts.reason.as_deref(),
        Some("Removing apps isn’t available in this version.")
    );
    let texts = facts.details.unwrap().texts().join("\n");
    assert!(texts.contains("gimp") && texts.contains("babl"), "{texts}");
}

/// A pacman removal's details: the remove entry point, and the verb with
/// the names the request carries.
#[test]
fn a_pacman_removal_details_its_helper_entry_point_and_request() {
    let plan = crate::backend::sim::fixtures::pacman_removal_plan(
        &pacman_like(SimCapabilities::ALL),
        1_000_000,
    );
    let reviews = removal_reviewed(Ok(plan), Level::Advanced);
    let facts = facts(&reviews, "en", ALLOWED);
    assert_eq!(facts.headline, "2 items will be removed · 2.0 MB freed");
    let details = facts.details.unwrap();
    let helper = details
        .sections
        .iter()
        .find(|section| section.heading.as_deref() == Some("Administrator helper"))
        .expect("the helper's section");
    assert_eq!(
        helper.rows,
        [
            Row::Command {
                runs_as: "Runs as administrator".into(),
                command: crate::elevation::entry_point(crate::helper::Family::Remove)
                    .display()
                    .to_string(),
            },
            Row::KeyValue("Request".into(), "remove vlc".into()),
        ]
    );
    let texts = details.texts().join("\n");
    assert!(
        texts.contains("/usr/bin/pacman --noprogressbar -Rs -- vlc"),
        "{texts}"
    );
}

/// A removal that would take a part of the system: refused in plain words,
/// the package named only in the details.
#[test]
fn a_protected_removal_is_refused_in_plain_words() {
    use crate::helper::protected::Protected;
    use crate::helper::protocol::Route;
    for (route, detail) in [
        (
            Route::Direct,
            "glibc is protected: the Store never removes it",
        ),
        (
            Route::Dependency,
            "pacman would also remove glibc, which is protected: the Store never removes it",
        ),
    ] {
        let refused = || {
            StoreError::Backend(BackendError::Protected(Box::new(Protected {
                name: name("glibc"),
                route,
            })))
        };
        let basic = removal_reviewed(Err(refused()), Level::Basic);
        let en = facts(&basic, "en", ALLOWED);
        assert!(en.failed && !en.can_confirm);
        assert_eq!(
            en.headline,
            "This app is needed by the computer, so it can’t be removed."
        );
        assert_eq!(en.notes, ["Nothing was changed."]);
        assert!(basic_texts(&en).iter().all(|text| !text.contains("glibc")));
        let fr = facts(&basic, "fr", ALLOWED);
        assert!(fr.headline.starts_with("Cette app est nécessaire"));
        let advanced = removal_reviewed(Err(refused()), Level::Advanced);
        let texts = facts(&advanced, "en", ALLOWED)
            .details
            .unwrap()
            .texts()
            .join("\n");
        assert_eq!(texts, detail);
    }
}

/// The sheet of a removal: its title, and « Remove » off with its reason
/// where no runner may run, sent once where one may.
#[test]
fn the_removal_sheet_confirms_only_where_a_runner_may_run() {
    let i18n = I18n::builtin_for("en");
    let theme = HyprnuxTheme::new(false);
    let reviews = removal_reviewed(Ok(removal_plan()), Level::Basic);
    let mut ui = simulate(&reviews, &i18n, Layout::Sheet, BLOCKED, &theme);
    assert!(ui.find("Remove Fixture").is_ok());
    assert!(ui
        .find("Removing apps isn’t available in this version.")
        .is_ok());
    ui.click("Remove").unwrap();
    assert_eq!(confirms(ui), 0);
    let mut ui = simulate(&reviews, &i18n, Layout::Sheet, ALLOWED, &theme);
    ui.click("Remove").unwrap();
    assert_eq!(confirms(ui), 1);
}

/// « Retirer » on an installed app asks for the review of its removal, only
/// where the source removes; an app to install and a part of the system
/// have none.
#[test]
fn pressing_remove_asks_for_the_review_of_the_installed_packages() {
    let snapshot = crate::ui::test_snapshot("en");
    let (item, message) = snapshot
        .items
        .iter()
        .filter_map(|item| press_remove(item, true).map(|message| (item, message)))
        .next()
        .expect("an installed app in the fixtures");
    match message {
        crate::app::Message::Action(ActionMsg::Review(Intent::Remove(targets, mode), id)) => {
            assert_eq!(Some(targets), remove_targets(item));
            // An ordinary removal takes what only the app needed with it.
            assert_eq!(mode, RemoveMode::WithOrphans);
            assert_eq!(id, Origin::Item(item.id.clone()));
        }
        other => panic!("{other:?}"),
    }
    assert!(item.installed && !item.kind.is_system());
    assert!(press_remove(item, false).is_none());
    for other in &snapshot.items {
        if other.kind.is_system() || !other.installed {
            assert!(remove_targets(other).is_none(), "{}", other.name);
        }
    }
}

// --- the system update ---

/// The system update on the pacman-like sim, where `gimp` has one.
fn update_subject() -> Subject {
    Subject {
        origin: Origin::System,
        intent: Intent::Update(UpdateScope::All),
        ..subject()
    }
}

fn update_plan(backend: &Arc<dyn Backend>) -> Transaction {
    crate::planner::engine::plan_again(
        &Intent::Update(UpdateScope::All),
        backend,
        &CancelToken::new(),
    )
    .unwrap()
}

/// An update review whose plan is `result`, titled as the window titles
/// the system's.
fn update_reviewed(result: PlanResult, level: Level) -> Reviews {
    let mut reviews = Reviews::default();
    let (id, _) = reviews.start("Update the system".into(), level, update_subject());
    assert!(reviews.planned(id, done(result)));
    reviews
}

/// « Mettre à jour le système » asks for the review of the whole system's
/// update, from the system and not from an app, only where the source
/// updates.
#[test]
fn pressing_update_asks_for_the_review_of_the_whole_system() {
    match press_update(true) {
        Some(crate::app::Message::Action(ActionMsg::Review(intent, origin))) => {
            assert_eq!(intent, Intent::Update(UpdateScope::All));
            assert_eq!(origin, Origin::System);
        }
        other => panic!("{other:?}"),
    }
    assert!(press_update(false).is_none());
}

/// « Mettre à jour le système »: how many updates and how much to
/// download, « Mettre à jour » to confirm, no name in Basic; confirmed
/// once as the update.
#[test]
fn an_update_says_how_many_and_how_much_to_download() {
    let reviews = update_reviewed(Ok(update_plan(&sim())), Level::Basic);
    let en = facts(&reviews, "en", ALLOWED);
    assert_eq!(en.title, "Update the system");
    assert_eq!(en.headline, "1 update · 1.0 MB to download");
    assert_eq!(en.confirm, "Update");
    assert!(en.can_confirm && !en.destructive);
    assert!(en.password.is_some());
    let fr = facts(&reviews, "fr", ALLOWED);
    assert_eq!(fr.title, "Mettre à jour le système");
    assert_eq!(fr.headline, "1 mise à jour · 1,0 Mo à télécharger");
    assert_eq!(fr.confirm, "Mettre à jour");
    for tag in ["en", "fr"] {
        for confirm in [ALLOWED, BLOCKED] {
            let facts = facts(&reviews, tag, confirm);
            for text in basic_texts(&facts) {
                assert!(!text.contains("gimp"), "{text}");
                assert_eq!(forbidden_words(text), Vec::<&str>::new(), "{tag}: {text:?}");
            }
        }
    }
    let mut reviews = Reviews::default();
    let (id, _) = reviews.start("Update the system".into(), Level::Basic, update_subject());
    assert!(reviews.planned(id, done(Ok(update_plan(&sim())))));
    let (subject, plan) = reviews.take_confirmed(id).expect("the plan, once");
    assert_eq!(subject.intent, Intent::Update(UpdateScope::All));
    assert_eq!(subject.origin, Origin::System);
    assert_eq!(plan.changes().len(), 1);
    assert!(reviews.take_confirmed(id).is_none());
}

/// Where no runner may run, the update's own reason, as an install's.
#[test]
fn a_blocked_update_says_why() {
    let reviews = update_reviewed(Ok(update_plan(&sim())), Level::Basic);
    let facts = facts(&reviews, "en", BLOCKED);
    assert!(!facts.can_confirm);
    assert_eq!(
        facts.reason.as_deref(),
        Some("Updating the system isn’t available in this version.")
    );
}

/// An up-to-date system: said so, nothing to confirm.
#[test]
fn an_up_to_date_system_confirms_nothing() {
    let reviews = update_reviewed(Ok(update_plan(&sim_with(&[]))), Level::Basic);
    let facts = facts(&reviews, "en", ALLOWED);
    assert_eq!(facts.headline, "Your computer is up to date.");
    assert!(!facts.can_confirm && facts.password.is_none());
}

/// An update that would take a part of the system from elsewhere, or
/// replace one: refused in plain words, the package named only in the
/// details.
#[test]
fn a_protected_update_is_refused_in_plain_words() {
    use crate::helper::protected::Protected;
    use crate::helper::protocol::Route;
    for (route, detail) in [
        (
            Route::OtherRepository,
            "pacman would take glibc, which is protected, from a repository outside its own: the Store never does",
        ),
        (
            Route::Replacement,
            "pacman would replace or remove glibc, which is protected: the Store never removes it",
        ),
    ] {
        let refused = || {
            StoreError::Backend(BackendError::Protected(Box::new(Protected {
                name: name("glibc"),
                route,
            })))
        };
        let basic = update_reviewed(Err(refused()), Level::Basic);
        let en = facts(&basic, "en", ALLOWED);
        assert!(en.failed && !en.can_confirm);
        assert_eq!(
            en.headline,
            "This update would change something the computer needs: not possible here."
        );
        assert!(basic_texts(&en).iter().all(|text| !text.contains("glibc")));
        let advanced = update_reviewed(Err(refused()), Level::Advanced);
        let texts = facts(&advanced, "en", ALLOWED)
            .details
            .unwrap()
            .texts()
            .join("\n");
        assert_eq!(texts, detail);
    }
}

/// An update of one app, which pacman cannot make alone, says that the
/// whole computer has to be updated, in both languages, and offers « Tout
/// mettre à jour »: its button asks for the review of the whole system's
/// update. Fails while the review shows the generic « could not work out
/// what this needs » or has no such button.
#[test]
fn a_partial_update_says_the_whole_system_is_needed_and_offers_it() {
    let theme = HyprnuxTheme::new(false);
    let pacman = pacman_like(SimCapabilities::ALL);
    let refused = || {
        let error = Updater::plan_update(
            &pacman,
            &UpdateScope::Only(vec![name("gimp")]),
            &CancelToken::new(),
        )
        .unwrap_err();
        StoreError::Backend(error)
    };
    for (tag, basic, detail, button, generic) in [
        (
            "en",
            "To update this app, the whole computer has to be updated.",
            "pacman never updates only part of the system: a partial update is not supported.",
            "Update everything",
            "The Store couldn’t work out",
        ),
        (
            "fr",
            "Pour mettre à jour cette app, il faut tout mettre à jour.",
            "pacman ne met jamais à jour une partie seulement du système : une mise à jour partielle n’est pas prise en charge.",
            "Tout mettre à jour",
            "impossible de savoir",
        ),
    ] {
        let typography = |text: &str| {
            if tag == "fr" {
                french_typography(text)
            } else {
                text.to_string()
            }
        };
        let (basic, detail) = (typography(basic), typography(detail));
        let reviews = update_reviewed(Err(refused()), Level::Basic);
        let shown = facts(&reviews, tag, ALLOWED);
        assert!(shown.failed && !shown.can_confirm);
        assert_eq!(shown.headline, basic);
        assert!(!shown.headline.contains(generic));
        assert_eq!(shown.update_all.as_deref(), Some(button));
        assert_eq!(forbidden_words(&shown.headline), Vec::<&str>::new());
        let advanced = update_reviewed(Err(refused()), Level::Advanced);
        let texts = facts(&advanced, tag, ALLOWED)
            .details
            .unwrap()
            .texts()
            .join("\n");
        assert_eq!(texts, detail);

        let i18n = I18n::builtin_for(tag);
        let mut ui = simulate(&reviews, &i18n, Layout::Sheet, ALLOWED, &theme);
        ui.click(button).unwrap();
        assert!(ui.into_messages().any(|message| matches!(
            message,
            crate::app::Message::Action(ActionMsg::Review(
                Intent::Update(UpdateScope::All),
                Origin::System
            ))
        )));
    }
    // Any other refusal keeps the generic text and offers nothing more.
    let other = update_reviewed(
        Err(StoreError::Backend(BackendError::Refused("busy".into()))),
        Level::Basic,
    );
    assert_eq!(facts(&other, "en", ALLOWED).update_all, None);
}

/// A pacman update's Advanced: every package at its new version, the
/// exact command, the disk it takes, the update entry point and its
/// request, `sysupgrade` with no name.
#[test]
fn a_pacman_update_details_its_list_and_helper_request() {
    let plan = crate::backend::sim::fixtures::pacman_update_plan(
        &pacman_like(SimCapabilities::ALL),
        1_000_000,
        -1_500_000,
    );
    let reviews = update_reviewed(Ok(plan), Level::Advanced);
    let facts = facts(&reviews, "en", ALLOWED);
    assert_eq!(facts.headline, "2 updates · 2.0 MB to download");
    let details = facts.details.unwrap();
    let helper = details
        .sections
        .iter()
        .find(|section| section.heading.as_deref() == Some("Administrator helper"))
        .expect("the helper's section");
    assert_eq!(
        helper.rows,
        [
            Row::Command {
                runs_as: "Runs as administrator".into(),
                command: crate::elevation::entry_point(crate::helper::Family::Update)
                    .display()
                    .to_string(),
            },
            Row::KeyValue("Request".into(), "sysupgrade".into()),
        ]
    );
    let texts = details.texts().join("\n");
    for shown in [
        "gimp",
        "3.0.4-2",
        "babl",
        "0.1.114-1",
        "/usr/bin/pacman -Syu --needed",
        "Disk space",
        "−1.5 MB",
    ] {
        assert!(texts.contains(shown), "{shown}: {texts}");
    }
}

// --- Flatpak ---

/// What a Flatpak offer asks of a button, what the review says an app may
/// reach, and the badge of an app only the system holds. The permissions
/// are written by hand, after the metadata Flathub publishes (Firefox's
/// shape); the real outputs are recorded later on the bench.
#[cfg(feature = "net")]
mod flatpak_tests {
    use hyprnux_ui::icons::IconName;
    use hyprnux_ui::theme::HyprnuxTheme;
    use iced_test::Simulator;

    use crate::actions::Origin;
    use crate::backend::flatpak::PermissionSummary;
    use crate::backend::transaction::flatpak_plan_for_tests;
    use crate::backend::types::InstallReason;
    use crate::catalog::merge::{Entry, PackageEntry};
    use crate::catalog::snapshot::{Card, Item, ItemSource};
    use crate::catalog::{Listing, Offering, PackageKey, Status};
    use crate::i18n::keys::Key;
    use crate::i18n::wording::{forbidden_words, promise_words};
    use crate::i18n::{keys, I18n};
    use crate::ident::{FlatpakInstallation, RemoteName, SourceId};
    use crate::planner::action::{Intent, RemoveMode};
    use crate::ui::level::Level;
    use crate::ui::review::flatpak::{
        is_system_only, permissions_block, system_badge, Access, Permissions,
    };
    use crate::ui::review::view::{around, Env};
    use crate::ui::review::{press, press_remove, ActionMsg, Layout, Reviews};

    const USER: FlatpakInstallation = FlatpakInstallation::User;
    const SYSTEM: FlatpakInstallation = FlatpakInstallation::System;
    const FIREFOX: &str = "app/org.mozilla.firefox/x86_64/stable";

    fn key(installation: FlatpakInstallation, remote: &str, reference: &str) -> PackageKey {
        PackageKey::Flatpak {
            installation,
            remote: remote.parse().unwrap(),
            flatpak_ref: reference.parse().unwrap(),
        }
    }

    fn available(key: PackageKey) -> Offering {
        Offering::new(
            key,
            Status::Available {
                version: "128.0".into(),
            },
            Listing::default(),
        )
    }

    fn installed(key: PackageKey) -> Offering {
        Offering::new(
            key,
            Status::Installed {
                version: "128.0".into(),
                reason: InstallReason::Explicit,
                offered: Some("128.0".into()),
                update: false,
            },
            Listing::default(),
        )
    }

    /// An item of the fixtures turned into one held by these offerings,
    /// offered by `sources`.
    fn item(offerings: Vec<Offering>, sources: &[SourceId], card: Card) -> Item {
        let mut item = crate::ui::test_snapshot("en")
            .items
            .iter()
            .find(|item| !item.kind.is_system())
            .expect("an app in the fixtures")
            .clone();
        item.installed = offerings.iter().any(Offering::is_installed);
        item.entry = Entry::Package(PackageEntry {
            offerings,
            kind: item.kind,
            reason: item.reason,
            install_date: None,
            license: None,
            updated_at: None,
        });
        item.sources = sources
            .iter()
            .map(|&source| ItemSource {
                source,
                repos: Vec::new(),
            })
            .collect();
        item.card = card;
        item
    }

    /// The review a press asked for, as its parts. An install is asked for
    /// everyone (the review reads who it is for), a removal for the person.
    fn asked(message: Option<crate::app::Message>) -> (Intent, Origin, RemoteName) {
        match message {
            Some(crate::app::Message::Action(ActionMsg::ReviewFlatpak(
                intent,
                origin,
                remote,
                installation,
            ))) => {
                let expected = match intent {
                    Intent::Install(_) => crate::ident::FlatpakInstallation::System,
                    _ => crate::ident::FlatpakInstallation::User,
                };
                assert_eq!(installation, expected);
                (intent, origin, remote)
            }
            other => panic!("not a Flatpak review: {other:?}"),
        }
    }

    // --- the targets ---

    #[test]
    fn a_flatpak_offer_in_the_user_installation_asks_for_its_review() {
        let item = item(
            vec![available(key(USER, "flathub", FIREFOX))],
            &[SourceId::Flatpak],
            Card::Install,
        );
        let (intent, origin, remote) = asked(press(&item, None, true));
        match intent {
            Intent::Install(names) => {
                assert_eq!(names.len(), 1);
                assert_eq!(names[0].to_string(), "org.mozilla.firefox");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(origin, Origin::Item(item.id.clone()));
        assert_eq!(remote.as_str(), "flathub");
        // Where the source does not install, the button keeps its old way.
        assert!(press(&item, None, false).is_none());
    }

    #[test]
    fn an_offer_of_the_system_installation_has_no_button_and_a_badge() {
        // Only the system holds it, to be installed (a system remote) or
        // already installed: no button asks for a review of either.
        let to_install = item(
            vec![available(key(SYSTEM, "flathub", FIREFOX))],
            &[SourceId::Flatpak],
            Card::Install,
        );
        assert!(press(&to_install, None, true).is_none());
        assert!(press(&to_install, Some(SourceId::Flatpak), true).is_none());
        assert!(is_system_only(&to_install));

        let held = item(
            vec![installed(key(SYSTEM, "flathub", FIREFOX))],
            &[SourceId::Flatpak],
            Card::Open,
        );
        assert!(held.installed);
        assert!(press_remove(&held, true).is_none());
        assert!(press(&held, None, true).is_none());
        assert!(is_system_only(&held));

        // The badge says it in the person's words.
        let i18n = I18n::builtin_for("en");
        let theme = HyprnuxTheme::new(false);
        let label = i18n.t(keys::FLATPAK_SYSTEM_BADGE);
        assert!(!label.is_empty());
        let badge = system_badge::<crate::app::Message>(&i18n, &theme);
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(600.0, 200.0),
            badge,
        );
        assert!(ui.find(label.as_str()).is_ok());
    }

    #[test]
    fn the_badge_shows_only_where_the_person_has_no_copy() {
        let both = item(
            vec![
                installed(key(SYSTEM, "flathub", FIREFOX)),
                installed(key(USER, "flathub", FIREFOX)),
            ],
            &[SourceId::Flatpak],
            Card::Open,
        );
        assert!(!is_system_only(&both));
        let none = item(
            vec![available(key(USER, "flathub", FIREFOX))],
            &[SourceId::Flatpak],
            Card::Install,
        );
        assert!(!is_system_only(&none));
    }

    #[test]
    fn removing_an_app_held_by_the_user_and_the_system_targets_only_the_user() {
        let user = installed(key(USER, "flathub", FIREFOX));
        let system = installed(key(SYSTEM, "flathub", FIREFOX));
        // In either order: the offerings of an item are not sorted for us.
        for offerings in [
            vec![user.clone(), system.clone()],
            vec![system.clone(), user.clone()],
        ] {
            let item = item(offerings, &[SourceId::Flatpak], Card::Open);
            let (intent, origin, remote) = asked(press_remove(&item, true));
            match intent {
                Intent::Remove(names, mode) => {
                    assert_eq!(names.len(), 1);
                    assert_eq!(names[0].to_string(), "org.mozilla.firefox");
                    assert_eq!(mode, RemoveMode::WithOrphans);
                }
                other => panic!("{other:?}"),
            }
            assert_eq!(origin, Origin::Item(item.id.clone()));
            assert_eq!(remote.as_str(), "flathub");
            assert!(press_remove(&item, false).is_none());
        }
    }

    #[test]
    fn the_system_copy_is_never_the_target_when_the_user_has_it_available_only() {
        // The person's installation offers it, the system holds it: an
        // Install asks for the person's copy (it is not installed there),
        // a removal asks for nothing (the person has none to remove).
        let item = item(
            vec![
                available(key(USER, "flathub", FIREFOX)),
                installed(key(SYSTEM, "flathub", FIREFOX)),
            ],
            &[SourceId::Flatpak],
            Card::Install,
        );
        let (intent, _, remote) = asked(press(&item, None, true));
        assert!(matches!(intent, Intent::Install(_)));
        assert_eq!(remote.as_str(), "flathub");
        assert!(press_remove(&item, true).is_none());
    }

    #[test]
    fn flathub_and_the_stable_branch_come_first_whatever_the_order() {
        let offerings = [
            key(USER, "mirror", FIREFOX),
            key(USER, "flathub", "app/org.mozilla.firefox/x86_64/beta"),
            key(USER, "flathub", FIREFOX),
        ];
        // Every order of the same offerings gives the same target.
        for rotation in 0..offerings.len() {
            let mut keys = offerings.to_vec();
            keys.rotate_left(rotation);
            let item = item(
                keys.into_iter().map(available).collect(),
                &[SourceId::Flatpak],
                Card::Install,
            );
            let (_, _, remote) = asked(press(&item, None, true));
            assert_eq!(remote.as_str(), "flathub", "{rotation}");
        }
        // Without Flathub's stable branch, Flathub's other branch still
        // comes before another remote.
        let item = item(
            vec![
                available(key(USER, "mirror", FIREFOX)),
                available(key(USER, "flathub", "app/org.mozilla.firefox/x86_64/beta")),
            ],
            &[SourceId::Flatpak],
            Card::Install,
        );
        let (_, _, remote) = asked(press(&item, None, true));
        assert_eq!(remote.as_str(), "flathub");
    }

    #[test]
    fn a_runtime_is_no_target() {
        let runtime = "runtime/org.freedesktop.Platform/x86_64/23.08";
        let item = item(
            vec![available(key(USER, "flathub", runtime))],
            &[SourceId::Flatpak],
            Card::Install,
        );
        assert!(press(&item, None, true).is_none());
        let held = item_installed(runtime);
        assert!(press_remove(&held, true).is_none());
    }

    fn item_installed(reference: &str) -> Item {
        item(
            vec![installed(key(USER, "flathub", reference))],
            &[SourceId::Flatpak],
            Card::Open,
        )
    }

    #[test]
    fn a_removal_of_a_user_app_is_asked_of_its_own_remote() {
        let held = item_installed(FIREFOX);
        let (_, _, remote) = asked(press_remove(&held, true));
        assert_eq!(remote.as_str(), "flathub");
        // A part of the system has no such button, whatever it holds.
        let mut system = held.clone();
        system.kind = crate::catalog::Kind::System;
        assert!(press_remove(&system, true).is_none());
    }

    /// The installation a plan changes is read off its runs: the
    /// system's when one of them is for everyone, the person's otherwise,
    /// whatever the run is. What a retry keeps. Fails on an install or a
    /// removal for everyone read as the person's, or the other way round.
    #[test]
    fn the_installation_of_a_plan_is_where_its_runs_change_things() {
        use crate::backend::transaction::{
            flatpak_everyone_plan_for_tests, flatpak_removal_plan_for_tests,
        };
        use crate::ui::review::flatpak::installation_of;

        assert_eq!(installation_of(&flatpak_plan_for_tests(None, false)), USER);
        assert_eq!(
            installation_of(&flatpak_everyone_plan_for_tests(None)),
            SYSTEM
        );
        assert_eq!(installation_of(&flatpak_removal_plan_for_tests(USER)), USER);
        assert_eq!(
            installation_of(&flatpak_removal_plan_for_tests(SYSTEM)),
            SYSTEM
        );
    }

    #[test]
    fn a_flatpak_offer_is_never_the_one_a_button_takes_unless_it_is_shown() {
        let both = item(
            vec![
                available(PackageKey::Pacman {
                    repo: Some("extra".parse().unwrap()),
                    name: "firefox".parse().unwrap(),
                }),
                available(key(USER, "flathub", FIREFOX)),
            ],
            &[SourceId::Pacman, SourceId::Flatpak],
            Card::Install,
        );
        // By the order of the sources, the official one is the offer: the
        // button asks for pacman's review.
        match press(&both, None, true) {
            Some(crate::app::Message::Action(ActionMsg::Review(Intent::Install(names), _))) => {
                assert_eq!(names[0].to_string(), "firefox");
            }
            other => panic!("{other:?}"),
        }
        // Only the person's own choice of Flatpak's offer asks for Flatpak's.
        let (_, _, remote) = asked(press(&both, Some(SourceId::Flatpak), true));
        assert_eq!(remote.as_str(), "flathub");
    }

    // --- the permissions ---

    /// Firefox's shape (written by hand, after the metadata Flathub
    /// publishes): the network, a few places, every device, sound, the
    /// older display system, smart cards and three bus names.
    fn firefox() -> PermissionSummary {
        PermissionSummary {
            network: true,
            filesystems: vec![
                "xdg-download".into(),
                "~/.mozilla:create".into(),
                "/run/.heim_org.h5l.kcm-socket".into(),
                "xdg-run/speech-dispatcher:ro".into(),
            ],
            devices: vec!["all".into(), "dri".into()],
            sockets: vec![
                "pcsc".into(),
                "pulseaudio".into(),
                "fallback-x11".into(),
                "wayland".into(),
                "x11".into(),
            ],
            session_bus_names: vec![
                "org.freedesktop.Notifications".into(),
                "org.freedesktop.ScreenSaver".into(),
                "org.mpris.MediaPlayer2.firefox.*".into(),
            ],
            session_bus_talk: 3,
            secrets_sockets: true,
            ..PermissionSummary::default()
        }
    }

    fn texts(permissions: &Permissions) -> Vec<&str> {
        permissions.lines.iter().map(|l| l.text.as_str()).collect()
    }

    #[test]
    fn the_permissions_are_said_in_plain_words() {
        let i18n = I18n::builtin_for("en");
        let said = Permissions::of(&firefox(), false, Level::Basic, &i18n);
        // What reaches the smart cards is a wide access, first in the list.
        let expected = [
            i18n.t(keys::REVIEW_FLATPAK_SECRETS),
            i18n.t(keys::REVIEW_FLATPAK_NETWORK),
            i18n.t_count_with(keys::REVIEW_FLATPAK_FILES_SOME, 4, &[]),
            i18n.t(keys::REVIEW_FLATPAK_DEVICES_ALL),
            i18n.t(keys::REVIEW_FLATPAK_SOUND),
            i18n.t(keys::REVIEW_FLATPAK_SCREEN),
            i18n.t(keys::REVIEW_FLATPAK_PROGRAMS),
        ];
        assert_eq!(texts(&said), expected.each_ref().map(String::as_str));
        // The smart cards and every device are wide ones; the network is not.
        let wide: Vec<bool> = said.lines.iter().map(|l| l.wide).collect();
        assert_eq!(wide, [true, false, false, true, false, false, false]);
        assert!(said.added.is_none());
        assert_eq!(said.unreviewed, i18n.t(keys::REVIEW_FLATPAK_UNREVIEWED));
    }

    #[test]
    fn the_whole_home_folder_and_the_whole_computer_are_wide_accesses() {
        let i18n = I18n::builtin_for("en");
        // The metadata names both in `filesystems` too: they are said once,
        // by their own line, and not counted as other places.
        let summary = PermissionSummary {
            filesystems: vec!["home".into(), "host:ro".into(), "!xdg-download".into()],
            unrestricted_home: true,
            host_filesystem: true,
            ..PermissionSummary::default()
        };
        let said = Permissions::of(&summary, false, Level::Basic, &i18n);
        assert_eq!(
            texts(&said),
            [
                i18n.t(keys::REVIEW_FLATPAK_FILES_ALL).as_str(),
                i18n.t(keys::REVIEW_FLATPAK_FILES_HOME).as_str(),
            ]
        );
        assert!(said.lines.iter().all(|line| line.wide));
    }

    #[test]
    fn an_app_that_reaches_nothing_special_says_so() {
        let i18n = I18n::builtin_for("en");
        let none = i18n.t(keys::REVIEW_FLATPAK_NONE);
        for summary in [
            PermissionSummary::default(),
            // What almost every app asks for: the window, the graphics.
            PermissionSummary {
                devices: vec!["dri".into()],
                sockets: vec!["wayland".into(), "fallback-x11".into()],
                ..PermissionSummary::default()
            },
            // A denial grants nothing.
            PermissionSummary {
                devices: vec!["!all".into()],
                sockets: vec!["!x11".into()],
                filesystems: vec!["!host".into()],
                ..PermissionSummary::default()
            },
        ] {
            let said = Permissions::of(&summary, false, Level::Basic, &i18n);
            assert_eq!(texts(&said), [none.as_str()], "{summary:?}");
        }
    }

    /// `PermissionSummary::unlisted`: an app whose metadata asks for what
    /// the store does not read (`[Policy Tracker3]`, `[USB Devices]`, …) is
    /// never said to reach nothing, alone or merged with another app.
    #[test]
    fn what_the_store_does_not_read_is_never_nothing() {
        for tag in ["en", "fr"] {
            let i18n = I18n::builtin_for(tag);
            let unlisted = i18n.t(keys::REVIEW_FLATPAK_UNLISTED);
            let only = PermissionSummary {
                unlisted: true,
                ..PermissionSummary::default()
            };
            let said = Permissions::of(&only, false, Level::Basic, &i18n);
            assert_eq!(texts(&said), [unlisted.as_str()], "{tag}");
            let both = Access::merged([(&PermissionSummary::default(), false), (&only, false)]);
            let said = Permissions::of(&both.unwrap().summary, false, Level::Basic, &i18n);
            assert_eq!(texts(&said), [unlisted.as_str()], "{tag}");
        }
    }

    #[test]
    fn an_update_that_asks_for_more_shows_the_banner() {
        let (i18n, theme) = (I18n::builtin_for("en"), HyprnuxTheme::new(false));
        let banner = i18n.t(keys::REVIEW_FLATPAK_ADDED);
        let said = Permissions::of(&firefox(), true, Level::Basic, &i18n);
        assert_eq!(said.added.as_deref(), Some(banner.as_str()));
        let drawn = |added| {
            let block = permissions_block::<crate::app::Message>(
                &firefox(),
                added,
                Level::Basic,
                &i18n,
                &theme,
            );
            Simulator::with_size(
                iced::Settings::default(),
                iced::Size::new(800.0, 900.0),
                block,
            )
        };
        assert!(drawn(true).find(banner.as_str()).is_ok());
        assert!(drawn(false).find(banner.as_str()).is_err());
    }

    #[test]
    fn several_apps_say_everything_any_of_them_reaches() {
        let home = PermissionSummary {
            unrestricted_home: true,
            filesystems: vec!["home".into()],
            ..PermissionSummary::default()
        };
        let quiet = PermissionSummary::default();
        let all = Access::merged([(&quiet, false), (&home, true), (&firefox(), false)])
            .expect("three apps");
        assert!(all.added, "the banner shows when any of them asks for more");
        assert!(all.summary.unrestricted_home);
        assert!(all.summary.network);
        assert_eq!(all.summary.devices, ["all", "dri"]);
        assert_eq!(all.summary.session_bus_talk, 3);
        assert_eq!(all.summary.session_bus_names, firefox().session_bus_names);
        assert!(all.summary.secrets_sockets && !all.summary.escapes_sandbox);
        // The order does not change what is said.
        let other = Access::merged([(&firefox(), false), (&home, true), (&quiet, false)]).unwrap();
        assert_eq!(other.added, all.added);
        assert_eq!(other.summary.network, all.summary.network);
        assert!(other.summary.unrestricted_home);
        // Nothing to say for no step with permissions.
        assert!(Access::merged([]).is_none());
    }

    #[test]
    fn one_app_with_a_cut_list_cuts_what_several_apps_say() {
        let cut = PermissionSummary {
            truncated: true,
            ..PermissionSummary::default()
        };
        let whole = firefox();
        // Whichever is first, the whole says there is more.
        let cut_first = Access::merged([(&cut, false), (&whole, false)]).unwrap();
        let cut_last = Access::merged([(&whole, false), (&cut, false)]).unwrap();
        assert!(cut_first.summary.truncated && cut_last.summary.truncated);
        // And none cut says nothing of the kind.
        let all_whole = Access::merged([(&whole, false), (&whole, false)]).unwrap();
        assert!(!all_whole.summary.truncated);
    }

    #[test]
    fn a_plan_with_no_flatpak_step_has_no_permissions() {
        // A pacman plan (and a removal, which carries none) shows no block.
        let plan = super::plan_of(&super::sim(), &["vlc"]);
        assert!(Access::of(&plan).is_none());
        let reviews = super::reviewed(Ok(plan), Level::Advanced);
        assert!(Access::of_review(reviews.open().unwrap()).is_none());
        let mut planning = crate::ui::review::Reviews::default();
        let _started = planning.start("Fixture".into(), Level::Basic, super::subject());
        assert!(Access::of_review(planning.open().unwrap()).is_none());
    }

    /// The sheet of `reviews` as a person sees it, its permissions said at
    /// `level`, in a window tall enough for all of it.
    fn review_sheet<'a>(
        reviews: &Reviews,
        level: Level,
        i18n: &'a I18n,
        theme: &'a HyprnuxTheme,
    ) -> Simulator<'a, crate::app::Message> {
        let actions = crate::actions::ActionsState::default();
        let env = Env {
            layout: Layout::Sheet,
            i18n,
            confirm: super::ALLOWED,
            actions: &actions,
            level,
            sweep: 0.0,
        };
        Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1000.0, 2400.0),
            around(iced::widget::text("The page").into(), reviews, &env, theme),
        )
    }

    /// The whole way a Flatpak plan takes to the screen: the permissions of
    /// its step (`Access::of`), the block of the review, the sheet. Fails
    /// while a step's permissions or its « asks for more » banner are not
    /// drawn at either level, the raw values show in Basic, or a plan with
    /// no permissions draws a block.
    #[test]
    fn the_review_of_a_flatpak_plan_draws_what_its_step_reaches() {
        let (i18n, theme) = (I18n::builtin_for("en"), HyprnuxTheme::new(false));
        let install = i18n.t(keys::ACTION_VERB_INSTALL);
        // The block's heading is engraved (a canvas) and the raw values'
        // heading is drawn in capitals: the simulator finds neither as the
        // key says it, so the block is found by its plain note.
        let block = i18n.t(keys::REVIEW_FLATPAK_UNREVIEWED);
        let network = i18n.t(keys::REVIEW_FLATPAK_NETWORK);
        let banner = i18n.t(keys::REVIEW_FLATPAK_ADDED);
        let raw_heading = i18n.t(keys::REVIEW_FLATPAK_ADVANCED_HEADING).to_uppercase();

        // A step that carries Firefox's permissions, for an update that asks
        // for more.
        let access = Access::of(&flatpak_plan_for_tests(Some(firefox()), true))
            .expect("a Flatpak step with permissions");
        assert!(access.added);
        assert!(access.summary.network);
        assert_eq!(access.summary, firefox());

        for level in [Level::Basic, Level::Advanced] {
            let plan = flatpak_plan_for_tests(Some(firefox()), true);
            let reviews = super::reviewed(Ok(plan), level);
            let mut ui = review_sheet(&reviews, level, &i18n, &theme);
            assert!(ui.find(install.as_str()).is_ok(), "{level:?}: no sheet");
            assert!(ui.find(block.as_str()).is_ok(), "{level:?}");
            assert!(ui.find(network.as_str()).is_ok(), "{level:?}");
            assert!(ui.find(banner.as_str()).is_ok(), "{level:?}");
            // The level of the sheet is the level of the block.
            assert_eq!(
                ui.find(raw_heading.as_str()).is_ok(),
                level.is_advanced(),
                "{level:?}"
            );
        }

        // A step with no permissions to say, and no update that asks for
        // more: the sheet is there, and no block is.
        let bare = flatpak_plan_for_tests(None, false);
        assert!(Access::of(&bare).is_none());
        for level in [Level::Basic, Level::Advanced] {
            let reviews = super::reviewed(Ok(flatpak_plan_for_tests(None, false)), level);
            assert!(Access::of_review(reviews.open().unwrap()).is_none());
            let mut ui = review_sheet(&reviews, level, &i18n, &theme);
            assert!(ui.find(install.as_str()).is_ok(), "{level:?}: no sheet");
            assert!(ui.find(block.as_str()).is_err(), "{level:?}");
            assert!(ui.find(network.as_str()).is_err(), "{level:?}");
        }
    }

    /// What the box of an install's review says under it, in
    /// both languages: for an administrator whose box is unchecked, that the
    /// app is for every account on this computer, and, when Flathub is added
    /// for the whole machine, that line too; nothing of either once the box
    /// is checked, for a standard account (which keeps its own line), when
    /// the settings say only me, and for a removal. Fails while a line is
    /// missing where it is due, or shown where it is not.
    #[test]
    fn the_box_of_an_install_says_who_it_is_for_and_when_flathub_is_added() {
        use crate::ui::review::flatpak::{FlatpakAsk, ForWhom};

        let everyone = |only_me, adds_flathub| {
            Some(ForWhom::Everyone {
                only_me,
                adds_flathub,
            })
        };
        // (for whom, the phrase shown, the Flathub line shown, the admin-only line shown)
        let cases = [
            (everyone(false, false), true, false, false),
            (everyone(false, true), true, true, false),
            (everyone(true, false), false, false, false),
            // Carried by a stale flag: the box checked adds nothing for anyone.
            (everyone(true, true), false, false, false),
            (Some(ForWhom::Standard), false, false, true),
            (Some(ForWhom::Me), false, false, false),
            (None, false, false, false),
        ];
        let theme = HyprnuxTheme::new(false);
        for tag in ["en", "fr"] {
            let i18n = I18n::builtin_for(tag);
            let only_me = i18n.t(keys::REVIEW_FLATPAK_ONLY_ME);
            let phrase = i18n.t(keys::REVIEW_FLATPAK_FOR_EVERYONE);
            let adds = i18n.t(keys::REVIEW_FLATPAK_ADDS_FLATHUB);
            let admin_only = i18n.t(keys::REVIEW_FLATPAK_ADMIN_ONLY);
            for (for_whom, says_phrase, says_adds, says_admin_only) in cases {
                let mut reviews =
                    super::reviewed(Ok(flatpak_plan_for_tests(None, false)), Level::Basic);
                reviews.set_flatpak(FlatpakAsk {
                    remote: "flathub".parse().unwrap(),
                    for_whom,
                });
                let mut ui = review_sheet(&reviews, Level::Basic, &i18n, &theme);
                let label = format!("{tag}: {for_whom:?}");
                let has_box =
                    matches!(for_whom, Some(ForWhom::Everyone { .. } | ForWhom::Standard));
                assert_eq!(ui.find(only_me.as_str()).is_ok(), has_box, "{label}");
                assert_eq!(ui.find(phrase.as_str()).is_ok(), says_phrase, "{label}");
                assert_eq!(ui.find(adds.as_str()).is_ok(), says_adds, "{label}");
                assert_eq!(
                    ui.find(admin_only.as_str()).is_ok(),
                    says_admin_only,
                    "{label}"
                );
            }
        }
        // The two lines, worded as the project manager fixed them.
        let (en, fr) = (I18n::builtin_for("en"), I18n::builtin_for("fr"));
        assert_eq!(
            en.t(keys::REVIEW_FLATPAK_FOR_EVERYONE),
            "For every account on this computer"
        );
        assert_eq!(
            fr.t(keys::REVIEW_FLATPAK_FOR_EVERYONE),
            "Pour tous les comptes de cet ordinateur"
        );
        assert_eq!(
            en.t(keys::REVIEW_FLATPAK_ADDS_FLATHUB),
            "Flathub will also be added for every account on this computer."
        );
        assert_eq!(
            fr.t(keys::REVIEW_FLATPAK_ADDS_FLATHUB),
            "Flathub sera aussi ajouté pour tous les comptes de cet ordinateur."
        );
    }

    /// The words an install that fell back to the person says, in
    /// both languages. Basic is one plain line (the French one has its
    /// no-break space before the colon), with none of the words Basic never
    /// uses; Advanced adds the exact reason after it, a different one for
    /// each reason the store can tell apart. An app that does not
    /// come from Flathub has its own Basic line (the source is fine), the
    /// three other reasons share the one about the source. Fails while the
    /// review says nothing, the same thing whatever the reason, or the source
    /// is blamed for an app that does not come from Flathub.
    #[test]
    fn the_words_of_an_install_for_the_person_only_say_it_and_why() {
        use crate::backend::flatpak::EveryoneRefused::{Disabled, Elsewhere, NotFlathub, Unsigned};
        use crate::ui::review::flatpak::ForWhom;

        let en = I18n::builtin_for("en");
        let fr = I18n::builtin_for("fr");
        let basic_en = "For you only: the source for everyone can\u{2019}t be used.";
        let basic_fr = "Pour vous seulement\u{a0}: la source pour tout le monde est inutilisable.";
        let not_flathub_en = "For you only: this app doesn\u{2019}t come from Flathub.";
        let not_flathub_fr = "Pour vous seulement\u{a0}: cette app ne vient pas de Flathub.";
        let details_en = [
            (
                Elsewhere,
                "The \u{201c}flathub\u{201d} source of the whole computer points to another address than Flathub\u{2019}s. The store does not use it and does not repair it.",
            ),
            (
                Unsigned,
                "The \u{201c}flathub\u{201d} source of the whole computer does not check signatures. The store does not use it and does not repair it.",
            ),
            (
                Disabled,
                "The \u{201c}flathub\u{201d} source of the whole computer is switched off. The store does not use it and does not switch it back on.",
            ),
            (
                NotFlathub,
                "This app does not come from Flathub, and only Flathub apps are installed for everyone.",
            ),
        ];
        let details_fr = [
            (
                Elsewhere,
                "La source \u{ab} flathub \u{bb} de tout l\u{2019}ordinateur pointe vers une autre adresse que celle de Flathub. La boutique ne s\u{2019}en sert pas et ne la r\u{e9}pare pas.",
            ),
            (
                Unsigned,
                "La source \u{ab} flathub \u{bb} de tout l\u{2019}ordinateur ne v\u{e9}rifie pas les signatures. La boutique ne s\u{2019}en sert pas et ne la r\u{e9}pare pas.",
            ),
            (
                Disabled,
                "La source \u{ab} flathub \u{bb} de tout l\u{2019}ordinateur est d\u{e9}sactiv\u{e9}e. La boutique ne s\u{2019}en sert pas et ne la r\u{e9}active pas.",
            ),
            (
                NotFlathub,
                "Cette app ne vient pas de Flathub, et seules les apps de Flathub s\u{2019}installent pour tout le monde.",
            ),
        ];
        for (i18n, basic, not_flathub, details, french) in [
            (&en, basic_en, not_flathub_en, details_en, false),
            (&fr, basic_fr, not_flathub_fr, details_fr, true),
        ] {
            let mut said = Vec::new();
            for (why, detail) in details {
                // The line about the source, except for an app not from Flathub.
                let basic = if why == NotFlathub {
                    not_flathub
                } else {
                    basic
                };
                let detail = if french {
                    crate::i18n::french_typography(detail)
                } else {
                    detail.to_string()
                };
                let for_whom = ForWhom::FellBack(why);
                let texts = |level: Level| -> Vec<String> {
                    for_whom
                        .lines_under_the_box(level, i18n)
                        .into_iter()
                        .map(|(text, _)| text)
                        .collect()
                };
                // Basic: the one plain line of that reason.
                assert_eq!(texts(Level::Basic), [basic], "{why:?}");
                assert!(forbidden_words(basic).is_empty(), "{basic}");
                // Advanced: that line, then the reason.
                assert_eq!(
                    texts(Level::Advanced),
                    [basic.to_string(), detail.clone()],
                    "{why:?}"
                );
                said.push(detail);
            }
            // The two Basic lines are not one.
            assert_ne!(basic, not_flathub);
            // Four reasons, four sentences.
            said.sort();
            said.dedup();
            assert_eq!(said.len(), 4);
        }
    }

    /// The sheet draws it. A review that fell back shows the line
    /// at both levels and the reason in Advanced only, and no box; the
    /// other forms of who an install is for show none of it. An
    /// app that does not come from Flathub shows its own line and never the
    /// one about the source; the three other reasons show the one about the
    /// source and never the one about the app. Both languages. Fails while
    /// the sheet draws nothing of the fallback, or the same line for every
    /// reason.
    #[test]
    fn the_sheet_of_an_install_that_fell_back_draws_the_line_and_in_advanced_the_reason() {
        use crate::backend::flatpak::EveryoneRefused::{Disabled, Elsewhere, NotFlathub, Unsigned};
        use crate::ui::review::flatpak::{FlatpakAsk, ForWhom};

        const SOURCE: Key = keys::REVIEW_FLATPAK_FELL_BACK_BASIC;
        const APP: Key = keys::REVIEW_FLATPAK_FELL_BACK_BASIC_NOT_FLATHUB;
        let basics = [SOURCE, APP];
        let details = [
            keys::REVIEW_FLATPAK_FELL_BACK_DETAIL_ELSEWHERE,
            keys::REVIEW_FLATPAK_FELL_BACK_DETAIL_UNSIGNED,
            keys::REVIEW_FLATPAK_FELL_BACK_DETAIL_DISABLED,
            keys::REVIEW_FLATPAK_FELL_BACK_DETAIL_NOT_FLATHUB,
        ];
        let theme = HyprnuxTheme::new(false);
        let flathub: RemoteName = "flathub".parse().unwrap();
        let fell_back = |why, basic, detail| (ForWhom::FellBack(why), Some((basic, detail)), false);
        let cases = [
            fell_back(Elsewhere, SOURCE, details[0]),
            fell_back(Unsigned, SOURCE, details[1]),
            fell_back(Disabled, SOURCE, details[2]),
            fell_back(NotFlathub, APP, details[3]),
            (ForWhom::Me, None, false),
            (
                ForWhom::Everyone {
                    only_me: false,
                    adds_flathub: false,
                },
                None,
                true,
            ),
            (
                ForWhom::Everyone {
                    only_me: true,
                    adds_flathub: false,
                },
                None,
                true,
            ),
            (ForWhom::Standard, None, true),
        ];
        for tag in ["en", "fr"] {
            let i18n = I18n::builtin_for(tag);
            let only_me = i18n.t(keys::REVIEW_FLATPAK_ONLY_ME);
            let admin_only = i18n.t(keys::REVIEW_FLATPAK_ADMIN_ONLY);
            for (for_whom, lines, has_box) in cases {
                for level in [Level::Basic, Level::Advanced] {
                    let mut reviews =
                        super::reviewed(Ok(flatpak_plan_for_tests(None, false)), level);
                    reviews.set_flatpak(FlatpakAsk {
                        remote: flathub.clone(),
                        for_whom: Some(for_whom),
                    });
                    let mut ui = review_sheet(&reviews, level, &i18n, &theme);
                    let what = format!("{tag}: {for_whom:?} {level:?}");
                    for basic in basics {
                        let says = lines.is_some_and(|(shown, _)| shown == basic);
                        let text = i18n.t(basic);
                        assert_eq!(ui.find(text.as_str()).is_ok(), says, "{what}: {text}");
                    }
                    for detail in details {
                        let says =
                            level.is_advanced() && lines.is_some_and(|(_, shown)| shown == detail);
                        let text = i18n.t(detail);
                        assert_eq!(ui.find(text.as_str()).is_ok(), says, "{what}: {text}");
                    }
                    assert_eq!(ui.find(only_me.as_str()).is_ok(), has_box, "{what}");
                    assert_eq!(
                        ui.find(admin_only.as_str()).is_ok(),
                        for_whom == ForWhom::Standard,
                        "{what}"
                    );
                }
            }
        }
    }

    /// The lines under the box come from one function, each with
    /// its style: every form of who an install is for, in order, the sentence
    /// in the body style and the exact reason after it in the caption style,
    /// Advanced only. The Basic sentence of a fallback is about
    /// the source, except for an app that does not come from Flathub. Fails if
    /// a case says another line, another order, another style, or nothing.
    #[test]
    fn the_lines_under_the_box_come_from_one_place_with_their_styles() {
        use crate::backend::flatpak::EveryoneRefused::{NotFlathub, Unsigned};
        use crate::ui::review::flatpak::{ForWhom, LineStyle};

        let i18n = I18n::builtin_for("en");
        let sentence = |key: Key| (i18n.t(key), LineStyle::Sentence);
        let detail = |key: Key| (i18n.t(key), LineStyle::Detail);
        let everyone = |only_me, adds_flathub| ForWhom::Everyone {
            only_me,
            adds_flathub,
        };
        // (for whom, level, the lines).
        let cases = [
            (ForWhom::Me, Level::Advanced, vec![]),
            (everyone(true, true), Level::Advanced, vec![]),
            (
                everyone(false, false),
                Level::Basic,
                vec![sentence(keys::REVIEW_FLATPAK_FOR_EVERYONE)],
            ),
            (
                everyone(false, true),
                Level::Basic,
                vec![
                    sentence(keys::REVIEW_FLATPAK_FOR_EVERYONE),
                    sentence(keys::REVIEW_FLATPAK_ADDS_FLATHUB),
                ],
            ),
            (
                ForWhom::Standard,
                Level::Basic,
                vec![sentence(keys::REVIEW_FLATPAK_ADMIN_ONLY)],
            ),
            (
                ForWhom::FellBack(Unsigned),
                Level::Basic,
                vec![sentence(keys::REVIEW_FLATPAK_FELL_BACK_BASIC)],
            ),
            (
                ForWhom::FellBack(Unsigned),
                Level::Advanced,
                vec![
                    sentence(keys::REVIEW_FLATPAK_FELL_BACK_BASIC),
                    detail(keys::REVIEW_FLATPAK_FELL_BACK_DETAIL_UNSIGNED),
                ],
            ),
            (
                ForWhom::FellBack(NotFlathub),
                Level::Basic,
                vec![sentence(keys::REVIEW_FLATPAK_FELL_BACK_BASIC_NOT_FLATHUB)],
            ),
            (
                ForWhom::FellBack(NotFlathub),
                Level::Advanced,
                vec![
                    sentence(keys::REVIEW_FLATPAK_FELL_BACK_BASIC_NOT_FLATHUB),
                    detail(keys::REVIEW_FLATPAK_FELL_BACK_DETAIL_NOT_FLATHUB),
                ],
            ),
        ];
        for (for_whom, level, lines) in cases {
            let said = for_whom.lines_under_the_box(level, &i18n);
            assert_eq!(said, lines, "{for_whom:?} {level:?}");
        }
    }

    /// The Advanced facts of an install: the command a person could type,
    /// then the two runs that really start (the download alone, then the
    /// deployment alone), none of them twice. Basic carries none.
    #[test]
    fn advanced_lists_the_two_runs_of_a_flatpak_install_under_its_command() {
        let plan = flatpak_plan_for_tests(None, false);
        let step = &plan.steps()[0];
        let typed = step.display_for_reading();
        let runs = step.details();
        assert_eq!(runs.len(), 2);
        assert!(runs[0].contains("--no-deploy") && runs[1].contains("--no-pull"));
        assert!(!runs.contains(&typed));

        let reviews = super::reviewed(Ok(plan.clone()), Level::Advanced);
        let facts = super::facts(&reviews, "en", super::ALLOWED);
        let commands: Vec<String> = facts
            .details
            .as_ref()
            .expect("the details are open in Advanced")
            .sections
            .iter()
            .flat_map(|section| &section.rows)
            .filter_map(|row| match row {
                super::Row::Command { command, .. } => Some(command.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(commands, [typed, runs[0].clone(), runs[1].clone()]);

        let reviews = super::reviewed(Ok(plan), Level::Basic);
        let facts = super::facts(&reviews, "en", super::ALLOWED);
        assert!(facts.details.is_none());
        for text in super::basic_texts(&facts) {
            assert!(
                !text.contains("--no-deploy") && !text.contains("--no-pull"),
                "{text}"
            );
        }
    }

    #[test]
    fn basic_says_no_raw_value_and_advanced_says_each_one() {
        let i18n = I18n::builtin_for("en");
        let basic = Permissions::of(&firefox(), false, Level::Basic, &i18n);
        assert!(basic.raw.is_empty() && basic.raw_heading.is_none());
        let every = basic.all().join("\n");
        for raw in ["xdg-download", "pcsc", "fallback-x11", "~/.mozilla"] {
            assert!(!every.contains(raw), "{raw}: {every}");
        }

        let advanced = Permissions::of(&firefox(), false, Level::Advanced, &i18n);
        assert!(advanced.raw_heading.is_some());
        let values: Vec<&str> = advanced.raw.iter().map(|r| r.value.as_str()).collect();
        assert_eq!(values.len(), 8);
        assert_eq!(values[0], i18n.t(keys::REVIEW_FLATPAK_ADVANCED_YES));
        assert_eq!(
            values[1],
            "xdg-download, ~/.mozilla:create, /run/.heim_org.h5l.kcm-socket, xdg-run/speech-dispatcher:ro"
        );
        assert_eq!(values[2], "all, dri");
        assert_eq!(values[3], "pcsc, pulseaudio, fallback-x11, wayland, x11");
        // The bus names themselves, not how many there are.
        assert_eq!(
            values[4],
            "org.freedesktop.Notifications, org.freedesktop.ScreenSaver, org.mpris.MediaPlayer2.firefox.*"
        );
        let none = i18n.t(keys::REVIEW_FLATPAK_ADVANCED_NONE);
        assert_eq!(&values[5..], [none.as_str(), none.as_str(), none.as_str()]);
        // The plain lines are the same at both levels.
        assert_eq!(texts(&basic), texts(&advanced));
        // A value that is none says so.
        let nothing = Permissions::of(&PermissionSummary::default(), false, Level::Advanced, &i18n);
        let none = i18n.t(keys::REVIEW_FLATPAK_ADVANCED_NONE);
        assert_eq!(
            nothing.raw[0].value,
            i18n.t(keys::REVIEW_FLATPAK_ADVANCED_NO)
        );
        assert_eq!(nothing.raw[1].value, none);
    }

    #[test]
    fn what_an_app_writes_is_shown_as_text_cut_and_cleaned() {
        let i18n = I18n::builtin_for("en");
        let long = format!("/home/x/{}", "a".repeat(500));
        let summary = PermissionSummary {
            // A bidi override and a line break, as a hostile app may write.
            filesystems: vec![long, "xdg-\u{202e}download\n".into(), "~/secret.png".into()],
            sockets: (0..100).map(|n| format!("socket-{n}")).collect(),
            ..PermissionSummary::default()
        };
        let said = Permissions::of(&summary, false, Level::Advanced, &i18n);
        let files = &said.raw[1].value;
        let first = files.split(", ").next().unwrap();
        assert_eq!(first.chars().count(), 81, "80 characters and the cut mark");
        assert!(first.ends_with('…'));
        assert!(files.contains("xdg-download"), "{files}");
        assert!(
            !files.contains('\u{202e}') && !files.contains('\n'),
            "{files:?}"
        );
        // At most 24 values, then the cut mark.
        let sockets = &said.raw[3].value;
        assert_eq!(sockets.split(", ").count(), 25);
        assert!(sockets.ends_with('…') && sockets.contains("socket-23"));
        assert!(!sockets.contains("socket-24"));
        // Nothing opens: a path of the metadata is a word, and the plain
        // lines count places, never name them.
        let basic = Permissions::of(&summary, false, Level::Basic, &i18n);
        assert!(!basic.all().join("\n").contains("secret.png"));
    }

    /// `PermissionSummary::truncated`: the backend cut or left out a value
    /// to stay within its bounds, so the review does not look complete.
    #[test]
    fn a_cut_list_says_there_is_more_and_a_whole_one_does_not() {
        let (i18n_en, theme) = (I18n::builtin_for("en"), HyprnuxTheme::new(false));
        let cut = PermissionSummary {
            truncated: true,
            ..firefox()
        };
        for tag in ["en", "fr"] {
            let i18n = I18n::builtin_for(tag);
            let more = i18n.t(keys::REVIEW_FLATPAK_MORE);
            let none = i18n.t(keys::REVIEW_FLATPAK_NONE);
            assert!(!more.is_empty() && more != none, "{tag}");
            for level in [Level::Basic, Level::Advanced] {
                let whole = Permissions::of(&firefox(), false, level, &i18n);
                assert!(!texts(&whole).contains(&more.as_str()), "{tag} {level:?}");

                // The same plain lines, then the one that says there is more.
                let said = Permissions::of(&cut, false, level, &i18n);
                let mut expected = texts(&whole);
                expected.push(more.as_str());
                assert_eq!(texts(&said), expected, "{tag} {level:?}");
            }
            // Nothing special in what was kept is not « nothing »: what
            // was cut may have been the rest.
            let nothing = PermissionSummary {
                truncated: true,
                ..PermissionSummary::default()
            };
            let said = Permissions::of(&nothing, false, Level::Basic, &i18n);
            assert_eq!(texts(&said), [more.as_str()], "{tag}");
        }
        // The line is drawn.
        let more = i18n_en.t(keys::REVIEW_FLATPAK_MORE);
        let drawn = |summary: &PermissionSummary| {
            let block = permissions_block::<crate::app::Message>(
                summary,
                false,
                Level::Basic,
                &i18n_en,
                &theme,
            );
            Simulator::with_size(
                iced::Settings::default(),
                iced::Size::new(800.0, 1200.0),
                block,
            )
        };
        assert!(drawn(&cut).find(more.as_str()).is_ok());
        assert!(drawn(&firefox()).find(more.as_str()).is_err());
    }

    #[test]
    fn a_cut_summary_ends_every_raw_list_with_the_cut_mark() {
        let i18n = I18n::builtin_for("en");
        let cut = PermissionSummary {
            truncated: true,
            ..firefox()
        };
        let said = Permissions::of(&cut, false, Level::Advanced, &i18n);
        let values: Vec<&str> = said.raw.iter().map(|r| r.value.as_str()).collect();
        assert_eq!(values.len(), 8);
        // The lists keep what they hold and end with the mark; the network
        // is not a list.
        assert_eq!(values[0], i18n.t(keys::REVIEW_FLATPAK_ADVANCED_YES));
        assert_eq!(
            values[1],
            "xdg-download, ~/.mozilla:create, /run/.heim_org.h5l.kcm-socket, xdg-run/speech-dispatcher:ro, …"
        );
        assert_eq!(values[2], "all, dri, …");
        assert_eq!(values[3], "pcsc, pulseaudio, fallback-x11, wayland, x11, …");
        assert_eq!(
            values[4],
            "org.freedesktop.Notifications, org.freedesktop.ScreenSaver, org.mpris.MediaPlayer2.firefox.*, …"
        );
        assert_eq!(&values[5..], ["…", "…", "…"]);

        // A list that is also cut at the screen gets the mark once.
        let long = PermissionSummary {
            sockets: (0..100).map(|n| format!("socket-{n}")).collect(),
            truncated: true,
            ..PermissionSummary::default()
        };
        let said = Permissions::of(&long, false, Level::Advanced, &i18n);
        let sockets = &said.raw[3].value;
        assert_eq!(sockets.split(", ").count(), 25);
        assert!(
            sockets.ends_with(", …") && !sockets.ends_with("…, …"),
            "{sockets}"
        );

        // An empty list of a cut summary may have lost all it had: it is
        // not « none ».
        let empty = PermissionSummary {
            truncated: true,
            ..PermissionSummary::default()
        };
        let said = Permissions::of(&empty, false, Level::Advanced, &i18n);
        let none = i18n.t(keys::REVIEW_FLATPAK_ADVANCED_NONE);
        for raw in &said.raw[1..] {
            assert_eq!(raw.value, "…");
            assert_ne!(raw.value, none);
        }

        // A summary that was not cut has no mark, and says « none ».
        let whole = Permissions::of(&firefox(), false, Level::Advanced, &i18n);
        assert!(whole.raw.iter().all(|raw| !raw.value.contains('…')));
        let nothing = Permissions::of(&PermissionSummary::default(), false, Level::Advanced, &i18n);
        assert_eq!(nothing.raw[1].value, none);
    }

    #[test]
    fn basic_words_are_plain_in_both_languages_and_promise_nothing() {
        let wide = PermissionSummary {
            unrestricted_home: true,
            host_filesystem: true,
            ..firefox()
        };
        // Cut summaries: the line that says there is more is read too, with
        // other lines and alone.
        let cut = PermissionSummary {
            truncated: true,
            ..firefox()
        };
        let cut_empty = PermissionSummary {
            truncated: true,
            ..PermissionSummary::default()
        };
        let out = every_flag();
        for tag in ["en", "fr"] {
            let i18n = I18n::builtin_for(tag);
            let more = i18n.t(keys::REVIEW_FLATPAK_MORE);
            for summary in [
                firefox(),
                wide.clone(),
                PermissionSummary::default(),
                cut.clone(),
                cut_empty.clone(),
                out.clone(),
            ] {
                for added in [false, true] {
                    let said = Permissions::of(&summary, added, Level::Basic, &i18n);
                    // Said when, and only when, the summary was cut.
                    assert_eq!(
                        said.all().contains(&more.as_str()),
                        summary.truncated,
                        "{tag}: {summary:?}"
                    );
                    for text in said.all() {
                        assert!(!text.is_empty(), "{tag}");
                        assert!(forbidden_words(text).is_empty(), "{tag}: {text:?}");
                        assert!(promise_words(text).is_empty(), "{tag}: {text:?}");
                        let lower = text.to_lowercase();
                        for word in ["remote", "dépôt", "paquet", "package", "repository"] {
                            assert!(!lower.contains(word), "{tag}: {text:?}");
                        }
                    }
                }
            }
        }
    }

    // --- what lets an app out of its own space ---

    /// Every flag the backend reads before any bound, raised, and the two
    /// features that have a plain line. No list holds anything: the flags
    /// are all the summary says.
    fn every_flag() -> PermissionSummary {
        PermissionSummary {
            escapes_sandbox: true,
            devel: true,
            secrets_sockets: true,
            starts_with_session: true,
            printing: true,
            features: vec!["bluetooth".into(), "devel".into()],
            ..PermissionSummary::default()
        }
    }

    #[test]
    fn each_way_out_of_the_apps_own_space_is_a_wide_line_at_the_head() {
        let i18n = I18n::builtin_for("en");
        let none = i18n.t(keys::REVIEW_FLATPAK_NONE);
        let cases: [(Key, PermissionSummary, &str); 4] = [
            (
                keys::REVIEW_FLATPAK_ESCAPES,
                PermissionSummary {
                    escapes_sandbox: true,
                    ..PermissionSummary::default()
                },
                "escapes_sandbox",
            ),
            (
                keys::REVIEW_FLATPAK_DEVEL,
                PermissionSummary {
                    devel: true,
                    ..PermissionSummary::default()
                },
                "devel",
            ),
            (
                keys::REVIEW_FLATPAK_SECRETS,
                PermissionSummary {
                    secrets_sockets: true,
                    ..PermissionSummary::default()
                },
                "secrets_sockets",
            ),
            (
                keys::REVIEW_FLATPAK_STARTUP,
                PermissionSummary {
                    starts_with_session: true,
                    ..PermissionSummary::default()
                },
                "starts_with_session",
            ),
        ];
        for (key, summary, flag) in cases {
            let wanted = i18n.t(key);
            for level in [Level::Basic, Level::Advanced] {
                let said = Permissions::of(&summary, false, level, &i18n);
                // The flag's line, a warning, and never « nothing special ».
                assert_eq!(texts(&said), [wanted.as_str()], "{flag} {level:?}");
                assert!(said.lines[0].wide, "{flag}");
                assert_eq!(said.lines[0].icon, IconName::Warning, "{flag}");
                assert!(!said.all().contains(&none.as_str()), "{flag}");
            }
            // A cut summary says it too, and the flag is still the first line.
            let cut = PermissionSummary {
                truncated: true,
                ..summary.clone()
            };
            let said = Permissions::of(&cut, false, Level::Basic, &i18n);
            assert_eq!(said.lines[0].text, wanted, "{flag}");
            assert_eq!(said.lines.len(), 2, "{flag}");
        }
        // The four are different words.
        let all = Permissions::of(&every_flag(), false, Level::Basic, &i18n);
        let mut words = texts(&all);
        words.sort_unstable();
        words.dedup();
        assert_eq!(words.len(), all.lines.len());
    }

    #[test]
    fn the_flagged_lines_come_before_every_other_line() {
        let i18n = I18n::builtin_for("en");
        let summary = PermissionSummary {
            network: true,
            unrestricted_home: true,
            filesystems: vec!["home".into(), "xdg-config/autostart:create".into()],
            devices: vec!["all".into()],
            sockets: vec!["pulseaudio".into(), "ssh-auth".into(), "x11".into()],
            session_bus_names: vec!["org.freedesktop.Flatpak".into()],
            session_bus_talk: 1,
            ..every_flag()
        };
        let said = Permissions::of(&summary, false, Level::Basic, &i18n);
        let expected = [
            i18n.t(keys::REVIEW_FLATPAK_ESCAPES),
            i18n.t(keys::REVIEW_FLATPAK_DEVEL),
            i18n.t(keys::REVIEW_FLATPAK_SECRETS),
            i18n.t(keys::REVIEW_FLATPAK_STARTUP),
            i18n.t(keys::REVIEW_FLATPAK_NETWORK),
            i18n.t(keys::REVIEW_FLATPAK_FILES_HOME),
            i18n.t_count_with(keys::REVIEW_FLATPAK_FILES_SOME, 1, &[]),
            i18n.t(keys::REVIEW_FLATPAK_DEVICES_ALL),
            i18n.t(keys::REVIEW_FLATPAK_PRINTING),
            i18n.t(keys::REVIEW_FLATPAK_HARDWARE),
            i18n.t(keys::REVIEW_FLATPAK_SOUND),
            i18n.t(keys::REVIEW_FLATPAK_SCREEN),
            i18n.t(keys::REVIEW_FLATPAK_PROGRAMS),
        ];
        assert_eq!(texts(&said), expected.each_ref().map(String::as_str));
        let wide: Vec<bool> = said.lines.iter().map(|l| l.wide).collect();
        assert_eq!(
            wide,
            [true, true, true, true, false, true, false, true, false, false, false, false, false]
        );
    }

    #[test]
    fn printing_and_bluetooth_are_plain_lines_and_the_other_features_are_none() {
        let i18n = I18n::builtin_for("en");
        let printing = PermissionSummary {
            printing: true,
            ..PermissionSummary::default()
        };
        let said = Permissions::of(&printing, false, Level::Basic, &i18n);
        assert_eq!(
            texts(&said),
            [i18n.t(keys::REVIEW_FLATPAK_PRINTING).as_str()]
        );
        assert!(!said.lines[0].wide);
        assert_eq!(said.lines[0].icon, IconName::Printer);
        for feature in ["bluetooth", "canbus"] {
            let hardware = PermissionSummary {
                features: vec![feature.into()],
                ..PermissionSummary::default()
            };
            let said = Permissions::of(&hardware, false, Level::Basic, &i18n);
            assert_eq!(
                texts(&said),
                [i18n.t(keys::REVIEW_FLATPAK_HARDWARE).as_str()],
                "{feature}"
            );
            assert!(!said.lines[0].wide, "{feature}");
        }
        // Without a flag or a bus name, these features say nothing special.
        let quiet = PermissionSummary {
            features: vec!["multiarch".into(), "per-app-dev-shm".into()],
            ..PermissionSummary::default()
        };
        let said = Permissions::of(&quiet, false, Level::Basic, &i18n);
        assert_eq!(texts(&said), [i18n.t(keys::REVIEW_FLATPAK_NONE).as_str()]);
    }

    #[test]
    fn a_bus_name_alone_says_other_programs() {
        let i18n = I18n::builtin_for("en");
        let programs = i18n.t(keys::REVIEW_FLATPAK_PROGRAMS);
        for summary in [
            PermissionSummary {
                system_bus_names: vec!["org.freedesktop.login1".into()],
                ..PermissionSummary::default()
            },
            PermissionSummary {
                session_bus_names: vec!["org.freedesktop.Notifications".into()],
                ..PermissionSummary::default()
            },
        ] {
            let said = Permissions::of(&summary, false, Level::Basic, &i18n);
            assert_eq!(texts(&said), [programs.as_str()]);
        }
    }

    #[test]
    fn several_apps_keep_every_flag_and_every_name_any_of_them_has() {
        let a = PermissionSummary {
            escapes_sandbox: true,
            session_bus_names: vec!["org.freedesktop.Flatpak".into()],
            session_bus_talk: 1,
            features: vec!["devel".into()],
            persistent: vec![".ssh".into()],
            ..PermissionSummary::default()
        };
        let b = PermissionSummary {
            devel: true,
            secrets_sockets: true,
            printing: true,
            starts_with_session: true,
            session_bus_names: vec!["org.freedesktop.Flatpak".into(), "org.x.Y".into()],
            session_bus_talk: 2,
            system_bus_names: vec!["org.freedesktop.systemd1".into()],
            system_bus_talk: 1,
            features: vec!["canbus".into()],
            ..PermissionSummary::default()
        };
        for parts in [[(&a, false), (&b, false)], [(&b, false), (&a, false)]] {
            let all = Access::merged(parts).unwrap().summary;
            assert!(
                all.escapes_sandbox
                    && all.devel
                    && all.secrets_sockets
                    && all.printing
                    && all.starts_with_session
            );
            assert_eq!(all.session_bus_names.len(), 2);
            assert_eq!(all.system_bus_names, ["org.freedesktop.systemd1"]);
            assert_eq!((all.session_bus_talk, all.system_bus_talk), (3, 1));
            assert_eq!(all.features.len(), 2);
            assert_eq!(all.persistent, [".ssh"]);
        }
    }

    #[test]
    fn advanced_lists_the_bus_names_and_says_when_some_are_missing() {
        let i18n = I18n::builtin_for("en");
        let none = i18n.t(keys::REVIEW_FLATPAK_ADVANCED_NONE);
        let summary = PermissionSummary {
            session_bus_names: vec!["org.freedesktop.Flatpak".into(), "org.x.Y".into()],
            session_bus_talk: 2,
            system_bus_names: vec!["org.freedesktop.systemd1".into()],
            system_bus_talk: 1,
            features: vec!["devel".into()],
            persistent: vec![".ssh".into(), ".gnupg".into()],
            ..PermissionSummary::default()
        };
        let said = Permissions::of(&summary, false, Level::Advanced, &i18n);
        let value = |label: Key| {
            said.raw
                .iter()
                .find(|raw| raw.label == i18n.t(label))
                .map(|raw| raw.value.clone())
                .unwrap_or_else(|| panic!("{}", label.path()))
        };
        assert_eq!(
            value(keys::REVIEW_FLATPAK_ADVANCED_LABEL_SESSION_BUS),
            "org.freedesktop.Flatpak, org.x.Y"
        );
        assert_eq!(
            value(keys::REVIEW_FLATPAK_ADVANCED_LABEL_SYSTEM_BUS),
            "org.freedesktop.systemd1"
        );
        assert_eq!(value(keys::REVIEW_FLATPAK_ADVANCED_LABEL_FEATURES), "devel");
        assert_eq!(
            value(keys::REVIEW_FLATPAK_ADVANCED_LABEL_PERSISTENT),
            ".ssh, .gnupg"
        );
        // More names than the list holds (the backend kept the first ones):
        // the row ends with the cut mark, the count being known.
        let more = PermissionSummary {
            session_bus_names: vec!["org.x.Y".into()],
            session_bus_talk: 40,
            ..PermissionSummary::default()
        };
        let said = Permissions::of(&more, false, Level::Advanced, &i18n);
        let session = said
            .raw
            .iter()
            .find(|raw| raw.label == i18n.t(keys::REVIEW_FLATPAK_ADVANCED_LABEL_SESSION_BUS))
            .unwrap();
        assert_eq!(session.value, "org.x.Y, …");
        // None at all: « none », and no other row is the mark.
        let said = Permissions::of(&PermissionSummary::default(), false, Level::Advanced, &i18n);
        assert!(said.raw[4..].iter().all(|raw| raw.value == none));
        // Basic shows no name.
        let basic = Permissions::of(&summary, false, Level::Basic, &i18n);
        assert!(!basic.all().join("\n").contains("org.x.Y"));
    }

    /// A line or paragraph separator, an Arabic letter mark, the
    /// Mongolian vowel separator and the tag characters draw nothing or
    /// break the line: none reaches the screen.
    #[test]
    fn separators_marks_and_tags_of_the_metadata_never_reach_the_screen() {
        let i18n = I18n::builtin_for("en");
        for c in [
            '\u{2028}',
            '\u{2029}',
            '\u{61c}',
            '\u{180e}',
            '\u{e0000}',
            '\u{e0041}',
            '\u{e007f}',
            '\u{ad}',
            '\u{2060}',
            '\u{202e}',
            '\u{200b}',
            '\u{feff}',
            '\u{85}',
        ] {
            let summary = PermissionSummary {
                filesystems: vec![format!("xdg-down{c}load")],
                session_bus_names: vec![format!("org.x.{c}Y")],
                session_bus_talk: 1,
                ..PermissionSummary::default()
            };
            let said = Permissions::of(&summary, false, Level::Advanced, &i18n);
            assert_eq!(said.raw[1].value, "xdg-download", "{c:?}");
            assert_eq!(said.raw[4].value, "org.x.Y", "{c:?}");
        }
    }

    #[test]
    fn the_block_draws_in_dark_and_light_at_both_levels() {
        let i18n = I18n::builtin_for("en");
        let wanted = i18n.t(keys::REVIEW_FLATPAK_NETWORK);
        for dark in [false, true] {
            let theme = HyprnuxTheme::new(dark);
            for level in [Level::Basic, Level::Advanced] {
                let block = permissions_block::<crate::app::Message>(
                    &firefox(),
                    true,
                    level,
                    &i18n,
                    &theme,
                );
                let mut ui = Simulator::with_size(
                    iced::Settings::default(),
                    iced::Size::new(800.0, 1200.0),
                    block,
                );
                assert!(ui.find(wanted.as_str()).is_ok(), "{dark} {level:?}");
            }
        }
    }
}

// --- a conflict ---

/// The test catalog's first installed app with « Retirer », and the pacman
/// package it removes.
fn app_in_the_way(snapshot: &crate::catalog::snapshot::Snapshot) -> (&Item, PackageName) {
    snapshot
        .installed
        .apps
        .iter()
        .map(|at| &snapshot.items[*at])
        .find_map(|item| Some((item, remove_targets(item)?.remove(0))))
        .expect("an installed app in the fixtures")
}

/// A pacman package of the test catalog's parts of the system.
fn system_part_in_the_way(snapshot: &crate::catalog::snapshot::Snapshot) -> PackageName {
    snapshot
        .installed
        .system
        .values()
        .flatten()
        .flat_map(|at| snapshot.items[*at].entry.offerings())
        .find_map(|offering| match &offering.key {
            crate::catalog::PackageKey::Pacman { name, .. } => Some(name.clone()),
            _ => None,
        })
        .expect("a part of the system in the fixtures")
}

/// The review of VLC's install, refused for a conflict with `b`, the app in
/// the way looked up in `snapshot` as the window does.
fn conflict_reviewed(
    b: &PackageName,
    level: Level,
    snapshot: &crate::catalog::snapshot::Snapshot,
) -> Reviews {
    use crate::backend::pacman::questions::{PkgVersion, Refusal, ShownText};
    let conflict = Refusal::Conflict {
        a: PkgVersion {
            name: name("vlc"),
            version: ShownText::new("3.0.21-15"),
        },
        b: PkgVersion {
            name: b.clone(),
            version: ShownText::new("1.2.3-1"),
        },
        reason: Some(ShownText::new(b.as_str())),
    };
    let mut reviews = Reviews::default();
    let (id, _) = reviews.start("Fixture".into(), level, subject());
    let refused = StoreError::Backend(BackendError::PlanRefused(Box::new(conflict)));
    assert!(reviews.planned(id, done(Err(refused))));
    reviews.find_in_the_way(id, snapshot);
    reviews
}

/// A conflict with an installed app says to remove it first, by the name
/// its page shows, and offers « Voir » to that page, in both languages.
/// Fails while Basic only says that something is in the way.
#[test]
fn a_conflict_with_an_app_says_to_remove_it_first_and_opens_its_page() {
    let theme = HyprnuxTheme::new(false);
    for (tag, remove_first, see, nothing) in [
        (
            "en",
            "Remove {} first, then try again.",
            "View {}",
            "Nothing was changed.",
        ),
        (
            "fr",
            "Retirez d\u{2019}abord {}, puis r\u{e9}essayez.",
            "Voir {}",
            "Rien n\u{2019}a \u{e9}t\u{e9} modifi\u{e9}.",
        ),
    ] {
        let snapshot = crate::ui::test_snapshot(tag);
        let (app, package) = app_in_the_way(&snapshot);
        let reviews = conflict_reviewed(&package, Level::Basic, &snapshot);
        let shown = facts(&reviews, tag, ALLOWED);
        assert!(shown.failed && !shown.can_confirm);
        assert_eq!(
            shown.notes,
            [remove_first.replace("{}", &app.name), nothing.to_string()]
        );
        let label = see.replace("{}", &app.name);
        assert_eq!(shown.see_page, Some((label.clone(), app.id.clone())));
        for text in basic_texts(&shown) {
            assert_eq!(forbidden_words(text), Vec::<&str>::new(), "{text}");
        }

        let i18n = I18n::builtin_for(tag);
        let mut ui = simulate(&reviews, &i18n, Layout::Sheet, ALLOWED, &theme);
        ui.click(label.as_str()).unwrap();
        let sent: Vec<_> = ui.into_messages().collect();
        assert!(
            sent.iter().any(|message| matches!(
                message,
                crate::app::Message::Navigate(crate::ui::history::Route::App(page), None)
                    if *page == app.id
            )),
            "{sent:?}"
        );
    }
}

/// A conflict with a part of the system says the store does not remove it,
/// by its package name, and offers no button to a page. Fails while Basic
/// names nothing.
#[test]
fn a_conflict_with_a_system_part_says_the_store_does_not_remove_it() {
    let theme = HyprnuxTheme::new(false);
    for (tag, sentence) in [
        (
            "en",
            "{} is part of the system: the Store does not remove it.",
        ),
        (
            "fr",
            "{} fait partie du syst\u{e8}me : la Boutique ne le retire pas.",
        ),
    ] {
        let snapshot = crate::ui::test_snapshot(tag);
        let package = system_part_in_the_way(&snapshot);
        assert_eq!(InTheWay::find(&snapshot, &package), None);
        let reviews = conflict_reviewed(&package, Level::Basic, &snapshot);
        let shown = facts(&reviews, tag, ALLOWED);
        let sentence = sentence.replace("{}", package.as_str());
        let sentence = if tag == "fr" {
            french_typography(&sentence)
        } else {
            sentence
        };
        assert_eq!(shown.notes.first(), Some(&sentence));
        assert_eq!(shown.notes.len(), 2);
        assert_eq!(shown.see_page, None);

        let i18n = I18n::builtin_for(tag);
        let mut ui = simulate(&reviews, &i18n, Layout::Sheet, ALLOWED, &theme);
        let see = if tag == "fr" { "Voir " } else { "View " };
        assert!(ui.find(format!("{see}{package}").as_str()).is_err());
    }
}

/// No conflict's review offers a command, in Basic or in Advanced, in
/// either language, whatever is in the way: no program, no flag, no
/// terminal, no « run this ». Advanced keeps the conflict's facts. Fails
/// while the way out is not said.
#[test]
fn a_conflict_review_offers_no_command() {
    const FORBIDDEN: &[&str] = &[
        "/usr/bin",
        "sudo",
        "pkexec",
        "pacman -",
        " -s",
        "--",
        "terminal",
        "command",
        "commande",
        "administrat",
        "run this",
        "lancer ceci",
    ];
    for tag in ["en", "fr"] {
        let snapshot = crate::ui::test_snapshot(tag);
        let (_, app) = app_in_the_way(&snapshot);
        for package in [app, system_part_in_the_way(&snapshot)] {
            for level in [Level::Basic, Level::Advanced] {
                let reviews = conflict_reviewed(&package, level, &snapshot);
                let shown = facts(&reviews, tag, ALLOWED);
                assert_eq!(shown.notes.len(), 2, "{tag} {package}: the way out");
                let mut texts: Vec<String> =
                    basic_texts(&shown).into_iter().map(String::from).collect();
                for text in &texts {
                    assert!(!text.to_lowercase().contains("pacman"), "{text}");
                }
                let details = shown.details.as_ref().map(|details| details.texts());
                assert_eq!(details.is_some(), level == Level::Advanced);
                if let Some(details) = details {
                    assert_eq!(details.len(), 1, "{details:?}");
                    assert!(details[0].contains(package.as_str()), "{details:?}");
                    texts.extend(details.into_iter().map(String::from));
                }
                assert!(shown.details.iter().all(|details| {
                    details
                        .sections
                        .iter()
                        .flat_map(|section| &section.rows)
                        .all(|row| !matches!(row, Row::Command { .. }))
                }));
                for text in &texts {
                    let lower = text.to_lowercase();
                    for word in FORBIDDEN {
                        assert!(!lower.contains(word), "{tag}: {text} ({word})");
                    }
                }
            }
        }
    }
}
