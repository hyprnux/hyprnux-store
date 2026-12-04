//! The review: what a click on Install, or on « Retirer », shows before
//! anything changes.
//!
//! The click opens a sheet over the page (or a dialog: the `review`
//! variant). The plan is made **off the UI thread**
//! ([`planning::spawn`]) with the planner's own read-only call, so the
//! window never waits for pacman, and what comes back is shown in plain
//! words: how many items change, how much is downloaded, whether the
//! administrator's password will be asked. « Voir les détails » opens the
//! Advanced facts of this one plan: every change with its versions, the
//! source, the warnings, and each step's command exactly as
//! [`Step::display_for_reading`](crate::backend::transaction::Step::display_for_reading)
//! writes it. Advanced opens them at once.
//!
//! **Nothing here changes the system.** Planning reads; the confirm button
//! is off, with its reason, whenever [`Runners`](crate::runners::Runners)
//! allows no run, and the review starts nothing itself: no key confirms it
//! (no Enter shortcut, and the button takes no initial focus), and a link
//! or a QA flag only ever opens it. The confirm button sends
//! [`ActionMsg::Confirm`] with the review's own number: the app takes the
//! plan out of that review once ([`Reviews::take_confirmed`]) and queues it
//! as an action, so a second press, or a press on a review gone since,
//! starts nothing. Then the sheet closes, or (the `progress` variant) stays
//! open and shows the action as it runs.
//!
//! A Flatpak app's review is the same sheet: the press names the
//! app and the person's remote it comes from ([`ActionMsg::ReviewFlatpak`]),
//! the plan runs as the person (no password), and under the plain lines the
//! sheet says what the app may reach ([`flatpak::permissions_block`]), with
//! a banner when an update asks for more. An app only the system holds has
//! no button here.
//!
//! « Tout mettre à jour » with the person's Flatpak apps waiting
//! ([`ActionMsg::ReviewEverything`]) is the system's review
//! with their plan made beside it, or theirs alone with the system up to
//! date ([`everything`]): Confirm waits for both plans, and queues each.
//!
//! The state is plain data ([`Reviews`]) and the strings are a value
//! ([`facts::Facts`]) so the tests read what the window says without a
//! window; [`view`] only draws them.

// The AUR review's model: built from a real recipe only by
// `aur::recipe::prepare_review`, which the window's stand-in does not call.
#[cfg_attr(not(test), allow(dead_code))]
pub mod aur;
pub mod aur_confirm;
#[cfg(feature = "net")]
pub mod everything;
pub mod facts;
#[cfg(feature = "net")]
pub mod flatpak;
pub mod planning;
pub mod view;

use std::sync::Arc;

use crate::actions::{Delivery, Origin, Subject};
use crate::backend::traits::UpdateScope;
use crate::backend::transaction::Transaction;
use crate::backend::types::{BackendError, CancelToken};
use crate::catalog::snapshot::{Card, Item, ItemId, Snapshot};
use crate::catalog::{PackageKey, Status};
use crate::ident::{ActionId, PackageName, SourceId};
use crate::planner::action::{Intent, Lane, RemoveMode};
use crate::planner::StoreError;
use crate::ui::level::Level;
use crate::ui::shortcuts::Shortcut;
use planning::PlanResult;

/// How the review is drawn (the `review` variant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    /// A sheet sliding in over the page: the app stays visible.
    #[default]
    Sheet,
    /// A dialog in the middle of the page.
    Dialog,
    /// The sheet, which stays open once confirmed and shows the action as
    /// it runs.
    Progress,
}

impl Layout {
    /// The `review` variant's values, first is the default.
    #[cfg(debug_assertions)]
    pub const VARIANTS: &'static [&'static str] = &["sheet", "dialog", "progress"];

    pub fn from_variant(value: Option<&str>) -> Self {
        match value {
            Some("dialog") => Self::Dialog,
            Some("progress") => Self::Progress,
            _ => Self::Sheet,
        }
    }

    /// Whether the review stays open once confirmed.
    pub fn follows_the_action(self) -> bool {
        self == Self::Progress
    }
}

