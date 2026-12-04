//! Activity as a person meets it: the indicator for each state of the
//! session, an end that stays until it is seen, the three groups, what
//! Basic and Advanced show, the way in, and the variants. The actions are
//! a sim's, run by scripts: nothing here starts a process.

use hyprnux_ui::theme::HyprnuxTheme;
use iced_test::selector::Candidate;
use iced_test::Simulator;

use super::*;
use crate::actions::tests::Bench;
use crate::catalog::snapshot::Card;
use crate::i18n::wording::{self, forbidden_words, promise_words};
use crate::planner::action::ActionState;
use crate::planner::job::Event;
use crate::planner::Progress;
use crate::test_support::Scratch;
use crate::ui::cards::Mark;
use crate::ui::icons::Icons;
use crate::ui::page::LIST_STEP;
use crate::ui::review::ActionMsg;

use ActionState as S;

/// What a screen needs to be drawn: the theme, the strings and an icon
/// service over an empty folder.
struct Screen {
    _scratch: Scratch,
    theme: HyprnuxTheme,
    i18n: I18n,
    icons: Icons,
    route: Route,
}

impl Screen {
    fn new(tag: &str) -> Self {
        let scratch = Scratch::new("activity-tests");
        let icons = Icons::sandboxed(scratch.path());
        Self {
            _scratch: scratch,
            theme: HyprnuxTheme::new(false),
            i18n: I18n::builtin_for(tag),
            icons,
            route: Route::Activity,
        }
    }

    fn ctx<'a>(&'a self, actions: &'a ActionsState) -> Ctx<'a> {
        Ctx {
            theme: &self.theme,
            i18n: &self.i18n,
            icons: &self.icons,
            shots: crate::ui::shots::ShotImages::none(),
            route: &self.route,
            phase: 0.0,
            limit: LIST_STEP,
            mark: Mark::default(),
            can_install: true,
            can_remove: true,
            can_update: true,
            updates: &crate::ui::updates::Listed::Reading,
            aur_install: crate::ui::page::AurInstall::Off,
            include_apps: true,
            aur_pick: None,
            aur_preferred: crate::catalog::community::VariantKind::Binary,
            source_order: crate::ui::page::default_source_order(),
            aur_catalogue: crate::aur::check::Shown::Quiet,
            actions,
            sweep: 0.0,
        }
    }

    /// The Activity screen over `actions`, in a window tall enough for it.
    fn page<'a>(
        &'a self,
        actions: &'a ActionsState,
        level: Level,
        state: &'a State,
    ) -> Simulator<'a, Message> {
        let ctx = self.ctx(actions);
        Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(900.0, 900.0),
            view(&ctx, Catalog::Loading, PageLook { level, state }),
        )
    }
}

fn gimp() -> crate::catalog::snapshot::ItemId {
    crate::catalog::search::DocId::App("org.gimp.GIMP".parse().unwrap())
}

fn en() -> I18n {
    I18n::builtin_for("en")
}

fn indicator_of(bench: &Bench) -> Option<Indicator> {
    indicator(
        &bench.actions.summary(),
        BadgeStyle::Ring,
        Mode::Page,
        &en(),
    )
}

fn badge(bench: &Bench) -> Option<IconBadge> {
    indicator_of(bench).map(|indicator| indicator.badge)
}

/// The ring of work under way whose extent is not known, with its count.
fn turning(count: u32) -> IconBadge {
    IconBadge::Progress {
        fraction: None,
        count: Some(count),
    }
}

fn failed(bench: &mut Bench) -> ActionId {
    let (id, _script) = bench.click();
    bench.fail(&id);
    id
}

// -- The variants ----------------------------------------------------------

#[test]
fn the_variants_default_to_the_page_and_the_ring() {
    assert_eq!(Mode::from_variant(None), Mode::Page);
    assert_eq!(Mode::from_variant(Some("page")), Mode::Page);
    assert_eq!(Mode::from_variant(Some("sheet")), Mode::Sheet);
    assert_eq!(Mode::from_variant(Some("sidebar")), Mode::Sidebar);
    assert_eq!(Mode::from_variant(Some("tabs")), Mode::Page);
    #[cfg(debug_assertions)]
    assert_eq!(Mode::VARIANTS, ["page", "sheet", "sidebar"]);
    assert_eq!(BadgeStyle::from_variant(None), BadgeStyle::Ring);
    assert_eq!(BadgeStyle::from_variant(Some("ring")), BadgeStyle::Ring);
    assert_eq!(BadgeStyle::from_variant(Some("label")), BadgeStyle::Label);
    assert_eq!(BadgeStyle::from_variant(Some("dots")), BadgeStyle::Ring);
    #[cfg(debug_assertions)]
    assert_eq!(BadgeStyle::VARIANTS, ["ring", "label"]);
}

