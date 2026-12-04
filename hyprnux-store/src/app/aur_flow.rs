//! The window's side of the AUR flow (`ui::review::aur_confirm`): the
//! page's variant picker, what each message of its sheet does to the app,
//! the prepare's task, the action queued once the review is ticked, and the
//! answers to its questions.

use std::sync::Arc;

use iced::Task;

use super::{Message, SourcesState, StoreApp};
use crate::actions::{AurShown, LocalRun};
use crate::backend::types::CancelToken;
use crate::catalog::community::VariantKind;
use crate::catalog::snapshot::ItemId;
use crate::ident::{ActionId, AurBase, PackageName};
use crate::planner::action::{Intent, Lane};
use crate::planner::aur_runner::{AurAnswer, AurProgress};
use crate::planner::engine::Ended;
use crate::planner::job::Event;
use crate::planner::local_runner::{LocalJob, LocalPhase, LocalProgress, LocalRunner};
use crate::planner::{Progress, StoreError};
use crate::runners::{ConfirmBlocked, Runners};
use crate::ui::page::{AurInstall, Catalog};
use crate::ui::review::aur::{AurMsg, AurReviewState, Go, Outcome};
use crate::ui::review::aur_confirm::facts::own_download_pinned;
use crate::ui::review::aur_confirm::prepare::{self, PrepareFailure, PrepareInputs};
use crate::ui::review::aur_confirm::state::{
    Ask, AurFlow, AurPick, Reviewing, Running, Stage, StartRefusal, VariantChoice,
};
use crate::ui::review::aur_confirm::AurFlowMsg;
use crate::ui::switch::Removal;
use crate::ui::variant_picker::{PickerMsg, VariantPicker};

fn aur(message: AurFlowMsg) -> Message {
    Message::Aur(message)
}

impl StoreApp {
    /// What the AUR flow's sheet and its prepare ask for.
    pub(super) fn aur(&mut self, message: AurFlowMsg) -> Task<Message> {
        match message {
            AurFlowMsg::Picker(item, msg) => self.aur_picker(item, msg),
            AurFlowMsg::Variant(kind) => self.aur_variant(kind),
            AurFlowMsg::Prepared(epoch, result) => {
                self.aur_prepared(epoch, result);
                Task::none()
            }
            AurFlowMsg::Review(msg) => self.aur_review(msg),
            AurFlowMsg::Proceed => self.aur_proceed(),
            AurFlowMsg::ToggleDetails => {
                if let Some(running) = self.aur_flow.as_mut().and_then(AurFlow::running_mut) {
                    running.details_open = !running.details_open;
                }
                Task::none()
            }
            AurFlowMsg::Answer(id, answer) => {
                self.aur_answer(&id, answer);
                Task::none()
            }
            AurFlowMsg::Retry => match &self.aur_flow {
                // The warning was read before: it is not shown again.
                Some(flow) if matches!(flow.stage, Stage::Failed(_)) => {
                    let (item, variant) = (flow.item.clone(), flow.variant.clone());
                    self.aur_prepare(item, variant.kind, variant.explicit, None, false)
                }
                _ => Task::none(),
            },
            AurFlowMsg::Close => {
                self.aur_close();
                Task::none()
            }
            AurFlowMsg::Closed => {
                // Gone once slid out, unless its action runs: its
                // questions open the sheet again.
                if self
                    .aur_flow
                    .as_ref()
                    .is_some_and(|flow| !flow.open && !self.aur_runs(flow))
                {
                    self.aur_flow = None;
                }
                Task::none()
            }
        }
    }

    /// Whether `flow`'s action is not over.
    pub(super) fn aur_runs(&self, flow: &AurFlow) -> bool {
        flow.action()
            .and_then(|id| self.actions.get(id))
            .is_some_and(|shown| !shown.action.state().is_final())
    }

    /// Whether the AUR flow's sheet is shown: it takes the keyboard.
    pub(super) fn aur_sheet_open(&self) -> bool {
        self.aur_flow.as_ref().is_some_and(|flow| flow.open)
    }

    /// Whether the review is being prepared: its bar moves.
    pub(super) fn aur_preparing(&self) -> bool {
        self.aur_flow
            .as_ref()
            .is_some_and(|flow| matches!(flow.stage, Stage::Preparing { .. }))
    }

    /// Whether an AUR app's Install is drawn ([`Self::aur_install`]).
    pub(super) fn aur_installable(&self) -> bool {
        self.aur_install() == AurInstall::On
    }

