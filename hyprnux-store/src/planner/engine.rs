//! The transaction engine: one mutation at a time per lane.
//!
//! The [`Engine`] is a state machine with no thread of its own and no file
//! access. The app calls it from `update` with what happened (a click, an
//! event of a running action, a request to close) and runs the [`Effect`]s
//! it returns. Every action is an [`Action`] whose state moves only through
//! [`ActionState::next`](super::action::ActionState::next): the engine maps
//! what it hears to an [`Input`] and applies it, and an input the table
//! refuses is a bug in whoever sent it, counted and caught by a debug
//! assertion, never a transition of the engine's own.
//!
//! # Lanes
//!
//! An action waits in its [`Lane`]: one action works at a time in a lane,
//! and the others stay [`Queued`](ActionState::Queued) in the order of the
//! clicks. When an action ends, whatever way (done, failed, cancelled, or a
//! worker that vanished), it becomes final and then the lane's next action
//! starts. A failure never holds the queue.
//!
//! # One action's thread
//!
//! A started action runs on a [`job`] thread that holds its backend's `Arc`.
//! It confirms the reviewed plan; if the databases changed while it waited
//! (the action before it, usually) it plans again from the [`Intent`], and
//! the plan goes on only if it is the same plan
//! ([`Transaction::same_plan`]), else the action ends with
//! [`Failure::PlanChanged`] and the new plan, for the person to review.
//! Then [`execute`] runs the steps through the action's runner. A runner that
//! finds, once running, that what the plan names changed (the helper's plan
//! differs, a Flatpak app is no longer the one reviewed) ends the same way as
//! long as nothing was applied ([`Marks::unapplied`](super::action::Marks::unapplied));
//! after an applied step it is a plain failure.
//!
//! # Cancel and close
//!
//! Cancel is a request: a queued action is removed, a running one is told to
//! stop, and one past its point of no return is refused and left to finish;
//! nothing is ever sent to a runner past it. Closing the window follows the
//! same rule: with nothing critical running the actions are cancelled and
//! the window closes when they have ended, and with a critical action the
//! person is asked, and nothing is cancelled. What the question says is the
//! engine's too ([`Engine::close_question`]): a step past its point of no
//! return goes on by itself when the window closes (the helper sees its
//! pipe close and finishes or stops the transaction on its own), so
//! [`Engine::close_now`] sends nothing to it and does not wait for it, while
//! what can still stop is stopped as for a plain request. A question nobody
//! answered is withdrawn when the critical step ends ([`Effect::DropQuestion`]): the
//! engine says so, and the app only shows it.
//!
//! # The journal
//!
//! Each started action is kept in the [`Journal`]: its thread records the
//! plan when it leaves the queue, the helper's id, the crossing of a point
//! of no return and the end, never the app's thread. On the root lane the
//! crossing is on disk before the runner may go past it; when it cannot be
//! written the step stops before it ([`StoreError::NotRecorded`]).
//!
//! Nothing here waits on a clock: the thread blocks in its runner, the
//! runner in `poll`, and the app is woken by the job's channel.

use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures_channel::mpsc::UnboundedReceiver;
use futures_lite::stream::Stream;
use rustix::io::Errno;
use rustix::rand::{getrandom, GetRandomFlags};

use super::action::{Action, ActionState, Input, Intent, Lane, Refused, StoreErrorKind, Work};
use super::aur_runner::answers::Answers;
use super::aur_runner::{AskId, AurAnswer, AurJob, AurRunner};
use super::job::{self, Cancel, Event, JobContext, Recorder};
use super::journal::Journal;
use super::local_runner::{LocalJob, LocalRunner};
use super::{
    confirm, execute, ConfirmedTransaction, PasswordStep, Progress, StepEnd, StepRunner, StoreError,
};
use crate::backend::traits::Backend;
use crate::backend::transaction::Transaction;
use crate::backend::types::{BackendError, CancelToken};
use crate::hex::hex;
use crate::ident::{ActionId, ACTION_ID_LEN};

/// How many finished actions the session keeps in view; the oldest go first.
pub const FINISHED_KEPT: usize = 50;

/// What an action's thread returns when it ran to its end.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ended {
    /// It finished with something to report (a hook that failed).
    pub problems: bool,
    /// What each step left to report, in order.
    pub steps: Vec<StepEnd>,
}