#[test]
fn only_the_sidebar_variant_has_an_entry_and_only_the_sheet_variant_a_sheet() {
    for (mode, entry, sheet) in [
        (Mode::Page, false, false),
        (Mode::Sheet, false, true),
        (Mode::Sidebar, true, false),
    ] {
        assert_eq!(mode.has_sidebar_entry(), entry, "{mode:?}");
        assert_eq!(mode.is_sheet(), sheet, "{mode:?}");
    }
}

#[test]
fn the_indicator_opens_the_screen_or_the_sheet_as_the_variant_says() {
    assert!(matches!(
        Mode::Page.opens(),
        Message::Navigate(Route::Activity, None)
    ));
    assert!(matches!(
        Mode::Sidebar.opens(),
        Message::Navigate(Route::Activity, None)
    ));
    assert!(matches!(
        Mode::Sheet.opens(),
        Message::Activity(ActivityMsg::OpenSheet)
    ));
}

// -- The indicator ---------------------------------------------------------

#[test]
fn a_quiet_session_has_no_indicator() {
    assert!(indicator_of(&Bench::new()).is_none());
}

#[test]
fn the_corner_says_each_state_in_its_own_way() {
    use hyprnux_ui::icons::IconName::{Check, Lock, Warning};
    // The count is what is not over, whatever leads; work under way has a
    // ring too, filled when its share is known.
    assert_eq!(badge_of(Part::Running(1), 3, None), turning(3));
    assert_eq!(
        badge_of(Part::Running(1), 1, Some(0.25)),
        IconBadge::Progress {
            fraction: Some(0.25),
            count: Some(1)
        }
    );
    // Work that only waits has nothing to fill or turn.
    assert_eq!(badge_of(Part::Queued(2), 2, None), IconBadge::Count(2));
    assert_eq!(
        badge_of(Part::Password, 1, None),
        IconBadge::Glyph(Lock, SemanticColor::Accent)
    );
    assert_eq!(
        badge_of(Part::Failed(1), 0, None),
        IconBadge::Glyph(Warning, SemanticColor::Danger)
    );
    assert_eq!(
        badge_of(Part::Attention(1), 0, None),
        IconBadge::Glyph(Warning, SemanticColor::Warning)
    );
    assert_eq!(
        badge_of(Part::Done(1), 0, None),
        IconBadge::Glyph(Check, SemanticColor::Success)
    );
}

#[test]
fn the_count_follows_the_states_of_the_session() {
    let mut bench = Bench::new();
    let (first, script) = bench.click();
    assert_eq!(badge(&bench), Some(turning(1)));
    let (_second, _other) = bench.click_for(gimp());
    let (_third, _more) = bench.click_for(gimp());
    assert_eq!(badge(&bench), Some(turning(3)));
    script.ask_password();
    bench.pump_until(&first, S::WaitingForPassword);
    assert!(matches!(
        badge(&bench),
        Some(IconBadge::Glyph(hyprnux_ui::icons::IconName::Lock, _))
    ));
}

/// The ring fills to what the one action that runs has downloaded, and
/// turns again when it does not know its extent.
#[test]
fn the_ring_fills_to_the_share_the_running_action_downloaded() {
    let mut bench = Bench::new();
    let (first, script) = bench.click();
    bench.reach_critical(&first, &script);
    let progress = |done, total| Event::Progress(Progress::Bytes { done, total });
    bench.feed(&first, progress(50, Some(200)));
    assert_eq!(
        badge(&bench),
        Some(IconBadge::Progress {
            fraction: Some(0.25),
            count: Some(1)
        })
    );
    // One more waits its turn: the share is still the running one's, the
    // count is what is not over.
    let (_second, _other) = bench.click_for(gimp());
    assert_eq!(
        badge(&bench),
        Some(IconBadge::Progress {
            fraction: Some(0.25),
            count: Some(2)
        })
    );
    // No total: nothing to fill.
    bench.feed(&first, progress(80, None));
    assert_eq!(badge(&bench), Some(turning(2)));
}

