//! The window's side of the Flathub card (`ui::welcome`): shown
//! on the first open while no answer is kept; « Ajouter Flathub » adds
//! Flathub off the UI thread (`FlatpakBackend::add_flathub`), reads the
//! sources again and keeps the answer (`sources::flathub_offer`); « Pas
//! maintenant » keeps the refusal. Nothing here asks for a password.
//!
//! - **One way in.** Flathub is added by « Ajouter Flathub », on a card that
//!   is showing, and by nothing else: « Pas maintenant », Escape, the card
//!   closed and a message that no add waits for add nothing. A window closed
//!   before the add ended starts nothing more and keeps nothing, but the add
//!   that already runs is not taken back: the next launch reads the remotes
//!   again and shows the card only while Flathub is not the person's.
//! - **Nothing before the click, but the update checks.** Detection reads
//!   files, and the card runs nothing that reaches Flathub until the click
//!   (the AppStream data is fetched once the add read back as Flathub). Only
//!   the Updates screen does while the card is up and nothing is kept: an
//!   administrator whose system Flathub holds an app still lists that app's
//!   updates from it at each check. « Pas maintenant » and Escape end that
//!   and drop what was read.
//! - **Nothing when it is off.** The card shows only for a Flatpak source
//!   that is present, so a source switched off by the person or locked by
//!   the administrator (`sources.flatpak.enabled`), or no `flatpak` program,
//!   gives no card, no add and no command.
//! - **The answer is written when the add returns**, not before: a window
//!   closed in between keeps nothing, and the card is not shown again once
//!   Flathub is the person's (its state is then `User`).
//! - **A failed add is not said to have changed nothing.** When the add's
//!   run or the read after it fails, the remote may have been written, so
//!   the remotes are read again (a local read, off the UI thread) before
//!   the card says anything: Flathub found there is an add that worked; a
//!   Flathub not found is a failure said without a promise about the state.
//!
//! - **The offer goes on after « Pas maintenant »**.
//!   The card put aside (« Pas maintenant », kept or not, or Escape) while
//!   Flatpak or Flathub is still missing leaves a banner over Discover
//!   (`flathub_banner`; the page alone, and not under `--variant
//!   flathub-offer=card-only`). Its button sends the card's main message
//!   (`welcome::main_msg`), which `flathub_add` and `flatpak_enable` answer
//!   as they answer the card's: no new action, no new privilege. The card
//!   and the banner are one offer (`flathub_offer`), so the banner goes
//!   exactly when the card would: Flathub the person's. Only a kept
//!   « Pas maintenant » brings the banner back at the next launch: a kept
//!   add is not a refusal, and Flathub removed since is the person's wish.
//!
//! Without Flatpak the card asks to turn it on, and the store
//! does the rest. Nothing new may install as root:
//!
//! - **The install is any app's.** « Activer Flatpak » opens the normal
//!   review of the install of [`FLATPAK_PACKAGE`] alone (a constant, never
//!   read from the catalog), under the origin [`Enabler::Flatpak`]; only
//!   that review's confirm queues it, through the pacman runner and the
//!   root helper's `install`, with its own password. The card follows the
//!   action it gave (`Stage::Installing`).
//! - **Detected again by the action's end**, never by a timer: the end of
//!   that action detects Flatpak once more (`FlatpakProbe::detect`, off the
//!   UI thread), and a Flatpak found there takes the place of the absent one
//!   in the sources the window holds.
//! - **Then Flathub, with no second card**: for everyone first when the
//!   default installation is everyone's and the account an administrator's
//!   (Flatpak's own `remote-add --system`, its own polkit), then the
//!   person's own, which the catalog reads; then the end of an add, as
//!   above.
//! - **A plan that grew is shown, not failed**. When the
//!   install found the plan changed at the last moment (the system moved
//!   on since the review), nothing ran: the review of the new plan opens
//!   at once, as « Voir le nouveau plan » would open it, and its confirm
//!   is followed by the card again. The card says no failure.
//! - **No half state said as done.** A failed install says so and offers
//!   the install again; Flatpak installed and Flathub not added says that,
//!   and offers Flathub's part alone. Nothing is kept until Flathub is the
//!   person's.

use std::sync::{Arc, OnceLock};

use futures_channel::oneshot;
use hyprnux_flathub_file::FileRoot;
use iced::Task;

use super::{Message, SourcesState, SourcesUpdate, StoreApp};
use crate::actions::{Enabler, Origin};
#[cfg(doc)]
use crate::backend::flatpak::FLATPAK_PACKAGE;
use crate::backend::flatpak::{AddFlathubError, FlathubState, FlatpakBackend, FlatpakReadError};
use crate::backend::traits::Detection;
#[cfg(debug_assertions)]
use crate::cli::QaFlathub;
use crate::edition::Edition;
use crate::ident::{ActionId, FlatpakInstallation, SourceId};
use crate::planner::action::{ActionState, Failure};
use crate::sources::flathub_offer::{self, Answer, OfferRecord};
use crate::sources::FlatpakProbe;
use crate::state_dir::StateDir;
use crate::ui::sources::{AddFlatpak, SourcesMsg};
use crate::ui::welcome::banner::Banner;
use crate::ui::welcome::{CardVariant, EditionNote, FlathubCard, FlathubMsg, Offer};

