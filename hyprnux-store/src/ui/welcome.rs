//! The Flathub card: shown once, on the first open, when the
//! person has no Flathub of their own. Two buttons answer it: « Ajouter
//! Flathub (recommandé) » adds Flathub for them (no password), « Pas
//! maintenant » declines. Either answer is kept (`sources::flathub_offer`)
//! and the card is not shown again; closing it (Escape) keeps nothing, and
//! it shows on the next open.
//!
//! The state is plain data ([`FlathubCard`]); the app answers its messages
//! (`app::flathub_flow`), and [`view_with`] only draws it. **Nothing here adds
//! anything**: only the main button of the card sends [`FlathubMsg::Add`];
//! Escape and a close are [`FlathubMsg::Dismiss`], which keeps nothing. The
//! card says in plain words that Hyprnux does not review Flathub's apps, and
//! on a gated edition that their updates are not held back.
//!
//! Without Flatpak the card is the same invitation, and the
//! store does all of it: « Activer Flatpak » ([`FlathubMsg::Enable`]) opens
//! the review of Flatpak's install, like any app of the system's; once it is
//! installed, Flathub is added with no second card. The press, then the
//! review's own confirm, are the consent.
//!
//! After « Pas maintenant » the offer is not lost: while
//! Flatpak or Flathub is still missing, Discover (that page alone) carries a
//! slim banner ([`banner`]) whose one button sends the very message of the
//! card's main button ([`main_msg`]): no new action, no new privilege. The
//! `flathub-offer` variant ([`Offer`]) can turn the banner off (`card-only`).
//!
//! The words are a value ([`Texts`]) so the tests read what the card says
//! without a window. Basic never says « remote », « dépôt » or « paquet »;
//! Advanced adds what is added, and where from.

use std::sync::Arc;

use hyprnux_flathub_file::FLATHUB_FILE;
use hyprnux_ui::components::{self, AlertVariant};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{self, ButtonVariant};
use hyprnux_ui::theme::{HeadingLevel, HyprnuxTheme};
use iced::widget::{column, row, Space};
use iced::{Element, Length};

use crate::backend::flatpak::{AddFlathubError, FlathubState, FlatpakBackend};
use crate::i18n::{keys, I18n, Key};
use crate::ui::level::Level;
use crate::ui::shortcuts::Shortcut;

/// What the card shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlathubCard {
    pub variant: CardVariant,
    /// The note of a gated edition: Flathub's apps are not held back.
    pub edition_note: Option<EditionNote>,
    /// Flathub is being added: the buttons wait.
    pub busy: bool,
    /// The last add failed: said on the card, which stays.
    pub failed: bool,
}

impl FlathubCard {
    /// The card as it opens: nothing under way, nothing failed. For the
    /// tests: the app builds the card from the live state of its Flathub
    /// flow (`app::flathub_flow`).
    #[cfg(test)]
    pub fn new(variant: CardVariant, edition_note: Option<EditionNote>) -> Self {
        Self {
            variant,
            edition_note,
            busy: false,
            failed: false,
        }
    }
}

/// Which card: the person's own Flathub is missing, or only the system has
/// one; or Flatpak itself is missing (the store installs it, then adds
/// Flathub), or it was installed from the card in this run and Flathub is
/// still to add (a try that failed, offered again alone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardVariant {
    Standard,
    SystemOnly,
    NoFlatpak,
    FlatpakInstalled,
}

/// The edition's gating, said beside Flathub's apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditionNote {
    /// Pro: the system's updates wait 7 days, Flathub's do not.
    Pro7,
    /// Enterprise: the system's updates wait 30 days, Flathub's do not.
    Enterprise30,
}

/// What the card asks of the app.
#[derive(Debug, Clone)]
pub enum FlathubMsg {
    /// « Ajouter Flathub (recommandé) »: add Flathub.
    Add,
    /// « Activer Flatpak »: open the review of Flatpak's install.
    Enable,
    /// Flatpak was detected again after its install: the backend, or `None`
    /// when it is still not there.
    Detected(Option<Arc<FlatpakBackend>>),
    /// Escape, or the card closed: nothing kept.
    Dismiss,
    /// « Pas maintenant »: the answer is no, and it is kept.
    NotNow,
    /// The add ended: Flathub's state read back, or why it failed.
    Added(Arc<Result<FlathubState, AddFlathubError>>),
}

/// How the card is drawn besides its state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Look {
    /// Advanced says what is added, and where from.
    pub level: Level,
}

