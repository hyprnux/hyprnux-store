//! The actions the window started: the [`Engine`], what each one shows
//! while it runs ([`fold::Display`]), and which app's buttons show it.
//!
//! The app owns one [`ActionsState`]. A confirmed review enqueues here, the
//! engine's [`Effect`]s become the app's tasks, and each event of a running
//! action comes back through [`ActionsState::on_event`]: folded into the
//! action's display first, then handed to the engine, which alone moves
//! the action's state. Nothing here starts a process: the runner the review
//! was confirmed with does, on the action's own thread.
//!
//! Each app remembers its last action (the overlay its buttons read) until
//! the person dismisses the end, or the engine lets go of the action
//! ([`FINISHED_KEPT`](crate::planner::engine::FINISHED_KEPT)); so does the
//! system update, under its button on Installées.

pub mod activity;
pub mod fold;
pub mod outcome;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use crate::backend::pacman::backend::PacmanBackend;
use crate::backend::traits::Backend;
use crate::backend::transaction::Transaction;
use crate::catalog::snapshot::ItemId;
use crate::ident::ActionId;
#[cfg(feature = "net")]
use crate::planner::action::Lane;
use crate::planner::action::{Action, Intent};
use crate::planner::aur_runner::{AskId, AurAnswer, AurJob, AurRunner};
use crate::planner::engine::{CancelVerdict, CloseQuestion, CloseVerdict, Effect, Ended, Engine};
use crate::planner::job::Event;
use crate::planner::journal::Journal;
use crate::planner::local_runner::{LocalJob, LocalRunner};
use crate::planner::{StepRunner, StoreError};
use fold::Display;

/// What plans an action, and runs its root steps when the build may.
#[derive(Clone)]
pub struct Planner {
    /// The backend the review planned with, and the engine plans again with
    /// when the plan went stale in the queue.
    pub backend: Arc<dyn Backend>,
    /// The same backend as pacman's, which the pacman runner needs; `None`
    /// for a backend that is not pacman (a test's sim).
    pub pacman: Option<Arc<PacmanBackend>>,
}

impl fmt::Debug for Planner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Planner")
            .field("source", &self.backend.source())
            .field("pacman", &self.pacman.is_some())
            .finish()
    }
}

/// What an action is shown under: an app, whose buttons and page follow
/// it, the system, whose update button on Installées does, or something the
/// store installs for itself, whose card follows it, or the person's
/// Flatpak apps' updates, which « Tout mettre à jour » started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    Item(ItemId),
    System,
    #[cfg(feature = "net")]
    Enabler(Enabler),
    #[cfg(feature = "net")]
    FlatpakUpdates,
}

/// What the store installs for itself, from a card of its own: Flatpak, for
/// the Flathub card. Its one target is a constant of the code
/// ([`FLATPAK_PACKAGE`](crate::backend::flatpak::FLATPAK_PACKAGE)), never
/// read from a catalog; its install goes through the review and the runner
/// of any pacman app.
#[cfg(feature = "net")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enabler {
    Flatpak,
}

#[cfg(feature = "net")]
impl Enabler {
    /// What its review plans: the install of its one package, alone.
    pub fn intent(self) -> Intent {
        match self {
            Self::Flatpak => Intent::Install(
                crate::backend::flatpak::FLATPAK_PACKAGE
                    .parse()
                    .into_iter()
                    .collect(),
            ),
        }
    }
}

/// What a review is about: what follows it, what was asked, and who plans
/// it.
#[derive(Debug, Clone)]
pub struct Subject {
    pub origin: Origin,
    pub intent: Intent,
    pub planner: Planner,
}

/// One event of an action, carried by a message. A message is cloned and
/// an event is not (its error is not), so it is taken out once: a clone
/// delivered a second time carries nothing.
#[derive(Clone)]
pub struct Delivery(Arc<Mutex<Option<Event<Ended>>>>);

impl Delivery {
    pub fn new(event: Event<Ended>) -> Self {
        Self(Arc::new(Mutex::new(Some(event))))
    }