/// An action's events as the app follows them: a `Stream` that always ends
/// with one [`Event::Done`]. A thread that panicked sends none, so the
/// stream makes it up as [`StoreError::JobLost`] when its channel closes.
#[derive(Debug)]
pub struct Events {
    receiver: UnboundedReceiver<Event<Ended>>,
    finished: bool,
}

impl Stream for Events {
    type Item = Event<Ended>;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.finished {
            return Poll::Ready(None);
        }
        match Pin::new(&mut this.receiver).poll_next(context) {
            Poll::Ready(Some(event)) => {
                this.finished = matches!(event, Event::Done(_));
                Poll::Ready(Some(event))
            }
            Poll::Ready(None) => {
                this.finished = true;
                Poll::Ready(Some(Event::Done(Err(StoreError::JobLost))))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

/// An action that started: the app follows `events` and hands each to
/// [`Engine::on_event`] with `id`.
#[derive(Debug)]
pub struct Started {
    pub id: ActionId,
    pub events: Events,
}

/// What the app does after calling the engine.
#[derive(Debug)]
pub enum Effect {
    /// Follow this action's events.
    Start(Started),
    /// The window was being closed, and an action went past its point of no
    /// return meanwhile: closing now is no longer a choice, so ask.
    AskToClose,
    /// No step is past its point of no return any more: a question asked
    /// before closing is no longer true. The app withdraws the one still on
    /// screen (none if the person answered « Rester ouvert » meanwhile); the
    /// window stays open, and a later request closes it at once.
    DropQuestion,
    /// Everything has ended and the person asked to close: close the window.
    CloseWindow,
}

/// What came of a request to cancel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelVerdict {
    /// It had not started: it was taken out of its lane.
    Removed,
    /// The action was told to stop (or already was); it ends `Cancelled`.
    Requested,
    /// Too late for now: the action is past a point of no return (the
    /// cancel is kept, and applies if the step releases it, else the action
    /// finishes `Done`; [`Marks::cancel_refused`](super::action::Marks)
    /// says so), or it is already over. Nothing was sent to the runner.
    TooLate,
}

/// What the window does when the person asks to close it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseVerdict {
    /// Nothing holds it: close.
    CloseNow,
    /// An action is past its point of no return: ask first, cancel nothing.
    Dialog,
    /// The actions were told to stop: stay open ("Stopping…") and close
    /// when they have ended. [`Effect::CloseWindow`] says when.
    Stopping,
}

/// What the engine does when the actions have ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum ClosePlan {
    #[default]
    None,
    /// The person was asked. The actions go on and the queue takes new
    /// ones, as with `None`; the plan only remembers the question so that
    /// its end is told ([`Effect::DropQuestion`]).
    Asking,
    /// The person asked to close and the actions were cancelled.
    Stopping,
    /// The person answered the question with "close": what can stop was told
    /// to, the window closes when it has ended, and a step past its point
    /// of no return is neither waited for nor touched.
    Leaving,
}

/// What the question asked before closing says is going on: the step past
/// its point of no return, and what it is for when the engine can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseQuestion {
    /// The keyring's install, which the update goes on after. The helper
    /// finishes it, then stops the update.
    Keyring,
    /// The commit, which goes on by itself without the window. `Some` when
    /// every step that commits is the same kind of work.
    Commit(Option<Work>),
}

/// What an action's thread needs when it starts, held until then.
enum Kit {
    /// A reviewed plan, run by its backend's runner; `answers` answers a
    /// root run's keyring offer.
    Plan {
        reviewed: Transaction,
        backend: Arc<dyn Backend>,
        runner: Arc<dyn StepRunner>,
        answers: Arc<Answers>,
    },
    /// An AUR build and its install.
    Aur {
        job: AurJob,
        runner: Arc<AurRunner>,
        answers: Arc<Answers>,
    },
    /// An AUR build under the person's own account, and its install.
    Local {
        job: LocalJob,
        runner: Arc<LocalRunner>,
        answers: Arc<Answers>,
    },
}