#[test]
fn the_tip_says_it_in_words_for_every_part() {
    let mut bench = Bench::new();
    let (_first, _script) = bench.click();
    let (_second, _other) = bench.click_for(gimp());
    let (_third, _more) = bench.click_for(gimp());
    let tip = indicator_of(&bench).unwrap().tip;
    assert_eq!(tip, "1 in progress, 2 waiting");
    let french = indicator(
        &bench.actions.summary(),
        BadgeStyle::Ring,
        Mode::Page,
        &I18n::builtin_for("fr"),
    )
    .unwrap();
    assert_eq!(french.tip, "1 en cours, 2 en attente");
    assert_eq!(french.label, "1 en cours");
}

#[test]
fn the_label_is_the_most_urgent_part_alone() {
    let mut bench = Bench::new();
    let id = failed(&mut bench);
    let (_next, _script) = bench.click_for(gimp());
    let indicator = indicator_of(&bench).unwrap();
    assert_eq!(indicator.label, "1 failed");
    assert_eq!(indicator.tip, "1 failed, 1 in progress");
    bench.actions.see(&id);
    assert_eq!(indicator_of(&bench).unwrap().label, "1 in progress");
}

#[test]
fn a_failure_keeps_the_indicator_until_it_is_seen() {
    let mut bench = Bench::new();
    let id = failed(&mut bench);
    for _ in 0..3 {
        assert!(matches!(
            badge(&bench),
            Some(IconBadge::Glyph(hyprnux_ui::icons::IconName::Warning, _))
        ));
    }
    bench.actions.see(&id);
    assert!(indicator_of(&bench).is_none());
}

#[test]
fn a_success_keeps_the_indicator_until_it_is_seen_too() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    bench.reach_critical(&id, &script);
    script.finish();
    bench.pump_to_end(&id);
    assert!(matches!(
        badge(&bench),
        Some(IconBadge::Glyph(hyprnux_ui::icons::IconName::Check, _))
    ));
    bench.actions.see(&id);
    assert!(indicator_of(&bench).is_none());
}

#[test]
fn the_indicator_is_a_button_that_opens_activity_as_the_variant_says() {
    let mut bench = Bench::new();
    let (_id, _script) = bench.click();
    let screen = Screen::new("en");
    for (mode, style) in [
        (Mode::Page, BadgeStyle::Ring),
        (Mode::Sidebar, BadgeStyle::Ring),
        (Mode::Page, BadgeStyle::Label),
        (Mode::Sheet, BadgeStyle::Label),
    ] {
        let indicator = indicator(&bench.actions.summary(), style, mode, &screen.i18n).unwrap();
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(400.0, 100.0),
            indicator_view(&indicator, 0.0, &screen.theme),
        );
        // Both styles are the one Tab stop the sheet gives the focus back
        // to; the label button also answers to its words.
        if style == BadgeStyle::Label {
            assert!(ui.find("1 in progress").is_ok(), "{mode:?}");
        }
        ui.click(indicator_id()).unwrap();
        let pressed: Vec<Message> = ui.into_messages().collect();
        let opened = match mode.opens() {
            Message::Navigate(..) => pressed
                .iter()
                .any(|m| matches!(m, Message::Navigate(Route::Activity, None))),
            _ => pressed
                .iter()
                .any(|m| matches!(m, Message::Activity(ActivityMsg::OpenSheet))),
        };
        assert!(opened, "{mode:?} {style:?}: {pressed:?}");
    }
}

#[test]
fn the_indicator_words_are_plain_in_both_languages() {
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        for part in [
            Part::Password,
            Part::Failed(1),
            Part::Failed(2),
            Part::Attention(1),
            Part::Attention(3),
            Part::Running(1),
            Part::Queued(3),
            Part::Done(1),
        ] {
            let text = part_text(part, &i18n);
            assert!(!text.contains("store."), "{tag} {part:?}: {text}");
            assert!(forbidden_words(&text).is_empty(), "{tag}: {text}");
            assert!(promise_words(&text).is_empty(), "{tag}: {text}");
        }
    }
}

