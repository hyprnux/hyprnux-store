//! Activity: what runs and what just ended in this session, and the
//! indicator in the header that leads there.
//!
//! The session's actions are the engine's, in memory
//! ([`ActionsState`]): nothing is read from disk, and nothing from a
//! session before this one. The screen has three groups, « En cours »,
//! « En attente » and « Terminé » (the ends, newest first), each action a
//! line that names the work and what it is about, then the action's own
//! panel ([`action_panel`]: the line, the bar, Cancel while it works, the
//! end with Retry). Advanced adds, one click away, the exact commands the
//! reviewed plan runs and their output, in a log that follows its end.
//!
//! The indicator is a button after Back and Forward, there only while
//! something runs, waits, or ended and was not seen: a ring around the icon
//! and a count while work is going on (the ring fills to the share
//! downloaded when one action runs and says it, and turns otherwise), a
//! count alone while actions only wait, a lock for the password, a warning for an end that failed or
//! needs a look, a check for one that went well. It is never colour alone: the tip
//! says it in words (« 1 en cours, 2 en attente »). An end is seen once its
//! own panel showed it or this screen did
//! ([`ActionsState::see_finished`]); a failure is told until then.
//!
//! Where it opens is the `activity` variant: a page of the history (the
//! default), a sheet over the current page, or a page with an entry at the
//! foot of the sidebar. How it looks is `activity_badge`: the icon with a
//! count or a glyph on its corner (`ring`), or a text button (`label`).

use std::collections::BTreeMap;
use std::collections::BTreeSet;

use hyprnux_ui::components::{self, LogViewEvent, LogViewLabels, LogViewState, SideSheetOptions};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{self, ButtonVariant, IconBadge, SemanticColor};
use hyprnux_ui::theme::HyprnuxTheme;
use iced::widget::{column, container, Space};
use iced::{Element, Length, Task};

use super::action_panel::{self, Panel};
use super::history::Route;
use super::level::Level;
use super::page::{self, Catalog, Ctx};
use super::review::facts::{self, Row as Fact};
use super::review::view as review_view;
use crate::actions::activity::{Group, Part, Summary};
use crate::actions::fold::OUTPUT_LINES;
use crate::actions::{ActionsState, Origin, Shown};
use crate::app::Message;
use crate::catalog::snapshot::Snapshot;
use crate::i18n::{keys, I18n};
use crate::ident::ActionId;
use crate::planner::action::{Intent, Work};

/// Where Activity opens (the `activity` variant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// A screen of the history, reached from the indicator.
    #[default]
    Page,
    /// A sheet over the screen the person is on.
    Sheet,
    /// The same screen, and an entry at the foot of the sidebar.
    Sidebar,
}

impl Mode {
    /// The variant's values, first is the default.
    #[cfg(debug_assertions)]
    pub const VARIANTS: &'static [&'static str] = &["page", "sheet", "sidebar"];

    pub fn from_variant(value: Option<&str>) -> Self {
        match value {
            Some("sheet") => Self::Sheet,
            Some("sidebar") => Self::Sidebar,
            _ => Self::Page,
        }
    }

    /// What opens Activity: the move to its screen, or the sheet.
    pub fn opens(self) -> Message {
        match self {
            Self::Page | Self::Sidebar => Message::Navigate(Route::Activity, None),
            Self::Sheet => Message::Activity(ActivityMsg::OpenSheet),
        }
    }

    /// Whether the sidebar has an entry for it.
    pub fn has_sidebar_entry(self) -> bool {
        self == Self::Sidebar
    }

    pub fn is_sheet(self) -> bool {
        self == Self::Sheet
    }
}

/// How the indicator looks (the `activity_badge` variant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BadgeStyle {
    /// The icon with a count, or a glyph, on its corner.
    #[default]
    Ring,
    /// A button with the icon and a few words: « 1 en cours ».
    Label,
}

impl BadgeStyle {
    /// The variant's values, first is the default.
    #[cfg(debug_assertions)]
    pub const VARIANTS: &'static [&'static str] = &["ring", "label"];

    pub fn from_variant(value: Option<&str>) -> Self {
        match value {
            Some("label") => Self::Label,
            _ => Self::Ring,
        }
    }
}