/// What the Flatpak flows say beside the page, as a closed set: the words
/// are the interface's own, and nothing from a remote, a file or a command
/// is ever shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FlatpakAlert {
    /// A source was added under Flathub's name and it does not read back as
    /// Flathub: it is kept as it is and not used.
    NotFlathub,
    /// The source an app comes from cannot be used for the action asked:
    /// it is gone, off, or a source named `flathub` that is not Flathub.
    SourceUnusable,
    /// `--qa-flathub` (debug builds only): « Ajouter » was pressed on a card
    /// drawn for display; nothing was added.
    #[cfg(debug_assertions)]
    Simulated,
}

/// Where the add is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    /// Nothing runs: the card answers its buttons.
    Idle,
    /// Flatpak's install, confirmed in its review, is queued or runs; its
    /// end comes as the action's.
    Installing,
    /// Flatpak is detected again after its install; the end comes as
    /// `FlathubMsg::Detected`.
    Detecting,
    /// `add_flathub` runs; its end comes as `FlathubMsg::Added`.
    Adding,
    /// Flathub was added: the answer is kept and its AppStream data fetched;
    /// the end of that comes as `FlathubMsg::Added` too.
    Finishing,
    /// The add's run or its read failed: the remotes are read again, to know
    /// whether Flathub is there; the end comes as `FlathubMsg::Added` too.
    Checking,
}

/// The card's state, and what the Flatpak flows keep beside it.
pub(super) struct FlathubUi {
    /// The card was closed in this run (Escape, answered or added): it is
    /// not drawn again until the next launch.
    pub(super) closed: bool,
    /// The card was put aside in this run, by « Pas maintenant » or Escape:
    /// the offer goes on as the banner.
    put_aside: bool,
    /// An add of this run ended on a source (Flathub, or one that is not):
    /// no banner for the rest of the run, whatever the sources the window
    /// still holds say until they are read again.
    settled: bool,
    /// The last add failed: said on the card, which stays.
    pub(super) failed: bool,
    pub(super) stage: Stage,
    /// The gating of the edition, said on the card.
    edition_note: Option<EditionNote>,
    /// The answer kept, read once from the state folder: the window draws
    /// every frame, the file is read once.
    kept: OnceLock<Option<Answer>>,
    /// Where the Flathub file is read from: `/` on the system.
    pub(super) file_root: FileRoot,
    /// Who the account is: whether it may install for
    /// everyone. The system's, read when asked; a test sets its own.
    pub(super) accounts: crate::admin::Accounts,
    alert: Option<FlatpakAlert>,
    /// What Flatpak is detected again with once the card installed it: the
    /// sources' own probe. `None` detects nothing (the install's end is then
    /// a failure said on the card).
    pub(super) probe: Option<FlatpakProbe>,
    /// The action of Flatpak's install the card follows.
    pub(super) installing: Option<ActionId>,
    /// Flatpak was installed from the card in this run: the card's Flathub
    /// part is what is left.
    pub(super) installed: bool,
    /// The Flatpak detected after that install: it takes the place of the
    /// absent one in every update of the sources, which detect it again
    /// only when the settings change.
    found: Option<Arc<FlatpakBackend>>,
    /// `--qa-flathub`: where the card draws Flathub as being (debug builds
    /// only; for display, nothing is run, added or kept).
    #[cfg(debug_assertions)]
    qa: Option<QaFlathub>,
}

impl FlathubUi {
    /// The card of the real system: the Flathub file under `/`.
    pub(super) fn new() -> Self {
        Self::with_file_root(FileRoot::system())
    }

    /// A card of a test: its Flathub file is read under `file_root`, a test
    /// folder (a missing one refuses the file, so nothing is added).
    #[cfg(test)]
    pub(super) fn sandboxed(file_root: FileRoot) -> Self {
        Self::with_file_root(file_root)
    }

    /// A card of a test that reads no Flathub file: its folder is not there.
    #[cfg(test)]
    pub(super) fn for_tests() -> Self {
        Self::with_file_root(FileRoot {
            root: std::path::PathBuf::from("/nonexistent/hyprnux-store-test-file-root"),
            owner: 0,
        })
    }

    fn with_file_root(file_root: FileRoot) -> Self {
        Self {
            closed: false,
            put_aside: false,
            settled: false,
            failed: false,
            stage: Stage::Idle,
            edition_note: None,
            kept: OnceLock::new(),
            file_root,
            accounts: crate::admin::Accounts::Real,
            alert: None,
            probe: None,
            installing: None,
            installed: false,
            found: None,
            #[cfg(debug_assertions)]
            qa: None,
        }
    }

    /// `--qa-flathub`.
    #[cfg(debug_assertions)]
    pub(super) fn with_qa(mut self, qa: Option<QaFlathub>) -> Self {
        self.qa = qa;
        self
    }

    /// The edition's note, once known.
    pub(super) fn set_edition(&mut self, note: Option<EditionNote>) {
        self.edition_note = note;
    }

