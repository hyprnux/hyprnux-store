//! The window's side of the Sources screen (`ui::sources`).
//!
//! - **What is there** is the detection the window holds (`SourcesState`):
//!   nothing is detected for the screen, but one thing. Opening it while
//!   Flatpak is absent detects Flatpak once more with the sources' own probe,
//!   off the UI thread (`FlatpakProbe::detect`, a local read; no timer): a
//!   Flatpak installed meanwhile takes the absent one's place, as after the
//!   Flathub card's install, and nothing is added.
//! - **Adding Flatpak** is the Flathub card's « Activer Flatpak »: the same
//!   review of the same fixed install (`Enabler::Flatpak`), the same
//!   detection when its action ends, then Flathub (`app::flathub_flow`).
//!   The screen offers it whenever Flatpak is absent and can be installed,
//!   whatever answer the card kept: a Flatpak removed after Flathub was
//!   added gets no card and no banner, and this screen is where it comes
//!   back.
//! - **« Gérer les sources »** opens Settings on its Sources page through
//!   the process seam's one entry for it (`Exec::open_settings_sources`):
//!   fixed program and argv, as the person, detached. Whether Settings is
//!   there is read when the window starts and each time the screen opens (a
//!   file check); without it the screen has no button, only its plain text.

use iced::Task;

use super::{Message, SourcesState, StoreApp};
use crate::backend::traits::Detection;
use crate::ident::SourceId;
use crate::process::{Exec, SettingsOpenError};
use crate::ui::sources::{Page, SettingsNote, SourcesMsg};

/// What the Sources screen keeps beside the sources.
pub(super) struct SourcesScreen {
    /// What starts Settings: the real runner in the app, a fixture in tests.
    settings: Exec,
    /// Settings is there, as last read.
    settings_there: bool,
    /// What the last press of « Gérer les sources » said, until the screen
    /// is left.
    note: Option<SettingsNote>,
}

impl SourcesScreen {
    /// With `settings` as what starts Settings; whether it is there is read
    /// now.
    pub(super) fn new(settings: Exec) -> Self {
        let settings_there = settings.has_settings();
        Self {
            settings,
            settings_there,
            note: None,
        }
    }
}

impl StoreApp {
    /// The screen was entered: whether Settings is there is read again, the
    /// last note goes, and an absent Flatpak is detected once more.
    pub(super) fn sources_opened(&mut self) -> Task<Message> {
        self.sources_screen.settings_there = self.sources_screen.settings.has_settings();
        self.sources_screen.note = None;
        #[cfg(feature = "net")]
        {
            self.sources_detect_flatpak()
        }
        #[cfg(not(feature = "net"))]
        {
            Task::none()
        }
    }

    /// Answers the screen's `msg`.
    pub(super) fn sources(&mut self, msg: SourcesMsg) -> Task<Message> {
        match msg {
            SourcesMsg::AddFlatpak => {
                #[cfg(feature = "net")]
                {
                    self.sources_add_flatpak()
                }
                #[cfg(not(feature = "net"))]
                {
                    Task::none()
                }
            }
            SourcesMsg::OpenSettings => {
                self.sources_open_settings();
                Task::none()
            }
            #[cfg(feature = "net")]
            SourcesMsg::FlatpakDetected(found) => self.sources_flatpak_detected(found),
        }
    }

    /// « Gérer les sources »: Settings on its Sources page, or a note when
    /// nothing opened. Settings gone since the screen opened hides the
    /// button.
    fn sources_open_settings(&mut self) {
        if !self.sources_screen.settings_there {
            return;
        }
        self.sources_screen.note = match self.sources_screen.settings.open_settings_sources() {
            Ok(()) => None,
            Err(SettingsOpenError::StillOpen) => Some(SettingsNote::StillOpen),
            Err(SettingsOpenError::Missing) => {
                self.sources_screen.settings_there = false;
                None
            }
            Err(why) => {
                eprintln!("hyprnux-store: Settings did not open: {why}");
                Some(SettingsNote::Failed)
            }
        };
    }

    /// The sources present, in the registry's order; `None` until a
    /// detection answered.
    fn sources_present(&self) -> Option<Vec<SourceId>> {
        match &self.sources {
            SourcesState::Detected(update) => Some(match update.sources.as_ref() {
                Ok(sources) => sources
                    .registry()
                    .entries()
                    .filter(|(_, detection)| matches!(detection, Detection::Present(_)))
                    .map(|(source, _)| source)
                    .collect(),
                Err(_) => Vec::new(),
            }),
            SourcesState::Detecting | SourcesState::CannotStart(_) => None,
        }
    }

    /// What the screen shows now.
    pub(super) fn sources_page(&self) -> Page {
        Page {
            present: self.sources_present(),
            #[cfg(feature = "net")]
            flatpak: self.sources_flatpak(),
            #[cfg(not(feature = "net"))]
            flatpak: None,
            settings: self.sources_screen.settings_there,
            note: self.sources_screen.note,
            level: self.level,
        }
    }
}