/// What the indicator, the screen and the sheet send.
#[derive(Debug, Clone, PartialEq)]
pub enum ActivityMsg {
    /// « Continuer en arrière-plan », and the closing question's way here:
    /// opens Activity as the variant says.
    Open,
    /// The `sheet` variant: the sheet opens.
    OpenSheet,
    /// The sheet closes (Escape, a click beside it, its button).
    CloseSheet,
    /// The line's « Voir la commande et la sortie » (Advanced).
    ToggleDetails(ActionId),
    /// The reader did something in a line's log: scrolled, selected, jumped
    /// to the end, copied it all.
    Log(ActionId, LogViewEvent),
}

/// What the window keeps of the screen: the sheet's state, which lines
/// have their details open, and the log of each of those.
#[derive(Debug, Default)]
pub struct State {
    pub sheet: bool,
    details: BTreeSet<ActionId>,
    /// One log per line whose details are open, in Advanced.
    logs: BTreeMap<ActionId, Log>,
    /// The words of the logs' buttons: the log view borrows its captions
    /// for as long as it is on screen, so they are kept here, translated
    /// with the logs.
    labels: LogLabels,
}

/// The captions of a log's two buttons.
#[derive(Debug, Default)]
struct LogLabels {
    jump: String,
    copy: String,
}

/// An action's output as the details show it.
#[derive(Debug)]
struct Log {
    view: LogViewState,
    /// How many lines of the action's whole output the view has taken.
    fed: usize,
}

impl State {
    /// The window's start: the sheet open or not.
    pub fn new(sheet: bool) -> Self {
        Self {
            sheet,
            details: BTreeSet::new(),
            logs: BTreeMap::new(),
            labels: LogLabels::default(),
        }
    }

    /// Forgets the details of the actions `keep` says are gone: the engine
    /// lets go of old ends, and so does this.
    pub fn retain(&mut self, keep: impl Fn(&ActionId) -> bool) {
        self.details.retain(|id| keep(id));
        self.logs.retain(|id, _| keep(id));
    }

    pub fn toggle_details(&mut self, id: ActionId) {
        if !self.details.remove(&id) {
            self.details.insert(id);
        }
    }

    pub fn details_open(&self, id: &ActionId) -> bool {
        self.details.contains(id)
    }

    /// Hands each open line's log the output that came since the last
    /// time. The log lives only while its details are open and the level is
    /// Advanced: shut, or in Basic, the output is not held a second time.
    pub fn feed_logs(&mut self, actions: &ActionsState, level: Level, i18n: &I18n) {
        let open = |id: &ActionId| level.is_advanced() && self.details.contains(id);
        self.logs.retain(|id, _| open(id));
        if !level.is_advanced() {
            return;
        }
        for id in &self.details {
            let Some(shown) = actions.get(id) else {
                continue;
            };
            let display = shown.display;
            if display.output.is_empty() {
                continue;
            }
            let log = self.logs.entry(id.clone()).or_insert_with(|| Log {
                view: LogViewState::new(OUTPUT_LINES),
                fed: 0,
            });
            // The lines the bound dropped before they were taken are gone.
            let from = log.fed.max(display.output_dropped) - display.output_dropped;
            log.view.push_lines(display.output.iter().skip(from));
            log.fed = display.output_total();
        }
        if !self.logs.is_empty() {
            self.labels = LogLabels {
                jump: i18n.t(keys::ACTIVITY_ADVANCED_JUMP),
                copy: i18n.t(keys::ACTIVITY_ADVANCED_COPY),
            };
        }
    }

    /// The log of `id`'s open details, when it has output.
    pub fn log(&self, id: &ActionId) -> Option<&LogViewState> {
        self.logs.get(id).map(|log| &log.view)
    }

    /// What the reader did in `id`'s log; the task copies to the clipboard.
    pub fn log_event(&mut self, id: &ActionId, event: LogViewEvent) -> Task<Message> {
        match self.logs.get_mut(id) {
            Some(log) => components::log_view_update(&mut log.view, event).1,
            None => Task::none(),
        }
    }
}

/// The id of the indicator, in both of its styles: one Tab stop, which the
/// sheet it opened gives the focus back to when it closes.
pub fn indicator_id() -> iced::widget::Id {
    iced::widget::Id::new("store-activity")
}

// -- The indicator ---------------------------------------------------------