    /// The event, the first time.
    pub fn take(&self) -> Option<Event<Ended>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

impl fmt::Debug for Delivery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Delivery(..)")
    }
}

/// What an action the window follows is: a reviewed plan, or an AUR
/// build and its install, which no review plans.
enum About {
    Plan(Subject),
    Aur(ItemId),
}

/// An action the window follows.
struct Tracked {
    about: About,
    display: Display,
}

/// What an AUR action shows of what was reviewed, for Advanced: the
/// recipes built, in order, and whether one builds with the network.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AurShown {
    pub bases: Vec<String>,
    pub network: bool,
}

/// What runs an AUR action in the sandbox: the AUR runner.
#[allow(dead_code)] // kept for the sandboxed build path
pub enum AurRun {
    Real(Arc<AurRunner>),
}

/// What runs an AUR action built under the person's own account: the
/// local runner, or (a test) a sim's plan of the same install through a
/// scripted runner, which reports as an action's events are fed by hand.
pub enum LocalRun {
    Real(Arc<LocalRunner>),
    #[cfg(test)]
    Test {
        planner: Planner,
        runner: Arc<dyn StepRunner>,
    },
}

/// One action as the screens read it.
#[derive(Clone, Copy)]
pub struct Shown<'a> {
    pub action: &'a Action,
    pub display: &'a Display,
    /// What the action is shown under, for the action of a plan (an AUR
    /// build has none): where the removal of a Flatpak app the action left
    /// in another version is reviewed.
    #[cfg(feature = "net")]
    pub origin: Option<&'a Origin>,
}

/// The engine and what the window shows of its actions.
pub struct ActionsState {
    engine: Engine,
    tracked: BTreeMap<ActionId, Tracked>,
    /// Each app's last action.
    items: BTreeMap<ItemId, ActionId>,
    /// The system update's last action.
    system: Option<ActionId>,
    /// The last action updating the person's Flatpak apps together.
    #[cfg(feature = "net")]
    flatpak_updates: Option<ActionId>,
    /// The ended actions the person has seen, so that the indicator stops
    /// telling about them. In memory only: a session starts with none.
    seen: BTreeSet<ActionId>,
    /// The answers given to AUR questions, in order (a test's record: its
    /// actions are not AUR runs the engine could answer).
    #[cfg(test)]
    pub(crate) aur_answers: Vec<(ActionId, AurAnswer)>,
    /// The keyring offers consented, in order (a test's record: its
    /// actions run a sim's plan, which offers nothing).
    #[cfg(test)]
    pub(crate) keyring_answers: Vec<(ActionId, AskId)>,
    /// The jobs local runs were queued with, in order (a test's record: its
    /// actions run a sim's plan, not the job).
    #[cfg(test)]
    pub(crate) local_jobs: Vec<LocalJob>,
}

impl ActionsState {
    /// The actions of a session kept in `journal`.
    pub fn new(journal: Journal) -> Self {
        Self {
            engine: Engine::new(journal),
            tracked: BTreeMap::new(),
            items: BTreeMap::new(),
            system: None,
            #[cfg(feature = "net")]
            flatpak_updates: None,
            seen: BTreeSet::new(),
            #[cfg(test)]
            aur_answers: Vec::new(),
            #[cfg(test)]
            keyring_answers: Vec::new(),
            #[cfg(test)]
            local_jobs: Vec::new(),
        }
    }