struct Slot {
    action: Action,
    kit: Option<Kit>,
    /// The action's answers: an AUR action's, which [`Engine::answer_aur`]
    /// gives, or a plan's keyring offer's ([`Engine::answer_keyring`]).
    // A release test build has no caller: the window's tests record their
    // answers, and the engine's e2e tests are debug-only.
    #[cfg_attr(all(test, not(debug_assertions)), allow(dead_code))]
    answers: Option<Arc<Answers>>,
    /// The request to stop its thread, from the moment it started until it
    /// ended.
    cancel: Option<Cancel>,
    /// The step past its point of no return, if it is, is the keyring's
    /// install ([`Progress::KeyringInstall`]); the report that releases it
    /// clears this.
    keyring_install: bool,
}

/// The engine. See the [module](self) documentation.
pub struct Engine {
    /// Every action of the session, in the order of the clicks. A lane's
    /// queue is its `Queued` actions in this order.
    slots: VecDeque<Slot>,
    close: ClosePlan,
    /// Inputs the table refused: each is a bug in a runner or in the engine.
    refused: usize,
    journal: Journal,
}

impl Engine {
    /// An engine whose actions are kept in `journal` (an inactive one keeps
    /// nothing).
    pub fn new(journal: Journal) -> Self {
        Self {
            slots: VecDeque::new(),
            close: ClosePlan::default(),
            refused: 0,
            journal,
        }
    }

    /// Queues the action for a click, with the plan the person reviewed,
    /// the backend that planned it and the runner that runs its steps. It
    /// starts at once if its lane is free ([`Effect::Start`]), else it
    /// waits its turn. Refused while the window is closing.
    pub fn enqueue(
        &mut self,
        intent: Intent,
        reviewed: Transaction,
        backend: Arc<dyn Backend>,
        runner: Arc<dyn StepRunner>,
    ) -> Result<(ActionId, Vec<Effect>), StoreError> {
        if matches!(self.close, ClosePlan::Stopping | ClosePlan::Leaving) {
            return Err(StoreError::Refused("the store is closing".into()));
        }
        let answers = Arc::new(Answers::new()?);
        let id = new_action_id()?;
        let action = Action::new(id.clone(), intent, reviewed.clone());
        let kit = Kit::Plan {
            reviewed,
            backend,
            runner,
            answers: Arc::clone(&answers),
        };
        Ok((id, self.queue(action, kit, Some(answers))))
    }

    /// Queues `action`, its thread's `kit` held until it starts, and
    /// starts it if its lane is free.
    fn queue(&mut self, action: Action, kit: Kit, answers: Option<Arc<Answers>>) -> Vec<Effect> {
        let lane = action.lane();
        self.slots.push_back(Slot {
            action,
            kit: Some(kit),
            answers,
            cancel: None,
            keyring_install: false,
        });
        let mut effects = Vec::new();
        self.advance(lane, &mut effects);
        effects
    }

    /// Queues an AUR build and its install for a click, on the root lane,
    /// to run through `runner`; `intent` is the install of the job's
    /// packages. Its events come as an action's ([`Effect::Start`]); its
    /// questions are [`AurProgress`](super::aur_runner::AurProgress)
    /// reports, answered through [`Self::answer_aur`].
    pub fn enqueue_aur(
        &mut self,
        intent: Intent,
        job: AurJob,
        runner: Arc<AurRunner>,
    ) -> Result<(ActionId, Vec<Effect>), StoreError> {
        if matches!(self.close, ClosePlan::Stopping | ClosePlan::Leaving) {
            return Err(StoreError::Refused("the store is closing".into()));
        }
        let answers = Arc::new(Answers::new()?);
        let id = new_action_id()?;
        let action = Action::aur(id.clone(), intent);
        let kit = Kit::Aur {
            job,
            runner,
            answers: Arc::clone(&answers),
        };
        Ok((id, self.queue(action, kit, Some(answers))))
    }

    /// Queues an AUR build under the person's own account and its install,
    /// as [`Self::enqueue_aur`] queues the sandboxed one: the same lane,
    /// events and answers.
    pub fn enqueue_local(
        &mut self,
        intent: Intent,
        job: LocalJob,
        runner: Arc<LocalRunner>,
    ) -> Result<(ActionId, Vec<Effect>), StoreError> {
        if matches!(self.close, ClosePlan::Stopping | ClosePlan::Leaving) {
            return Err(StoreError::Refused("the store is closing".into()));
        }
        let answers = Arc::new(Answers::new()?);
        let id = new_action_id()?;
        let action = Action::aur(id.clone(), intent);
        let kit = Kit::Local {
            job,
            runner,
            answers: Arc::clone(&answers),
        };
        Ok((id, self.queue(action, kit, Some(answers))))
    }