/// What goes on after « Pas maintenant » (the `flathub-offer` variant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Offer {
    /// A slim banner over Discover, until Flathub is there.
    #[default]
    Banner,
    /// Nothing more: the card was the only offer.
    CardOnly,
}

impl Offer {
    /// The variant's values, first is the default.
    #[cfg(debug_assertions)]
    pub const VARIANTS: &'static [&'static str] = &["banner", "card-only"];

    pub fn from_variant(value: Option<&str>) -> Self {
        match value {
            Some("card-only") => Self::CardOnly,
            _ => Self::Banner,
        }
    }
}

impl CardVariant {
    /// The line that says the last try failed: Flatpak's install, Flathub's
    /// add, or Flathub's part alone once Flatpak is installed.
    pub(crate) fn failed_key(self) -> Key {
        match self {
            Self::Standard | Self::SystemOnly => keys::WELCOME_FLATHUB_NOT_ADDED,
            Self::NoFlatpak => keys::WELCOME_FLATPAK_NOT_INSTALLED,
            Self::FlatpakInstalled => keys::WELCOME_FLATPAK_FLATHUB_NOT_ADDED,
        }
    }

    /// The line that says the work is under way.
    pub(crate) fn busy_key(self) -> Key {
        match self {
            Self::NoFlatpak => keys::WELCOME_FLATPAK_INSTALLING,
            Self::Standard | Self::SystemOnly | Self::FlatpakInstalled => {
                keys::WELCOME_FLATHUB_ADDING
            }
        }
    }
}

/// What Escape does while the card is on screen: [`FlathubMsg::Dismiss`],
/// which keeps nothing. No other shortcut is the card's.
pub fn key(shortcut: Shortcut) -> Option<FlathubMsg> {
    matches!(shortcut, Shortcut::Escape).then_some(FlathubMsg::Dismiss)
}

/// What the card says, as strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Texts {
    pub title: String,
    pub body: String,
    /// Without Flatpak: the store installs it and adds Flathub.
    pub flatpak: Option<String>,
    /// Hyprnux does not review the apps of Flathub.
    pub unreviewed: String,
    /// Only the system has a Flathub.
    pub system_only: Option<String>,
    /// Pro or Enterprise: Flathub's apps are not held back.
    pub edition_note: Option<String>,
    /// The last add failed.
    pub failed: Option<String>,
    /// Flathub is being added.
    pub adding: Option<String>,
    /// The main button's: « Ajouter Flathub (recommandé) », or « Activer
    /// Flatpak » without Flatpak.
    pub add: String,
    /// The other button's: « Pas maintenant ».
    pub decline: String,
    /// Advanced: what is added, and where from.
    pub detail: Option<String>,
}

impl Texts {
    pub fn of(card: &FlathubCard, look: Look, i18n: &I18n) -> Self {
        let advanced = look.level.is_advanced();
        let (add, detail) = match card.variant {
            CardVariant::Standard | CardVariant::SystemOnly => (
                keys::WELCOME_FLATHUB_ADD,
                keys::WELCOME_FLATHUB_ADVANCED_DETAIL,
            ),
            CardVariant::NoFlatpak => (
                keys::WELCOME_FLATPAK_ENABLE,
                keys::WELCOME_FLATPAK_ADVANCED_DETAIL,
            ),
            CardVariant::FlatpakInstalled => (
                keys::WELCOME_FLATHUB_ADD,
                keys::WELCOME_FLATPAK_ADVANCED_DETAIL,
            ),
        };
        Self {
            title: i18n.t(keys::WELCOME_FLATHUB_TITLE),
            body: i18n.t(keys::WELCOME_FLATHUB_BODY),
            flatpak: (card.variant == CardVariant::NoFlatpak)
                .then(|| i18n.t(keys::WELCOME_FLATPAK_BODY)),
            unreviewed: i18n.t(keys::WELCOME_FLATHUB_UNREVIEWED),
            system_only: (card.variant == CardVariant::SystemOnly)
                .then(|| i18n.t(keys::WELCOME_FLATHUB_SYSTEM_ONLY)),
            edition_note: card.edition_note.map(|note| {
                i18n.t(match note {
                    EditionNote::Pro7 => keys::WELCOME_FLATHUB_NOTE_PRO,
                    EditionNote::Enterprise30 => keys::WELCOME_FLATHUB_NOTE_ENTERPRISE,
                })
            }),
            failed: card.failed.then(|| i18n.t(card.variant.failed_key())),
            adding: card.busy.then(|| i18n.t(card.variant.busy_key())),
            add: i18n.t(add),
            decline: i18n.t(keys::WELCOME_FLATHUB_NOT_NOW),
            detail: advanced.then(|| i18n.t_with(detail, &[("file", FLATHUB_FILE)])),
        }
    }