/// What a button of a review or of an action, or a card that opens a
/// review, sends; and the events of the actions running.
#[derive(Debug, Clone)]
pub enum ActionMsg {
    /// An Install, « Retirer » or « Mettre à jour le système » button (or
    /// Retry): open the review of what is asked, for this app or the
    /// system.
    Review(Intent, Origin),
    /// The plan of the review numbered so is made (or could not be). Behind
    /// an `Arc`: a message is cloned and the error is not.
    Planned(ReviewId, Arc<PlanResult>),
    /// « Voir les détails » was pressed.
    ToggleDetails,
    /// The confirm button of the review numbered so: the one message that
    /// queues an action.
    Confirm(ReviewId),
    /// Cancel, Escape or a click beside the review.
    CloseReview,
    /// The sheet finished sliding out.
    ReviewClosed,
    /// An event of a running action.
    Event(ActionId, Delivery),
    /// An action's Cancel.
    Cancel(ActionId),
    /// « Voir le nouveau plan »: the review of the plan an action found
    /// changed. It only opens the review.
    SeeNewPlan(ActionId),
    /// « Réessayer »: a new review of what the action asked, planned again.
    Retry(ActionId),
    /// « Mettre à jour les clés »: the person's consent to the keyring
    /// offer `ask` the action's root run waits on. The one message that
    /// lets the runner write `keyring_consent`.
    UpdateKeys(ActionId, crate::planner::aur_runner::AskId),
    /// The end of an action was closed.
    Dismiss(ActionId),
    /// An Install, « Retirer » or update button of a Flatpak app: open the
    /// review of what is asked, from that remote, in the installation
    /// asked for. An install asks for the system's: it is for
    /// everyone when the settings, the account and the review's box say so
    /// ([`flatpak::ForWhom`]), else for the person. A removal names the
    /// installation the app is in.
    #[cfg(feature = "net")]
    ReviewFlatpak(
        Intent,
        Origin,
        crate::ident::RemoteName,
        crate::ident::FlatpakInstallation,
    ),
    /// The box « Seulement pour moi » of the Flatpak install's review
    /// numbered so: the review is made again, for the person only or for
    /// everyone.
    #[cfg(feature = "net")]
    FlatpakOnlyMe(ReviewId, bool),
    /// « Tout mettre à jour » while the person's Flatpak apps wait: the
    /// review of the system's update with theirs beside it, or of theirs
    /// alone when the system is up to date ([`everything`]).
    #[cfg(feature = "net")]
    ReviewEverything,
    /// The Flatpak apps' plan beside the system's, in the review numbered
    /// so, is made (or could not be).
    #[cfg(feature = "net")]
    PlannedBeside(ReviewId, Arc<PlanResult>),
}

/// Which review a plan is for: a plan that arrives for another is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewId(u64);

/// Where a review's plan is.
#[derive(Debug)]
pub enum Plan {
    /// Being made, off the UI thread.
    Planning,
    /// Made, or refused.
    Done(Arc<PlanResult>),
    /// Confirmed, and queued as this action (`None` the moment before):
    /// the plan stays, for what the review still says of it.
    Started(Arc<PlanResult>, Option<ActionId>),
}

/// What a conflict is with, when it is an installed app with a page: its
/// « Retirer » is the way out. A part of the system has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InTheWay {
    /// The installed package pacman would have to remove.
    pub package: PackageName,
    /// The app's page.
    pub id: ItemId,
    /// Its name, as its page shows it.
    pub name: String,
}

impl InTheWay {
    /// The installed app of `snapshot` that holds `package`, when it has a
    /// page with « Retirer » ([`remove_targets`]).
    pub fn find(snapshot: &Snapshot, package: &PackageName) -> Option<Self> {
        snapshot
            .installed
            .apps
            .iter()
            .chain(&snapshot.installed.tools)
            .map(|at| &snapshot.items[*at])
            .find(|item| remove_targets(item).is_some_and(|names| names.contains(package)))
            .map(|item| Self {
                package: package.clone(),
                id: item.id.clone(),
                name: item.name.clone(),
            })
    }
}

/// What « Voir » sends: the app's page, as a card opens it. Leaving the
/// page closes the review.
pub fn press_see(id: &ItemId) -> crate::app::Message {
    crate::app::Message::Navigate(crate::ui::history::Route::App(id.clone()), None)
}

