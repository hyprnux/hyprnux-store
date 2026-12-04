//! The window's side of the Updates screen's queue (`ui::updates::queue`):
//! « Tout mettre à jour » with community apps, the community group's
//! button and a line's own button. The system's review first when the
//! system waits, then, once its action ended `Done` and the list read again
//! says the system has nothing left, each app's AUR flow, one at a time.
//! Each step goes through the window's own paths (`review`, `confirm`, the
//! AUR flow): nothing here confirms, answers a question or asks for a
//! password. Around a row installed outside the store, the password polkit
//! keeps for the store's AUR install is revoked ([`Stage::Revoking`]), so
//! its install asks again; a revoke that fails stops the queue.
//!
//! Every way a queue ends is said ([`QueueEnd`]): an action's end
//! ([`StoreApp::queue_after`], also for an action taken out of its lane
//! before it started), the list read again ([`StoreApp::queue_read`]) and,
//! after every message, a review closed or a flow that went another way
//! ([`StoreApp::queue_sync`]).
//!
//! The queue is the window's alone: nothing of it is written, so closing
//! the window ends it and no launch resumes it.
//!
//! Here too, the list of what the store installed from the community
//! ([`StoreInstalls`]) is kept: each package an AUR install confirmed, once
//! that install ended `Done`, and the names a removal made here took away.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use iced::Task;

use super::switch_flow::{untouched, ActionOver};
use super::{Message, StoreApp};
use crate::actions::Origin;
use crate::backend::traits::{Listing, UpdateScope};
use crate::bus::polkit::{self, RevokeResult};
use crate::catalog::search::DocId;
use crate::catalog::snapshot::ItemId;
use crate::catalog::PackageKey;
use crate::ident::{ActionId, PackageName};
use crate::planner::action::{Action, ActionState, Failure, Intent, StoreErrorKind};
use crate::planner::engine::Ended;
use crate::planner::job::Event;
use crate::planner::local_runner::LocalProgress;
use crate::planner::pacman_runner::{BuildStop, HelperFailure};
use crate::planner::Progress;
use crate::sources::updates::community::{Caution, CommunityLine};
use crate::sources::updates::store_installs::{Change, Install, Recipe, StoreInstalls};
use crate::state_dir::StateDir;
use crate::ui::review::aur_confirm::prepare::HandCheck;
use crate::ui::review::aur_confirm::state::Stage as FlowStage;
use crate::ui::review::{ActionMsg, ReviewId};
use crate::ui::updates::queue::{
    EndKind, Queue, QueueApp, QueueEnd, QueueMsg, Revoke, RowEnd, Scope, Stage, Updated,
};
use crate::ui::updates::Pending;

/// How the action a queue followed ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    Done,
    /// Nothing changed: taken out before it started, cancelled before any
    /// change, a password not given.
    Untouched,
    /// The install refused a system that is no longer up to date.
    SystemMoved,
    Failed,
}

/// How `action` ended, for a queue, `over` saying how it came to be over
/// (the rule of [`untouched`], shared with a change of version).
fn ending(action: Option<&Action>, over: ActionOver) -> Ending {
    match action.map(Action::state) {
        Some(ActionState::Done { .. }) => Ending::Done,
        _ if untouched(action, over) => Ending::Untouched,
        Some(ActionState::Failed(Failure::Store(StoreErrorKind::Helper(
            HelperFailure::BuildStopped(BuildStop::SystemOutdated),
        )))) => Ending::SystemMoved,
        _ => Ending::Failed,
    }
}

impl StoreApp {
    /// What the Updates screen's queue buttons and lines ask for.
    pub(super) fn queue(&mut self, msg: QueueMsg) -> Task<Message> {
        match msg {
            QueueMsg::Start(scope) => self.queue_start(scope),
            QueueMsg::Stop => self.queue_stop(),
            QueueMsg::Retry => match self.queue_end.as_ref().and_then(|end| end.retry.clone()) {
                Some(scope) if self.queue.is_none() => self.queue_start(scope),
                _ => Task::none(),
            },
            QueueMsg::EndClosed => {
                self.queue_end = None;
                Task::none()
            }
            QueueMsg::Revoked(ticket, result) => self.queue_revoked(ticket, result),
        }
    }