    /// Answers the question action `id`'s runner waits on. Refused when it
    /// waits on no question, or on another.
    // As `Slot::answers`: no caller in a release test build.
    #[cfg_attr(all(test, not(debug_assertions)), allow(dead_code))]
    pub fn answer_aur(&mut self, id: &ActionId, answer: AurAnswer) -> Result<(), StoreError> {
        let slot = self.index_of(id).map(|index| &self.slots[index]);
        match slot {
            Some(slot) if !slot.action.state().is_final() => match &slot.answers {
                Some(answers) if slot.action.reviewed().is_none() => answers.give(answer),
                _ => Err(StoreError::Refused("not an AUR action".into())),
            },
            _ => Err(StoreError::Refused("no such action at work".into())),
        }
    }

    /// The person's « Update keys » for the keyring offer `ask` that action
    /// `id`'s root run waits on: the one way its runner writes
    /// `keyring_consent`. Refused when it waits on no such question (an
    /// answer already given, a question closed, an AUR action).
    pub fn answer_keyring(&mut self, id: &ActionId, ask: AskId) -> Result<(), StoreError> {
        let slot = self.index_of(id).map(|index| &self.slots[index]);
        match slot {
            Some(slot) if !slot.action.state().is_final() => match &slot.answers {
                Some(answers) if slot.action.reviewed().is_some() => {
                    answers.give(AurAnswer::Confirm(ask))
                }
                _ => Err(StoreError::Refused("not a reviewed plan".into())),
            },
            _ => Err(StoreError::Refused("no such action at work".into())),
        }
    }

    /// Cancel was asked for `id`.
    pub fn cancel(&mut self, id: &ActionId) -> CancelVerdict {
        let verdict = match self.index_of(id) {
            Some(index) => self.request_cancel(index),
            None => CancelVerdict::TooLate,
        };
        // A queued action that was taken out is one more finished.
        self.prune();
        verdict
    }

    /// An event of a started action arrived. Returns what the app does
    /// next: the next action of the lane to follow, and whether the window
    /// closes.
    pub fn on_event(&mut self, id: &ActionId, event: Event<Ended>) -> Vec<Effect> {
        let mut effects = Vec::new();
        let Some(index) = self.index_of(id) else {
            return effects;
        };
        let lane = self.slots[index].action.lane();
        if self.slots[index].action.state().is_final() {
            // Nothing follows a final state, so nothing may be reported
            // after it.
            self.refuse("an event after the action ended");
            return effects;
        }
        match event {
            Event::Progress(progress) => self.on_progress(index, progress),
            Event::Done(result) => self.on_done(index, result),
        }
        self.settle(lane, &mut effects);
        effects
    }

    /// The journal the actions are kept in: what Advanced reads of its
    /// failed writes, and where the Activity screen reads past actions.
    pub fn journal(&self) -> &Journal {
        &self.journal
    }

    /// The person asked to close the window.
    pub fn close_requested(&mut self) -> CloseVerdict {
        if self.close == ClosePlan::Leaving {
            // The person already answered "close": a second request does
            // not wait for the stopping ones either.
            self.close = ClosePlan::None;
            return CloseVerdict::CloseNow;
        }
        if self.holds_critical() {
            self.close = ClosePlan::Asking;
            return CloseVerdict::Dialog;
        }
        if !self.live() || self.close == ClosePlan::Stopping {
            // Nothing to wait for, or this is the second request while the
            // first one's actions are stopping, and nothing critical came
            // up meanwhile.
            return CloseVerdict::CloseNow;
        }
        self.stop_what_can_be_stopped();
        if !self.live() {
            return CloseVerdict::CloseNow;
        }
        self.close = ClosePlan::Stopping;
        CloseVerdict::Stopping
    }

    /// What the question says now, while a step is past its point of no
    /// return; `None` when none is. It follows the step: the keyring's
    /// install, then the commit.
    pub fn close_question(&self) -> Option<CloseQuestion> {
        let mut critical = self
            .slots
            .iter()
            .filter(|slot| matches!(slot.action.state(), ActionState::Running { critical: true }));
        let first = critical.next()?;
        let committing: Vec<&Slot> = std::iter::once(first)
            .chain(critical)
            .filter(|slot| !slot.keyring_install)
            .collect();
        let Some((head, rest)) = committing.split_first() else {
            return Some(CloseQuestion::Keyring);
        };
        let work = head.action.intent().work();
        let same = rest.iter().all(|slot| slot.action.intent().work() == work);
        Some(CloseQuestion::Commit(same.then_some(work)))
    }

