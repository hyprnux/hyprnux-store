//! Sources: where the apps of this computer come from, and the
//! one source the Store can add itself. Reached from the sidebar's foot and
//! by the `sources` action (`link`).
//!
//! Top to bottom:
//!
//! - **Sur cet ordinateur**: the sources detected and present (the
//!   system's apps, the AUR's, Flatpak), as the detection the window holds
//!   says; while it has not answered, a line that says so.
//! - **Ajouter une source**: Flatpak, while it is absent and the Store can
//!   install it, with the Flathub card's own words and button (« Activer
//!   Flatpak »): the same review of the same fixed install, then Flathub
//!   (`app::flathub_flow`). Else « Rien à ajouter pour l’instant. ».
//! - Plain text that says where the sources are chosen (« Réglages ›
//!   Sources »), and « Gérer les sources », which opens Settings on that
//!   page (`process_settings.rs`); no button when Settings is not there.
//! - Advanced only, **Autres sources**: Snap, apt and AppImage, each with
//!   its one reason. Basic names no other manager.
//!
//! The page is plain data ([`Page`]), its words a value ([`Texts`]), so the
//! tests read what it says without a window. Nothing here runs anything:
//! the buttons send [`SourcesMsg`], which the app answers.

use hyprnux_ui::components::{self, AlertVariant};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{self, ButtonVariant};
use hyprnux_ui::theme::HyprnuxTheme;
use iced::widget::{column, row, Space};
use iced::{Element, Length};

use super::history::Route;
use super::level::Level;
use super::page::Ctx;
use crate::app::Message;
use crate::i18n::{keys, I18n, Key};
use crate::ident::SourceId;

/// Where the Sources content lives (the `sources` variant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Placement {
    /// A screen of its own, reached from the sidebar's foot.
    #[default]
    Sidebar,
    /// No sidebar entry: the same content as a block at the bottom of
    /// Installed.
    Installed,
}

impl Placement {
    /// The variant's values, first is the default.
    #[cfg(debug_assertions)]
    pub const VARIANTS: &'static [&'static str] = &["sidebar", "installed"];

    pub fn from_variant(value: Option<&str>) -> Self {
        match value {
            Some("installed") => Self::Installed,
            _ => Self::Sidebar,
        }
    }

    /// Whether the sidebar has a Sources entry.
    pub fn has_sidebar_entry(self) -> bool {
        self == Self::Sidebar
    }

    /// The screen a request for the Sources screen opens: its own, or
    /// Installed (the block sits at its bottom; the page is not scrolled).
    pub fn route(self) -> Route {
        match self {
            Self::Sidebar => Route::Sources,
            Self::Installed => Route::Installed,
        }
    }
}

/// What the screen's buttons ask of the app.
#[derive(Debug, Clone)]
pub enum SourcesMsg {
    /// « Activer Flatpak » (or Flathub's part, once Flatpak is installed):
    /// the Flathub card's main press, from this screen.
    AddFlatpak,
    /// « Gérer les sources »: Settings, on its Sources page.
    OpenSettings,
    /// Flatpak was detected again as the screen opened: the backend, or
    /// `None` when it is still not there.
    #[cfg(feature = "net")]
    FlatpakDetected(Option<std::sync::Arc<crate::backend::flatpak::FlatpakBackend>>),
}

/// The offer to add Flatpak, as the Flathub flow gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "net"), allow(dead_code))] // only `net` builds one
pub struct AddFlatpak {
    /// The button's words: « Activer Flatpak », or Flathub's part once
    /// Flatpak is installed.
    pub button: Key,
    /// The work under way, said; the button waits.
    pub busy: Option<Key>,
    /// The last try failed, said.
    pub failed: Option<Key>,
}

/// Why « Gérer les sources » opened nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsNote {
    /// The Settings the Store opened is still open.
    StillOpen,
    /// It did not start.
    Failed,
}

