//! Draws a review: a sheet over the page or a dialog in its middle, with
//! what [`Facts`] says. Nothing is decided here: the buttons send what the
//! facts allow, and the confirm button is simply absent of a message when
//! the facts say it cannot work. Once confirmed the review shows the action
//! it queued as it runs, and one button: « Continuer en arrière-plan ».

use hyprnux_ui::components::{self, AlertVariant, DialogActionKind, SideSheetOptions};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{self, ButtonVariant};
use hyprnux_ui::theme::{HeadingLevel, HyprnuxTheme};
use iced::widget::{column, container, row, Space};
use iced::{Element, Length};

use super::facts::{Details, Facts, Row};
use super::{press_see, press_update, ActionMsg, Layout, ReviewState, Reviews};
use crate::actions::ActionsState;
use crate::app::Message;
use crate::i18n::{keys, I18n};
use crate::runners::ConfirmBlocked;
use crate::ui::action_panel::{self, Panel};
use crate::ui::activity::ActivityMsg;
use crate::ui::level::Level;

/// The widest a dialog's panel is.
const DIALOG_WIDTH: f32 = 520.0;

/// How tall a dialog's scrolling body is while the details are open.
const DIALOG_DETAILS_HEIGHT: f32 = 360.0;

/// What drawing the review needs besides the state.
pub struct Env<'a> {
    pub layout: Layout,
    pub i18n: &'a I18n,
    pub confirm: Result<(), ConfirmBlocked>,
    /// The actions, for the one a confirmed review shows.
    pub actions: &'a ActionsState,
    pub level: Level,
    /// The moving bar's phase.
    pub sweep: f32,
}

fn act(message: ActionMsg) -> Message {
    Message::Action(message)
}

/// `content` with the review over it: always the same tree, open or not,
/// so the page keeps its scroll and its focus when a review opens and
/// closes.
pub fn around<'a>(
    content: Element<'a, Message>,
    reviews: &Reviews,
    env: &Env<'_>,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let close = act(ActionMsg::CloseReview);
    match env.layout {
        Layout::Sheet | Layout::Progress => {
            let sheet = reviews.shown().map_or_else(
                || Space::new().into(),
                |state| {
                    let facts = Facts::of(state, env.i18n, env.confirm);
                    sheet(&facts, permissions(state, env, theme), env, theme)
                },
            );
            components::side_sheet(
                content,
                reviews.is_open(),
                sheet,
                close,
                SideSheetOptions {
                    on_closed: Some(act(ActionMsg::ReviewClosed)),
                    ..Default::default()
                },
                theme,
            )
        }
        Layout::Dialog => {
            let dialog = reviews.open().map(|state| {
                let facts = Facts::of(state, env.i18n, env.confirm);
                dialog(&facts, permissions(state, env, theme), env, theme)
            });
            components::modal_overlay_maybe(content, dialog, Some(close), theme)
        }
    }
}

/// What a Flatpak plan lets its app reach, drawn under the plain lines: the
/// block of [`flatpak::permissions_block`](super::flatpak::permissions_block),
/// when the plan has permissions to say. A build without the network has no
/// Flatpak plan.
/// An install's box « Seulement pour moi » comes first, or the
/// line that says it is for the person only.
#[cfg(feature = "net")]
fn permissions<'a>(
    state: &ReviewState,
    env: &Env<'_>,
    theme: &HyprnuxTheme,
) -> Option<Element<'a, Message>> {
    let for_whom = super::flatpak::for_whom_block(state, env.level, env.i18n, theme);
    let block = super::flatpak::block_of(state, env.level, env.i18n, theme);
    match (for_whom, block) {
        (Some(for_whom), Some(block)) => Some(
            column![for_whom, block]
                .spacing(theme.spacing().md)
                .width(Length::Fill)
                .into(),
        ),
        (one, other) => one.or(other),
    }
}