/// The header's button, as strings and a message: no widget.
#[derive(Debug, Clone)]
pub struct Indicator {
    pub style: BadgeStyle,
    /// The icon's ring and corner (`ring`).
    pub badge: IconBadge,
    /// What the tip says: every part, most urgent first
    /// (« 1 en cours, 2 en attente »).
    pub tip: String,
    /// The button's words (`label`): the most urgent part.
    pub label: String,
    pub press: Message,
}

/// The badge of the icon for `lead`, the most urgent part: while work goes
/// on, a ring around the icon (filled to `fraction` when the one action
/// that runs says how far it is, turning otherwise) and the number of
/// actions not over on the corner; actions that only wait, the number
/// alone; a glyph on its meaning's colour otherwise.
pub fn badge_of(lead: Part, pending: u32, fraction: Option<f32>) -> IconBadge {
    match lead {
        Part::Password => IconBadge::Glyph(IconName::Lock, SemanticColor::Accent),
        Part::Failed(_) => IconBadge::Glyph(IconName::Warning, SemanticColor::Danger),
        Part::Attention(_) => IconBadge::Glyph(IconName::Warning, SemanticColor::Warning),
        Part::Running(_) => IconBadge::Progress {
            fraction,
            count: Some(pending),
        },
        Part::Queued(_) => IconBadge::Count(pending),
        Part::Done(_) => IconBadge::Glyph(IconName::Check, SemanticColor::Success),
    }
}

/// What one part says. A wait for the password says what the action's own
/// panel says: the store cannot know whether a prompt is on screen, so no
/// wording promises one.
fn part_text(part: Part, i18n: &I18n) -> String {
    match part {
        Part::Password => i18n.t(keys::ACTION_PASSWORD),
        Part::Failed(count) => i18n.t_count(keys::ACTIVITY_INDICATOR_FAILED, count.into()),
        Part::Attention(count) => i18n.t_count(keys::ACTIVITY_INDICATOR_ATTENTION, count.into()),
        Part::Running(count) => i18n.t_count(keys::ACTIVITY_INDICATOR_RUNNING, count.into()),
        Part::Queued(count) => i18n.t_count(keys::ACTIVITY_INDICATOR_QUEUED, count.into()),
        Part::Done(count) => i18n.t_count(keys::ACTIVITY_INDICATOR_DONE, count.into()),
    }
}

/// The indicator for `summary`; `None` when there is nothing to say, so the
/// header keeps no room for it.
pub fn indicator(
    summary: &Summary,
    style: BadgeStyle,
    mode: Mode,
    i18n: &I18n,
) -> Option<Indicator> {
    let lead = summary.lead()?;
    let tip: Vec<String> = summary
        .parts()
        .into_iter()
        .map(|part| part_text(part, i18n))
        .collect();
    Some(Indicator {
        style,
        badge: badge_of(lead, summary.pending(), summary.fraction()),
        tip: tip.join(", "),
        label: part_text(lead, i18n),
        press: mode.opens(),
    })
}

/// Draws the indicator, with its tip. `sweep` is the turning phase (0 to 1)
/// of a ring whose work has no known extent.
pub fn indicator_view<'a>(
    indicator: &Indicator,
    sweep: f32,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let control = match indicator.style {
        BadgeStyle::Ring => primitives::icon_button_with_badge_phase_id(
            IconName::ListChecks,
            indicator.badge,
            sweep,
            indicator.press.clone(),
            indicator_id(),
            theme,
        ),
        BadgeStyle::Label => primitives::button_with_icon_with_id(
            IconName::ListChecks,
            indicator.label.clone(),
            ButtonVariant::Secondary,
            indicator.press.clone(),
            indicator_id(),
            theme,
        ),
    };
    page::tip(control, indicator.tip.clone(), theme)
}

// -- The lines -------------------------------------------------------------

/// One action of the session as the screen lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: ActionId,
    /// The icon of what is done to it.
    pub icon: IconName,
    /// What it is about: the app's name, or the computer.
    pub title: String,
    /// What is done to it: installation, removal, update.
    pub work: String,
    /// Advanced only; empty in Basic. The rows of a review's own details:
    /// each step's command, the lines the action's panel adds, and the last
    /// line of output.
    pub details: Vec<Fact>,
    /// Advanced only: the action printed output, which its log shows.
    pub has_output: bool,
}