    /// What an AUR app's page offers: Install while the AUR is on, its
    /// install entry point is installed, this build has the network to
    /// fetch the recipe, and pacman is there; with the AUR on but that
    /// entry point missing, nothing to press and a line that says so. The
    /// one gate of every AUR install: the page's button and variants, and
    /// the prepare of a review ([`Self::aur_prepare`]).
    pub(super) fn aur_install(&self) -> AurInstall {
        if !self.aur_enabled() {
            AurInstall::Off
        } else if !self.install_aur {
            AurInstall::Missing
        } else if cfg!(feature = "net") && self.planner.is_some() {
            AurInstall::On
        } else {
            AurInstall::Off
        }
    }

    /// The AUR setting in force.
    pub(super) fn aur_enabled(&self) -> bool {
        match &self.sources {
            SourcesState::Detected(update) => update.config.config.sources.aur.enabled,
            _ => false,
        }
    }

    /// Whether the warning is shown every time Install is pressed, before
    /// the recipe is downloaded (`sources.aur.confirmEachInstall`, on until
    /// the settings are read).
    pub(super) fn aur_confirm_each_install(&self) -> bool {
        match &self.sources {
            SourcesState::Detected(update) => update.config.config.sources.aur.confirm_each_install,
            _ => {
                crate::config::StoreConfig::default()
                    .sources
                    .aur
                    .confirm_each_install
            }
        }
    }

    /// The variant « Installer » prefers (`sources.aur.preferredVariant`).
    pub(super) fn aur_preferred(&self) -> VariantKind {
        match &self.sources {
            SourcesState::Detected(update) => update.config.config.sources.aur.preferred_variant,
            _ => {
                crate::config::StoreConfig::default()
                    .sources
                    .aur
                    .preferred_variant
            }
        }
    }

    /// A fresh picker for AUR app `item` (or the community version of a
    /// catalog app), with the preference preselected; `None` for an item
    /// that has none.
    fn aur_new_picker(&self, item: &ItemId) -> Option<VariantPicker> {
        let Catalog::Ready(snapshot) = self.catalog.view() else {
            return None;
        };
        let entry = snapshot.aur_entry(snapshot.item(item)?)?;
        Some(VariantPicker::new(entry, self.aur_preferred()))
    }

    /// Whether the picker's question is on screen: it takes the keyboard.
    pub(super) fn aur_picker_asking(&self) -> bool {
        self.aur_pick
            .as_ref()
            .is_some_and(|pick| pick.picker.is_asking())
    }

    /// Escape while the picker asks: its question closes.
    pub(super) fn aur_picker_escape(&mut self) -> Task<Message> {
        let Some(pick) = &self.aur_pick else {
            return Task::none();
        };
        match pick.picker.on_escape() {
            Some(msg) => {
                let item = pick.item.clone();
                self.aur_picker(item, msg)
            }
            None => Task::none(),
        }
    }

    /// A message of `item`'s picker: a segment chooses, Install (or the
    /// question's pick) takes the variant to its review.
    pub(super) fn aur_picker(&mut self, item: ItemId, msg: PickerMsg) -> Task<Message> {
        if self.aur_pick.as_ref().is_none_or(|pick| pick.item != item) {
            let Some(picker) = self.aur_new_picker(&item) else {
                return Task::none();
            };
            self.aur_pick = Some(AurPick {
                item: item.clone(),
                picker,
                explicit: false,
            });
        }
        let Some(pick) = &mut self.aur_pick else {
            return Task::none();
        };
        let taken = pick.picker.update(msg);
        if let PickerMsg::Choose(kind) | PickerMsg::Pick(kind) = msg {
            if pick.picker.chosen() == Some(kind) {
                pick.explicit = true;
            }
        }
        let explicit = pick.explicit;
        match taken {
            Some(kind) => self.aur_open(item, kind, explicit),
            None => Task::none(),
        }
    }

    /// Another variant, from the flow's sheet: the page's picker follows,
    /// and its review is prepared, once the running action (its question
    /// answered Cancel) ends.
    fn aur_variant(&mut self, kind: VariantKind) -> Task<Message> {
        let Some(flow) = &mut self.aur_flow else {
            return Task::none();
        };
        if !flow.variant.others.contains(&kind) {
            return Task::none();
        }
        let item = flow.item.clone();
        if let Some(pick) = self.aur_pick.as_mut().filter(|pick| pick.item == item) {
            pick.picker.update(PickerMsg::Choose(kind));
            pick.explicit = true;
        }
        match &flow.stage {
            Stage::Running(running) => {
                if let Some(ask) = &running.ask {
                    let (id, asked) = (running.action.clone(), ask.id());
                    flow.next = Some(kind);
                    self.aur_answer(&id, AurAnswer::Cancel(asked));
                }
                Task::none()
            }
            _ => self.aur_open(item, kind, true),
        }
    }

