//! The window's side of a Flatpak app's action: its review,
//! planned by the remote's backend (`FlatpakRemoteBackend`), then the
//! window's own confirm, which queues it in the user's lane: no password.
//!
//! The review is the pacman one's path (`StoreApp::review`) with another
//! planner: the plan is made off the UI thread and comes back as
//! `ActionMsg::Planned`. A review is never opened for a source the store
//! does not use: one that is gone, off, or named `flathub` without being
//! Flathub (`FlathubState::Foreign`, never repaired, never used). That one
//! is said over the page and no planner is made.
//!
//! For everyone: an install is planned for the system
//! installation when the settings say « Tout le monde », the account is an
//! administrator's and the review's box is unchecked; the box makes the
//! review again ([`ForWhom`]). The plan's reads stay the person's Flathub;
//! a system with no Flathub the store may use plans for the person, and
//! the review says so and why ([`ForWhom::FellBack`]); display
//! only: the same plan, the same runs. A system with no remote named
//! `flathub` at all gets one, added from the checked file before the
//! install; the review says so ([`ForWhom::Everyone`]'s `adds_flathub`,
//! from [`FlatpakRemoteBackend::adds_flathub_for_everyone`]).

use std::sync::Arc;

use hyprnux_flathub_file::FLATHUB_REMOTE_NAME;
use iced::Task;

use super::flathub_flow::FlatpakAlert;
use super::{Message, StoreApp};
use crate::actions::{Origin, Planner, Subject};
use crate::backend::flatpak::{FlathubState, FlatpakRemoteBackend};
use crate::backend::traits::{Action, Backend, Capabilities};
use crate::ident::{FlatpakInstallation, RemoteName};
use crate::planner::action::Intent;
use crate::ui::review::flatpak::{FlatpakAsk, ForWhom};
use crate::ui::review::ReviewId;

impl StoreApp {
    /// Opens the review of `intent` from `remote`, for `origin`, and starts
    /// planning it off the UI thread. Nothing changes on the system. A
    /// `remote` that cannot be used says so over the page and opens nothing.
    pub(super) fn review_flatpak(
        &mut self,
        intent: Intent,
        origin: Origin,
        remote: RemoteName,
        asked: FlatpakInstallation,
        only_me: bool,
    ) -> Task<Message> {
        let mut for_whom = match (&intent, asked) {
            (Intent::Install(_), FlatpakInstallation::System) => Some(ForWhom::of(
                self.flatpak_scope(),
                self.flathub_ui.accounts.is_admin(),
                only_me,
            )),
            (Intent::Install(_), FlatpakInstallation::User) => Some(ForWhom::Me),
            _ => None,
        };
        let installation = for_whom.map_or(asked, ForWhom::installation);
        let mut remote_backend = self.flatpak_remote_backend(&remote, installation);
        // No source for everyone the store may use: the install is the
        // person's, and the review says so, with why.
        if remote_backend.is_none() && for_whom.is_some() {
            let refused = match (installation, self.flatpak_backend()) {
                (FlatpakInstallation::System, Some(flatpak)) => flatpak.everyone_refusal(&remote),
                _ => None,
            };
            for_whom = Some(refused.map_or(ForWhom::Me, ForWhom::FellBack));
            remote_backend = self.flatpak_remote_backend(&remote, FlatpakInstallation::User);
        }
        let Some(remote_backend) = remote_backend else {
            self.flathub_ui.say(FlatpakAlert::SourceUnusable);
            return Task::none();
        };
        // The review says when this install also adds Flathub for everyone.
        if let Some(ForWhom::Everyone { adds_flathub, .. }) = &mut for_whom {
            *adds_flathub = remote_backend.adds_flathub_for_everyone();
        }
        if !Capabilities::of(&*remote_backend).offers(action_of(&intent)) {
            return Task::none();
        }
        let Some(name) = self.origin_name(&origin) else {
            return Task::none();
        };
        let backend: Arc<dyn Backend> = remote_backend;
        let subject = Subject {
            origin,
            intent: intent.clone(),
            planner: Planner {
                backend: Arc::clone(&backend),
                pacman: None,
            },
        };
        let task = self.start_planning(name, subject, backend, intent);
        self.reviews.set_flatpak(FlatpakAsk { remote, for_whom });
        task
    }

    /// The box « Seulement pour moi » of review `id`: the review made again,
    /// for the person or for everyone. Only an administrator's review of an
    /// install has the box, and only until it is confirmed.
    pub(super) fn flatpak_only_me(&mut self, id: ReviewId, only_me: bool) -> Task<Message> {
        let Some(open) = self.reviews.open().filter(|open| open.id() == id) else {
            return Task::none();
        };
        let Some(FlatpakAsk {
            remote,
            for_whom: Some(ForWhom::Everyone { .. }),
        }) = open.flatpak().cloned()
        else {
            return Task::none();
        };
        if open.is_started() {
            return Task::none();
        }
        let (intent, origin) = open.asked();
        self.review_flatpak(intent, origin, remote, FlatpakInstallation::System, only_me)
    }

    /// What the settings say an install is for: « Tout le monde » unless
    /// the person chose « Seulement moi ».
    pub(super) fn flatpak_scope(&self) -> FlatpakInstallation {
        match &self.sources {
            super::SourcesState::Detected(update) => update.config.config.sources.flatpak.scope,
            _ => FlatpakInstallation::User,
        }
    }

    /// The backend of `remote` for `installation`, when the Flatpak source
    /// is present and `remote` is one of the person's remotes, enabled and
    /// checked. A remote named `flathub` that is not Flathub is never one.
    /// For everyone, `remote` must be Flathub and the system must have a
    /// Flathub the store may use, or add.
    fn flatpak_remote_backend(
        &self,
        remote: &RemoteName,
        installation: FlatpakInstallation,
    ) -> Option<Arc<FlatpakRemoteBackend>> {
        let flatpak = self.flatpak_backend()?;
        if matches!(flatpak.flathub(), FlathubState::Foreign)
            && remote.as_str() == FLATHUB_REMOTE_NAME
        {
            return None;
        }
        match installation {
            FlatpakInstallation::User => flatpak.for_remote(remote.clone()),
            FlatpakInstallation::System => flatpak.for_everyone(remote.clone()),
        }
    }
}

/// What a source must offer for `intent`'s review to open.
fn action_of(intent: &Intent) -> Action {
    match intent {
        Intent::Install(_) => Action::Install,
        Intent::Remove(..) => Action::Remove,
        Intent::Update(_) => Action::Update,
    }
}