    /// Whether a queue holds `item`'s AUR flow: no other variant is
    /// offered on its sheet, and no other app's flow opens meanwhile.
    pub(super) fn queue_holds(&self, item: &ItemId) -> bool {
        self.queue
            .as_ref()
            .and_then(Queue::app_item)
            .is_some_and(|held| held == item)
    }

    /// Whether a queue holds another app's flow than `item`'s.
    pub(super) fn queue_holds_other(&self, item: &ItemId) -> bool {
        self.queue
            .as_ref()
            .and_then(Queue::app_item)
            .is_some_and(|held| held != item)
    }

    /// `--qa-queue`: once the list is read with the catalog built, the
    /// queue starts as its button starts it, and the system's review it
    /// opens is confirmed once planned (as `--qa-confirm-review` does).
    /// Only a simulation may: with any other runners it says so on stderr
    /// and starts nothing; it never falls back to a real action.
    #[cfg(debug_assertions)]
    pub(super) fn qa_queue_start(&mut self) -> Task<Message> {
        if self.updates.pending().is_none() || self.catalog.view().ready().is_none() {
            return Task::none();
        }
        let Some(scope) = self.qa_queue.take() else {
            return Task::none();
        };
        if self.runners.simulation().is_none() {
            eprintln!(
                "hyprnux-store: --qa-queue refused: the runners are not the simulation; \
                 no queue starts"
            );
            return Task::none();
        }
        let task = self.queue_start(scope);
        if let Some(Stage::System { review, .. }) = self.queue.as_ref().map(|queue| &queue.stage) {
            self.qa_confirm_for = Some(*review);
        }
        task
    }

    /// Starts a queue over `scope`, from the list as it is now. One at a
    /// time: a press while one runs does nothing.
    fn queue_start(&mut self, scope: Scope) -> Task<Message> {
        if self.queue.is_some() {
            return Task::none();
        }
        self.queue_end = None;
        let Some(pending) = self.updates.pending().cloned() else {
            self.queue_end = Some(QueueEnd::at_start(EndKind::Interrupted, None));
            return Task::none();
        };
        let lines = scope_lines(&pending, &scope);
        let excluded: Vec<String> = match &scope {
            Scope::Community => pending
                .community
                .iter()
                .filter(|line| line.excluded())
                .map(|line| self.queue_app(line).label)
                .collect(),
            _ => Vec::new(),
        };
        let waiting: VecDeque<QueueApp> = lines.iter().map(|line| self.queue_app(line)).collect();
        let first = waiting.front().map(|app| app.label.clone());
        if let Scope::One(name) = &scope {
            if waiting.is_empty() {
                let label = Some(name.to_string());
                self.queue_end = Some(QueueEnd::at_start(EndKind::AppNotOpened, label));
                return Task::none();
            }
        }
        let busy = self
            .switch
            .as_ref()
            .is_some_and(crate::ui::switch::Switch::holds)
            || self
                .aur_flow
                .as_ref()
                .is_some_and(|flow| flow.open || self.aur_runs(flow));
        if busy || (!waiting.is_empty() && !self.aur_installable()) {
            self.queue_end = Some(QueueEnd::at_start(EndKind::AppNotOpened, first));
            return Task::none();
        }
        let system = pending.pacman_behind();
        if system && scope != Scope::Everything {
            self.queue_end = Some(QueueEnd::at_start(EndKind::SystemFirst, None));
            return Task::none();
        }
        let queue = Queue {
            scope,
            stage: Stage::AwaitList { behind: None },
            total: waiting.len(),
            waiting,
            updated: Vec::new(),
            stop_asked: false,
            excluded,
        };
        if !system {
            return self.queue_next(queue);
        }
        let (task, opened) = self.switch_review(Intent::Update(UpdateScope::All), Origin::System);
        // The person's Flatpak apps that wait are planned beside it.
        #[cfg(feature = "net")]
        let task = match opened {
            Some(review) => Task::batch([task, self.flatpak_beside_queue(review)]),
            None => task,
        };
        match opened {
            Some(review) => {
                self.queue = Some(Queue {
                    stage: Stage::System {
                        review,
                        action: None,
                    },
                    ..queue
                });
            }
            None => self.queue_ended(queue, EndKind::SystemNotOpened, None),
        }
        task
    }