    /// Opens the sheet and starts preparing the review of variant `kind`
    /// of `item`. A flow whose action is not over stays: only its question
    /// comes back, for its own app. While the Updates screen's queue holds
    /// another app, nothing opens.
    pub(super) fn aur_open(
        &mut self,
        item: ItemId,
        kind: VariantKind,
        explicit: bool,
    ) -> Task<Message> {
        if self.queue_holds_other(&item) {
            return Task::none();
        }
        if let Some(flow) = &self.aur_flow {
            if self.aur_runs(flow) {
                let asks = flow.item == item
                    && matches!(&flow.stage, Stage::Running(running) if running.ask.is_some());
                if asks {
                    if let Some(flow) = &mut self.aur_flow {
                        flow.open = true;
                    }
                }
                return Task::none();
            }
        }
        if let Some(Stage::Preparing { cancel, .. }) = self.aur_flow.as_ref().map(|f| &f.stage) {
            cancel.cancel();
        }
        let warn = self.aur_confirm_each_install();
        self.aur_prepare(item, kind, explicit, None, warn)
    }

    /// Continue on the warning: the review of the variant is prepared.
    fn aur_proceed(&mut self) -> Task<Message> {
        match &self.aur_flow {
            Some(flow) if matches!(flow.stage, Stage::Warning) => {
                let (item, variant) = (flow.item.clone(), flow.variant.clone());
                self.aur_prepare(item, variant.kind, variant.explicit, None, false)
            }
            _ => Task::none(),
        }
    }

    /// Prepares the review of variant `kind` of `item`, carrying `changed`
    /// (a recipe that changed since it was read) to the review it makes.
    /// With `warn` the sheet first shows the warning, and nothing is
    /// downloaded until Continue.
    fn aur_prepare(
        &mut self,
        item: ItemId,
        kind: VariantKind,
        explicit: bool,
        changed: Option<crate::aur::recipe::RecipeChanged>,
        warn: bool,
    ) -> Task<Message> {
        if !self.aur_installable() {
            return Task::none();
        }
        let Catalog::Ready(snapshot) = self.catalog.view() else {
            return Task::none();
        };
        let Some(entry) = snapshot
            .item(&item)
            .and_then(|found| snapshot.aur_entry(found))
        else {
            return Task::none();
        };
        let Some(variant) = entry.variant(kind) else {
            return Task::none();
        };
        let base = AurBase::new(variant.facts.base.clone());
        let name = match &variant.offering.key {
            crate::catalog::PackageKey::Aur { name } => name.to_string(),
            _ => return Task::none(),
        };
        // A queue updates the variant installed: no other is offered.
        let others = if self.queue_holds(&item) {
            Vec::new()
        } else {
            entry
                .variants()
                .map(|variant| variant.kind)
                .filter(|other| *other != kind)
                .collect()
        };
        let choice = VariantChoice {
            kind,
            explicit,
            others,
        };
        let maintainer = variant.facts.maintainer.clone();
        // A queue's row installed outside the store: the check of the
        // moment its prepare runs.
        let hand = self.queue_hand(&item);
        // And what its review says above the sheet.
        let caution = self.queue_caution(&item);
        if warn {
            self.aur_flow = Some(AurFlow {
                item,
                name,
                maintainer,
                stage: Stage::Warning,
                open: true,
                changed,
                caution,
                variant: choice,
                next: None,
            });
            return Task::none();
        }
        let community = snapshot.community.clone();
        self.aur_epoch += 1;
        let epoch = self.aur_epoch;
        let cancel = CancelToken::new();
        let inputs = PrepareInputs {
            base,
            #[cfg(feature = "net")]
            aur: self.consent.aur_enabled(),
            community,
            pacman: self
                .planner
                .as_ref()
                .and_then(|planner| planner.pacman.clone()),
            cancel: cancel.clone(),
            hand,
        };
        if !self.actions.any_live() {
            // Nothing was sweeping: the bar starts now.
            self.actions_since = std::time::Instant::now();
        }
        self.aur_flow = Some(AurFlow {
            item,
            name,
            maintainer,
            stage: Stage::Preparing { epoch, cancel },
            open: true,
            changed,
            caution,
            variant: choice,
            next: None,
        });
        let answer = move |result| aur(AurFlowMsg::Prepared(epoch, result));
        match prepare::spawn(Arc::clone(&self.aur_preparer), inputs) {
            Ok(reply) => Task::perform(reply, move |reply| {
                answer(reply.unwrap_or_else(|_| {
                    Err(Arc::new(PrepareFailure::Stopped(StoreError::JobLost)))
                }))
            }),
            Err(error) => Task::done(answer(Err(Arc::new(PrepareFailure::Stopped(error))))),
        }
    }

