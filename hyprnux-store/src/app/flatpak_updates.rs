//! The window's side of the Flatpak apps' updates:
//! their lists, read with each list of the system's, and « Tout mettre à
//! jour »'s review that takes them.
//!
//! The list is read off the UI thread from every remote of the person's
//! the store uses ([`FlatpakUpdates`]): the same reads an app's own update
//! makes (`remote-ls --user --updates --app`, the remote's refs, the
//! installed apps, each app's commit), never a change. It answers as
//! [`Message::FlatpakUpdatesRead`] and is kept apart from the system's
//! list, so a Flatpak that cannot tell never hides what the system has.
//!
//! For an administrator's account the apps installed for everyone
//! from the system's Flathub are read too, in the system installation,
//! as a list of their own: one that cannot be read hides neither the
//! person's nor the system's. They are planned only when their list was
//! read with something in it, and their steps run in the system
//! installation through Flatpak's own helper and polkit, never through
//! the store's root helper.
//!
//! None of it is read for an account that said no to Flathub (« Pas
//! maintenant » kept or in this run): see [`StoreApp::flatpak_updates_backend`].
//! What was read before that answer goes with it.
//!
//! The review is the system's usual one with the Flatpak apps' plan made
//! beside it, or theirs alone when the system is up to date
//! ([`crate::ui::review::everything`]); its confirm queues each plan with
//! its own runner: Flatpak's runs as the person, never through the root
//! helper.

use std::sync::Arc;

use iced::Task;

use super::flathub_flow::off_thread;
use super::{Message, StoreApp};
use crate::actions::{Origin, Planner, Subject};
use crate::backend::flatpak::{FlatpakBackend, FlatpakUpdates};
use crate::backend::traits::{Backend, UpdateScope};
use crate::backend::types::CancelToken;
use crate::i18n::keys;
use crate::ident::FlatpakInstallation;
use crate::ident::PackageName;
use crate::planner::action::{Intent, Lane};
use crate::ui::review::everything::FlatpakPart;
use crate::ui::review::{planning, ActionMsg, ReviewId, ReviewState};
use crate::ui::updates::{
    self,
    model::{FlatpakListed, FlatpakLists},
};

impl StoreApp {
    /// What the Flatpak apps' updates are read from: the person's remotes
    /// the store uses and, for an administrator's account, the system's
    /// Flathub. `None` while Flatpak is off or missing, or there is
    /// nothing to list.
    pub(super) fn flatpak_updates_source(&self) -> Option<Arc<FlatpakUpdates>> {
        self.flatpak_updates_backend()?
            .updates(self.flathub_ui.accounts.is_admin())
    }

    /// What the Flatpak apps' update is planned from: the same, with the
    /// apps for everyone only when their list was read with some in it.
    pub(super) fn flatpak_plan_source(&self) -> Option<Arc<FlatpakUpdates>> {
        let everyone = self.flathub_ui.accounts.is_admin()
            && matches!(&self.flatpak.updates.everyone, FlatpakListed::Read(list) if !list.is_empty());
        self.flatpak_updates_backend()?.updates(everyone)
    }

    /// The Flatpak source the updates are read and planned from, the one
    /// way in: none for an account that said no to Flathub
    /// ([`StoreApp::flathub_declined`]), so nothing of Flatpak's is read
    /// for it, the person's remotes or the system's Flathub.
    fn flatpak_updates_backend(&self) -> Option<&Arc<FlatpakBackend>> {
        let backend = self.flatpak_backend()?;
        (!self.flathub_declined()).then_some(backend)
    }

    /// Reads the Flatpak apps that wait, off the UI thread, for the read of
    /// the system's list numbered `read`. Without Flatpak, nothing is said
    /// of it.
    pub(super) fn read_flatpak_updates(&mut self, read: u64) -> Task<Message> {
        let Some(source) = self.flatpak_updates_source() else {
            self.flatpak.updates = FlatpakLists::default();
            return Task::none();
        };
        let work = move || updates::model::read_flatpak(source.as_ref(), &CancelToken::new());
        // A read that never answered says the person's list is unknown.
        let lost = || FlatpakLists {
            mine: FlatpakListed::Unread,
            everyone: FlatpakListed::None,
        };
        match off_thread(work) {
            Ok(reply) => Task::perform(reply, move |lists| {
                Message::FlatpakUpdatesRead(read, lists.unwrap_or_else(|_| lost()))
            }),
            Err(_) => Task::done(Message::FlatpakUpdatesRead(read, lost())),
        }
    }

    /// The Flatpak apps' list for read `read` came: kept, and shown with
    /// the system's when that one is read. An older read's is dropped, and
    /// so is one that ends after the person said no to Flathub.
    pub(super) fn flatpak_updates_read(&mut self, read: u64, lists: FlatpakLists) {
        if read != self.updates_read || self.flathub_declined() {
            return;
        }
        self.flatpak.updates = lists;
        self.show_flatpak_updates();
    }

    /// The person said no to Flathub (« Pas maintenant » or Escape): the
    /// lists read until then go with the answer, and the screen with them.
    /// Reads nothing.
    pub(super) fn forget_flatpak_updates(&mut self) {
        self.flatpak.updates = FlatpakLists::default();
        self.show_flatpak_updates();
    }

    /// The list on screen takes the Flatpak apps' last read.
    pub(super) fn show_flatpak_updates(&mut self) {
        if let updates::Listed::Read(pending) = &self.updates {
            if pending.flatpak_lists() != self.flatpak.updates {
                let shown = pending.with_flatpak_lists(self.flatpak.updates.clone());
                self.updates = updates::Listed::Read(Arc::new(shown));
            }
        }
    }