    /// What to say over the page, if anything.
    pub(super) fn alert(&self) -> Option<FlatpakAlert> {
        self.alert
    }

    /// The line over the page was closed.
    pub(super) fn close_alert(&mut self) {
        self.alert = None;
    }

    pub(super) fn say(&mut self, alert: FlatpakAlert) {
        self.alert = Some(alert);
    }

    /// What Flatpak is detected again with.
    pub(super) fn set_probe(&mut self, probe: FlatpakProbe) {
        self.probe = Some(probe);
    }

    /// The card is put aside for this run: « Pas maintenant » or Escape.
    /// A failure it said is not carried over to the banner.
    fn put_aside(&mut self) {
        self.closed = true;
        self.put_aside = true;
        self.failed = false;
    }

    /// Whether `--qa-flathub` draws the offer.
    fn is_qa(&self) -> bool {
        #[cfg(debug_assertions)]
        return self.qa.is_some();
        #[cfg(not(debug_assertions))]
        false
    }

    fn card(&self, variant: CardVariant) -> FlathubCard {
        FlathubCard {
            variant,
            edition_note: self.edition_note,
            busy: self.stage != Stage::Idle,
            failed: self.failed,
        }
    }
}

impl StoreApp {
    /// The Flatpak source, when it is present: detected, and neither
    /// switched off by the person nor locked by the administrator.
    ///
    /// After Flathub was added the backend detected with the sources still
    /// holds the remotes it read before ([`FlatpakBackend::add_flathub`]):
    /// the one detected again is taken while those sources are the ones it
    /// replaces ([`StoreApp::flatpak_catalog_changed`]).
    pub(super) fn flatpak_backend(&self) -> Option<&Arc<FlatpakBackend>> {
        let detected = self.flatpak_detected()?;
        Some(self.flatpak.backend_for(detected))
    }

    /// The Flatpak backend the sources detected, as they hold it.
    pub(super) fn flatpak_detected(&self) -> Option<&Arc<FlatpakBackend>> {
        match &self.sources {
            SourcesState::Detected(update) => update.sources.as_ref().ok()?.flatpak(),
            SourcesState::Detecting | SourcesState::CannotStart(_) => None,
        }
    }

    /// The card, when it is to show: the offer is open ([`Self::flathub_offer`]),
    /// no answer is kept, and it was not closed in this run. The level,
    /// Basic or Advanced, does not matter. `--qa-flathub` forces it in a
    /// debug build.
    pub(super) fn flathub_card(&self) -> Option<FlathubCard> {
        if self.flathub_ui.closed {
            return None;
        }
        let variant = self.flathub_offer()?;
        // A card drawn for display ignores what is kept.
        (self.flathub_ui.is_qa() || self.kept_answer().is_none())
            .then(|| self.flathub_ui.card(variant))
    }

    /// Which offer is open, whatever was answered: the Flatpak source is
    /// present and Flathub is nowhere (the card) or only the system's (the
    /// card's system variant); or Flatpak is missing.
    ///
    /// Without Flatpak: the card that installs it, while the
    /// source is on and absent and the system's apps can be installed; once
    /// the card installed it, the one whose Flathub part is left, until
    /// Flathub is the person's. `None` is where the card and the banner both
    /// have nothing to offer: Flathub is the person's, a source is off or
    /// locked, or nothing is detected yet. `--qa-flathub` forces it in a
    /// debug build.
    fn flathub_offer(&self) -> Option<CardVariant> {
        #[cfg(debug_assertions)]
        if let Some(qa) = self.flathub_ui.qa {
            return match qa {
                QaFlathub::None => Some(CardVariant::Standard),
                QaFlathub::System => Some(CardVariant::SystemOnly),
                QaFlathub::Absent => Some(CardVariant::NoFlatpak),
                QaFlathub::User | QaFlathub::Both | QaFlathub::Declined | QaFlathub::Foreign => {
                    None
                }
            };
        }
        let variant = match self.flatpak_backend().map(|backend| backend.flathub()) {
            Some(FlathubState::Nowhere) => CardVariant::Standard,
            Some(FlathubState::SystemOnly { .. }) => CardVariant::SystemOnly,
            Some(
                FlathubState::User { .. }
                | FlathubState::UserDisabled { .. }
                | FlathubState::Foreign,
            ) => {
                return None;
            }
            None if self.flatpak_is_absent()
                && (self.flathub_ui.installed || self.can_install()) =>
            {
                CardVariant::NoFlatpak
            }
            None => return None,
        };
        // Installed from the card: what is left is Flathub's part.
        Some(if self.flathub_ui.installed {
            CardVariant::FlatpakInstalled
        } else {
            variant
        })
    }

    /// The answer kept in the state folder, read once.
    fn kept_answer(&self) -> Option<Answer> {
        *self
            .flathub_ui
            .kept
            .get_or_init(|| flathub_offer::read(&self.state_dir).map(|record| record.answer))
    }