    /// The prepare numbered `epoch` answered: the review opens, or the
    /// sheet says why not. An answer for a flow closed or prepared again
    /// since is dropped.
    fn aur_prepared(&mut self, epoch: u64, result: prepare::PrepareResult) {
        let Some(flow) = &mut self.aur_flow else {
            return;
        };
        if !matches!(flow.stage, Stage::Preparing { epoch: e, .. } if e == epoch) {
            return;
        }
        flow.stage = match result {
            Ok(prepared) => {
                let state = AurReviewState::new(prepared.0.review().clone(), self.level);
                let mut reviewing = Reviewing::new(prepared, state, &self.i18n);
                reviewing.changed = flow.changed.take();
                Stage::Reviewing(Box::new(reviewing))
            }
            Err(failure) => Stage::Failed(failure),
        };
    }

    /// A message of the review sheet. A build press in a build that may
    /// run nothing says so and leaves the review as it is.
    fn aur_review(&mut self, msg: AurMsg) -> Task<Message> {
        let blocked = self.runners.can_confirm().err();
        let i18n = &self.i18n;
        let Some(reviewing) = self.aur_flow.as_mut().and_then(AurFlow::reviewing_mut) else {
            return Task::none();
        };
        if let (AurMsg::Build, Some(blocked)) = (&msg, blocked) {
            if reviewing.state.can_build().is_ok() {
                reviewing.refused = Some(StartRefusal::Blocked(blocked));
            }
            return Task::none();
        }
        let outcome = reviewing.state.update(msg, i18n);
        reviewing.refresh(i18n);
        match outcome {
            None => Task::none(),
            Some(Outcome::Copy(code)) => iced::clipboard::write(code),
            Some(Outcome::Close) => {
                self.aur_close();
                Task::none()
            }
            Some(Outcome::Build(go)) => self.aur_build(&go),
        }
    }

    /// The review's build press: the reviewed files taken again, then the
    /// action queued. A file that changed prepares the review again. For a
    /// change of version under way, the action also removes the app's
    /// installed packages once all is built ([`Self::switch_replaces`]).
    fn aur_build(&mut self, go: &Go) -> Task<Message> {
        let Some(flow) = &self.aur_flow else {
            return Task::none();
        };
        let Stage::Reviewing(reviewing) = &flow.stage else {
            return Task::none();
        };
        let (item, variant) = (flow.item.clone(), flow.variant.clone());
        // `makepkg` runs with its fixed arguments: the architecture is
        // never ignored, and the build network is never on.
        if !go.ignore_arch.is_empty() {
            self.aur_refused(StartRefusal::NotForThisComputer);
            return Task::none();
        }
        let asked: Vec<PackageName> = flow.name.parse().ok().into_iter().collect();
        let input = match reviewing.prepared.0.local_input(&asked) {
            Ok(input) => input,
            Err(changed) => {
                return self.aur_prepare(item, variant.kind, variant.explicit, Some(changed), false)
            }
        };
        let shown = AurShown {
            bases: input
                .nodes()
                .iter()
                .map(|node| node.base.to_string())
                .collect(),
            network: false,
        };
        let (job, replacing) = match self.switch_replaces(&item) {
            None => (LocalJob::new(input), None),
            Some(Ok(replaces)) => (
                LocalJob::replacing(input, replaces),
                self.switch.as_ref().map(|switch| switch.name.clone()),
            ),
            Some(Err(error)) => {
                self.aur_refused(StartRefusal::Refused(error));
                return Task::none();
            }
        };
        let intent = Intent::Install(job.packages().to_vec());
        let run = match self.local_run(&intent) {
            Ok(run) => run,
            Err(blocked) => {
                self.aur_refused(StartRefusal::Blocked(blocked));
                return Task::none();
            }
        };
        let idle = !self.actions.any_live() && !self.aur_preparing();
        match self
            .actions
            .enqueue_local(item.clone(), shown, intent, job, run)
        {
            Ok((id, effects)) => {
                if idle {
                    self.actions_since = std::time::Instant::now();
                }
                self.switch_started(&item, &id);
                self.queue_started(&item, &id);
                let details_open = self.level.is_advanced();
                if let Some(flow) = &mut self.aur_flow {
                    flow.stage = Stage::Running(Box::new(Running {
                        action: id,
                        ask: None,
                        built: None,
                        prebuilt: variant.prebuilt(),
                        silent_binary: variant.silent_binary(),
                        others: variant.others.clone(),
                        details_open,
                        replacing,
                        facts: None,
                    }));
                    // The page shows the action; its questions open the
                    // sheet again.
                    flow.open = false;
                }
                self.run_effects(effects)
            }
            Err(error) => {
                self.aur_refused(StartRefusal::Refused(error));
                Task::none()
            }
        }
    }

