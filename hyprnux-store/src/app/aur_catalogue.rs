//! The window's side of the AUR archive's check (`aur::check`): started
//! after a detection that turned the AUR's apps on to be shown
//! (`sources.aur.browse`, or `sources.aur.enabled`: `EffectiveConfig::aur_shown`),
//! or at the first one when they are shown and no archive is kept;
//! « Réessayer » starts it again. What the search and the app page show
//! meanwhile is [`Shown`].

#[cfg(feature = "net")]
use std::sync::Arc;

use iced::Task;

use super::{Message, StoreApp};
#[cfg(feature = "net")]
use crate::aur::check::Checker;
use crate::aur::check::{self, End, Shown};

/// The window's check of the AUR's archive (`aur::check`).
#[derive(Debug, Clone)]
pub enum CatalogueMsg {
    /// The check ended (never without the `net` feature).
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    Checked(End),
    /// « Réessayer » under a check that failed.
    Retry,
}

/// The fixed word of a kept archive the catalog refused.
const UNREAD: &str = "unread";
/// The fixed word of a kept archive no catalog will read.
const LOST: &str = "catalog";

/// What the check shows, whether one runs, and who runs it.
pub struct Catalogue {
    shown: Shown,
    running: bool,
    #[cfg(feature = "net")]
    checker: Arc<dyn Checker>,
}

impl Catalogue {
    /// The real checker.
    pub fn real() -> Self {
        Self {
            shown: Shown::Quiet,
            running: false,
            #[cfg(feature = "net")]
            checker: Arc::new(check::SystemChecker),
        }
    }

    /// A test's checker.
    #[cfg(all(test, feature = "net"))]
    pub fn with(checker: Arc<dyn Checker>) -> Self {
        Self {
            shown: Shown::Quiet,
            running: false,
            checker,
        }
    }

    /// One that refuses every check (a test's default).
    #[cfg(test)]
    pub fn refusing() -> Self {
        Self {
            shown: Shown::Quiet,
            running: false,
            #[cfg(feature = "net")]
            checker: Arc::new(check::FakeChecker::refusing()),
        }
    }

    pub fn shown(&self) -> Shown {
        self.shown
    }

    /// What the check shows, as a test sets it.
    #[cfg(test)]
    pub fn set_shown(&mut self, shown: Shown) {
        self.shown = shown;
    }
}

impl StoreApp {
    /// What the check says where the AUR's apps would be, at the level on
    /// screen: Basic says it only while installing from the AUR is on, the
    /// only case where its search shows the apps.
    pub(super) fn community_state_shown(&self) -> Shown {
        if self.level.sees_community(self.aur_enabled()) {
            self.catalogue.shown()
        } else {
            Shown::Quiet
        }
    }

    /// After a detection: whether the AUR's apps were shown (`before`) at
    /// the last one (`None`: this is the first). Not shown, nothing shows;
    /// turned on, or on at startup with no archive kept, a check starts
    /// unless one runs.
    pub(super) fn catalogue_follow(&mut self, before: Option<bool>) -> Task<Message> {
        let browse = self.sources.aur_shown();
        if !browse {
            self.catalogue.shown = Shown::Quiet;
            return Task::none();
        }
        let aur = &self.aur;
        if check::wanted(before, browse, self.catalogue.running, || aur.is_kept()) {
            self.catalogue_start()
        } else {
            Task::none()
        }
    }

    pub(super) fn catalogue(&mut self, message: CatalogueMsg) -> Task<Message> {
        match message {
            CatalogueMsg::Checked(end) => {
                self.catalogue.running = false;
                self.catalogue.shown = if self.sources.aur_shown() {
                    match check::after(end, self.community_listed()) {
                        // Kept, but nothing will read it: the failure, and
                        // « Réessayer ».
                        Shown::Loading => self.catalogue_unread().unwrap_or(Shown::Loading),
                        shown => shown,
                    }
                } else {
                    Shown::Quiet
                };
                Task::none()
            }
            CatalogueMsg::Retry => {
                if self.sources.aur_shown() && !self.catalogue.running {
                    self.catalogue_start()
                } else {
                    Task::none()
                }
            }
        }
    }

    /// A new snapshot: once it holds the AUR's apps a kept archive has
    /// been read, and loading (or the failure to read it) ends. One that
    /// comes without them, whether it says it refused the archive or not
    /// (the builder could not open it at all), ends loading with the
    /// failure; a later snapshot that lists them ends the failure (above).
    pub(super) fn catalogue_built(&mut self) {
        if self.catalogue.running {
            return;
        }
        let unread = matches!(self.catalogue.shown, Shown::Failed { cause, .. } if cause == UNREAD);
        if self.community_listed() {
            if self.catalogue.shown == Shown::Loading || unread {
                self.catalogue.shown = Shown::Quiet;
            }
        } else if self.catalogue.shown == Shown::Loading {
            let ready = matches!(self.catalog.view(), super::Catalog::Ready(_));
            if let Some(failed) = self.catalogue_unread() {
                self.catalogue.shown = failed;
            } else if ready {
                self.catalogue.shown = Shown::Failed {
                    offline: false,
                    cause: UNREAD,
                };
            }
        }
    }

    /// The catalog cannot be built: a kept archive waiting to be
    /// read never will be.
    pub(super) fn catalogue_lost(&mut self) {
        if !self.catalogue.running && self.catalogue.shown == Shown::Loading {
            self.catalogue.shown = Shown::Failed {
                offline: false,
                cause: LOST,
            };
        }
    }

    /// Why a kept archive will not show, when it will not: the catalog is
    /// gone, or the snapshot shown read the archive and refused it.
    fn catalogue_unread(&self) -> Option<Shown> {
        let cause = match self.catalog.view() {
            super::Catalog::Ready(snapshot) if snapshot.aur_refused => UNREAD,
            super::Catalog::Unavailable => LOST,
            _ => return None,
        };
        Some(Shown::Failed {
            offline: false,
            cause,
        })
    }

    /// Whether the catalog on screen holds the AUR's apps.
    fn community_listed(&self) -> bool {
        self.catalog
            .view()
            .ready()
            .is_some_and(|snapshot| snapshot.community.is_some())
    }

    /// Starts one check, under the proof the settings give now.
    #[cfg(feature = "net")]
    fn catalogue_start(&mut self) -> Task<Message> {
        let Some(browse) = self.consent.aur_browse() else {
            return Task::none();
        };
        let on_metered = self.on_metered();
        self.catalogue.running = true;
        self.catalogue.shown = Shown::Loading;
        let ended = self.catalogue.checker.start(browse, on_metered);
        Task::perform(ended, |end| {
            // Cancelled: the check's thread could not start.
            Message::Catalogue(CatalogueMsg::Checked(end.unwrap_or(End::Failed("thread"))))
        })
    }

    /// Without the network nothing is fetched: nothing shows.
    #[cfg(not(feature = "net"))]
    fn catalogue_start(&mut self) -> Task<Message> {
        Task::none()
    }
}