    /// The person answered the question with "close". What is past its
    /// point of no return is left alone: nothing is sent to it, and it is not
    /// waited for. What can stop is stopped the way a plain request stops it,
    /// and the queue is dropped. The verdict is [`CloseVerdict::CloseNow`]
    /// when nothing is stopping, else [`CloseVerdict::Stopping`], and
    /// [`Effect::CloseWindow`] comes when the stopping ones have ended.
    pub fn close_now(&mut self) -> CloseVerdict {
        self.stop_what_can_be_stopped();
        if !self.stoppable_live() {
            self.close = ClosePlan::None;
            return CloseVerdict::CloseNow;
        }
        self.close = ClosePlan::Leaving;
        CloseVerdict::Stopping
    }

    pub fn view(&self) -> EngineView<'_> {
        EngineView {
            slots: &self.slots,
            refused: self.refused,
        }
    }

    fn index_of(&self, id: &ActionId) -> Option<usize> {
        self.slots.iter().position(|slot| slot.action.id() == id)
    }

    /// Takes `input` through the action's table. A refusal is a bug in
    /// whoever sent it: it is counted, trips a debug assertion, and leaves
    /// the action as it was.
    fn apply(&mut self, index: usize, input: Input) -> bool {
        let slot = &mut self.slots[index];
        let state = slot.action.state().clone();
        match slot.action.apply(&input) {
            Ok(()) => true,
            Err(Refused) => {
                self.refuse(&format!("{input:?} from {state:?}"));
                false
            }
        }
    }

    fn refuse(&mut self, what: &str) {
        self.refused += 1;
        debug_assert!(false, "the engine was given what the table refuses: {what}");
    }

    /// Whether an action holds its lane: it started and has not ended.
    fn lane_busy(&self, lane: Lane) -> bool {
        self.slots.iter().any(|slot| {
            let state = slot.action.state();
            slot.action.lane() == lane && !state.is_final() && *state != ActionState::Queued
        })
    }

    /// Starts the lane's next queued action while the lane is free. An
    /// action whose thread cannot be set up ends at once, and the one after
    /// it gets its turn.
    fn advance(&mut self, lane: Lane, effects: &mut Vec<Effect>) {
        while !self.lane_busy(lane) {
            let next = self.slots.iter().position(|slot| {
                slot.action.lane() == lane && *slot.action.state() == ActionState::Queued
            });
            let Some(index) = next else { return };
            if let Some(started) = self.start(index) {
                effects.push(Effect::Start(started));
            }
        }
    }

    fn start(&mut self, index: usize) -> Option<Started> {
        self.apply(index, Input::Start);
        let slot = &mut self.slots[index];
        let kit = slot.kit.take().expect("a queued action holds its kit");
        let intent = slot.action.intent().clone();
        let id = slot.action.id().clone();
        // Nothing is written here: the entry writes on the action's thread.
        let entry = self.journal.entry(&id, slot.action.lane(), &intent);
        let recorder = entry.clone().map(|entry| entry as Arc<dyn Recorder>);
        let spawned = job::spawn_recorded(recorder, move |context| {
            let result = match kit {
                Kit::Plan {
                    reviewed,
                    backend,
                    runner,
                    answers,
                } => {
                    if let Some(entry) = &entry {
                        entry.started(&reviewed);
                    }
                    let context = context.with_answers(answers);
                    run_action(&intent, reviewed, &backend, runner.as_ref(), &context)
                }
                Kit::Aur {
                    job,
                    runner,
                    answers,
                } => {
                    if let Some(entry) = &entry {
                        entry.started_aur(job.packages(), job.network());
                    }
                    runner.run(&job, &answers, context)
                }
                Kit::Local {
                    job,
                    runner,
                    answers,
                } => {
                    if let Some(entry) = &entry {
                        entry.started_aur(job.packages(), false);
                    }
                    runner.run(&job, &answers, context)
                }
            };
            if let Some(entry) = &entry {
                entry.ended(&result, context.cancel_token().is_cancelled());
            }
            result
        });
        match spawned {
            Ok(handle) => {
                let (receiver, cancel) = handle.into_parts();
                self.slots[index].cancel = Some(cancel);
                Some(Started {
                    id,
                    events: Events {
                        receiver,
                        finished: false,
                    },
                })
            }
            Err(error) => {
                self.apply(index, Input::Failed(StoreErrorKind::from(&error)));
                None
            }
        }
    }

    fn on_progress(&mut self, index: usize, progress: Progress) {
        let input = match progress {
            Progress::Password(PasswordStep::Asked) => Input::PasswordAsked,
            Progress::Password(PasswordStep::Given) => Input::PasswordGiven,
            Progress::Cancellable(can) => {
                if can {
                    self.slots[index].keyring_install = false;
                }
                Input::Cancellable(can)
            }
            Progress::KeyringInstall => {
                self.slots[index].keyring_install = true;
                Input::KeyringInstall
            }
            // The steps before this one ended: what a later step applies is
            // no longer a download that changed nothing.
            Progress::Step { done, .. }
                if done > 0
                    && matches!(
                        self.slots[index].action.state(),
                        ActionState::Running { .. } | ActionState::Cancelling
                    ) =>
            {
                Input::StepEnded
            }
            // The rest is for display, but the first report of all says the
            // plan was confirmed and the runner is at work.
            _ if *self.slots[index].action.state() == ActionState::Planning => Input::Executing,
            _ => return,
        };
        self.apply(index, input);
        self.apply_deferred_cancel(index);
    }

    /// A Cancel refused during a critical step is kept: when the runner is
    /// out of the critical window (the step released its point of no
    /// return), it applies, and the thread is told to stop before the next
    /// step. Nothing is raised while the step is critical. Applied, it is no
    /// longer pending (the move to `Cancelling` clears the mark).
    fn apply_deferred_cancel(&mut self, index: usize) {
        let slot = &self.slots[index];
        let pending = slot.action.marks().cancel_pending
            && *slot.action.state() == (ActionState::Running { critical: false });
        if pending {
            self.request_cancel(index);
        }
    }

    fn on_done(&mut self, index: usize, result: Result<Ended, StoreError>) {
        let cancelling = *self.slots[index].action.state() == ActionState::Cancelling;
        let input = match result {
            Ok(Ended { problems, .. }) => Input::Done { problems },
            Err(StoreError::PasswordDismissed) => Input::PasswordDismissed,
            // A plan that changed while the person was cancelling: they
            // asked to stop before they could see it, so the cancel wins.
            Err(StoreError::PlanChanged(_)) if cancelling => {
                Input::Failed(StoreErrorKind::Cancelled)
            }
            // The plan to review again, as long as nothing was applied
            // (the helper's plan that differs, a Flatpak install that found
            // the app changed before it deployed). A step that returns it
            // after another one applied something is a failure like any
            // other: the table refuses the plan, and there is no new plan to
            // review over a system that moved.
            Err(StoreError::PlanChanged(plan)) => {
                let slot = &self.slots[index];
                let applied = matches!(slot.action.state(), ActionState::Running { .. })
                    && !slot.action.marks().unapplied();
                if applied {
                    Input::Failed(StoreErrorKind::PlanChanged)
                } else {
                    Input::PlanChanged(plan)
                }
            }
            Err(StoreError::JobLost) => Input::Lost,
            Err(error) => Input::Failed(StoreErrorKind::from(&error)),
        };
        // The worker is over whatever the table says. If it refuses the end
        // (a bug, already counted) the action is lost, so the lane is not
        // held by a worker that is gone.
        if !self.apply(index, input) {
            self.apply(index, Input::Lost);
        }
        let slot = &mut self.slots[index];
        if slot.action.state().is_final() {
            slot.cancel = None;
            slot.keyring_install = false;
        }
    }

    /// After something happened to an action of `lane`: the lane's next
    /// action starts if it is free, the oldest finished actions beyond the
    /// kept ones go, and a pending close moves on.
    fn settle(&mut self, lane: Lane, effects: &mut Vec<Effect>) {
        self.advance(lane, effects);
        self.prune();
        self.close_step(effects);
    }

    fn prune(&mut self) {
        while self
            .slots
            .iter()
            .filter(|slot| slot.action.state().is_final())
            .count()
            > FINISHED_KEPT
        {
            let oldest = self
                .slots
                .iter()
                .position(|slot| slot.action.state().is_final());
            if let Some(index) = oldest {
                self.slots.remove(index);
            }
        }
    }

    /// Whether any action has not ended.
    fn live(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| !slot.action.state().is_final())
    }

    /// Whether an action is past a point of no return now. A cancel
    /// refused earlier does not count: once the step released it, the
    /// action can stop again (and its kept cancel is under way).
    fn holds_critical(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| matches!(slot.action.state(), ActionState::Running { critical: true }))
    }

    /// Whether an action that can still stop has not ended.
    fn stoppable_live(&self) -> bool {
        self.slots.iter().any(|slot| {
            let state = slot.action.state();
            !state.is_final() && !matches!(state, ActionState::Running { critical: true })
        })
    }

    fn close_step(&mut self, effects: &mut Vec<Effect>) {
        match self.close {
            ClosePlan::None => {}
            ClosePlan::Leaving => {
                if !self.stoppable_live() {
                    self.close = ClosePlan::None;
                    effects.push(Effect::CloseWindow);
                }
            }
            ClosePlan::Asking => {
                if !self.holds_critical() {
                    // The step the question was about has ended: it asks
                    // for nothing any more. A later request is a new one.
                    self.close = ClosePlan::None;
                    effects.push(Effect::DropQuestion);
                }
            }
            ClosePlan::Stopping if self.holds_critical() => {
                // An action crossed its point of no return while the
                // actions were stopping: closing is no longer a given.
                self.close = ClosePlan::Asking;
                effects.push(Effect::AskToClose);
            }
            ClosePlan::Stopping => {
                if !self.live() {
                    self.close = ClosePlan::None;
                    effects.push(Effect::CloseWindow);
                }
            }
        }
    }

    /// Cancels everything that is not past a point of no return: the queue
    /// is emptied and the actions at work are told to stop.
    fn stop_what_can_be_stopped(&mut self) {
        for index in 0..self.slots.len() {
            let critical = matches!(
                self.slots[index].action.state(),
                ActionState::Running { critical: true }
            );
            if !critical {
                self.request_cancel(index);
            }
        }
    }

    fn request_cancel(&mut self, index: usize) -> CancelVerdict {
        match self.slots[index].action.state().clone() {
            ActionState::Queued => {
                self.apply(index, Input::Cancel);
                CancelVerdict::Removed
            }
            ActionState::Cancelling => CancelVerdict::Requested,
            ActionState::Planning
            | ActionState::WaitingForPassword
            | ActionState::Running { critical: false } => {
                // The state first: what the thread reports after the
                // request is read against it.
                self.apply(index, Input::Cancel);
                if let Some(cancel) = &self.slots[index].cancel {
                    cancel.cancel();
                }
                CancelVerdict::Requested
            }
            ActionState::Running { critical: true } => {
                // Past the point of no return: the mark says it was too late
                // for now, and the cancel is kept for when the step releases
                // ([`Self::apply_deferred_cancel`]). Nothing reaches the
                // runner during the critical window.
                self.apply(index, Input::Cancel);
                CancelVerdict::TooLate
            }
            ActionState::Done { .. } | ActionState::Failed(_) | ActionState::Cancelled { .. } => {
                CancelVerdict::TooLate
            }
        }
    }
}