/// The three groups of the screen, each in the order it is read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Groups {
    pub running: Vec<Row>,
    pub waiting: Vec<Row>,
    /// The ends of the session, the last one first.
    pub finished: Vec<Row>,
}

impl Groups {
    pub fn is_empty(&self) -> bool {
        self.running.is_empty() && self.waiting.is_empty() && self.finished.is_empty()
    }
}

/// The name of what `origin` is about.
fn title_of(origin: Option<Origin>, snapshot: Option<&Snapshot>, i18n: &I18n) -> String {
    match origin {
        Some(Origin::System) => i18n.t(keys::ACTIVITY_SYSTEM),
        #[cfg(feature = "net")]
        Some(Origin::Enabler(crate::actions::Enabler::Flatpak)) => {
            i18n.t(keys::WELCOME_FLATPAK_NAME)
        }
        #[cfg(feature = "net")]
        Some(Origin::FlatpakUpdates) => i18n.t(keys::UPDATES_GROUP_FLATPAK),
        Some(Origin::Item(item)) => snapshot
            .and_then(|snapshot| snapshot.item(&item))
            .map_or_else(
                || i18n.t(keys::ACTIVITY_APP_UNKNOWN),
                |item| item.name.clone(),
            ),
        None => i18n.t(keys::ACTIVITY_APP_UNKNOWN),
    }
}

/// The icon and the word for what is done.
fn work_of(intent: &Intent, i18n: &I18n) -> (IconName, String) {
    let (icon, key) = match intent.work() {
        Work::Install => (IconName::DownloadSimple, keys::ACTIVITY_WORK_INSTALL),
        Work::Remove => (IconName::Trash, keys::ACTIVITY_WORK_REMOVE),
        Work::Update => (IconName::ArrowsClockwise, keys::ACTIVITY_WORK_UPDATE),
    };
    (icon, i18n.t(key))
}

/// The exact commands of the plan the person reviewed and the lines the
/// action's panel adds in Advanced. The output is the log's.
fn details_of(shown: Shown<'_>, i18n: &I18n) -> Vec<Fact> {
    let steps = shown.action.reviewed().map_or(&[][..], |plan| plan.steps());
    let mut details: Vec<Fact> = steps
        .iter()
        .flat_map(|step| facts::command_rows(step, i18n))
        .collect();
    let advanced = Panel::of(shown, i18n, Level::Advanced);
    details.extend(advanced.advanced.into_iter().map(Fact::Text));
    details
}

/// The session's actions in their three groups.
pub fn groups(
    actions: &ActionsState,
    snapshot: Option<&Snapshot>,
    i18n: &I18n,
    level: Level,
) -> Groups {
    let mut groups = Groups::default();
    for shown in actions.session() {
        let id = shown.action.id();
        let (icon, work) = work_of(shown.action.intent(), i18n);
        let row = Row {
            id: id.clone(),
            icon,
            title: title_of(actions.origin_of(id), snapshot, i18n),
            work,
            details: if level.is_advanced() {
                details_of(shown, i18n)
            } else {
                Vec::new()
            },
            has_output: level.is_advanced() && !shown.display.output.is_empty(),
        };
        match Group::of(shown.action.state()) {
            Group::Running => groups.running.push(row),
            Group::Waiting => groups.waiting.push(row),
            Group::Finished => groups.finished.push(row),
        }
    }
    groups.finished.reverse();
    groups
}

// -- The screen ------------------------------------------------------------

/// What the screen needs besides the context.
#[derive(Clone, Copy)]
pub struct PageLook<'a> {
    pub level: Level,
    pub state: &'a State,
}

/// The details of line `id`: the commands and what the panel adds, then
/// the log of its output, which follows the end while it comes.
fn details_view<'a>(
    id: &ActionId,
    details: &[Fact],
    ctx: &Ctx<'a>,
    state: &'a State,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let mut lines = column![].spacing(theme.spacing().sm).width(Length::Fill);
    for detail in details {
        lines = lines.push(review_view::row_view(detail, theme));
    }
    if let Some(log) = state.log(id) {
        let id = id.clone();
        lines = lines.push(components::log_view(
            log,
            LogViewLabels::new(&state.labels.jump, &state.labels.copy)
                .height(Length::Fixed(LOG_HEIGHT)),
            move |event| Message::Activity(ActivityMsg::Log(id.clone(), event)),
            theme,
        ));
    }
    lines.into()
}