    /// The app of a community line: its package and the name the catalog
    /// shows it by.
    fn queue_app(&self, line: &CommunityLine) -> QueueApp {
        let name = line.update.name.clone();
        let label = self
            .catalog
            .view()
            .ready()
            .and_then(|snapshot| {
                snapshot.item(&DocId::Package(PackageKey::Aur { name: name.clone() }))
            })
            .map_or_else(|| name.to_string(), |item| item.name.clone());
        QueueApp {
            name,
            label,
            caution: line.provenance.caution(),
            local_base: line.local_base.clone(),
            install_date: line.install_date,
        }
    }

    /// The next app's AUR flow opens, or the queue ends: finished, or
    /// stopped when « Arrêter » was pressed while an action ran. An app
    /// installed outside the store opens only once the password polkit
    /// keeps is revoked.
    fn queue_next(&mut self, mut queue: Queue) -> Task<Message> {
        if queue.stop_asked {
            self.queue_ended(queue, EndKind::StopPressed, None);
            return Task::none();
        }
        let Some(app) = queue.waiting.pop_front() else {
            self.queue_ended(queue, EndKind::Finished, None);
            return Task::none();
        };
        if app.by_hand() {
            return self.queue_revoke(queue, app, Revoke::Before);
        }
        self.queue_open(queue, app)
    }

    /// `app`'s AUR flow opens, the queue at it; or the queue ends there.
    fn queue_open(&mut self, queue: Queue, app: QueueApp) -> Task<Message> {
        let Some((item, kind)) = self.queue_variant(&app.name) else {
            return self.queue_row_ended(queue, app, RowEnd::Stopped(EndKind::AppNotOpened));
        };
        self.queue = Some(Queue {
            stage: Stage::App {
                app: app.clone(),
                item: item.clone(),
                action: None,
            },
            ..queue
        });
        // The preference is not asked: the installed variant is the one
        // updated, and a binary keeps the strict check of a silent pick.
        let task = self.aur_open(item.clone(), kind, false);
        if self.queue_flow_open(&item, &app.name) {
            return task;
        }
        // A flow of that app that is not the queue's has no owner: its
        // prepare stops, and nothing it started is run.
        if self
            .aur_flow
            .as_ref()
            .is_some_and(|flow| flow.item == item && !self.aur_runs(flow))
        {
            self.aur_close();
        }
        match self.queue.take() {
            Some(queue) => self.queue_row_ended(queue, app, RowEnd::Stopped(EndKind::AppNotOpened)),
            None => Task::none(),
        }
    }

    /// `app`'s row is over, as `end` says: an app installed outside the
    /// store first has the password polkit keeps revoked, whatever its end;
    /// then the queue goes on to the next app, or ends.
    fn queue_row_ended(&mut self, mut queue: Queue, app: QueueApp, end: RowEnd) -> Task<Message> {
        if app.by_hand() {
            return self.queue_revoke(queue, app, Revoke::After(end));
        }
        match end {
            RowEnd::Done => self.queue_next(queue),
            RowEnd::Stopped(kind) => {
                queue.stage = Stage::AwaitList { behind: None };
                self.queue_ended(queue, kind, Some(&app));
                Task::none()
            }
        }
    }