/// The store cannot know whether a password prompt is on screen (a kept
/// grant shows none): the indicator says what the action's own panel says,
/// and no wording promises a prompt or the lack of one.
#[test]
fn a_wait_for_the_password_says_what_the_panel_says() {
    for (tag, words) in [
        ("en", "Waiting for permission…"),
        ("fr", "En attente de l’autorisation…"),
    ] {
        let i18n = I18n::builtin_for(tag);
        assert_eq!(
            part_text(Part::Password, &i18n),
            i18n.t(keys::ACTION_PASSWORD)
        );
        assert_eq!(part_text(Part::Password, &i18n), words);
    }
}

// -- The groups ------------------------------------------------------------

#[test]
fn the_groups_are_running_waiting_and_finished_with_the_last_end_first() {
    let mut bench = Bench::new();
    let (ended_first, script) = bench.click();
    bench.reach_critical(&ended_first, &script);
    script.finish();
    bench.pump_to_end(&ended_first);
    let ended_second = failed(&mut bench);
    let (running, _script) = bench.click_for(gimp());
    let (waiting, _other) = bench.click_for(gimp());
    let listed = groups(&bench.actions, None, &en(), Level::Basic);
    let ids = |rows: &[Row]| rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&listed.running), [running]);
    assert_eq!(ids(&listed.waiting), [waiting]);
    assert_eq!(ids(&listed.finished), [ended_second, ended_first]);
    assert!(!listed.is_empty());
}

#[test]
fn a_session_with_no_action_has_no_group() {
    let bench = Bench::new();
    assert!(groups(&bench.actions, None, &en(), Level::Basic).is_empty());
}

#[test]
fn a_line_names_what_it_is_about_and_what_is_done() {
    let snapshot = crate::ui::test_snapshot("en");
    let item = snapshot
        .items
        .iter()
        .find(|item| item.card == Card::Install && !item.kind.is_system())
        .expect("an app to install");
    let mut bench = Bench::new();
    let (_id, _script) = bench.click_for(item.id.clone());
    let listed = groups(&bench.actions, Some(&snapshot), &en(), Level::Basic);
    assert_eq!(listed.running[0].title, item.name);
    assert_eq!(listed.running[0].work, "Installation");
    // Without the catalog (still loading) it is still a line.
    let listed = groups_without(&bench);
    assert_eq!(listed.running[0].title, "An app");
}

fn groups_without(bench: &Bench) -> Groups {
    groups(&bench.actions, None, &en(), Level::Basic)
}

#[test]
fn the_system_update_is_about_the_computer() {
    use crate::actions::{Origin, Subject};
    use crate::backend::traits::{UpdateScope, Updater};
    use crate::backend::types::CancelToken;
    use crate::planner::test_runner::scripted;

    let mut bench = Bench::new();
    let plan = bench
        .backend
        .plan_update(&UpdateScope::All, &CancelToken::new())
        .unwrap();
    let (runner, _script) = scripted(std::sync::Arc::clone(&bench.backend));
    let subject = Subject {
        origin: Origin::System,
        intent: Intent::Update(UpdateScope::All),
        ..bench.subject(crate::actions::tests::vlc())
    };
    let (_id, _effects) = bench.actions.enqueue(subject, plan, runner).unwrap();
    let listed = groups_without(&bench);
    assert_eq!(listed.running[0].title, "Your computer");
    assert_eq!(listed.running[0].work, "Update");
    let french = groups(&bench.actions, None, &I18n::builtin_for("fr"), Level::Basic);
    assert_eq!(french.running[0].title, "L’ordinateur");
    assert_eq!(french.running[0].work, "Mise à jour");
}

// -- Basic and Advanced ----------------------------------------------------

/// The same end, which has commands and output to show in Advanced,
/// shows neither in Basic.
#[test]
fn basic_shows_no_command_and_no_output() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    bench.reach_critical(&id, &script);
    script.line("unpacking vlc");
    script.finish();
    bench.pump_to_end(&id);
    let advanced = groups(&bench.actions, None, &en(), Level::Advanced);
    assert!(!advanced.finished[0].details.is_empty());
    assert!(advanced.finished[0].has_output);
    let listed = groups(&bench.actions, None, &en(), Level::Basic);
    assert!(listed.finished[0].details.is_empty());
    assert!(!listed.finished[0].has_output);
}