    /// « Tout mettre à jour » while Flatpak apps wait: the system's review
    /// with their plan beside it, or theirs alone when the system is up to
    /// date. Without Flatpak any more, the system's review as before.
    pub(super) fn review_everything(&mut self) -> Task<Message> {
        let Some(source) = self.flatpak_plan_source() else {
            return self.review(Intent::Update(UpdateScope::All), Origin::System);
        };
        let behind = self
            .updates
            .pending()
            .is_some_and(updates::Pending::pacman_behind);
        if !behind {
            return self.review_flatpak_updates(source);
        }
        let before = self.reviews.open().map(ReviewState::id);
        let task = self.review(Intent::Update(UpdateScope::All), Origin::System);
        match self.reviews.open().map(ReviewState::id) {
            Some(id) if Some(id) != before => Task::batch([task, self.plan_beside(id, source)]),
            _ => task,
        }
    }

    /// The queue of « Tout mettre à jour » opened `review`, the system's:
    /// the Flatpak apps that wait are planned beside it.
    pub(super) fn flatpak_beside_queue(&mut self, review: ReviewId) -> Task<Message> {
        let waiting = self.flatpak.updates.count() > 0;
        match self.flatpak_plan_source() {
            Some(source) if waiting => self.plan_beside(review, source),
            _ => Task::none(),
        }
    }

    /// « Réessayer » on the Flatpak apps' update: their review alone, from
    /// what waits now.
    pub(super) fn review_everything_flatpak(&mut self) -> Task<Message> {
        match self.flatpak_plan_source() {
            Some(source) => self.review_flatpak_updates(source),
            None => Task::none(),
        }
    }

    /// The review of the Flatpak apps' update alone: their plan is the
    /// review's own.
    fn review_flatpak_updates(&mut self, source: Arc<FlatpakUpdates>) -> Task<Message> {
        let (names, listed) = self.flatpak_names();
        let (subject, backend) = flatpak_subject(source);
        let intent = subject.intent.clone();
        let name = self.i18n.t(keys::UPDATES_ALL);
        let task = self.start_planning(name, subject, backend, intent);
        if let Some(id) = self.reviews.open().map(ReviewState::id) {
            self.reviews
                .set_flatpak_updates(id, FlatpakPart::alone(names, listed));
        }
        task
    }

    /// Plans the Flatpak apps' update beside review `id`'s, off the UI
    /// thread, stopped with that review. The plan comes back as
    /// [`ActionMsg::PlannedBeside`].
    fn plan_beside(&mut self, id: ReviewId, source: Arc<FlatpakUpdates>) -> Task<Message> {
        let (names, listed) = self.flatpak_names();
        let (subject, backend) = flatpak_subject(source);
        let intent = subject.intent.clone();
        let Some(cancel) = self
            .reviews
            .set_flatpak_updates(id, FlatpakPart::beside(subject, names, listed))
        else {
            return Task::none();
        };
        let planned = move |result: planning::PlanResult| {
            Message::Action(ActionMsg::PlannedBeside(id, Arc::new(result)))
        };
        match planning::spawn(backend, intent, cancel, None) {
            Ok(reply) => Task::perform(reply, move |reply| {
                planned(reply.unwrap_or_else(|_| Err(planning::lost())))
            }),
            Err(error) => Task::done(planned(Err(error))),
        }
    }

    /// The confirm of review `review` queued its own plan: the Flatpak
    /// apps' plan beside it is queued too, with Flatpak's runner, as the
    /// person. Nothing when there is none, or it changes nothing, or this
    /// build may not run it.
    pub(super) fn confirm_beside(&mut self, review: ReviewId) -> Task<Message> {
        let Some((subject, plan)) = self.reviews.take_beside(review) else {
            return Task::none();
        };
        if self.runners.can_confirm_in(Lane::of(&plan)).is_err() {
            return Task::none();
        }
        let runner = self.confirmed_runner(&subject, &plan);
        match self.actions.enqueue(subject, plan, runner) {
            Ok((_, effects)) => self.run_effects(effects),
            Err(error) => {
                eprintln!("hyprnux-store: the Flatpak apps' update was not queued: {error}");
                Task::none()
            }
        }
    }

    /// The Flatpak apps listed waiting, the person's then the ones for
    /// everyone, each by its name in the catalog (its id when the catalog
    /// has no card of it), and how many. Only the apps for everyone that
    /// the plan source takes are counted.
    fn flatpak_names(&self) -> (Vec<(PackageName, String)>, usize) {
        let everyone = self.flathub_ui.accounts.is_admin();
        let snapshot = self.catalog.view().ready();
        let names: Vec<(PackageName, String)> = self
            .flatpak
            .updates
            .rows()
            .filter(|(_, installation)| everyone || *installation == FlatpakInstallation::User)
            .map(|(update, installation)| {
                let shown = snapshot
                    .and_then(|snapshot| {
                        updates::flatpak_item(snapshot, &update.name, installation)
                    })
                    .map_or_else(|| update.name.to_string(), |item| item.name.clone());
                (update.name.clone(), shown)
            })
            .collect();
        let listed = names.len();
        (names, listed)
    }
}

/// What the Flatpak apps' update is reviewed and queued as: their own
/// planner, never pacman's.
fn flatpak_subject(source: Arc<FlatpakUpdates>) -> (Subject, Arc<dyn Backend>) {
    let backend: Arc<dyn Backend> = source;
    let subject = Subject {
        origin: Origin::FlatpakUpdates,
        intent: Intent::Update(UpdateScope::All),
        planner: Planner {
            backend: Arc::clone(&backend),
            pacman: None,
        },
    };
    (subject, backend)
}