/// One review.
#[derive(Debug)]
pub struct ReviewState {
    id: ReviewId,
    /// The app's name as the page shows it.
    name: String,
    /// What is reviewed, for the action a confirm queues.
    subject: Subject,
    plan: Plan,
    /// « Voir les détails »: open at once in Advanced.
    details_open: bool,
    /// Set when the review closes, so a plan still being made stops.
    cancel: CancelToken,
    /// The app a refused plan's conflict is with, when it has a page.
    in_the_way: Option<InTheWay>,
    /// A Flatpak review: its remote, and who an install is for.
    #[cfg(feature = "net")]
    flatpak: Option<flatpak::FlatpakAsk>,
    /// « Tout mettre à jour »'s review: the person's Flatpak apps it
    /// updates too.
    #[cfg(feature = "net")]
    flatpak_updates: Option<everything::FlatpakPart>,
}

impl ReviewState {
    pub fn id(&self) -> ReviewId {
        self.id
    }

    /// The lane the reviewed plan runs in, once it is made and is a plan:
    /// what decides whether a confirm may run here (a plan run as the
    /// person needs no root runner). `None` while it is being made, or when
    /// it was refused.
    pub fn lane(&self) -> Option<Lane> {
        match &self.plan {
            Plan::Done(result) | Plan::Started(result, _) => {
                result.as_ref().as_ref().ok().map(Lane::of)
            }
            Plan::Planning => None,
        }
    }

    /// The action this review queued, once it did: its panel shows in the
    /// review, whatever becomes of it.
    pub fn started_action(&self) -> Option<&ActionId> {
        match &self.plan {
            Plan::Started(_, action) => action.as_ref(),
            Plan::Planning | Plan::Done(_) => None,
        }
    }

    /// Whether it was confirmed: nothing of it changes after.
    #[cfg(feature = "net")]
    pub fn is_started(&self) -> bool {
        matches!(self.plan, Plan::Started(..))
    }

    /// A Flatpak review's remote and who its install is for.
    #[cfg(feature = "net")]
    pub fn flatpak(&self) -> Option<&flatpak::FlatpakAsk> {
        self.flatpak.as_ref()
    }

    /// What a Flatpak review is made again from: its intent and origin.
    #[cfg(feature = "net")]
    pub fn asked(&self) -> (Intent, Origin) {
        (self.subject.intent.clone(), self.subject.origin.clone())
    }
}

#[cfg(test)]
impl ReviewState {
    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    pub fn intent(&self) -> &Intent {
        &self.subject.intent
    }
}

/// The review on screen, and the one sliding out.
#[derive(Debug, Default)]
pub struct Reviews {
    last: u64,
    open: Option<ReviewState>,
    /// What the sheet shows while it slides out, so it never leaves empty
    /// (`ReviewClosed` drops it).
    closing: Option<ReviewState>,
}

impl Reviews {
    /// Opens the review of `subject` for the app called `name`, planning
    /// not started: the caller starts it with the returned id and token.
    /// Another review still on screen is replaced and its plan stopped.
    /// Advanced opens the details.
    pub fn start(
        &mut self,
        name: String,
        level: Level,
        subject: Subject,
    ) -> (ReviewId, CancelToken) {
        self.stop_open();
        self.closing = None;
        self.last += 1;
        let id = ReviewId(self.last);
        let cancel = CancelToken::new();
        self.open = Some(ReviewState {
            id,
            name,
            subject,
            plan: Plan::Planning,
            details_open: level.is_advanced(),
            cancel: cancel.clone(),
            in_the_way: None,
            #[cfg(feature = "net")]
            flatpak: None,
            #[cfg(feature = "net")]
            flatpak_updates: None,
        });
        (id, cancel)
    }

    /// Marks the review on screen as a Flatpak one, with `ask`.
    #[cfg(feature = "net")]
    pub fn set_flatpak(&mut self, ask: flatpak::FlatpakAsk) {
        if let Some(open) = &mut self.open {
            open.flatpak = Some(ask);
        }
    }

    /// Opens the review of a plan already made (the one an action found
    /// changed): nothing to plan.
    pub fn start_ready(
        &mut self,
        name: String,
        level: Level,
        subject: Subject,
        plan: Transaction,
    ) -> ReviewId {
        let (id, _) = self.start(name, level, subject);
        self.planned(id, Arc::new(Ok(plan)));
        id
    }