    /// Revokes the password polkit keeps for the store's AUR install
    /// around `app`, a row installed outside the store, `when` says; the
    /// queue waits for the answer ([`Self::queue_revoked`]). Off the UI
    /// thread; a test's answer is kept for the test to hand back.
    fn queue_revoke(&mut self, mut queue: Queue, app: QueueApp, when: Revoke) -> Task<Message> {
        self.revoke_ticket += 1;
        let ticket = self.revoke_ticket;
        queue.stage = Stage::Revoking { app, when, ticket };
        self.queue = Some(queue);
        let authority = self.queue_authority();
        #[cfg(test)]
        {
            self.revoke_answer = Some((ticket, polkit::revoke_kept(authority.as_ref())));
            Task::none()
        }
        #[cfg(not(test))]
        match polkit::spawn(authority) {
            Ok(reply) => Task::perform(reply, move |reply| {
                Message::Queue(QueueMsg::Revoked(
                    ticket,
                    reply.unwrap_or(Err(polkit::RevokeError::Lost)),
                ))
            }),
            Err(_) => self.queue_revoked(ticket, Err(polkit::RevokeError::Lost)),
        }
    }

    /// What revokes the kept password: nothing is ever kept under a
    /// simulation, which elevates nothing; else polkit's (a test's own in
    /// the tests).
    fn queue_authority(&self) -> Arc<dyn polkit::Authority> {
        #[cfg(debug_assertions)]
        if self.runners.simulation().is_some() {
            return Arc::new(polkit::NothingKept);
        }
        Arc::clone(&self.authority)
    }

    /// The revoke numbered `ticket` answered `result`. Fail closed: a
    /// revoke that failed before a row stops the queue there, unopened
    /// ([`EndKind::PasswordKept`]); one that failed after a row stops the
    /// queue too, and its end says a password may still be kept. An answer
    /// for another queue or an earlier revoke is dropped.
    pub(super) fn queue_revoked(&mut self, ticket: u64, result: RevokeResult) -> Task<Message> {
        let ours = matches!(
            self.queue.as_ref().map(|queue| &queue.stage),
            Some(Stage::Revoking { ticket: t, .. }) if *t == ticket
        );
        if !ours {
            return Task::none();
        }
        let Some(mut queue) = self.queue.take() else {
            return Task::none();
        };
        let Stage::Revoking { app, when, .. } = queue.stage.clone() else {
            return Task::none();
        };
        queue.stage = Stage::AwaitList { behind: None };
        if let Err(why) = &result {
            eprintln!("hyprnux-store: the kept password could not be revoked: {why}");
        }
        match (when, result) {
            (Revoke::Before, Ok(_)) if queue.stop_asked => {
                self.queue_ended(queue, EndKind::StopPressed, Some(&app));
                Task::none()
            }
            (Revoke::Before, Ok(_)) => self.queue_open(queue, app),
            (Revoke::Before, Err(_)) => {
                self.queue_ended(queue, EndKind::PasswordKept, Some(&app));
                Task::none()
            }
            (Revoke::After(RowEnd::Done), Ok(_)) => self.queue_next(queue),
            (Revoke::After(RowEnd::Stopped(kind)), Ok(_)) => {
                self.queue_ended(queue, kind, Some(&app));
                Task::none()
            }
            (Revoke::After(RowEnd::Done), Err(_)) => {
                // The row was updated; nothing opens after it, the next
                // row's password would not be asked again.
                let next = if queue.stop_asked {
                    None
                } else {
                    queue.waiting.pop_front()
                };
                let kind = match (&next, queue.stop_asked) {
                    (Some(_), _) => EndKind::PasswordKept,
                    (None, true) => EndKind::StopPressed,
                    (None, false) => EndKind::Finished,
                };
                self.queue_ended_kept(queue, kind, next.as_ref(), true);
                Task::none()
            }
            (Revoke::After(RowEnd::Stopped(kind)), Err(_)) => {
                self.queue_ended_kept(queue, kind, Some(&app), true);
                Task::none()
            }
        }
    }