#[test]
fn advanced_adds_the_commands_the_plan_runs_and_a_log_of_the_output() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    bench.reach_critical(&id, &script);
    script.line("unpacking vlc");
    script.finish();
    bench.pump_to_end(&id);
    let listed = groups(&bench.actions, None, &en(), Level::Advanced);
    let details = &listed.finished[0].details;
    let plan = bench.actions.get(&id).unwrap().action.reviewed().unwrap();
    for step in plan.steps() {
        assert!(
            details.iter().any(|detail| matches!(
                detail,
                Fact::Command { command, .. } if *command == step.display_for_reading()
            )),
            "{details:?}"
        );
    }
    // The output is the log's, not one more line of the details.
    assert!(listed.finished[0].has_output);
    assert!(!details.iter().any(|detail| matches!(
        detail,
        Fact::KeyValue(_, line) if line == "unpacking vlc"
    )));
    let mut state = State::default();
    state.toggle_details(id.clone());
    state.feed_logs(&bench.actions, Level::Advanced, &en());
    assert_eq!(state.log(&id).unwrap().full_text(), "unpacking vlc");
}

/// A Flatpak install's Advanced details: the command a person could type,
/// then the two runs that really start; Basic lists none of them.
#[cfg(feature = "net")]
#[test]
fn advanced_lists_the_two_runs_of_a_flatpak_install() {
    let mut bench = Bench::new();
    let (id, _script) = bench.click_flatpak();
    let plan = bench.actions.get(&id).unwrap().action.reviewed().unwrap();
    let step = &plan.steps()[0];
    let runs = step.details();
    assert_eq!(runs.len(), 2);
    let listed = groups(&bench.actions, None, &en(), Level::Advanced);
    let row = listed
        .running
        .iter()
        .chain(&listed.waiting)
        .chain(&listed.finished)
        .find(|row| row.id == id)
        .expect("the install's line");
    let commands: Vec<&str> = row
        .details
        .iter()
        .filter_map(|detail| match detail {
            Fact::Command { command, .. } => Some(command.as_str()),
            _ => None,
        })
        .collect();
    let typed = step.display_for_reading();
    assert_eq!(
        commands,
        [typed.as_str(), runs[0].as_str(), runs[1].as_str()]
    );
    let basic = groups(&bench.actions, None, &en(), Level::Basic);
    assert!(basic
        .running
        .iter()
        .chain(&basic.waiting)
        .chain(&basic.finished)
        .all(|row| row.details.is_empty()));
}

/// What the Advanced log holds follows the output as it comes, once per
/// line, and lives only while its details are open in Advanced.
#[test]
fn the_log_takes_each_line_once_and_lives_while_the_details_are_open() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    bench.reach_critical(&id, &script);
    let line = |bench: &mut Bench, text: &str| {
        bench.feed(&id, Event::Progress(Progress::Line(text.into())));
    };
    let mut state = State::default();
    let i18n = en();

    // Shut, or in Basic: nothing is held.
    line(&mut bench, "resolving");
    state.feed_logs(&bench.actions, Level::Advanced, &i18n);
    assert!(state.log(&id).is_none(), "shut");
    state.toggle_details(id.clone());
    state.feed_logs(&bench.actions, Level::Basic, &i18n);
    assert!(state.log(&id).is_none(), "Basic");

    // Open, in Advanced: the lines so far, then each new one once.
    state.feed_logs(&bench.actions, Level::Advanced, &i18n);
    assert_eq!(state.log(&id).unwrap().full_text(), "resolving");
    state.feed_logs(&bench.actions, Level::Advanced, &i18n);
    line(&mut bench, "downloading");
    line(&mut bench, "unpacking");
    state.feed_logs(&bench.actions, Level::Advanced, &i18n);
    assert_eq!(
        state.log(&id).unwrap().full_text(),
        "resolving\ndownloading\nunpacking"
    );

    // Shut again: the log goes, and the next opening starts from the
    // action's output.
    state.toggle_details(id.clone());
    state.feed_logs(&bench.actions, Level::Advanced, &i18n);
    assert!(state.log(&id).is_none());
    state.toggle_details(id.clone());
    state.feed_logs(&bench.actions, Level::Advanced, &i18n);
    assert_eq!(state.log(&id).unwrap().len(), 3);
}