    /// The confirm of review `id`: what it is about and its plan, taken out
    /// once. `None` unless `id` is the review on screen and its plan is
    /// made and changes something, so a second press, or one on a review
    /// replaced or closed since, gets nothing. Nor while the Flatpak apps'
    /// plan beside it is still being made ([`everything`]).
    pub fn take_confirmed(&mut self, id: ReviewId) -> Option<(Subject, Transaction)> {
        let state = self.open.as_mut().filter(|state| state.id == id)?;
        #[cfg(feature = "net")]
        if state
            .flatpak_updates
            .as_ref()
            .is_some_and(everything::FlatpakPart::waits)
        {
            return None;
        }
        let result = match &state.plan {
            Plan::Done(result) => Arc::clone(result),
            Plan::Planning | Plan::Started(..) => return None,
        };
        let plan = match result.as_ref() {
            Ok(plan) if !plan.is_empty() => plan.clone(),
            _ => return None,
        };
        state.plan = Plan::Started(result, None);
        Some((state.subject.clone(), plan))
    }

    /// Review `id`'s plan was queued as `action`: the review shows it.
    pub fn follow(&mut self, id: ReviewId, action: ActionId) {
        if let Some(state) = self.open.as_mut().filter(|state| state.id == id) {
            if let Plan::Started(_, started) = &mut state.plan {
                *started = Some(action);
            }
        }
    }

    /// Review `id`'s plan could not be queued: the review says so, as for
    /// a plan that could not be made.
    pub fn refuse(&mut self, id: ReviewId, error: StoreError) {
        if let Some(state) = self.open.as_mut().filter(|state| state.id == id) {
            state.plan = Plan::Done(Arc::new(Err(error)));
        }
    }

    /// A plan arrived for review `id`: kept when that review is the one on
    /// screen and still waits for it, dropped otherwise (it was closed, or
    /// another app's review opened since). Whether it was kept.
    pub fn planned(&mut self, id: ReviewId, result: Arc<PlanResult>) -> bool {
        match &mut self.open {
            Some(state) if state.id == id && matches!(state.plan, Plan::Planning) => {
                state.plan = Plan::Done(result);
                true
            }
            _ => false,
        }
    }

    /// Review `id`'s plan was refused for a conflict: the app in the way,
    /// when `snapshot` has its page, is kept for its « Voir » button.
    pub fn find_in_the_way(&mut self, id: ReviewId, snapshot: &Snapshot) {
        let Some(state) = self.open.as_mut().filter(|state| state.id == id) else {
            return;
        };
        let Plan::Done(result) = &state.plan else {
            return;
        };
        let package = match result.as_ref() {
            Err(StoreError::Backend(BackendError::PlanRefused(refusal))) => refusal.in_the_way(),
            _ => None,
        };
        state.in_the_way = package.and_then(|package| InTheWay::find(snapshot, package));
    }

    /// « Voir les détails » was pressed.
    pub fn toggle_details(&mut self) {
        if let Some(state) = &mut self.open {
            state.details_open = !state.details_open;
        }
    }

    /// The review on screen closes: its plan, if still being made, stops,
    /// and the sheet keeps its content until it is out.
    pub fn close(&mut self) {
        self.stop_open();
        self.closing = self.open.take();
    }

    /// The sheet is out.
    pub fn finish_closing(&mut self) {
        self.closing = None;
    }