/// The log's text area, in logical px: a few lines of a build, not a page.
const LOG_HEIGHT: f32 = 200.0;

/// One line: what it is about and what is done, the action's panel, and in
/// Advanced the details under a disclosure.
fn row_view<'a>(ctx: &Ctx<'a>, row: &Row, look: PageLook<'a>) -> Element<'a, Message> {
    let theme = ctx.theme;
    let sp = theme.spacing();
    let mut lines = column![].spacing(sp.sm).width(Length::Fill);
    if let Some(shown) = ctx.actions.get(&row.id) {
        // The words of every other place an action shows: Basic's.
        let panel = Panel::of(shown, ctx.i18n, Level::Basic);
        lines = lines.push(action_panel::view_with(&panel, ctx.sweep, false, theme));
    }
    if !row.details.is_empty() || row.has_output {
        let open = look.state.details_open(&row.id);
        lines = lines.push(components::disclosure(
            &ctx.i18n.t(if open {
                keys::ACTIVITY_ADVANCED_HIDE
            } else {
                keys::ACTIVITY_ADVANCED_SHOW
            }),
            open,
            Message::Activity(ActivityMsg::ToggleDetails(row.id.clone())),
            details_view(&row.id, &row.details, ctx, look.state),
            theme,
        ));
    }
    // Under the line's title, as the grouped list's dividers are.
    let under = container(lines).padding(iced::Padding {
        top: 0.0,
        right: sp.md,
        bottom: sp.sm,
        left: theme.sizing().icon_medium + sp.sm * 2.0,
    });
    column![
        components::list_row(
            row.icon,
            row.title.as_str(),
            Some(row.work.as_str()),
            Space::new(),
            theme,
        ),
        under,
    ]
    .width(Length::Fill)
    .into()
}

/// The groups, or the empty state with its way to Updates.
fn list<'a>(
    ctx: &Ctx<'a>,
    snapshot: Option<&Snapshot>,
    look: PageLook<'a>,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let groups = groups(ctx.actions, snapshot, ctx.i18n, look.level);
    if groups.is_empty() {
        let updates = primitives::link_button(
            ctx.i18n.t(keys::ACTIVITY_EMPTY_ACTION),
            Message::Navigate(Route::Updates, None),
            theme,
        );
        return components::empty_state(
            IconName::ListChecks,
            &ctx.i18n.t(keys::ACTIVITY_EMPTY_TITLE),
            "",
            Some(updates),
            theme,
        );
    }
    let mut screen = column![].spacing(theme.spacing().md);
    for (title, rows) in [
        (keys::ACTIVITY_GROUP_RUNNING, &groups.running),
        (keys::ACTIVITY_GROUP_WAITING, &groups.waiting),
        (keys::ACTIVITY_GROUP_FINISHED, &groups.finished),
    ] {
        if rows.is_empty() {
            continue;
        }
        let lines = rows.iter().map(|row| row_view(ctx, row, look)).collect();
        screen = screen.push(
            column![
                components::group_header(&ctx.i18n.t(title), theme),
                components::grouped_list(lines, theme),
            ]
            .spacing(theme.spacing().xs),
        );
    }
    screen.into()
}

/// The Activity screen.
pub fn view<'a>(ctx: &Ctx<'a>, catalog: Catalog<'a>, look: PageLook<'a>) -> Element<'a, Message> {
    list(ctx, catalog.ready(), look)
}

/// `content` with the sheet over it (the `sheet` variant), open or not: the
/// same tree either way, so the page keeps its scroll and its focus.
pub fn sheet_around<'a>(
    content: Element<'a, Message>,
    ctx: &Ctx<'a>,
    catalog: Catalog<'a>,
    look: PageLook<'a>,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let close = Message::Activity(ActivityMsg::CloseSheet);
    let sheet = column![
        components::side_sheet_header(
            &ctx.i18n.t(keys::ACTIVITY_TITLE),
            None,
            close.clone(),
            theme
        ),
        components::themed_scrollable(
            container(list(ctx, catalog.ready(), look)).padding([0.0, theme.spacing().lg]),
            theme
        ),
    ]
    .height(Length::Fill);
    components::side_sheet(
        content,
        look.state.sheet,
        sheet,
        close,
        SideSheetOptions::default(),
        theme,
    )
}

#[cfg(test)]
mod tests;