    /// For the AUR flow of `item` the queue holds, when it is a row
    /// installed outside the store: the check its prepare runs (still
    /// eligible, when the group's button took it).
    pub(super) fn queue_hand(&self, item: &ItemId) -> Option<HandCheck> {
        let queue = self.queue.as_ref()?;
        let Stage::App {
            app, item: ours, ..
        } = &queue.stage
        else {
            return None;
        };
        (ours == item && app.by_hand()).then(|| HandCheck {
            name: app.name.clone(),
            local_base: app.local_base.clone(),
            install_date: app.install_date,
            group: queue.scope == Scope::Community,
        })
    }

    /// For the AUR flow of `item` the queue holds: what its review says of
    /// a row installed outside the store (`QueueApp::caution`).
    pub(super) fn queue_caution(&self, item: &ItemId) -> Option<Caution> {
        match &self.queue.as_ref()?.stage {
            Stage::App {
                app, item: ours, ..
            } if ours == item => app.caution,
            _ => None,
        }
    }

    /// The window closes: a queue at a row installed outside the store has
    /// the password polkit keeps revoked first, whatever the answer (the
    /// window goes either way). `None` when there is nothing to revoke.
    pub(super) fn queue_close_revoke(&mut self) -> Option<Task<()>> {
        let by_hand = match self.queue.as_ref().map(|queue| &queue.stage) {
            Some(Stage::App { app, .. } | Stage::Revoking { app, .. }) => app.by_hand(),
            _ => false,
        };
        if !by_hand {
            return None;
        }
        let authority = self.queue_authority();
        #[cfg(test)]
        {
            self.revoke_answer = Some((0, polkit::revoke_kept(authority.as_ref())));
            Some(Task::none())
        }
        #[cfg(not(test))]
        match polkit::spawn(authority) {
            Ok(reply) => Some(Task::future(reply).discard()),
            Err(_) => None,
        }
    }

    /// The community item that installs `name`, and that variant's kind.
    fn queue_variant(
        &self,
        name: &PackageName,
    ) -> Option<(ItemId, crate::catalog::community::VariantKind)> {
        let snapshot = self.catalog.view().ready()?;
        let key = PackageKey::Aur { name: name.clone() };
        let item = snapshot.item(&DocId::Package(key.clone()))?;
        let entry = snapshot.aur_entry(item)?;
        let kind = entry
            .variants()
            .find(|variant| variant.offering.key == key)?
            .kind;
        Some((item.id.clone(), kind))
    }

    /// Whether the AUR flow on screen is `item`'s, for package `name`.
    fn queue_flow_open(&self, item: &ItemId, name: &PackageName) -> bool {
        self.aur_flow
            .as_ref()
            .is_some_and(|flow| &flow.item == item && flow.name == name.as_str() && flow.open)
    }

    /// « Arrêter »: an open review or sheet closes, a running action is
    /// asked to stop (its question answered Cancel), and nothing opens
    /// after it.
    fn queue_stop(&mut self) -> Task<Message> {
        let Some(queue) = &mut self.queue else {
            return Task::none();
        };
        if let Some(id) = queue.action().cloned() {
            queue.stop_asked = true;
            let asking = self.aur_flow.as_ref().is_some_and(|flow| {
                flow.action() == Some(&id)
                    && matches!(&flow.stage, FlowStage::Running(running) if running.ask.is_some())
            });
            if asking {
                self.aur_close();
                return Task::none();
            }
            return self.action(ActionMsg::Cancel(id));
        }
        let Some(queue) = self.queue.take() else {
            return Task::none();
        };
        let app = match &queue.stage {
            Stage::System { .. } => {
                self.close_review();
                None
            }
            Stage::App { app, .. } => {
                self.aur_close();
                let app = app.clone();
                return self.queue_row_ended(queue, app, RowEnd::Stopped(EndKind::StopPressed));
            }
            // A revoke answers first: the queue then ends, nothing opened.
            Stage::Revoking { .. } => {
                self.queue = Some(Queue {
                    stop_asked: true,
                    ..queue
                });
                return Task::none();
            }
            Stage::AwaitList { .. } => None,
        };
        self.queue_ended(queue, EndKind::StopPressed, app.as_ref());
        Task::none()
    }