/// An action that printed nothing has no log to show.
#[test]
fn an_action_with_no_output_has_no_log() {
    let mut bench = Bench::new();
    let (id, _script) = bench.click();
    let mut state = State::default();
    state.toggle_details(id.clone());
    state.feed_logs(&bench.actions, Level::Advanced, &en());
    assert!(state.log(&id).is_none());
    let listed = groups(&bench.actions, None, &en(), Level::Advanced);
    assert!(!listed.running[0].has_output);
}

/// The open details draw the log with its « Copy all » button, which says
/// what the reader did to the log of that line.
#[test]
fn the_open_details_show_the_log_and_its_copy_button() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    bench.reach_critical(&id, &script);
    bench.feed(&id, Event::Progress(Progress::Line("unpacking vlc".into())));
    let screen = Screen::new("en");
    let mut state = State::default();
    {
        let mut shut = screen.page(&bench.actions, Level::Advanced, &state);
        assert!(shut.find("Copy all").is_err(), "shut: no log");
    }
    state.toggle_details(id.clone());
    state.feed_logs(&bench.actions, Level::Advanced, &screen.i18n);
    let mut ui = screen.page(&bench.actions, Level::Advanced, &state);
    ui.click("Copy all").unwrap();
    let pressed: Vec<Message> = ui.into_messages().collect();
    assert!(
        pressed.iter().any(|m| matches!(
            m,
            Message::Activity(ActivityMsg::Log(line, LogViewEvent::CopyAll)) if *line == id
        )),
        "{pressed:?}"
    );
}

#[test]
fn the_link_to_the_details_is_advanced_only_and_toggles() {
    let mut bench = Bench::new();
    let (id, _script) = bench.click();
    let screen = Screen::new("en");
    let state = State::default();

    // The link's title is engraved text, which the simulator cannot find:
    // what it opens is checked instead, the command of the reviewed plan.
    let plan = bench.actions.get(&id).unwrap().action.reviewed().unwrap();
    let command = plan.steps()[0].display_for_reading();
    {
        let mut closed = screen.page(&bench.actions, Level::Advanced, &state);
        assert!(closed.find(command.as_str()).is_err(), "shut: no command");
    }
    let mut state = State::default();
    state.toggle_details(id.clone());
    assert!(state.details_open(&id));
    {
        let mut open = screen.page(&bench.actions, Level::Advanced, &state);
        assert!(open.find(command.as_str()).is_ok(), "open: the command");
    }
    {
        // Basic never shows it, open or not.
        let mut basic = screen.page(&bench.actions, Level::Basic, &state);
        assert!(basic.find(command.as_str()).is_err());
    }
    state.toggle_details(id.clone());
    assert!(!state.details_open(&id));
}

// -- The screen ------------------------------------------------------------

#[test]
fn an_empty_session_says_nothing_runs_and_leads_to_updates() {
    let bench = Bench::new();
    let screen = Screen::new("en");
    let state = State::default();
    let mut ui = screen.page(&bench.actions, Level::Basic, &state);
    assert!(ui.find("Nothing in progress").is_ok());
    ui.click("See updates").unwrap();
    let pressed: Vec<Message> = ui.into_messages().collect();
    assert!(
        pressed
            .iter()
            .any(|m| matches!(m, Message::Navigate(Route::Updates, None))),
        "{pressed:?}"
    );
}

/// Each group is drawn when it has a line, and only then.
#[test]
fn the_screen_shows_each_group_that_has_a_line() {
    let mut bench = Bench::new();
    let screen = Screen::new("en");
    let state = State::default();
    let shown = |bench: &Bench| {
        let mut ui = screen.page(&bench.actions, Level::Basic, &state);
        ["IN PROGRESS", "WAITING", "FINISHED"].map(|group| ui.find(group).is_ok())
    };
    let (running, _script) = bench.click();
    assert_eq!(shown(&bench), [true, false, false]);
    let (_waiting, _other) = bench.click_for(gimp());
    assert_eq!(shown(&bench), [true, true, false]);
    bench.fail(&running);
    // The queue moved on: the second runs, nothing waits, one ended.
    assert_eq!(shown(&bench), [true, false, true]);
    let mut ui = screen.page(&bench.actions, Level::Basic, &state);
    assert!(ui.find("Nothing in progress").is_err());
}