    /// Whether the person said no to Flathub and nothing took it back:
    /// « Pas maintenant » or Escape in this run, or a kept « Pas
    /// maintenant » from an earlier one, and no add of this run ended on a
    /// source. A card drawn for display keeps nothing, so only this run's
    /// putting aside counts there. The banner shows for it, and no Flatpak
    /// update is read (`flatpak_updates_source`).
    pub(super) fn flathub_declined(&self) -> bool {
        !self.flathub_ui.settled
            && (self.flathub_ui.put_aside
                || (!self.flathub_ui.is_qa() && self.kept_answer() == Some(Answer::Declined)))
    }

    /// The banner over Discover, when it is to show: the card was put aside
    /// (« Pas maintenant » or Escape in this run, or a kept « Pas
    /// maintenant » from an earlier one), the offer is still open, and the
    /// `flathub-offer` variant is not `card-only`. The page that draws it
    /// is Discover's alone. It says the work while it runs (no button),
    /// and the failure of the last try.
    ///
    /// Never with the card (the card is shown only while nothing put it
    /// aside), and never after an add of this run ended on a source.
    pub(super) fn flathub_banner(&self) -> Option<Banner> {
        if self.look.flathub_offer != Offer::Banner || !self.flathub_declined() {
            return None;
        }
        let variant = self.flathub_offer()?;
        Some(Banner {
            variant,
            busy: self.flathub_ui.stage != Stage::Idle,
            failed: self.flathub_ui.failed,
        })
    }

    /// Whether the sources detected the Flatpak source on and absent: no
    /// `flatpak` program on the system.
    fn flatpak_is_absent(&self) -> bool {
        match &self.sources {
            SourcesState::Detected(update) => update.sources.as_ref().is_ok_and(|sources| {
                matches!(
                    sources.registry().detection(SourceId::Flatpak),
                    Some(Detection::Absent(_))
                )
            }),
            SourcesState::Detecting | SourcesState::CannotStart(_) => false,
        }
    }

    /// Answers the card's `msg`.
    pub(super) fn flathub(&mut self, msg: FlathubMsg) -> Task<Message> {
        match msg {
            FlathubMsg::Add => self.flathub_add(),
            FlathubMsg::Enable => self.flatpak_enable(),
            FlathubMsg::Detected(found) => self.flatpak_found(found),
            FlathubMsg::NotNow => self.flathub_decline(),
            // Escape and the cross: the card closes and nothing is kept or
            // run, so it shows again at the next launch. While the add runs
            // the card stays: it cannot be taken back.
            FlathubMsg::Dismiss => {
                if self.flathub_ui.stage == Stage::Idle {
                    self.flathub_ui.put_aside();
                    self.forget_flatpak_updates();
                }
                Task::none()
            }
            FlathubMsg::Added(result) => self.flathub_added(&result),
        }
    }

    /// Whether the offer answers a press of its main button: nothing runs,
    /// and the card or the banner shows. A second press while the add runs,
    /// or a message for an offer that does not show (the person has
    /// Flathub, the source is off, the banner is off), gets nothing.
    fn flathub_answers(&self) -> bool {
        self.flathub_ui.stage == Stage::Idle
            && (self.flathub_card().is_some() || self.flathub_banner().is_some())
    }

    /// Whether the card answers « Pas maintenant »: nothing runs, and the
    /// card itself shows (the banner has no such button).
    fn flathub_card_answers(&self) -> bool {
        self.flathub_ui.stage == Stage::Idle && self.flathub_card().is_some()
    }

    /// « Pas maintenant »: the card closes and the refusal is kept, so it
    /// does not come back. Runs nothing.
    fn flathub_decline(&mut self) -> Task<Message> {
        if !self.flathub_card_answers() {
            return Task::none();
        }
        self.flathub_ui.put_aside();
        self.forget_flatpak_updates();
        // A card drawn for display keeps nothing.
        #[cfg(debug_assertions)]
        if self.flathub_ui.qa.is_some() {
            return Task::none();
        }
        keep_task(self.state_dir.clone(), Answer::Declined)
    }

    /// « Ajouter Flathub »: the one way Flathub is added, on a card that is
    /// showing.
    fn flathub_add(&mut self) -> Task<Message> {
        if !self.flathub_answers() {
            return Task::none();
        }
        // A card drawn for display adds nothing and says so.
        #[cfg(debug_assertions)]
        if self.flathub_ui.qa.is_some() {
            self.flathub_ui.closed = true;
            self.flathub_ui.say(FlatpakAlert::Simulated);
            return Task::none();
        }
        // Flatpak installed from the card: its Flathub part again, after
        // detecting Flatpak again if it was not found.
        if self.flathub_ui.installed {
            return match self.flatpak_backend() {
                Some(_) => self.flatpak_add_flathub(),
                None => self.flatpak_detect_again(),
            };
        }
        let Some(backend) = self.flatpak_backend().cloned() else {
            return Task::none();
        };
        let file_root = self.flathub_ui.file_root.clone();
        match off_thread(move || backend.add_flathub(&file_root)) {
            Ok(reply) => {
                self.flathub_ui.failed = false;
                self.flathub_ui.stage = Stage::Adding;
                ended_task(reply)
            }
            Err(why) => {
                eprintln!("hyprnux-store: Flathub cannot be added, no thread: {why}");
                self.flathub_ui.failed = true;
                Task::none()
            }
        }
    }