    /// Queues the reviewed `plan` of `subject`, run by `runner`: the one
    /// way an action starts. The effects are the app's to run.
    pub fn enqueue(
        &mut self,
        subject: Subject,
        plan: Transaction,
        runner: Arc<dyn StepRunner>,
    ) -> Result<(ActionId, Vec<Effect>), StoreError> {
        // A Flatpak install: its failure to stay the plan reviewed is said as
        // the app having changed.
        #[cfg(feature = "net")]
        let flatpak_install = Lane::of(&plan) == Lane::User(crate::ident::SourceId::Flatpak)
            && matches!(subject.intent, Intent::Install(_));
        let (id, effects) = self.engine.enqueue(
            subject.intent.clone(),
            plan,
            Arc::clone(&subject.planner.backend),
            runner,
        )?;
        match &subject.origin {
            Origin::Item(item) => {
                self.items.insert(item.clone(), id.clone());
            }
            Origin::System => self.system = Some(id.clone()),
            // Its card follows it by the id the confirm gives.
            #[cfg(feature = "net")]
            Origin::Enabler(_) => {}
            #[cfg(feature = "net")]
            Origin::FlatpakUpdates => self.flatpak_updates = Some(id.clone()),
        }
        self.tracked.insert(
            id.clone(),
            Tracked {
                about: About::Plan(subject),
                display: Display {
                    #[cfg(feature = "net")]
                    flatpak_install,
                    ..Display::default()
                },
            },
        );
        self.forget_pruned();
        Ok((id, effects))
    }

    /// Queues the AUR build of `job` and its install for `item`, which the
    /// person reviewed and ticked: the other way an action starts. Its
    /// questions come back as its events and are answered through
    /// [`Self::answer_aur`].
    #[allow(dead_code)] // kept for the sandboxed build path
    pub fn enqueue_aur(
        &mut self,
        item: ItemId,
        shown: AurShown,
        intent: Intent,
        job: AurJob,
        run: AurRun,
    ) -> Result<(ActionId, Vec<Effect>), StoreError> {
        let (id, effects) = match run {
            AurRun::Real(runner) => self.engine.enqueue_aur(intent, job, runner)?,
        };
        self.track_aur(item, shown, &id);
        Ok((id, effects))
    }

    /// Queues the AUR build under the person's own account of `job` and
    /// its install for `item`, as [`Self::enqueue_aur`] queues the other.
    pub fn enqueue_local(
        &mut self,
        item: ItemId,
        shown: AurShown,
        intent: Intent,
        job: LocalJob,
        run: LocalRun,
    ) -> Result<(ActionId, Vec<Effect>), StoreError> {
        let (id, effects) = match run {
            LocalRun::Real(runner) => self.engine.enqueue_local(intent, job, runner)?,
            #[cfg(test)]
            LocalRun::Test { planner, runner } => {
                self.local_jobs.push(job);
                let cancel = crate::backend::types::CancelToken::new();
                let plan = crate::planner::engine::plan_again(&intent, &planner.backend, &cancel)?;
                self.engine
                    .enqueue(intent, plan, Arc::clone(&planner.backend), runner)?
            }
        };
        self.track_aur(item, shown, &id);
        Ok((id, effects))
    }

    fn track_aur(&mut self, item: ItemId, shown: AurShown, id: &ActionId) {
        self.items.insert(item.clone(), id.clone());
        self.tracked.insert(
            id.clone(),
            Tracked {
                about: About::Aur(item),
                display: Display {
                    aur: Some(shown),
                    ..Display::default()
                },
            },
        );
        self.forget_pruned();
    }

    /// The person's answer to the question AUR action `id` waits on. The
    /// question is no longer shown, whatever the engine says.
    pub fn answer_aur(&mut self, id: &ActionId, answer: AurAnswer) -> Result<(), StoreError> {
        if let Some(tracked) = self.tracked.get_mut(id) {
            tracked.display.asking = false;
        }
        self.answer_engine(id, answer)
    }

    #[cfg(not(test))]
    fn answer_engine(&mut self, id: &ActionId, answer: AurAnswer) -> Result<(), StoreError> {
        self.engine.answer_aur(id, answer)
    }

    /// A test's AUR action is a sim's plan the engine runs as any other:
    /// the answer is recorded, for an AUR action only.
    #[cfg(test)]
    fn answer_engine(&mut self, id: &ActionId, answer: AurAnswer) -> Result<(), StoreError> {
        self.aur_answers.push((id.clone(), answer));
        match self.tracked.get(id) {
            Some(Tracked {
                about: About::Aur(_),
                ..
            }) => Ok(()),
            _ => Err(StoreError::Refused("not an AUR action".into())),
        }
    }