    /// Review `review` was confirmed and queued as action `id`: when it is
    /// the queue's, the queue follows that action.
    pub(super) fn queue_confirmed(&mut self, review: ReviewId, id: &ActionId) {
        if let Some(Stage::System {
            review: ours,
            action,
        }) = self.queue.as_mut().map(|queue| &mut queue.stage)
        {
            if *ours == review && action.is_none() {
                *action = Some(id.clone());
            }
        }
    }

    /// The AUR flow of `item` queued action `id`: the queue at that app
    /// follows it.
    pub(super) fn queue_started(&mut self, item: &ItemId, id: &ActionId) {
        if let Some(Stage::App {
            item: ours, action, ..
        }) = self.queue.as_mut().map(|queue| &mut queue.stage)
        {
            if ours == item && action.is_none() {
                *action = Some(id.clone());
            }
        }
    }

    /// Action `id` is over, as `over` says: when it is the queue's, the
    /// queue goes on or ends.
    pub(super) fn queue_after(&mut self, id: &ActionId, over: ActionOver) -> Task<Message> {
        let Some(mut queue) = self.queue.take_if(|queue| queue.action() == Some(id)) else {
            return Task::none();
        };
        let ending = ending(self.actions.get(id).map(|shown| shown.action), over);
        match (queue.stage.clone(), ending) {
            (Stage::System { .. }, Ending::Done) => {
                queue.updated.push(Updated::System);
                if queue.stop_asked {
                    self.queue_ended(queue, EndKind::StopPressed, None);
                    return Task::none();
                }
                // The list after the update: read now, and taken only when
                // the index it was read from is the one of the files now
                // (`Pending::listing`); otherwise a later one is, each
                // catalog built starting one. Waiting for that catalog alone
                // could wait for one already built before this end.
                let reading = self.read_updates();
                self.queue = Some(Queue {
                    stage: Stage::AwaitList { behind: None },
                    ..queue
                });
                reading
            }
            (Stage::System { .. }, _) if queue.stop_asked => {
                self.queue_ended(queue, EndKind::StopPressed, None);
                Task::none()
            }
            (Stage::System { .. }, Ending::Untouched) => {
                self.queue_ended(queue, EndKind::SystemNotConfirmed, None);
                Task::none()
            }
            (Stage::System { .. }, _) => {
                self.queue_ended(queue, EndKind::SystemFailed, None);
                Task::none()
            }
            (Stage::App { app, .. }, Ending::Done) => {
                queue.updated.push(Updated::App(app.label.clone()));
                queue.stage = Stage::AwaitList { behind: None };
                self.queue_row_ended(queue, app, RowEnd::Done)
            }
            (Stage::App { app, .. }, ending) => {
                let kind = match ending {
                    _ if queue.stop_asked => EndKind::StopPressed,
                    Ending::Untouched => EndKind::AppNotConfirmed,
                    Ending::SystemMoved => EndKind::SystemMoved,
                    Ending::Failed | Ending::Done => EndKind::AppFailed,
                };
                self.queue_row_ended(queue, app, RowEnd::Stopped(kind))
            }
            (Stage::AwaitList { .. } | Stage::Revoking { .. }, _) => {
                self.queue = Some(queue);
                Task::none()
            }
        }
    }