/// Any button the person can press, wherever it is.
fn any_button(candidate: Candidate<'_>) -> Option<bool> {
    matches!(candidate, Candidate::Focusable { .. }).then_some(true)
}

#[test]
fn a_running_line_has_its_cancel() {
    let mut bench = Bench::new();
    let (id, _script) = bench.click();
    let screen = Screen::new("en");
    let state = State::default();
    let mut ui = screen.page(&bench.actions, Level::Basic, &state);
    ui.click("Cancel").unwrap();
    let pressed: Vec<Message> = ui.into_messages().collect();
    assert!(
        pressed.iter().any(
            |m| matches!(m, Message::Action(ActionMsg::Cancel(cancelled)) if *cancelled == id)
        ),
        "{pressed:?}"
    );
}

/// The screen keeps the ends of the session, so the close button that lets
/// go of one (the action's own panel has it) is not drawn here.
#[test]
fn a_finished_line_has_no_close_button() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    bench.reach_critical(&id, &script);
    script.finish();
    bench.pump_to_end(&id);
    let screen = Screen::new("en");
    let state = State::default();
    let mut ui = screen.page(&bench.actions, Level::Basic, &state);
    assert!(ui.find("Installed").is_ok(), "the end is told");
    assert!(ui.find(any_button).is_err(), "nothing to press on the end");

    // The same end in its own panel has its button: the check above can fail.
    let panel = Panel::of(bench.actions.get(&id).unwrap(), &en(), Level::Basic);
    let mut own = Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(600.0, 200.0),
        action_panel::view(&panel, 0.0, &screen.theme),
    );
    assert!(own.find(any_button).is_ok());
}

#[test]
fn the_details_of_forgotten_actions_are_dropped() {
    let mut bench = Bench::new();
    let (kept, _script) = bench.click();
    let forgotten: ActionId = "0123456789abcdef0123456789abcdef".parse().unwrap();
    let mut state = State::default();
    state.toggle_details(kept.clone());
    state.toggle_details(forgotten.clone());
    state.retain(|id| bench.actions.get(id).is_some());
    assert!(state.details_open(&kept));
    assert!(!state.details_open(&forgotten));
}

#[test]
fn the_screen_is_plain_in_both_languages() {
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        for key in [
            keys::ACTIVITY_TITLE,
            keys::ACTIVITY_GROUP_RUNNING,
            keys::ACTIVITY_GROUP_WAITING,
            keys::ACTIVITY_GROUP_FINISHED,
            keys::ACTIVITY_EMPTY_TITLE,
            keys::ACTIVITY_EMPTY_ACTION,
            keys::ACTIVITY_SYSTEM,
            keys::ACTIVITY_APP_UNKNOWN,
            keys::ACTIVITY_WORK_INSTALL,
            keys::ACTIVITY_WORK_REMOVE,
            keys::ACTIVITY_WORK_UPDATE,
            keys::ACTIVITY_BACKGROUND,
            keys::ACTIVITY_SEE,
            keys::ACTIVITY_ADVANCED_SHOW,
            keys::ACTIVITY_ADVANCED_HIDE,
            keys::ACTIVITY_ADVANCED_JUMP,
            keys::ACTIVITY_ADVANCED_COPY,
        ] {
            let text = i18n.t(key);
            assert!(!text.starts_with("store."), "{tag} {}", key.path());
            // The Advanced words name the commands and may be technical.
            if !wording::is_advanced(key.path()) {
                assert!(forbidden_words(&text).is_empty(), "{tag}: {text}");
            }
            assert!(promise_words(&text).is_empty(), "{tag}: {text}");
        }
    }
    assert_eq!(
        I18n::builtin_for("en").t(keys::ACTIVITY_BACKGROUND),
        "Continue in the background"
    );
    assert_eq!(
        I18n::builtin_for("en").t(keys::ACTIVITY_ADVANCED_SHOW),
        "Show the commands and the output"
    );
    assert_eq!(
        I18n::builtin_for("fr").t(keys::ACTIVITY_ADVANCED_SHOW),
        "Voir les commandes et la sortie"
    );
    assert_eq!(
        I18n::builtin_for("fr").t(keys::ACTIVITY_BACKGROUND),
        "Continuer en arrière-plan"
    );
    assert_eq!(
        I18n::builtin_for("fr").t(keys::ACTIVITY_GROUP_FINISHED),
        "Terminé"
    );
}
