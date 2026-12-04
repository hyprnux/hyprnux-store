//! « Changer de version »: an installed app moved to its other version,
//! the official one or the community's, each step the store's own.
//!
//! - **To the official version**: the app is removed (its review, its
//!   action), and once that action has ended well, the official version's
//!   review opens. The password is asked twice.
//! - **To the community's**: the AUR flow of the app (its warning, its
//!   recipe's review, its build), whose one action removes the app only
//!   once the community version is built and confirmed, then installs it
//!   (`planner::local_runner`). The password is asked several times.
//!
//! Before anything, a question says so plainly. Every end that is not the
//! other version installed leaves a line over the page ([`SwitchEnd`]):
//! nothing changed, the removal did not finish, or the app was removed and
//! is not installed. Nothing here runs anything: the state is plain
//! data the window follows.

use hyprnux_ui::components;
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{self, ButtonVariant};
use hyprnux_ui::theme::{HeadingLevel, HyprnuxTheme};
use iced::widget::{column, row, Space};
use iced::{Element, Length};

use crate::app::Message;
use crate::catalog::snapshot::ItemId;
use crate::i18n::{keys, I18n};
use crate::ident::{ActionId, PackageName, SourceId};
use crate::ui::review::ReviewId;

/// The widest the question's panel is.
const PANEL_WIDTH: f32 = 440.0;

/// What the question and the page's button send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchMsg {
    /// « Changer de version » on the page of this app, to this source.
    Ask(ItemId, SourceId),
    /// « Continuer »: the review of the removal opens.
    Proceed,
    /// « Annuler », Escape or a click beside the question.
    Dismiss,
    /// The line about how a change ended is closed.
    EndClosed,
}

/// A change of version under way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switch {
    /// The page's app.
    pub item: ItemId,
    /// Its name, for the question.
    pub name: String,
    /// The version that replaces the one installed.
    pub to: Then,
    pub stage: Stage,
}

/// The version that replaces the one installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Then {
    /// pacman installs these, the official packages of the app, once the
    /// app is removed.
    Official(Vec<PackageName>),
    /// The AUR flow of the app, its variant as the page's picker says; its
    /// action removes these, the app's installed packages, once the
    /// community version is built and confirmed.
    Community(Vec<PackageName>),
}

/// How far a community change's action got with the removal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    /// Not started: the app is installed as before.
    NotYet,
    /// Under way, or stopped before it said it ended well.
    Started,
    /// Ended well: the app is not installed until the install ends well.
    Done,
}

/// Where the change is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// The question is on screen.
    Asking,
    /// To the official version: the removal's review is open (`action:
    /// None`), or its action runs.
    Removing {
        review: ReviewId,
        action: Option<ActionId>,
    },
    /// To the official version, the app removed: the install's review is
    /// open (`action: None`), or its action runs.
    Installing {
        review: ReviewId,
        action: Option<ActionId>,
    },
    /// To the community's: the AUR flow of the app is open (`action:
    /// None`), or its action runs, `removal` as far as it said.
    Community {
        action: Option<ActionId>,
        removal: Removal,
    },
}

/// How a change of version ended, when it is not the other version
/// installed: the line over the page says it until it is closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchEnd {
    /// The app's name.
    pub name: String,
    pub kind: EndKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndKind {
    /// Nothing was removed: the app is installed as before.
    Kept,
    /// The removal did not end well: the other version was not installed,
    /// and the action's end says what the removal did.
    Stopped,
    /// The app was removed and the official version not installed.
    NotReplacedOfficial,
    /// The app was removed and the community version not installed: a new
    /// Install prepares it again (what was built is never kept).
    NotReplacedCommunity,
}

impl SwitchEnd {
    pub fn text(&self, i18n: &I18n) -> String {
        let key = match self.kind {
            EndKind::Kept => keys::SWITCH_END_KEPT,
            EndKind::Stopped => keys::SWITCH_END_STOPPED,
            EndKind::NotReplacedOfficial => keys::SWITCH_END_NOT_REPLACED_OFFICIAL,
            EndKind::NotReplacedCommunity => keys::SWITCH_END_NOT_REPLACED_COMMUNITY,
        };
        i18n.t_with(key, &[("name", &self.name)])
    }

    /// The line, over the page.
    pub fn view<'a>(&self, i18n: &I18n, theme: &HyprnuxTheme) -> Element<'a, Message> {
        let (icon, variant) = match self.kind {
            EndKind::Kept => (IconName::Info, components::AlertVariant::Info),
            _ => (IconName::Warning, components::AlertVariant::Warning),
        };
        components::alert(
            icon,
            &self.text(i18n),
            variant,
            Some(Message::Switch(SwitchMsg::EndClosed)),
            theme,
        )
    }
}

impl Switch {
    /// Whether the question is on screen, and takes the keyboard.
    pub fn is_asking(&self) -> bool {
        self.stage == Stage::Asking
    }

    /// The action the change follows, once it got that far.
    pub fn action(&self) -> Option<&ActionId> {
        match &self.stage {
            Stage::Asking => None,
            Stage::Removing { action, .. }
            | Stage::Installing { action, .. }
            | Stage::Community { action, .. } => action.as_ref(),
        }
    }

    /// Whether the change holds against another one asked: any change
    /// past its question. Each of its ends lets it go
    /// (`app::switch_flow`).
    pub fn holds(&self) -> bool {
        !self.is_asking()
    }

    /// The question, while it is on screen.
    pub fn question<'a>(&self, i18n: &I18n, theme: &HyprnuxTheme) -> Option<Element<'a, Message>> {
        if !self.is_asking() {
            return None;
        }
        let sp = theme.spacing();
        let body = match self.to {
            Then::Official(_) => keys::SWITCH_BODY_OFFICIAL,
            Then::Community(_) => keys::SWITCH_BODY_COMMUNITY,
        };
        let buttons = row![
            Space::new().width(Length::Fill),
            primitives::button(
                i18n.t(keys::SWITCH_CANCEL),
                ButtonVariant::Secondary,
                Message::Switch(SwitchMsg::Dismiss),
                theme,
            ),
            primitives::button(
                i18n.t(keys::SWITCH_CONTINUE),
                ButtonVariant::Primary,
                Message::Switch(SwitchMsg::Proceed),
                theme,
            ),
        ]
        .spacing(sp.sm);
        Some(components::dialog_panel(
            column![
                primitives::heading(&i18n.t(keys::SWITCH_TITLE), HeadingLevel::Small, theme),
                primitives::body(&i18n.t_with(body, &[("name", &self.name)]), theme),
                buttons,
            ]
            .spacing(sp.md),
            PANEL_WIDTH,
            theme,
        ))
    }
}

/// `content` with the question over it while it asks.
pub fn around<'a>(
    content: Element<'a, Message>,
    switch: Option<&Switch>,
    i18n: &I18n,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let question = switch.and_then(|switch| switch.question(i18n, theme));
    let dismiss = switch.map(|_| Message::Switch(SwitchMsg::Dismiss));
    components::modal_overlay_maybe(content, question, dismiss, theme)
}