    /// The person's « Update keys » for the keyring offer `ask` of action
    /// `id`: taken only while that very question is shown (the panel's
    /// [`Display::keyring_asked`]), then no longer shown, so a second click
    /// answers nothing.
    pub fn answer_keyring(&mut self, id: &ActionId, ask: AskId) -> Result<(), StoreError> {
        let state = self
            .engine
            .view()
            .action(id)
            .map(|action| action.state().clone());
        let shown = self.tracked.get_mut(id).filter(|tracked| {
            state.is_some_and(|state| tracked.display.keyring_asked(&state) == Some(ask))
        });
        let Some(tracked) = shown else {
            return Err(StoreError::Refused(
                "no keyring question of this action is shown".into(),
            ));
        };
        tracked.display.keyring = None;
        self.keyring_engine(id, ask)
    }

    #[cfg(not(test))]
    fn keyring_engine(&mut self, id: &ActionId, ask: AskId) -> Result<(), StoreError> {
        self.engine.answer_keyring(id, ask)
    }

    /// A test's action runs a sim's plan: the consent is recorded.
    #[cfg(test)]
    fn keyring_engine(&mut self, id: &ActionId, ask: AskId) -> Result<(), StoreError> {
        self.keyring_answers.push((id.clone(), ask));
        Ok(())
    }

    /// An event of action `id`: the display takes what it shows (the engine
    /// keeps none of it), then the engine moves the action.
    pub fn on_event(&mut self, id: &ActionId, event: Event<Ended>) -> Vec<Effect> {
        if let Some(tracked) = self.tracked.get_mut(id) {
            match &event {
                Event::Progress(progress) => tracked.display.fold(progress),
                Event::Done(result) => tracked.display.end(result),
            }
        }
        let effects = self.engine.on_event(id, event);
        self.forget_pruned();
        effects
    }

    /// Cancel was pressed for `id`. A cancel answered "too late" keeps the
    /// button off, with why.
    pub fn cancel(&mut self, id: &ActionId) -> CancelVerdict {
        let verdict = self.engine.cancel(id);
        if verdict == CancelVerdict::TooLate {
            if let Some(tracked) = self.tracked.get_mut(id) {
                tracked.display.too_late = true;
            }
        }
        self.forget_pruned();
        verdict
    }

    /// The person asked to close the window: the engine says whether it
    /// closes now, asks first, or waits for the actions it told to stop
    /// ([`Effect::CloseWindow`] says when). Queued actions that were taken
    /// out are forgotten with the others.
    pub fn close_requested(&mut self) -> CloseVerdict {
        let verdict = self.engine.close_requested();
        self.forget_pruned();
        verdict
    }

    /// What the question to close says now: the step past its point of no
    /// return, and what it is for.
    pub fn close_question(&self) -> Option<CloseQuestion> {
        self.engine.close_question()
    }

    /// The question's « Fermer »: what can stop is told to, what is past its
    /// point of no return is left alone and not waited for. The verdict says
    /// whether the window closes now or when the stopping ones have ended.
    pub fn close_now(&mut self) -> CloseVerdict {
        let verdict = self.engine.close_now();
        self.forget_pruned();
        verdict
    }

    /// The end of `id` was dismissed: its app's buttons are the catalog's
    /// again. An action that is not over stays shown.
    pub fn dismiss(&mut self, id: &ActionId) {
        let ended = self
            .engine
            .view()
            .action(id)
            .is_some_and(|action| action.state().is_final());
        if ended {
            self.items.retain(|_, shown| shown != id);
            if self.system.as_ref() == Some(id) {
                self.system = None;
            }
        }
    }