#[cfg(not(feature = "net"))]
fn permissions<'a>(
    _state: &ReviewState,
    _env: &Env<'_>,
    _theme: &HyprnuxTheme,
) -> Option<Element<'a, Message>> {
    None
}

/// The sheet: its header, the scrolling body, the buttons.
fn sheet<'a>(
    facts: &Facts,
    permissions: Option<Element<'a, Message>>,
    env: &Env<'_>,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let sp = theme.spacing();
    let header = components::side_sheet_header(
        &facts.title,
        Some(&facts.subtitle),
        act(ActionMsg::CloseReview),
        theme,
    );
    let body = container(body(facts, permissions, env, theme)).padding([0.0, sp.lg]);
    let footer = container(footer(facts, env, theme)).padding([sp.md, sp.lg]);
    column![header, components::themed_scrollable(body, theme), footer,]
        .height(Length::Fill)
        .into()
}

/// The dialog: a panel with the same body and buttons.
fn dialog<'a>(
    facts: &Facts,
    permissions: Option<Element<'a, Message>>,
    env: &Env<'_>,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let sp = theme.spacing();
    // What an app may reach is long: the body scrolls with it too.
    let body = if facts.details.is_some() || permissions.is_some() {
        container(components::themed_scrollable(
            body(facts, permissions, env, theme),
            theme,
        ))
        .height(Length::Fixed(DIALOG_DETAILS_HEIGHT))
        .into()
    } else {
        body(facts, permissions, env, theme)
    };
    components::dialog_panel(
        column![
            primitives::heading(&facts.title, HeadingLevel::Small, theme),
            primitives::caption(&facts.subtitle, theme),
            body,
            footer(facts, env, theme),
        ]
        .spacing(sp.md),
        DIALOG_WIDTH,
        theme,
    )
}

/// What the review says: the headline, the plain notes, the password line,
/// what a Flatpak app may reach, the action once confirmed, and « Voir les
/// détails ».
fn body<'a>(
    facts: &Facts,
    permissions: Option<Element<'a, Message>>,
    env: &Env<'_>,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let sp = theme.spacing();
    let mut lines = column![].spacing(sp.sm).width(Length::Fill);
    lines = lines.push(if facts.failed {
        components::alert(
            IconName::Warning,
            &facts.headline,
            AlertVariant::Warning,
            None,
            theme,
        )
    } else if facts.busy {
        primitives::body_secondary(&facts.headline, theme)
    } else {
        primitives::body(&facts.headline, theme)
    });
    for note in &facts.notes {
        lines = lines.push(primitives::body_secondary(note, theme));
    }
    if let Some(password) = &facts.password {
        lines = lines.push(primitives::caption_with_icon(
            IconName::Lock,
            password,
            theme,
        ));
    }
    if let Some(permissions) = permissions {
        lines = lines.push(permissions);
    }
    if let Some(shown) = facts
        .started
        .as_ref()
        .and_then(Option::as_ref)
        .and_then(|id| env.actions.get(id))
    {
        let panel = Panel::of(shown, env.i18n, env.level);
        lines = lines.push(action_panel::view(&panel, env.sweep, theme));
    }
    if let Some(title) = &facts.details_title {
        let details: Element<'a, Message> = facts.details.as_ref().map_or_else(
            || Space::new().into(),
            |details| details_view(details, theme),
        );
        lines = lines.push(components::disclosure(
            title,
            facts.details_open,
            act(ActionMsg::ToggleDetails),
            details,
            theme,
        ));
    }
    lines.into()
}

/// The Advanced facts: sections of rows. A command is mono text that wraps
/// (the interim of a copyable code block).
pub(in crate::ui::review) fn details_view<'a, M: 'a>(
    details: &Details,
    theme: &HyprnuxTheme,
) -> Element<'a, M> {
    let sp = theme.spacing();
    let mut sections = column![].spacing(sp.md).width(Length::Fill);
    for section in &details.sections {
        let mut rows = column![].spacing(sp.xs).width(Length::Fill);
        if let Some(heading) = &section.heading {
            rows = rows.push(components::group_header(heading, theme));
        }
        for row in &section.rows {
            rows = rows.push(row_view(row, theme));
        }
        sections = sections.push(rows);
    }
    sections.into()
}