    /// An add ended, or what follows one. Only a message that an add (or its
    /// end) waits for counts: any other is dropped.
    fn flathub_added(&mut self, result: &Result<FlathubState, AddFlathubError>) -> Task<Message> {
        match std::mem::replace(&mut self.flathub_ui.stage, Stage::Idle) {
            // Not an add's end: the stage stays what it was.
            stage @ (Stage::Idle | Stage::Installing | Stage::Detecting) => {
                self.flathub_ui.stage = stage;
                Task::none()
            }
            Stage::Adding => self.flathub_add_ended(result),
            Stage::Checking => self.flathub_check_ended(result),
            Stage::Finishing => {
                if let Err(why) = result {
                    eprintln!("hyprnux-store: Flathub's app data was not fetched: {why}");
                }
                // Added either way: the catalog reads what there is.
                self.flatpak_catalog_changed()
            }
        }
    }

    /// The end of `add_flathub`: Flathub, a source that is not, a failure
    /// to look at again, or a failure.
    fn flathub_add_ended(
        &mut self,
        result: &Result<FlathubState, AddFlathubError>,
    ) -> Task<Message> {
        match result {
            Ok(flathub @ FlathubState::User { .. }) => self.flathub_is_added(flathub),
            Err(AddFlathubError::NotFlathub) => self.flathub_is_not_flathub(),
            // The run or the read after it failed: the remote may be there
            // all the same, so it is looked at again before anything is said.
            Err(AddFlathubError::Run(_)) => self.flathub_check(),
            // Nothing ran (the file was refused, the source is off) or the
            // end is not one the backend gives: said on the card, which
            // stays; nothing is kept, so it asks again at the next launch.
            Ok(_) | Err(AddFlathubError::File(_) | AddFlathubError::Off) => self.flathub_failed(),
        }
    }

    /// The end of the second look at the remotes after a failed add: Flathub
    /// there is an add that worked, a source that is not Flathub is said as
    /// such, and anything else is a failure.
    fn flathub_check_ended(
        &mut self,
        result: &Result<FlathubState, AddFlathubError>,
    ) -> Task<Message> {
        match result {
            Ok(flathub @ FlathubState::User { .. }) => self.flathub_is_added(flathub),
            Ok(FlathubState::Foreign) => self.flathub_is_not_flathub(),
            Ok(_) | Err(_) => self.flathub_failed(),
        }
    }

    /// Flathub is the person's: keep the answer, fetch its data, then tell
    /// the catalog. The write and the fetch run off the UI thread, in this
    /// order.
    fn flathub_is_added(&mut self, flathub: &FlathubState) -> Task<Message> {
        self.flathub_ui.closed = true;
        self.flathub_ui.settled = true;
        self.flathub_ui.failed = false;
        let backend = self.flatpak_backend().cloned();
        let (state, flathub) = (self.state_dir.clone(), flathub.clone());
        match off_thread(move || finish(&state, backend.as_deref(), flathub)) {
            Ok(reply) => {
                self.flathub_ui.stage = Stage::Finishing;
                ended_task(reply)
            }
            Err(why) => {
                eprintln!("hyprnux-store: Flathub's answer cannot be kept, no thread: {why}");
                self.flatpak_catalog_changed()
            }
        }
    }

    /// Something was added and it is not Flathub: said, and kept as such, so
    /// the card does not ask again.
    fn flathub_is_not_flathub(&mut self) -> Task<Message> {
        self.flathub_ui.closed = true;
        self.flathub_ui.settled = true;
        self.flathub_ui.say(FlatpakAlert::NotFlathub);
        keep_task(self.state_dir.clone(), Answer::AddedUnverified)
    }

    /// Reads the remotes again, off the UI thread (`flatpak remotes
    /// --user`, a local read): its end comes as `FlathubMsg::Added`.
    fn flathub_check(&mut self) -> Task<Message> {
        let Some(backend) = self.flatpak_backend().cloned() else {
            return self.flathub_failed();
        };
        match off_thread(move || reread(&backend)) {
            Ok(reply) => {
                self.flathub_ui.stage = Stage::Checking;
                ended_task(reply)
            }
            Err(why) => {
                eprintln!("hyprnux-store: the remotes cannot be read again, no thread: {why}");
                self.flathub_failed()
            }
        }
    }

    /// The add failed: said on the card, which stays. Nothing is kept.
    fn flathub_failed(&mut self) -> Task<Message> {
        self.flathub_ui.failed = true;
        Task::none()
    }

    /// « Activer Flatpak »: opens the review of Flatpak's install, the
    /// install of an app of the system's. Nothing is queued here: only that
    /// review's confirm queues it (`StoreApp::confirm`).
    fn flatpak_enable(&mut self) -> Task<Message> {
        let without = self.flathub_offer() == Some(CardVariant::NoFlatpak);
        if !(without && self.flathub_answers()) {
            return Task::none();
        }
        // A card drawn for display installs nothing and says so.
        #[cfg(debug_assertions)]
        if self.flathub_ui.qa.is_some() {
            self.flathub_ui.closed = true;
            self.flathub_ui.say(FlatpakAlert::Simulated);
            return Task::none();
        }
        let enabler = Enabler::Flatpak;
        self.review(enabler.intent(), Origin::Enabler(enabler))
    }