/// What the app reads of the engine, for the Activity screen, the indicator
/// and the tests. Each action's [`Marks`](super::action::Marks) say whether
/// a cancel was refused for being too late.
#[derive(Clone, Copy)]
pub struct EngineView<'a> {
    slots: &'a VecDeque<Slot>,
    refused: usize,
}

impl<'a> EngineView<'a> {
    /// The session's actions, in the order of the clicks.
    pub fn actions(&self) -> impl Iterator<Item = &'a Action> + 'a {
        let slots = self.slots;
        slots.iter().map(|slot| &slot.action)
    }

    pub fn action(&self, id: &ActionId) -> Option<&'a Action> {
        self.actions().find(|action| action.id() == id)
    }

    /// How many inputs the transition table refused: always 0 unless a
    /// runner or the engine has a bug.
    pub fn refused(&self) -> usize {
        self.refused
    }
}

/// A new id, 16 bytes from `getrandom` in hex; there is no fallback.
pub(crate) fn new_action_id() -> Result<ActionId, StoreError> {
    let mut bytes = [0u8; ACTION_ID_LEN / 2];
    let mut filled = 0;
    while filled < bytes.len() {
        match getrandom(&mut bytes[filled..], GetRandomFlags::empty()) {
            Ok(0) => return Err(StoreError::Thread(io::ErrorKind::UnexpectedEof.into())),
            Ok(count) => filled += count,
            Err(Errno::INTR) => {}
            // The action cannot be set up: the error is the thread's kind.
            Err(errno) => return Err(StoreError::Thread(errno.into())),
        }
    }
    Ok(hex(&bytes)
        .parse()
        .expect("the hex of 16 bytes is an action id"))
}