/// What the screen shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// The sources present, in the registry's order; `None` while the
    /// detection has not answered.
    pub present: Option<Vec<SourceId>>,
    /// Flatpak to add, when the Store can.
    pub flatpak: Option<AddFlatpak>,
    /// Settings is there: « Gérer les sources » shows.
    pub settings: bool,
    /// What the last press of « Gérer les sources » said.
    pub note: Option<SettingsNote>,
    pub level: Level,
}

/// The name of a present source, as the app page names it.
fn source_label(source: SourceId) -> Option<Key> {
    match source {
        SourceId::Pacman => Some(keys::APP_SOURCE_PACMAN),
        SourceId::Aur => Some(keys::APP_SOURCE_COMMUNITY),
        SourceId::Flatpak => Some(keys::WELCOME_FLATPAK_NAME),
        // No backend in this build: never present.
        SourceId::Snap | SourceId::AppImage | SourceId::Apt => None,
    }
}

/// What the screen says, as strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Texts {
    pub present_title: String,
    /// The sources present, or the one line while none is.
    pub present: Vec<String>,
    pub add_title: String,
    /// Flatpak's line, or the line that there is nothing to add.
    pub add_line: String,
    /// Flatpak's button.
    pub add_button: Option<String>,
    pub add_busy: Option<String>,
    pub add_failed: Option<String>,
    /// Advanced: what the install does, and where Flathub comes from.
    pub add_detail: Option<String>,
    /// Where the sources are chosen: always.
    pub hint: String,
    /// « Gérer les sources », when Settings is there.
    pub manage: Option<String>,
    pub note: Option<String>,
    /// Advanced: the title and the three reasons.
    pub others: Option<(String, Vec<String>)>,
}

impl Texts {
    pub fn of(page: &Page, i18n: &I18n) -> Self {
        let advanced = page.level.is_advanced();
        let present = match &page.present {
            None => vec![i18n.t(keys::SOURCES_PRESENT_DETECTING)],
            Some(found) => {
                let names: Vec<String> = found
                    .iter()
                    .filter_map(|source| source_label(*source))
                    .map(|key| i18n.t(key))
                    .collect();
                if names.is_empty() {
                    vec![i18n.t(keys::SOURCES_PRESENT_NONE)]
                } else {
                    names
                }
            }
        };
        let flatpak = page.flatpak.as_ref();
        Self {
            present_title: i18n.t(keys::SOURCES_PRESENT_TITLE),
            present,
            add_title: i18n.t(keys::SOURCES_ADD_TITLE),
            add_line: i18n.t(match flatpak {
                Some(_) => keys::WELCOME_FLATPAK_BODY,
                None => keys::SOURCES_ADD_NONE,
            }),
            add_button: flatpak.map(|offer| i18n.t(offer.button)),
            add_busy: flatpak.and_then(|offer| offer.busy).map(|key| i18n.t(key)),
            add_failed: flatpak
                .and_then(|offer| offer.failed)
                .map(|key| i18n.t(key)),
            add_detail: flatpak.filter(|_| advanced).map(|_| {
                i18n.t_with(
                    keys::WELCOME_FLATPAK_ADVANCED_DETAIL,
                    &[("file", hyprnux_flathub_file::FLATHUB_FILE)],
                )
            }),
            hint: i18n.t(keys::SOURCES_SETTINGS_HINT),
            manage: page.settings.then(|| i18n.t(keys::SOURCES_SETTINGS_MANAGE)),
            note: page.note.map(|note| {
                i18n.t(match note {
                    SettingsNote::StillOpen => keys::SOURCES_SETTINGS_STILL_OPEN,
                    SettingsNote::Failed => keys::SOURCES_SETTINGS_FAILED,
                })
            }),
            others: advanced.then(|| {
                (
                    i18n.t(keys::SOURCES_ADVANCED_OTHER_TITLE),
                    vec![
                        i18n.t(keys::SOURCES_ADVANCED_OTHER_SNAP),
                        i18n.t(keys::SOURCES_ADVANCED_OTHER_APT),
                        i18n.t(keys::SOURCES_ADVANCED_OTHER_APPIMAGE),
                    ],
                )
            }),
        }
    }

