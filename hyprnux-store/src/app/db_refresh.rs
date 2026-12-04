//! The window keeps pacman's lists up to date by itself (`net`
//! feature): nobody has to run a command for the store to see the system
//! is behind, nor for a plan to be made on today's lists.
//!
//! The private copy the window plans and lists from is refreshed, off the
//! UI thread, at three moments, never on a timer:
//!
//! - the window's start (its first catalog, [`StoreApp::refresh_dbs`]);
//! - entering the Updates page;
//! - before each pacman plan, on the plan's own thread
//!   ([`StoreApp::db_refresh`] given to `planning::spawn`).
//!
//! Each is the update check's refresh ([`DbRefresh`]): the edition's
//! mirrors as `pacman-conf` prints them, conditional requests, one round at
//! a time, nothing when offline. A copy that changed makes the live index
//! rebuild; the catalog builder then gives a new snapshot, after which the
//! list of what waits is read again: the end of a refresh is an event, and
//! [`Message::DbRefreshed`] has nothing left to do.

use std::sync::Arc;

use futures_channel::oneshot;
use iced::Task;

use super::{Message, SourcesState, StoreApp};
use crate::actions::Planner;
use crate::backend::types::CancelToken;
use crate::sources::updates::db_refresh::DbRefresh;

impl StoreApp {
    /// The refresh of `planner`'s copy, as the settings ask it now; `None`
    /// for a planner that is not pacman's (Flatpak's, a simulation).
    pub(super) fn db_refresh(&self, planner: &Planner) -> Option<DbRefresh> {
        let pacman = planner.pacman.as_ref()?;
        Some(DbRefresh::new(
            Arc::clone(pacman),
            Arc::clone(&self.network),
            self.on_metered(),
        ))
    }

    /// `updates.onMetered`, as the settings say now; off until they are
    /// read.
    pub(super) fn on_metered(&self) -> bool {
        match &self.sources {
            SourcesState::Detected(update) => update.config.config.updates.on_metered,
            _ => false,
        }
    }

    /// Refreshes the copy pacman's plans and lists read, off the UI thread;
    /// ends as [`Message::DbRefreshed`].
    pub(super) fn refresh_dbs(&self) -> Task<Message> {
        let Some(refresh) = self
            .planner
            .as_ref()
            .and_then(|planner| self.db_refresh(planner))
        else {
            return Task::none();
        };
        let (sender, reply) = oneshot::channel();
        let started = std::thread::Builder::new()
            .name("hyprnux-store-dbs".into())
            .spawn(move || {
                let _ = sender.send(refresh.run(&CancelToken::new()));
            });
        match started {
            Ok(_) => Task::perform(reply, |_| Message::DbRefreshed),
            Err(why) => {
                eprintln!("hyprnux-store: the lists cannot be refreshed, no thread: {why}");
                Task::none()
            }
        }
    }
}