/// One row of the Advanced facts. The Activity screen draws its own
/// details with it.
pub(crate) fn row_view<'a, M: 'a>(row: &Row, theme: &HyprnuxTheme) -> Element<'a, M> {
    match row {
        Row::KeyValue(key, value) => components::key_value_mono(key, value, theme),
        Row::Change(name, detail) => column![
            primitives::body(name, theme),
            primitives::caption_secondary(detail, theme),
        ]
        .into(),
        Row::Text(text) => primitives::caption_secondary(text, theme),
        Row::Command { runs_as, command } => column![
            primitives::caption_secondary(runs_as, theme),
            primitives::mono(command, theme),
        ]
        .spacing(theme.spacing().xxs)
        .into(),
    }
}

/// Cancel and Install; an Install that is off says why under it. No key
/// confirms the review: the buttons are not given the focus when it opens.
/// A confirmed review has only « Continuer en arrière-plan »: its action
/// has its own Cancel, and the header closes it.
fn footer<'a>(facts: &Facts, env: &Env<'_>, theme: &HyprnuxTheme) -> Element<'a, Message> {
    if facts.started.is_some() {
        // The action has its own Cancel: what this review can still offer
        // is to leave it going and look at the session's activity.
        return row![
            Space::new().width(Length::Fill),
            primitives::button(
                env.i18n.t(keys::ACTIVITY_BACKGROUND),
                ButtonVariant::Secondary,
                Message::Activity(ActivityMsg::Open),
                theme,
            ),
        ]
        .into();
    }
    if let Some((label, page)) = &facts.see_page {
        // A conflict with an app: its page, where « Retirer » is, in this
        // review's place.
        return row![
            Space::new().width(Length::Fill),
            primitives::button(
                facts.cancel.clone(),
                ButtonVariant::Secondary,
                act(ActionMsg::CloseReview),
                theme,
            ),
            primitives::button(
                label.clone(),
                ButtonVariant::Primary,
                press_see(page),
                theme,
            ),
        ]
        .spacing(theme.spacing().sm)
        .into();
    }
    if let Some(label) = &facts.update_all {
        // The update of one app cannot be made alone: this button opens
        // the review of the whole system's, in this one's place.
        return row![
            Space::new().width(Length::Fill),
            primitives::button(
                facts.cancel.clone(),
                ButtonVariant::Secondary,
                act(ActionMsg::CloseReview),
                theme,
            ),
            primitives::button(
                label.clone(),
                ButtonVariant::Primary,
                press_update(true).expect("true offers the update"),
                theme,
            ),
        ]
        .spacing(theme.spacing().sm)
        .into();
    }
    match &facts.reason {
        Some(reason) => row![
            Space::new().width(Length::Fill),
            primitives::button(
                facts.cancel.clone(),
                ButtonVariant::Secondary,
                act(ActionMsg::CloseReview),
                theme,
            ),
            primitives::button_disabled_with_reason(
                facts.confirm.clone(),
                if facts.destructive {
                    ButtonVariant::Danger
                } else {
                    ButtonVariant::Primary
                },
                reason.clone(),
                theme,
            ),
        ]
        .spacing(theme.spacing().sm)
        .into(),
        None => components::dialog_actions(
            facts.cancel.clone(),
            act(ActionMsg::CloseReview),
            facts.confirm.clone(),
            facts.can_confirm.then(|| act(ActionMsg::Confirm(facts.id))),
            if facts.destructive {
                DialogActionKind::Destructive
            } else {
                DialogActionKind::Primary
            },
            theme,
        ),
    }
}