    fn aur_refused(&mut self, refusal: StartRefusal) {
        if let Some(reviewing) = self.aur_flow.as_mut().and_then(AurFlow::reviewing_mut) {
            reviewing.refused = Some(refusal);
        }
    }

    /// What an AUR install runs through here, or why nothing does: only a
    /// real elevation builds (a simulation builds nothing). The build
    /// reads with pacman's own process runner, takes the repository items
    /// through the ordinary pacman runner, and installs each built file
    /// through the AUR runner's root helper.
    fn local_run(&self, intent: &Intent) -> Result<LocalRun, ConfirmBlocked> {
        self.runners.can_confirm()?;
        match &self.runners {
            Runners::Real(elevation) => {
                let planner = self.planner.as_ref().ok_or(ConfirmBlocked::NoRunner)?;
                let pacman = planner.pacman.as_ref().ok_or(ConfirmBlocked::NoRunner)?;
                let home = hyprnux_appearance::xdg::home_dir().ok_or(ConfirmBlocked::NoRunner)?;
                Ok(LocalRun::Real(Arc::new(LocalRunner::new(
                    Arc::clone(pacman.exec()),
                    Arc::clone(&planner.backend),
                    self.runners.runner_for(Lane::Root, Some(pacman), intent),
                    Arc::new(crate::planner::aur_runner::AurRunner::new(
                        elevation.clone(),
                    )),
                    crate::cache_dir::CacheDir::real(),
                    home,
                ))))
            }
            #[cfg(test)]
            Runners::Test(runner) => Ok(LocalRun::Test {
                planner: self.planner.clone().ok_or(ConfirmBlocked::NoRunner)?,
                runner: Arc::clone(runner),
            }),
            _ => Err(ConfirmBlocked::NoRunner),
        }
    }

    /// An event of action `id`, before the actions fold it: a question of
    /// the flow's action opens its sheet, what it built is kept, a change
    /// of version follows its removal, and its end closes the sheet.
    /// Returns the variant taken on the sheet while it ran, for
    /// [`Self::aur_after_event`] once the end is folded.
    pub(super) fn aur_event(
        &mut self,
        id: &ActionId,
        event: &Event<Ended>,
    ) -> Option<(ItemId, VariantKind)> {
        match event {
            Event::Progress(Progress::Local(LocalProgress::Phase(LocalPhase::Removing))) => {
                self.switch_removal(id, Removal::Started);
            }
            Event::Progress(Progress::Local(LocalProgress::Removed)) => {
                self.switch_removal(id, Removal::Done);
            }
            _ => {}
        }
        let flow = self.aur_flow.as_mut()?;
        let Stage::Running(running) = &mut flow.stage else {
            return None;
        };
        if &running.action != id {
            return None;
        }
        match event {
            Event::Progress(Progress::Aur(AurProgress::ConfirmBuild { ask, plan })) => {
                running.ask = Some(Ask::Build {
                    ask: *ask,
                    plan: plan.clone(),
                });
                flow.open = true;
            }
            Event::Progress(Progress::Aur(AurProgress::ConfirmInstall { ask, outcome })) => {
                running.ask = Some(Ask::Install {
                    ask: *ask,
                    outcome: outcome.clone(),
                });
                flow.open = true;
            }
            Event::Progress(Progress::Aur(AurProgress::Built(built))) => {
                running.built = Some(built.clone());
            }
            Event::Progress(Progress::Local(LocalProgress::ConfirmDeps { ask, deps })) => {
                running.ask = Some(Ask::Deps {
                    ask: *ask,
                    deps: deps.clone(),
                });
                flow.open = true;
            }
            Event::Progress(Progress::Local(LocalProgress::ConfirmPackage { ask, package })) => {
                running.ask = Some(Ask::Package {
                    ask: *ask,
                    package: package.clone(),
                });
                flow.open = true;
            }
            Event::Progress(Progress::Local(LocalProgress::ConfirmRemove { ask, remove })) => {
                running.ask = Some(Ask::Remove {
                    ask: *ask,
                    remove: remove.clone(),
                });
                flow.open = true;
            }
            Event::Done(_) => {
                running.ask = None;
                flow.open = false;
                return flow.next.take().map(|kind| (flow.item.clone(), kind));
            }
            Event::Progress(_) => {}
        }
        None
    }