    /// The confirm of a review queued `id` for `origin`: the card follows
    /// Flatpak's install, and waits for its end.
    pub(super) fn flatpak_enable_confirmed(&mut self, origin: &Origin, id: &ActionId) {
        if *origin != Origin::Enabler(Enabler::Flatpak) {
            return;
        }
        self.flathub_ui.installing = Some(id.clone());
        self.flathub_ui.stage = Stage::Installing;
        self.flathub_ui.failed = false;
    }

    /// Action `id` ended. Flatpak's install the card follows: done, Flatpak
    /// is detected again; its plan changed, the new plan's review opens;
    /// failed, the card says so and offers it again; cancelled, the card
    /// answers again and says nothing.
    pub(super) fn flatpak_enable_after(&mut self, id: &ActionId) -> Task<Message> {
        if self.flathub_ui.installing.as_ref() != Some(id) {
            return Task::none();
        }
        self.flathub_ui.installing = None;
        self.flathub_ui.stage = Stage::Idle;
        let state = self.actions.get(id).map(|shown| shown.action.state());
        match state {
            Some(ActionState::Done { .. }) => {
                self.flathub_ui.installed = true;
                self.flatpak_detect_again()
            }
            Some(ActionState::Cancelled { .. }) => Task::none(),
            // Nothing ran: the person sees the new plan and is asked again.
            Some(ActionState::Failed(Failure::PlanChanged(_))) => {
                self.see_new_plan(id);
                Task::none()
            }
            _ => self.flathub_failed(),
        }
    }

    /// Action `id` was taken out of its lane before it started: no end
    /// comes. The card answers again.
    pub(super) fn flatpak_enable_unqueued(&mut self, id: &ActionId) {
        if self.flathub_ui.installing.as_ref() == Some(id) {
            self.flathub_ui.installing = None;
            self.flathub_ui.stage = Stage::Idle;
        }
    }

    /// Detects Flatpak again, off the UI thread, with the sources' own
    /// probe: its end comes as `FlathubMsg::Detected`. No probe is a
    /// failure said on the card.
    fn flatpak_detect_again(&mut self) -> Task<Message> {
        let Some(probe) = self.flathub_ui.probe.clone() else {
            eprintln!("hyprnux-store: Flatpak cannot be detected again: no probe");
            return self.flathub_failed();
        };
        match off_thread(move || probe.detect().ok()) {
            Ok(reply) => {
                self.flathub_ui.failed = false;
                self.flathub_ui.stage = Stage::Detecting;
                Task::perform(reply, |found| {
                    Message::Flathub(FlathubMsg::Detected(found.ok().flatten()))
                })
            }
            Err(why) => {
                eprintln!("hyprnux-store: Flatpak cannot be detected again, no thread: {why}");
                self.flathub_failed()
            }
        }
    }

    /// The end of the detection after the install: a Flatpak found takes the
    /// place of the absent one, the catalog follows it, and its Flathub is
    /// added (no second card: the first press asked for it). Still not
    /// found: said on the card, whose press detects again. Only the end a
    /// detection waits for counts.
    fn flatpak_found(&mut self, found: Option<Arc<FlatpakBackend>>) -> Task<Message> {
        if self.flathub_ui.stage != Stage::Detecting {
            return Task::none();
        }
        self.flathub_ui.stage = Stage::Idle;
        let Some(backend) = found else {
            eprintln!("hyprnux-store: Flatpak was installed and is not detected");
            return self.flathub_failed();
        };
        self.flathub_ui.found = Some(backend);
        if let SourcesState::Detected(update) = &self.sources {
            let update = self.flatpak_keep_found(Arc::clone(update));
            self.sources = SourcesState::Detected(update);
        }
        let adding = self.flatpak_add_flathub();
        Task::batch([adding, self.flatpak_sources_changed()])
    }

    /// The Sources screen's offer: Flatpak's install while it is
    /// absent and the system's apps can be installed, or, once installed
    /// from the card or that screen in this run, Flathub's part until
    /// Flathub is the person's (not after an add of this run ended on a
    /// source). The card's own offer ([`Self::flathub_offer`]), **whatever
    /// answer was kept**: a Flatpak removed after Flathub was added gets no
    /// card and no banner, and the screen offers it again.
    pub(super) fn sources_flatpak(&self) -> Option<AddFlatpak> {
        // An add of this run ended on a source: nothing left to offer,
        // whatever the sources still hold until they are read again.
        if self.flathub_ui.settled {
            return None;
        }
        let variant = self.flathub_offer()?;
        let button = match variant {
            CardVariant::NoFlatpak => crate::i18n::keys::WELCOME_FLATPAK_ENABLE,
            CardVariant::FlatpakInstalled => crate::i18n::keys::WELCOME_FLATHUB_ADD,
            CardVariant::Standard | CardVariant::SystemOnly => return None,
        };
        Some(AddFlatpak {
            button,
            busy: (self.flathub_ui.stage != Stage::Idle).then(|| variant.busy_key()),
            failed: self.flathub_ui.failed.then(|| variant.failed_key()),
        })
    }