    /// The last action of `item`, while it is shown.
    pub fn of_item(&self, item: &ItemId) -> Option<Shown<'_>> {
        self.get(self.items.get(item)?)
    }

    /// The last system update, while it is shown.
    pub fn of_system(&self) -> Option<Shown<'_>> {
        self.get(self.system.as_ref()?)
    }

    /// The last action updating the person's Flatpak apps together.
    #[cfg(feature = "net")]
    pub fn of_flatpak_updates(&self) -> Option<Shown<'_>> {
        self.get(self.flatpak_updates.as_ref()?)
    }

    pub fn get(&self, id: &ActionId) -> Option<Shown<'_>> {
        let action = self.engine.view().action(id)?;
        Self::shown(action, self.tracked.get(id)?)
    }

    /// `action` with what the window tracks of it.
    fn shown<'a>(action: &'a Action, tracked: &'a Tracked) -> Option<Shown<'a>> {
        Some(Shown {
            action,
            display: &tracked.display,
            #[cfg(feature = "net")]
            origin: match &tracked.about {
                About::Plan(subject) => Some(&subject.origin),
                About::Aur(_) => None,
            },
        })
    }

    /// What action `id` was about, for a new review of it (Retry, the new
    /// plan). `None` for an AUR action: no review planned it.
    pub fn subject(&self, id: &ActionId) -> Option<&Subject> {
        match &self.tracked.get(id)?.about {
            About::Plan(subject) => Some(subject),
            About::Aur(_) => None,
        }
    }

    /// The app AUR action `id` builds, for its review again (Retry).
    pub fn aur_item(&self, id: &ActionId) -> Option<&ItemId> {
        match &self.tracked.get(id)?.about {
            About::Aur(item) => Some(item),
            About::Plan(_) => None,
        }
    }

    /// Whether an action is not over: its bar moves.
    pub fn any_live(&self) -> bool {
        self.engine
            .view()
            .actions()
            .any(|action| !action.state().is_final())
    }

    /// What the actions of the session add up to: the indicator's.
    pub fn summary(&self) -> activity::Summary {
        activity::Summary::tally(self.session(), &self.seen)
    }

    /// The end of `id` was seen (on its own panel, or on the Activity
    /// screen): the indicator stops telling about it. An action that is
    /// not over cannot be seen.
    pub fn see(&mut self, id: &ActionId) {
        let over = self
            .engine
            .view()
            .action(id)
            .is_some_and(|action| action.state().is_final());
        if over {
            self.seen.insert(id.clone());
        }
    }

    /// Every end that is there was seen: the Activity screen is open.
    pub fn see_finished(&mut self) {
        let ended: Vec<ActionId> = self
            .engine
            .view()
            .actions()
            .filter(|action| action.state().is_final())
            .map(|action| action.id().clone())
            .collect();
        self.seen.extend(ended);
    }

    /// The session's actions in the order of the clicks.
    pub fn session(&self) -> impl Iterator<Item = Shown<'_>> {
        let tracked = &self.tracked;
        self.engine
            .view()
            .actions()
            .filter_map(move |action| Self::shown(action, tracked.get(action.id())?))
    }

    /// What `id` is shown under: its app, or the system. For an AUR action
    /// too.
    pub fn origin_of(&self, id: &ActionId) -> Option<Origin> {
        Some(match &self.tracked.get(id)?.about {
            About::Plan(subject) => subject.origin.clone(),
            About::Aur(item) => Origin::Item(item.clone()),
        })
    }

    #[cfg(test)]
    pub fn view(&self) -> crate::planner::engine::EngineView<'_> {
        self.engine.view()
    }

    /// Lets go of the actions the engine no longer keeps.
    fn forget_pruned(&mut self) {
        let view = self.engine.view();
        self.tracked.retain(|id, _| view.action(id).is_some());
        let tracked = &self.tracked;
        self.items.retain(|_, id| tracked.contains_key(id));
        let view = self.engine.view();
        self.seen.retain(|id| view.action(id).is_some());
        if self
            .system
            .as_ref()
            .is_some_and(|id| !tracked.contains_key(id))
        {
            self.system = None;
        }
    }
}

#[cfg(test)]
impl Default for ActionsState {
    /// A session whose journal keeps nothing (the refusing state seam).
    fn default() -> Self {
        Self::new(Journal::new(crate::state_dir::StateDir::Refuse))
    }
}

#[cfg(test)]
pub(crate) mod tests;