    /// The latest read was answered, the list being `self.updates` now
    /// (only the latest read is ever answered, whatever started it): a
    /// queue past the system goes on to its apps, those the list still
    /// offers, once the list is the one after the update. Behind the files,
    /// it waits for the read a later catalog starts, unless nothing will
    /// rebuild the index by itself, or it was rebuilt since the last read
    /// behind and is behind still: the list is then unknown.
    pub(super) fn queue_read(&mut self) -> Task<Message> {
        let behind = match self.queue.as_ref().map(|queue| &queue.stage) {
            Some(Stage::AwaitList { behind }) => *behind,
            _ => return Task::none(),
        };
        let Some(mut queue) = self.queue.take() else {
            return Task::none();
        };
        let Some(pending) = self.updates.pending().cloned() else {
            self.queue_ended(queue, EndKind::ListUnknown, None);
            return Task::none();
        };
        match pending.listing {
            Listing::Current => {}
            Listing::Stuck => {
                self.queue_ended(queue, EndKind::ListUnknown, None);
                return Task::none();
            }
            Listing::Behind => {
                let now = self
                    .catalog
                    .view()
                    .ready()
                    .map(|snapshot| snapshot.generation);
                if behind.is_some_and(|seen| now.is_some_and(|now| now != seen)) {
                    self.queue_ended(queue, EndKind::ListUnknown, None);
                    return Task::none();
                }
                queue.stage = Stage::AwaitList {
                    behind: behind.or(now),
                };
                self.queue = Some(queue);
                return Task::none();
            }
        }
        if pending.pacman_behind() {
            self.queue_ended(queue, EndKind::SystemStillBehind, None);
            return Task::none();
        }
        let offered = scope_lines(&pending, &queue.scope);
        queue
            .waiting
            .retain(|app| offered.iter().any(|line| line.update.name == app.name));
        self.queue_next(queue)
    }

    /// After every message: a queue whose review or flow went another way
    /// (replaced, closed, never opened) ends, an action that ended without
    /// its end reaching [`Self::queue_after`] ends it too, and so does a
    /// planner or a catalog gone. No queue is left waiting on nothing.
    pub(super) fn queue_sync(&mut self) -> Task<Message> {
        let Some(queue) = &self.queue else {
            return Task::none();
        };
        // A revoke runs: its answer goes on.
        if matches!(queue.stage, Stage::Revoking { .. }) {
            return Task::none();
        }
        if self.planner.is_none() || self.catalog.view().ready().is_none() {
            if let Some(queue) = self.queue.take() {
                return match queue.stage.clone() {
                    Stage::App { app, .. } => {
                        self.queue_row_ended(queue, app, RowEnd::Stopped(EndKind::Interrupted))
                    }
                    _ => {
                        self.queue_ended(queue, EndKind::Interrupted, None);
                        Task::none()
                    }
                };
            }
            return Task::none();
        }
        if let Some(id) = queue.action() {
            if self.action_over(id) {
                let id = id.clone();
                return self.queue_after(&id, ActionOver::Found);
            }
            return Task::none();
        }
        let kind = match &queue.stage {
            Stage::System { review, .. } if !self.review_open(*review) => {
                EndKind::SystemNotConfirmed
            }
            Stage::App { item, app, .. } if !self.queue_flow_open(item, &app.name) => {
                let failed = self
                    .aur_flow
                    .as_ref()
                    .is_some_and(|flow| matches!(flow.stage, FlowStage::Failed(_)));
                if failed {
                    EndKind::AppFailed
                } else {
                    EndKind::AppNotConfirmed
                }
            }
            _ => return Task::none(),
        };
        if let Some(queue) = self.queue.take() {
            return match queue.stage.clone() {
                Stage::App { app, .. } => self.queue_row_ended(queue, app, RowEnd::Stopped(kind)),
                _ => {
                    self.queue_ended(queue, kind, None);
                    Task::none()
                }
            };
        }
        Task::none()
    }

    /// `queue` ended as `kind`, at `app` if any: its line over the page.
    fn queue_ended(&mut self, queue: Queue, kind: EndKind, app: Option<&QueueApp>) {
        self.queue_ended_kept(queue, kind, app, false);
    }

    /// [`Self::queue_ended`], `password_kept` saying a revoke after a row
    /// failed.
    fn queue_ended_kept(
        &mut self,
        queue: Queue,
        kind: EndKind,
        app: Option<&QueueApp>,
        password_kept: bool,
    ) {
        self.queue = None;
        self.queue_end = Some(queue.end(kind, app, password_kept));
    }

