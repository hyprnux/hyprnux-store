//! Closing the window while an action runs.
//!
//! Every way to close the window (the chrome's close button, the menu, the
//! compositor's own close) is a [`CloseMsg::Request`], and the window only
//! closes when the engine says so
//! ([`Engine::close_requested`](crate::planner::engine::Engine::close_requested)):
//! at once when nothing holds it; after the actions were told to stop
//! (a status over the page says so, and nothing dismisses it); or, when a
//! step is past its point of no return, after a question.
//!
//! The question says what really happens, as the engine knows it
//! ([`CloseQuestion`]): a step past its point of no return goes on by itself
//! when the window closes, and only its result is not shown; the keyring's
//! install finishes and the update then stops. Its two answers are
//! « Rester ouvert », which does nothing else (also Escape and a click
//! beside the question), and « Fermer », which closes the window and sends
//! nothing to the step: what can still stop is stopped first (the status
//! shows, as for a plain request), and the step past its point of no return
//! is not waited for. No key picks the second one: Enter is no
//! shortcut here and the buttons take no focus when the question opens.
//!
//! A question nobody answers goes away by itself when the step ends (the
//! engine says so, `Effect::DropQuestion`): the window stays open, and a
//! later request closes it at once. The window never closes without an
//! answer.
//!
//! The state is plain data ([`Closing`]); the app turns the engine's answers
//! into it and into the window's close, and [`around`] only draws it.

use hyprnux_ui::components;
use hyprnux_ui::primitives::{self, ButtonVariant};
use hyprnux_ui::theme::{HeadingLevel, HyprnuxTheme};
use iced::widget::{column, row, Space};
use iced::{Element, Length};

use crate::app::Message;
use crate::i18n::{keys, I18n, Key};
use crate::planner::action::Work;
use crate::planner::engine::{CloseQuestion, CloseVerdict};
use crate::ui::shortcuts::Shortcut;

/// The widest the question's panel is.
const PANEL_WIDTH: f32 = 440.0;

/// What the window does about a request to close it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Closing {
    /// No request is pending.
    #[default]
    Idle,
    /// The actions were told to stop: the status shows, and the window
    /// closes when they have ended.
    Stopping,
    /// A step past its point of no return runs: the question shows.
    Asking,
    /// The window was asked to close, once.
    Gone,
}

/// What the buttons, the keys and the window's close requests send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseMsg {
    /// The person asked to close the window.
    Request,
    /// « Rester ouvert »: nothing else happens.
    Stay,
    /// « Voir l'activité »: the question goes and Activity opens, to see
    /// what still runs. Nothing is stopped.
    Activity,
    /// « Fermer »: the window closes, once what can stop has stopped.
    CloseNow,
}

impl Closing {
    /// Whether the status or the question is on screen, and takes the
    /// keyboard.
    pub fn is_open(self) -> bool {
        matches!(self, Self::Stopping | Self::Asking)
    }

    /// After the engine answered a request to close.
    pub fn after_verdict(self, verdict: CloseVerdict) -> Self {
        if self == Self::Gone {
            return self;
        }
        match verdict {
            CloseVerdict::CloseNow => Self::Gone,
            CloseVerdict::Dialog => Self::Asking,
            CloseVerdict::Stopping => Self::Stopping,
        }
    }

    /// After the engine withdrew the question: it goes, and only it.
    pub fn after_question_dropped(self) -> Self {
        match self {
            Self::Asking => Self::Idle,
            other => other,
        }
    }

    /// After the engine asked the question by itself (a step crossed its
    /// point of no return while the actions were stopping).
    pub fn after_ask(self) -> Self {
        if self == Self::Gone {
            return self;
        }
        Self::Asking
    }
}

/// What a shortcut does while the status or the question is on screen:
/// Escape answers « Rester ouvert », and nothing else is taken. Enter is no
/// shortcut, so no key ever picks « Fermer à la fin ».
pub fn key(closing: Closing, shortcut: Shortcut) -> Option<CloseMsg> {
    match (closing, shortcut) {
        (Closing::Asking, Shortcut::Escape) => Some(CloseMsg::Stay),
        _ => None,
    }
}

/// `content` with the status or the question over it: always the same
/// tree, shown or not, so the page keeps its scroll and its focus.
pub fn around<'a>(
    content: Element<'a, Message>,
    closing: Closing,
    question: Option<CloseQuestion>,
    i18n: &I18n,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let (panel, dismiss) = match closing {
        Closing::Idle | Closing::Gone => (None, None),
        // Nothing dismisses the status: the window closes by itself.
        Closing::Stopping => (Some(status(i18n, theme)), None),
        // The engine has no question to show when the step ended in the
        // same update: it withdraws it right after.
        Closing::Asking => (
            question.map(|question| self::question(question, i18n, theme)),
            Some(Message::Close(CloseMsg::Stay)),
        ),
    };
    components::modal_overlay_maybe(content, panel, dismiss, theme)
}

fn status<'a>(i18n: &I18n, theme: &HyprnuxTheme) -> Element<'a, Message> {
    components::dialog_panel(
        primitives::body(&i18n.t(keys::CLOSE_STOPPING), theme),
        PANEL_WIDTH,
        theme,
    )
}

/// What the question says of what is going on.
pub fn question_key(question: CloseQuestion) -> Key {
    match question {
        CloseQuestion::Keyring => keys::CLOSE_QUESTION_KEYRING,
        CloseQuestion::Commit(Some(Work::Install)) => keys::CLOSE_QUESTION_COMMIT_INSTALL,
        CloseQuestion::Commit(Some(Work::Update)) => keys::CLOSE_QUESTION_COMMIT_UPDATE,
        CloseQuestion::Commit(Some(Work::Remove)) => keys::CLOSE_QUESTION_COMMIT_REMOVE,
        CloseQuestion::Commit(None) => keys::CLOSE_QUESTION_COMMIT_OTHER,
    }
}

/// The question: « Rester ouvert » first and the primary button, « Fermer »
/// second.
fn question<'a>(
    question: CloseQuestion,
    i18n: &I18n,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let sp = theme.spacing();
    let buttons = row![
        primitives::button(
            i18n.t(keys::ACTIVITY_SEE),
            ButtonVariant::Secondary,
            Message::Close(CloseMsg::Activity),
            theme,
        ),
        Space::new().width(Length::Fill),
        primitives::button(
            i18n.t(keys::CLOSE_STAY),
            ButtonVariant::Primary,
            Message::Close(CloseMsg::Stay),
            theme,
        ),
        primitives::button(
            i18n.t(keys::CLOSE_NOW),
            ButtonVariant::Secondary,
            Message::Close(CloseMsg::CloseNow),
            theme,
        ),
    ]
    .spacing(sp.sm);
    components::dialog_panel(
        column![
            primitives::heading(
                &i18n.t(keys::CLOSE_QUESTION_TITLE),
                HeadingLevel::Small,
                theme
            ),
            primitives::body(&i18n.t(question_key(question)), theme),
            buttons,
        ]
        .spacing(sp.md),
        PANEL_WIDTH,
        theme,
    )
}