    fn stop_open(&mut self) {
        if let Some(state) = &self.open {
            state.cancel.cancel();
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The review being asked about: the one open.
    pub fn open(&self) -> Option<&ReviewState> {
        self.open.as_ref()
    }

    /// What the sheet draws: the review open, or the one sliding out.
    pub fn shown(&self) -> Option<&ReviewState> {
        self.open.as_ref().or(self.closing.as_ref())
    }
}

/// What a shortcut does while a review is open: Escape closes it, and
/// nothing else is taken. Enter is no shortcut, so no key ever confirms.
pub fn key(shortcut: Shortcut) -> Option<ActionMsg> {
    match shortcut {
        Shortcut::Escape => Some(ActionMsg::CloseReview),
        _ => None,
    }
}

/// The packages an Install press on `item` asks for: those of the offer
/// shown (`picked` is the one chosen in « Une autre source »), when it is
/// pacman's, the item is to be installed and pacman names a package that is
/// not installed yet. `None` for everything else: such a button keeps doing
/// what it did.
pub fn install_targets(item: &Item, picked: Option<SourceId>) -> Option<Vec<PackageName>> {
    if item.card != Card::Install {
        return None;
    }
    let offer = crate::ui::browse::selected_offer(item, picked)?;
    if offer.source != SourceId::Pacman {
        return None;
    }
    let names: Vec<PackageName> = item
        .entry
        .offerings()
        .iter()
        .filter(|offering| matches!(offering.status, Status::Available { .. }))
        .filter_map(|offering| match &offering.key {
            PackageKey::Pacman { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect();
    (!names.is_empty()).then_some(names)
}

/// The message an Install button of `item` sends: the review, when the app
/// may install here (`can_install`: the source offers it) and the item is
/// something it installs by name: pacman's packages, or a Flatpak app of the
/// person's installation from the remote that offers it.
pub fn press(
    item: &Item,
    picked: Option<SourceId>,
    can_install: bool,
) -> Option<crate::app::Message> {
    if !can_install {
        return None;
    }
    if let Some(targets) = install_targets(item, picked) {
        return Some(crate::app::Message::Action(ActionMsg::Review(
            Intent::Install(targets),
            Origin::Item(item.id.clone()),
        )));
    }
    press_flatpak_install(item, picked)
}

/// The review of a Flatpak install, when the offer shown is Flatpak's.
#[cfg(feature = "net")]
fn press_flatpak_install(item: &Item, picked: Option<SourceId>) -> Option<crate::app::Message> {
    let (name, remote) = flatpak::install_target(item, picked)?;
    Some(crate::app::Message::Action(ActionMsg::ReviewFlatpak(
        Intent::Install(vec![name]),
        Origin::Item(item.id.clone()),
        remote,
        crate::ident::FlatpakInstallation::System,
    )))
}

#[cfg(not(feature = "net"))]
fn press_flatpak_install(_item: &Item, _picked: Option<SourceId>) -> Option<crate::app::Message> {
    None
}

/// The packages a « Retirer » press on `item` asks to remove: its pacman
/// packages that are installed (an AUR one too, once installed), for an
/// app that is (never a part of the system, which has no such button).
/// `None` for everything else. What else goes with them is pacman's plan,
/// shown in the review.
pub fn remove_targets(item: &Item) -> Option<Vec<PackageName>> {
    if !item.installed || item.kind.is_system() {
        return None;
    }
    let names: Vec<PackageName> = item
        .entry
        .offerings()
        .iter()
        .filter(|offering| matches!(offering.status, Status::Installed { .. }))
        .filter_map(|offering| match &offering.key {
            // An AUR package installed is in the local database: pacman
            // removes it as any other.
            PackageKey::Pacman { name, .. } | PackageKey::Aur { name } => Some(name.clone()),
            _ => None,
        })
        .collect();
    (!names.is_empty()).then_some(names)
}

/// The message a « Retirer » button of `item` sends: the review of its
/// removal, when the app may remove here (`can_remove`: the source offers
/// it) and the item is an installed app it removes by name: pacman's
/// packages, else a Flatpak app of the person's installation. An app only
/// the system holds has no such button.
pub fn press_remove(item: &Item, can_remove: bool) -> Option<crate::app::Message> {
    if !can_remove {
        return None;
    }
    if let Some(targets) = remove_targets(item) {
        return Some(crate::app::Message::Action(ActionMsg::Review(
            Intent::Remove(targets, RemoveMode::WithOrphans),
            Origin::Item(item.id.clone()),
        )));
    }
    press_flatpak_remove(item)
}

/// The review of a Flatpak removal: the person's copy, never the system's.
#[cfg(feature = "net")]
fn press_flatpak_remove(item: &Item) -> Option<crate::app::Message> {
    let (name, remote) = flatpak::remove_target(item)?;
    Some(crate::app::Message::Action(ActionMsg::ReviewFlatpak(
        Intent::Remove(vec![name], RemoveMode::WithOrphans),
        Origin::Item(item.id.clone()),
        remote,
        crate::ident::FlatpakInstallation::User,
    )))
}

#[cfg(not(feature = "net"))]
fn press_flatpak_remove(_item: &Item) -> Option<crate::app::Message> {
    None
}

/// The message « Mettre à jour le système » sends: the review of the whole
/// system's update, when the source offers updates (`can_update`). Never a
/// part of it: pacman updates the whole system or nothing.
pub fn press_update(can_update: bool) -> Option<crate::app::Message> {
    can_update.then(|| {
        crate::app::Message::Action(ActionMsg::Review(
            Intent::Update(UpdateScope::All),
            Origin::System,
        ))
    })
}

#[cfg(test)]
mod tests;