    /// The Sources screen's press: what the card's main button does for the
    /// same offer (`flatpak_enable`, or `flathub_add` once Flatpak is
    /// installed), without the card's gate on a kept answer. Nothing while
    /// something runs.
    pub(super) fn sources_add_flatpak(&mut self) -> Task<Message> {
        if self.flathub_ui.stage != Stage::Idle {
            return Task::none();
        }
        let Some(variant) = self.flathub_offer() else {
            return Task::none();
        };
        if !matches!(
            variant,
            CardVariant::NoFlatpak | CardVariant::FlatpakInstalled
        ) {
            return Task::none();
        }
        // An offer drawn for display installs nothing and says so.
        #[cfg(debug_assertions)]
        if self.flathub_ui.qa.is_some() {
            self.flathub_ui.say(FlatpakAlert::Simulated);
            return Task::none();
        }
        if variant == CardVariant::FlatpakInstalled {
            return match self.flatpak_backend() {
                Some(_) => self.flatpak_add_flathub(),
                None => self.flatpak_detect_again(),
            };
        }
        let enabler = Enabler::Flatpak;
        self.review(enabler.intent(), Origin::Enabler(enabler))
    }

    /// The Sources screen opened: an absent Flatpak is detected once more,
    /// off the UI thread, with the sources' own probe; its end comes as
    /// `SourcesMsg::FlatpakDetected`. Nothing while the card's work runs.
    pub(super) fn sources_detect_flatpak(&mut self) -> Task<Message> {
        if !self.flatpak_is_absent() || self.flathub_ui.stage != Stage::Idle {
            return Task::none();
        }
        let Some(probe) = self.flathub_ui.probe.clone() else {
            return Task::none();
        };
        match off_thread(move || probe.detect().ok()) {
            Ok(reply) => Task::perform(reply, |found| {
                Message::Sources(SourcesMsg::FlatpakDetected(found.ok().flatten()))
            }),
            Err(why) => {
                eprintln!("hyprnux-store: Flatpak cannot be detected again, no thread: {why}");
                Task::none()
            }
        }
    }

    /// The end of that detection: a Flatpak found takes the absent one's
    /// place, as after the card's install, and the catalog follows it.
    /// Nothing is added. Still absent, or no longer absent, or the card's
    /// work started meanwhile: nothing.
    pub(super) fn sources_flatpak_detected(
        &mut self,
        found: Option<Arc<FlatpakBackend>>,
    ) -> Task<Message> {
        let Some(backend) = found else {
            return Task::none();
        };
        if !self.flatpak_is_absent() || self.flathub_ui.stage != Stage::Idle {
            return Task::none();
        }
        self.flathub_ui.found = Some(backend);
        if let SourcesState::Detected(update) = &self.sources {
            let update = self.flatpak_keep_found(Arc::clone(update));
            self.sources = SourcesState::Detected(update);
        }
        self.flatpak_sources_changed()
    }

    /// `update` with the Flatpak found after the card's install in the place
    /// of an absent one; any other `update` as it is.
    pub(super) fn flatpak_keep_found(&self, update: Arc<SourcesUpdate>) -> Arc<SourcesUpdate> {
        let Some(found) = &self.flathub_ui.found else {
            return update;
        };
        let replaced = update
            .sources
            .as_ref()
            .ok()
            .and_then(|sources| sources.with_installed_flatpak(found));
        match replaced {
            Some(sources) => Arc::new(SourcesUpdate {
                config: Arc::clone(&update.config),
                config_followed: update.config_followed,
                sources: Ok(sources),
            }),
            None => update,
        }
    }

    /// Flathub's part, once Flatpak is installed: for everyone when the
    /// default installation is everyone's and the account an
    /// administrator's, then the person's ([`enable_flathub`]), off the UI
    /// thread. Its end is an add's (`FlathubMsg::Added`, `Stage::Adding`).
    fn flatpak_add_flathub(&mut self) -> Task<Message> {
        let Some(backend) = self.flatpak_backend().cloned() else {
            return self.flathub_failed();
        };
        let everyone = self.flatpak_scope() == FlatpakInstallation::System
            && self.flathub_ui.accounts.is_admin();
        let file_root = self.flathub_ui.file_root.clone();
        match off_thread(move || enable_flathub(&backend, everyone, &file_root)) {
            Ok(reply) => {
                self.flathub_ui.failed = false;
                self.flathub_ui.stage = Stage::Adding;
                ended_task(reply)
            }
            Err(why) => {
                eprintln!("hyprnux-store: Flathub cannot be added, no thread: {why}");
                self.flathub_failed()
            }
        }
    }
}