    /// Every text, in the order the screen reads them.
    #[cfg(test)]
    pub fn all(&self) -> Vec<&str> {
        let mut texts = vec![self.present_title.as_str()];
        texts.extend(self.present.iter().map(String::as_str));
        texts.push(self.add_title.as_str());
        texts.push(self.add_line.as_str());
        texts.extend(self.add_failed.as_deref());
        texts.extend(self.add_detail.as_deref());
        texts.extend(self.add_busy.as_deref());
        texts.extend(self.add_button.as_deref());
        texts.push(self.hint.as_str());
        texts.extend(self.manage.as_deref());
        texts.extend(self.note.as_deref());
        if let Some((title, reasons)) = &self.others {
            texts.push(title.as_str());
            texts.extend(reasons.iter().map(String::as_str));
        }
        texts
    }
}

/// The screen, or the block at the bottom of Installed (the `sources`
/// variant): the same content.
pub fn view<'a>(ctx: &Ctx<'a>, page: &Page) -> Element<'a, Message> {
    draw(page, &Texts::of(page, ctx.i18n), ctx.theme)
}

fn draw<'a>(page: &Page, texts: &Texts, theme: &HyprnuxTheme) -> Element<'a, Message> {
    let sp = theme.spacing();
    let present = texts.present.iter().fold(
        column![].spacing(sp.sm).width(Length::Fill),
        |lines, name| lines.push(primitives::body(name, theme)),
    );
    let mut screen = column![
        components::group_header(&texts.present_title, theme),
        components::card(present, theme),
        components::group_header(&texts.add_title, theme),
        components::card(add_block(page, texts, theme), theme),
        primitives::body_secondary(&texts.hint, theme),
    ]
    .spacing(sp.md)
    .width(Length::Fill);
    if let Some(manage) = &texts.manage {
        let button = primitives::button(
            manage.clone(),
            ButtonVariant::Secondary,
            Message::Sources(SourcesMsg::OpenSettings),
            theme,
        );
        screen = screen.push(row![button]);
    }
    if let Some(note) = &texts.note {
        screen = screen.push(primitives::caption_secondary(note, theme));
    }
    if let Some((title, reasons)) = &texts.others {
        let lines = reasons.iter().fold(
            column![].spacing(sp.sm).width(Length::Fill),
            |lines, reason| lines.push(primitives::body_secondary(reason, theme)),
        );
        screen = screen
            .push(components::group_header(title, theme))
            .push(components::card(lines, theme));
    }
    screen.into()
}

/// The add block: Flatpak's line and button, what waits or failed, or the
/// line that there is nothing to add.
fn add_block<'a>(page: &Page, texts: &Texts, theme: &HyprnuxTheme) -> Element<'a, Message> {
    let sp = theme.spacing();
    let mut lines = column![primitives::body(&texts.add_line, theme)]
        .spacing(sp.sm)
        .width(Length::Fill);
    if let Some(failed) = &texts.add_failed {
        lines = lines.push(components::alert(
            IconName::Warning,
            failed,
            AlertVariant::Warning,
            None,
            theme,
        ));
    }
    if let Some(detail) = &texts.add_detail {
        lines = lines.push(primitives::caption_with_icon(IconName::Info, detail, theme));
    }
    if let Some(busy) = &texts.add_busy {
        lines = lines.push(primitives::caption_secondary(busy, theme));
    }
    if let Some(label) = &texts.add_button {
        let busy = page.flatpak.is_some_and(|offer| offer.busy.is_some());
        let button = if busy {
            primitives::button_disabled(label.clone(), ButtonVariant::Primary, theme)
        } else {
            primitives::button(
                label.clone(),
                ButtonVariant::Primary,
                Message::Sources(SourcesMsg::AddFlatpak),
                theme,
            )
        };
        lines = lines.push(row![Space::new().width(Length::Fill), button]);
    }
    lines.into()
}

#[cfg(test)]
mod tests;