    /// Every text, in the order the card reads them.
    #[cfg(test)]
    pub fn all(&self) -> Vec<&str> {
        let mut texts = vec![self.title.as_str(), self.body.as_str()];
        texts.extend(self.flatpak.as_deref());
        texts.push(self.unreviewed.as_str());
        texts.extend(self.system_only.as_deref());
        texts.extend(self.edition_note.as_deref());
        texts.extend(self.failed.as_deref());
        texts.extend(self.adding.as_deref());
        texts.push(self.add.as_str());
        texts.push(self.decline.as_str());
        texts.extend(self.detail.as_deref());
        texts
    }
}

/// Draws `card` as `look` says.
pub fn view_with<'a>(
    card: &FlathubCard,
    look: Look,
    i18n: &I18n,
    theme: &HyprnuxTheme,
) -> Element<'a, FlathubMsg> {
    draw(card, &Texts::of(card, look, i18n), theme)
}

/// The card: its words, the two buttons, and what waits or failed. Only
/// the main button sends [`FlathubMsg::Add`], or [`FlathubMsg::Enable`]
/// without Flatpak.
fn draw<'a>(card: &FlathubCard, texts: &Texts, theme: &HyprnuxTheme) -> Element<'a, FlathubMsg> {
    let sp = theme.spacing();
    let mut lines = column![
        primitives::heading(&texts.title, HeadingLevel::Small, theme),
        primitives::body(&texts.body, theme),
    ]
    .spacing(sp.sm)
    .width(Length::Fill);
    if let Some(flatpak) = &texts.flatpak {
        lines = lines.push(primitives::body(flatpak, theme));
    }
    lines = lines.push(primitives::body_secondary(&texts.unreviewed, theme));
    if let Some(system_only) = &texts.system_only {
        lines = lines.push(components::alert(
            IconName::Info,
            system_only,
            AlertVariant::Info,
            None,
            theme,
        ));
    }
    if let Some(note) = &texts.edition_note {
        lines = lines.push(components::alert(
            IconName::Info,
            note,
            AlertVariant::Info,
            None,
            theme,
        ));
    }
    if let Some(failed) = &texts.failed {
        lines = lines.push(components::alert(
            IconName::Warning,
            failed,
            AlertVariant::Warning,
            None,
            theme,
        ));
    }
    if let Some(detail) = &texts.detail {
        lines = lines.push(primitives::caption_with_icon(IconName::Info, detail, theme));
    }
    if let Some(adding) = &texts.adding {
        lines = lines.push(primitives::caption_secondary(adding, theme));
    }
    lines = lines.push(buttons(card, texts, theme));
    components::card(lines, theme)
}

/// What the card's main button asks: Flatpak's install without Flatpak,
/// Flathub's add otherwise.
pub fn main_msg(variant: CardVariant) -> FlathubMsg {
    match variant {
        CardVariant::NoFlatpak => FlathubMsg::Enable,
        CardVariant::Standard | CardVariant::SystemOnly | CardVariant::FlatpakInstalled => {
            FlathubMsg::Add
        }
    }
}

/// The card's buttons: they wait while Flatpak is installed or Flathub
/// added.
fn buttons<'a>(card: &FlathubCard, texts: &Texts, theme: &HyprnuxTheme) -> Element<'a, FlathubMsg> {
    let busy = card.busy;
    let (decline, accept) = if busy {
        (
            primitives::button_disabled(texts.decline.clone(), ButtonVariant::Secondary, theme),
            primitives::button_disabled(texts.add.clone(), ButtonVariant::Primary, theme),
        )
    } else {
        (
            primitives::button(
                texts.decline.clone(),
                ButtonVariant::Secondary,
                FlathubMsg::NotNow,
                theme,
            ),
            primitives::button(
                texts.add.clone(),
                ButtonVariant::Primary,
                main_msg(card.variant),
                theme,
            ),
        )
    };
    row![Space::new().width(Length::Fill), decline, accept]
        .spacing(theme.spacing().sm)
        .into()
}

pub mod banner;
#[cfg(test)]
mod tests;