    /// After the end of the flow's action is folded: the variant taken on
    /// its sheet meanwhile is prepared.
    pub(super) fn aur_after_event(&mut self, next: Option<(ItemId, VariantKind)>) -> Task<Message> {
        match next {
            Some((item, kind)) => self.aur_open(item, kind, true),
            None => Task::none(),
        }
    }

    /// The answer to the question action `id` waits on. Any answer taken
    /// closes the sheet (the page shows the action).
    fn aur_answer(&mut self, id: &ActionId, answer: AurAnswer) {
        let Some(running) = self.aur_flow.as_mut().and_then(AurFlow::running_mut) else {
            return;
        };
        let Some(ask) = &running.ask else {
            return;
        };
        let (AurAnswer::Confirm(asked) | AurAnswer::Cancel(asked)) = answer;
        if &running.action != id || ask.id() != asked {
            return;
        }
        // The author's binary taken by the preference is never built with
        // a download its author declared no strong sum for.
        let refused = matches!(ask, Ask::Build { plan, .. }
            if running.silent_binary && own_download_pinned(plan));
        if refused && matches!(answer, AurAnswer::Confirm(_)) {
            return;
        }
        running.ask = None;
        if let Some(flow) = &mut self.aur_flow {
            flow.open = false;
        }
        if let Err(error) = self.actions.answer_aur(id, answer) {
            eprintln!("hyprnux-store: the answer to the AUR build was not taken: {error}");
        }
    }

    /// Cancel, Escape or a click beside the sheet: a prepare stops, a
    /// question is answered Cancel, the sheet slides out.
    pub(super) fn aur_close(&mut self) {
        let Some(flow) = &mut self.aur_flow else {
            return;
        };
        match &flow.stage {
            Stage::Preparing { cancel, .. } => cancel.cancel(),
            Stage::Running(running) => {
                if let Some(ask) = &running.ask {
                    let (id, asked) = (running.action.clone(), ask.id());
                    self.aur_answer(&id, AurAnswer::Cancel(asked));
                    return;
                }
            }
            Stage::Warning | Stage::Failed(_) | Stage::Reviewing(_) => {}
        }
        flow.open = false;
    }

    /// After every message: the review's strings follow the language, and
    /// a question's are made again (its ticks, its details, the language).
    pub(super) fn aur_sync(&mut self) {
        let (i18n, level) = (&self.i18n, self.level);
        let Some(AurFlow {
            name,
            maintainer,
            stage,
            ..
        }) = &mut self.aur_flow
        else {
            return;
        };
        match stage {
            Stage::Reviewing(reviewing) if reviewing.is_stale(i18n) => reviewing.refresh(i18n),
            Stage::Running(running) => running.refresh(name, maintainer.as_deref(), level, i18n),
            _ => {}
        }
    }

    /// « Réessayer » on the end of AUR action `id`: its review is
    /// prepared again; with the app still installed from another source,
    /// as the change of version it was. `None` for an action that is not
    /// an AUR build.
    pub(super) fn aur_retry(&mut self, id: &ActionId) -> Option<Task<Message>> {
        let item = self.actions.aur_item(id)?.clone();
        self.switch_again(&item);
        let variant = self
            .aur_flow
            .as_ref()
            .filter(|flow| flow.item == item)
            .map(|flow| flow.variant.clone());
        Some(match variant {
            Some(variant) => self.aur_open(item, variant.kind, variant.explicit),
            // The flow went: Install again, through the page's picker.
            None => self.aur_picker(item, PickerMsg::Install),
        })
    }
}