    /// An event of action `id`, before the actions fold it: a package an
    /// AUR install asks to confirm is noted, to be kept as the store's once
    /// the install ends `Done`.
    pub(super) fn installs_noted(&mut self, id: &ActionId, event: &Event<Ended>) {
        if let Event::Progress(Progress::Local(LocalProgress::ConfirmPackage { package, .. })) =
            event
        {
            // A package whose snapshot did not say its commit is not
            // noted: it is not kept as the store's, which only narrows a
            // queue.
            if let Some(commit) = package.commit {
                let noted = self.installs.entry(id.clone()).or_default();
                noted.push(Install {
                    name: package.name.clone(),
                    version: package.version.clone(),
                    recipe: Recipe {
                        base: package.base.clone(),
                        commit,
                        installed_at: now_seconds(),
                    },
                });
            }
        }
    }

    /// Action `id` ended: what it changed in the list of what the store
    /// installed is written, off the UI thread, and an AUR install that
    /// ended `Done` arms the badge's rewrite.
    pub(super) fn installs_ended(&mut self, id: &ActionId) {
        let noted = self.installs.remove(id).unwrap_or_default();
        let Some(shown) = self.actions.get(id) else {
            return;
        };
        let done = matches!(shown.action.state(), ActionState::Done { .. });
        if done && self.actions.aur_item(id).is_some() {
            self.badge.arm();
        }
        if let Some(change) = registry_change(shown.action.intent(), done, noted) {
            record(self.state_dir.clone(), change);
        }
    }
}

/// The community lines of `pending` that `scope` takes: a queue of many
/// takes only what the store installed, the community group's button also
/// what was installed outside it from the AUR's recipe. Told at a queue's
/// start and again once the list is read after the system.
fn scope_lines<'a>(pending: &'a Pending, scope: &Scope) -> Vec<&'a CommunityLine> {
    match scope {
        // Only what the store installed goes into a queue of many. This
        // does not check `updates.includeApps`, on purpose: the entry is
        // closed at the source (`model::buttons` offers no Everything
        // queue with it off), while « Réessayer » and `--qa-queue` keep
        // starting one.
        Scope::Everything | Scope::Store => pending.queueable().collect(),
        // The group's button, pressed: the store's own and the ones
        // installed outside it from the AUR's recipe; never one it
        // excludes.
        Scope::Community => pending.group_queueable().collect(),
        Scope::One(name) => pending
            .community
            .iter()
            .filter(|line| &line.update.name == name)
            .collect(),
    }
}

/// What an action that ended changes in the list of what the store
/// installed: the packages an AUR install confirmed, once it ended `Done`;
/// the names a removal took away. Nothing for the rest.
pub(super) fn registry_change(intent: &Intent, done: bool, noted: Vec<Install>) -> Option<Change> {
    if !done {
        return None;
    }
    match intent {
        Intent::Install(_) if !noted.is_empty() => Some(Change::Installed(noted)),
        Intent::Remove(names, _) if !names.is_empty() => Some(Change::Removed(names.clone())),
        _ => None,
    }
}

/// Writes `change` on a thread of its own. A failure only logs: the list
/// stays as it was, which only narrows a queue.
fn record(state: StateDir, change: Change) {
    let started = std::thread::Builder::new()
        .name("hyprnux-store-installs".into())
        .spawn(move || {
            if let Err(why) = StoreInstalls::record(&state, &change) {
                eprintln!("hyprnux-store: the list of community installs was not written: {why}");
            }
        });
    if let Err(why) = started {
        eprintln!("hyprnux-store: the list of community installs was not written: {why}");
    }
}

/// The packages each AUR install confirmed so far, by action.
pub(super) type Installs = HashMap<ActionId, Vec<Install>>;

/// Now, in seconds since the epoch (zero before it).
fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}