/// What an action's thread does: confirm the reviewed plan (planning it
/// again if it went stale), then run it. A root helper that announced
/// another plan than the one confirmed ([`StoreError::HelperPlanDiffers`])
/// changed nothing: its plan becomes the plan to review
/// ([`StoreError::PlanChanged`]).
pub(crate) fn run_action(
    intent: &Intent,
    reviewed: Transaction,
    backend: &Arc<dyn Backend>,
    runner: &dyn StepRunner,
    context: &JobContext,
) -> Result<Ended, StoreError> {
    let confirmed = confirm_at_the_head(intent, reviewed, backend, context)?;
    let run = confirmed.transaction().clone();
    match execute(confirmed, runner, context) {
        Ok(steps) => Ok(Ended {
            problems: steps.iter().any(|step| step.problems.is_some()),
            steps,
        }),
        Err(StoreError::HelperPlanDiffers(outcome)) => {
            Err(adopted(intent, &run, *outcome, backend))
        }
        Err(error) => Err(error),
    }
}

/// The helper's plan as the plan to review, for an install, a removal or
/// an update; a plan the backend does not adopt is a plan out of date.
fn adopted(
    intent: &Intent,
    run: &Transaction,
    outcome: crate::helper::protocol::Outcome,
    backend: &Arc<dyn Backend>,
) -> StoreError {
    let plan = match intent {
        Intent::Install(_) => backend
            .require_installer()
            .map_err(StoreError::from)
            .and_then(|installer| Ok(installer.adopt_helper_plan(run, outcome)?)),
        Intent::Remove(..) => backend
            .require_remover()
            .map_err(StoreError::from)
            .and_then(|remover| Ok(remover.adopt_helper_plan(run, outcome)?)),
        Intent::Update(_) => backend
            .require_updater()
            .map_err(StoreError::from)
            .and_then(|updater| Ok(updater.adopt_helper_plan(run, outcome)?)),
    };
    match plan {
        Ok(plan) => StoreError::PlanChanged(Box::new(plan)),
        Err(_) => StoreError::StalePlan,
    }
}