/// Flathub's part of the card that installed Flatpak. Blocks.
///
/// 1. For everyone, when `everyone` (the default installation is everyone's
///    and the account may) and the system has no remote of Flathub's name
///    ([`FlatpakBackend::add_flathub_for_everyone`]: Flatpak's own run and
///    polkit). A failure stops here: the person's is not added over it.
/// 2. The person's ([`FlatpakBackend::add_flathub`]), which the catalog
///    reads; a Flathub the person has already is the state as it is.
pub(super) fn enable_flathub(
    backend: &FlatpakBackend,
    everyone: bool,
    file_root: &FileRoot,
) -> Result<FlathubState, AddFlathubError> {
    if everyone && backend.everyone_adds_flathub() {
        // A system that does not read back with Flathub is a failure, not
        // the person's source that is not Flathub: nothing is kept for it.
        backend
            .add_flathub_for_everyone(file_root)
            .map_err(|why| match why {
                AddFlathubError::NotFlathub => AddFlathubError::Off,
                other => other,
            })?;
    }
    match backend.flathub() {
        user @ FlathubState::User { .. } => Ok(user.clone()),
        _ => backend.add_flathub(file_root),
    }
}

/// Where Flathub is now, read again from the person's remotes: the
/// detection, which runs no command that reaches Flathub. Blocks.
pub(super) fn reread(backend: &FlatpakBackend) -> Result<FlathubState, AddFlathubError> {
    backend
        .redetect()
        .map(|fresh| fresh.flathub().clone())
        .map_err(|_| AddFlathubError::Run(FlatpakReadError::Failed))
}

/// The note the card says of the edition (`edition::current`): Pro and
/// Enterprise hold updates back for a time (7 and 30 days), and the card
/// says Flathub's apps are not held back; Community, and a system whose
/// edition is not known, say nothing. Flatpak is no more locked in one
/// edition than another.
pub(super) fn edition_note(edition: Option<Edition>) -> Option<EditionNote> {
    match edition? {
        Edition::Pro => Some(EditionNote::Pro7),
        Edition::Enterprise => Some(EditionNote::Enterprise30),
        Edition::Community => None,
    }
}

/// What follows an add that read back as Flathub, off the UI thread: the
/// answer is kept first, then the remote's AppStream data is fetched (the
/// one run that reaches Flathub), when the source is still on. A failed
/// write is only logged: Flathub is the person's, so the card has no reason
/// to come back.
pub(super) fn finish(
    state: &StateDir,
    backend: Option<&FlatpakBackend>,
    flathub: FlathubState,
) -> Result<FlathubState, AddFlathubError> {
    keep(state, Answer::Added);
    if let (Some(backend), FlathubState::User { name, .. }) = (backend, &flathub) {
        // The backend that did the add read the remotes before it: when it
        // does not know the new one, the remotes are read again for the
        // fetch (a local read), or the fetch would be refused.
        let known = backend
            .user_remotes()
            .iter()
            .any(|remote| remote.name == *name);
        let fresh = if known { None } else { backend.redetect().ok() };
        fresh
            .as_deref()
            .unwrap_or(backend)
            .refresh_appstream(name)
            .map_err(AddFlathubError::Run)?;
    }
    Ok(flathub)
}

/// Writes `answer` in the state folder. Blocks.
fn keep(state: &StateDir, answer: Answer) {
    let record = OfferRecord {
        answer,
        at: now_seconds(),
    };
    if let Err(why) = flathub_offer::write(state, &record) {
        eprintln!("hyprnux-store: the answer to the Flathub card was not kept: {why}");
    }
}

/// Keeps `answer` on a thread of its own. A failure only logs.
fn keep_task(state: StateDir, answer: Answer) -> Task<Message> {
    match off_thread(move || keep(&state, answer)) {
        Ok(reply) => Task::perform(reply, |_| Message::Done),
        Err(why) => {
            eprintln!(
                "hyprnux-store: the answer to the Flathub card was not kept, no thread: {why}"
            );
            Task::none()
        }
    }
}

/// The task that brings an end of the add to `update`. A thread that ended
/// without an answer (a panic) is a failure.
fn ended_task(reply: oneshot::Receiver<Result<FlathubState, AddFlathubError>>) -> Task<Message> {
    Task::perform(reply, |reply| {
        let result = reply.unwrap_or(Err(AddFlathubError::Run(FlatpakReadError::Failed)));
        Message::Flathub(FlathubMsg::Added(Arc::new(result)))
    })
}

/// Runs `work` on a thread of its own and gives what it returns on a
/// channel the window waits on as a task: no timer, no polling. Fails only
/// when no thread can be started.
#[cfg(not(test))]
pub(super) fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> std::io::Result<oneshot::Receiver<T>> {
    let (sender, reply) = oneshot::channel();
    std::thread::Builder::new()
        .name("hyprnux-store-flathub".into())
        .spawn(move || {
            // A closed receiver: the window is gone, nobody wants it.
            let _ = sender.send(work());
        })?;
    Ok(reply)
}

/// A test runs `work` where it stands, so what it did (the runs it made, the
/// file it wrote) is seen at once and in order; the reply stays in the task,
/// which a test drops or feeds by hand, as the aur flow's do.
#[cfg(test)]
pub(super) fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> std::io::Result<oneshot::Receiver<T>> {
    let (sender, reply) = oneshot::channel();
    let _ = sender.send(work());
    Ok(reply)
}

/// Now, in seconds since the epoch (zero before it).
fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}