/// Confirms `reviewed`. If the databases changed since (an action before it
/// in the lane did, as a rule) the plan is made again, and runs only if it
/// is the same plan; else [`StoreError::PlanChanged`] carries the new one.
fn confirm_at_the_head(
    intent: &Intent,
    reviewed: Transaction,
    backend: &Arc<dyn Backend>,
    context: &JobContext,
) -> Result<ConfirmedTransaction, StoreError> {
    match confirm(reviewed.clone(), backend.as_ref()) {
        Err(StoreError::StalePlan) => {}
        other => return other,
    }
    let fresh =
        plan_again(intent, backend, context.cancel_token()).map_err(|error| match error {
            // The request to stop is a cancel, whichever layer saw it.
            StoreError::Backend(BackendError::Cancelled) => StoreError::Cancelled,
            other => other,
        })?;
    if !reviewed.same_plan(&fresh) {
        return Err(StoreError::PlanChanged(Box::new(fresh)));
    }
    confirm(fresh, backend.as_ref())
}

/// The plan `intent` asks for, made now: what the engine plans again at the
/// head of the queue, and what a review shows.
pub(crate) fn plan_again(
    intent: &Intent,
    backend: &Arc<dyn Backend>,
    cancel: &CancelToken,
) -> Result<Transaction, StoreError> {
    Ok(match intent {
        Intent::Install(targets) => backend.require_installer()?.plan_install(targets, cancel)?,
        Intent::Remove(targets, mode) => backend
            .require_remover()?
            .plan_remove(targets, *mode, cancel)?,
        Intent::Update(scope) => backend.require_updater()?.plan_update(scope, cancel)?,
    })
}

#[cfg(test)]
mod tests;
