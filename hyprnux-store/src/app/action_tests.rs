//! The window's actions through `update`: only a confirmed review queues
//! one, with the runner this build allows, and nothing else that reaches
//! the window ever does. The plans are a sim's and the runners scripted
//! ones or refusing ones: nothing here can start a process.

use std::collections::BTreeSet;

use hyprnux_ui::appearance::{Appearance, ColorScheme};

use super::*;
use crate::backend::registry::RegistryError;
use crate::backend::sim::fixtures::{name, pacman_like};
use crate::backend::sim::{SimBackend, SimCapabilities};
use crate::backend::traits::Installer;
use crate::backend::transaction::Transaction;
use crate::backend::types::CancelToken;
use crate::catalog::snapshot::Card;
use crate::config::{EffectiveConfig, LockState, Problems, StoreConfig};
use crate::elevation::Elevation;
use crate::link::flatpakref::Refusal;
use crate::planner::job::Event;
use crate::planner::test_runner::{scripted, Script};
use crate::planner::{Progress, StoreError};
use crate::test_support::Scratch;
use crate::ui::review::Plan;
use crate::ui::shortcuts::MainScreen;
use crate::ui::updates::queue::{QueueMsg, Scope};

/// A window over the test catalog, whose installs a sim plans: the parts
/// that would read the system read a sandbox, and nothing is tagged.
pub(super) struct Bench {
    pub(super) app: StoreApp,
    pub(super) backend: Arc<SimBackend>,
    _scratch: Scratch,
}

impl Bench {
    pub(super) fn new(runners: Runners) -> Self {
        let scratch = Scratch::new("app-actions");
        let backend = Arc::new(pacman_like(SimCapabilities::ALL));
        let window_id = iced::window::Id::unique();
        let i18n = I18n::builtin_for("en");
        let level = Level::Basic;
        let open = Open::default();
        let browsing = Browsing::new(History::new(Route::Discover));
        let bar = Bar::new(&i18n, level, browsing.basis(), open);
        let app = StoreApp {
            window_id,
            browsing,
            look: Look::default(),
            skeleton_since: Instant::now(),
            skeleton_phase: 0.0,
            theme: HyprnuxTheme::new(false),
            controller: chrome::Controller::new(window_id),
            appearance: Appearance::default(),
            system_scheme: None,
            theme_override: Some(false),
            theme_signal: ThemeSignal::off(),
            window_tags: false,
            lang_override: Some("en".into()),
            i18n,
            icons: Icons::sandboxed(scratch.path()),
            shot_images: Default::default(),
            icon_theme_reads: 0,
            icon_theme_applied: 0,
            sources: SourcesState::default(),
            catalog: CatalogState::Ready(Arc::new(crate::ui::test_snapshot("en"))),
            catalog_builder: None,
            catalog_epoch: 0,
            appstream: Arc::new(AppStreamSource::qa(scratch.path().join("appstream"))),
            editorial: Arc::new(EditorialSource::qa(scratch.path().join("editorial"))),
            aur: Arc::new(crate::aur::AurSource::none()),
            level,
            _level_watch: None,
            open,
            bar,
            notice: None,
            link_reads: LinkReads::default(),
            qa_signature: None,
            qa_date: None,
            runners,
            planner: Some(Planner {
                backend: backend.clone(),
                pacman: None,
            }),
            updates: crate::ui::updates::Listed::default(),
            updates_read: 0,
            badge: badge::Badge::new(crate::state_dir::StateDir::Refuse),
            actions: ActionsState::default(),
            actions_since: Instant::now(),
            action_sweep: 0.0,
            activity: crate::ui::activity::State::default(),
            reviews: Reviews::default(),
            aur_flow: None,
            aur_pick: None,
            switch: None,
            switch_end: None,
            queue: None,
            queue_end: None,
            installs: super::update_queue::Installs::default(),
            // No test reaches polkit: what a revoke finds is the test's.
            authority: Arc::new(crate::bus::polkit::fake::FakeAuthority::keeping(&[])),
            revoke_ticket: 0,
            revoke_answer: None,
            state_dir: crate::state_dir::StateDir::Refuse,
            aur_epoch: 0,
            // No test reaches the AUR: a test that opens a flow sets its own.
            aur_preparer: Arc::new(crate::ui::review::aur_confirm::tests::Offline),
            // The AUR install entry point is there: a test of its absence
            // takes it away.
            install_aur: true,
            // No test reaches the AUR's archive: a test of its check sets
            // its own checker.
            catalogue: super::aur_catalogue::Catalogue::refusing(),
            #[cfg(feature = "net")]
            consent: crate::net::consent::ConsentCells::new(),
            // No test reads the real cache: a test of the screenshots
            // sets its own.
            #[cfg(feature = "net")]
            shots: super::shots_flow::ShotLoader::new(crate::cache_dir::CacheDir::Refuse),
            // No test reaches NetworkManager: offline, no list is
            // refreshed; a test of the refresh sets its own network.
            #[cfg(feature = "net")]
            network: Arc::new(
                crate::sources::updates::db_refresh::fixture::FixtureNetwork::offline(),
            ),
            // No test reads the real Flathub file or the person's Flatpak
            // folder: a test of the Flathub card sets its own.
            #[cfg(feature = "net")]
            flathub_ui: super::flathub_flow::FlathubUi::for_tests(),
            // No test starts Settings: a fixture records the start.
            sources_screen: super::sources_flow::SourcesScreen::new(
                crate::process::FixtureExec::new().into_exec(),
            ),
            // No test starts an app: a fixture records the start.
            launches: super::launch_flow::Launches::new(
                crate::process::FixtureExec::new().into_exec(),
            ),
            #[cfg(feature = "net")]
            flatpak: super::flatpak_catalog::FlatpakState::for_tests(),
            closing: Closing::default(),
            qa_review: None,
            #[cfg(debug_assertions)]
            qa_confirm_wanted: false,
            #[cfg(debug_assertions)]
            qa_confirm_for: None,
            #[cfg(debug_assertions)]
            qa_queue: None,
        };
        Self {
            app,
            backend,
            _scratch: scratch,
        }
    }

    /// Every plan runs through a script.
    pub(super) fn scripted() -> (Self, Script) {
        let backend = Arc::new(pacman_like(SimCapabilities::ALL));
        let (runner, script) = scripted(backend);
        (Self::new(Runners::Test(runner)), script)
    }

    /// An app of the catalog to install.
    pub(super) fn item(&self) -> ItemId {
        let Catalog::Ready(snapshot) = self.app.catalog.view() else {
            unreachable!("the bench's catalog is ready");
        };
        snapshot
            .items
            .iter()
            .find(|item| item.card == Card::Install && !item.kind.is_system())
            .expect("an app to install")
            .id
            .clone()
    }

    pub(super) fn plan(&self) -> Transaction {
        self.backend
            .plan_install(&[name("vlc")], &CancelToken::new())
            .unwrap()
    }

    pub(super) fn subject(&self) -> Subject {
        Subject {
            origin: Origin::Item(self.item()),
            intent: Intent::Install(vec![name("vlc")]),
            planner: self.app.planner.clone().unwrap(),
        }
    }

    /// Opens a review whose plan is made: its Confirm is live.
    fn ready(&mut self) -> ReviewId {
        let (subject, plan) = (self.subject(), self.plan());
        self.app
            .reviews
            .start_ready("VLC".into(), Level::Basic, subject, plan)
    }

    pub(super) fn send(&mut self, message: Message) {
        let _ = self.app.update(message);
    }

    fn confirm(&mut self, review: ReviewId) {
        self.send(Message::Action(ActionMsg::Confirm(review)));
    }

    pub(super) fn count(&self) -> usize {
        self.app.actions.view().actions().count()
    }

    fn only(&self) -> ActionId {
        let mut ids = self.app.actions.view().actions().map(|a| a.id().clone());
        let id = ids.next().expect("an action");
        assert!(ids.next().is_none());
        id
    }

    pub(super) fn feed(&mut self, id: &ActionId, event: Event<crate::planner::engine::Ended>) {
        self.send(Message::Action(ActionMsg::Event(
            id.clone(),
            Delivery::new(event),
        )));
    }
}

/// Confirm queues the reviewed plan, once: the press takes the plan out of
/// the review, so a second press (or a stale message) gets nothing. Fails
/// on a window whose Confirm did nothing.
#[test]
fn confirm_enqueues_once() {
    let (mut bench, _script) = Bench::scripted();
    let review = bench.ready();
    bench.confirm(review);
    assert_eq!(bench.count(), 1);
    let id = bench.only();
    assert!(bench.app.actions.of_item(&bench.item()).is_some());
    assert!(bench.app.actions.any_live());
    bench.confirm(review);
    assert_eq!(bench.count(), 1);
    // The sheet closed: the app page shows the action.
    assert!(!bench.app.reviews.is_open());
    assert_eq!(bench.only(), id);
}

/// A real build's confirm goes through the runner its elevation gives:
/// this sim plan is no pacman plan, so its runner refuses, and the action
/// is still queued and ends with the refusal (never a fallback).
#[test]
fn a_real_build_queues_through_its_runner() {
    let mut bench = Bench::new(Runners::of(Elevation::Helper {
        program: "/nonexistent/fake-pkexec".into(),
        sandbox: "/nonexistent/root".into(),
    }));
    let review = bench.ready();
    bench.confirm(review);
    assert_eq!(bench.count(), 1);
}

/// A build that may run nothing queues nothing, whatever sent the
/// Confirm: the button is off, and a forged message is dropped too.
#[test]
fn a_build_that_runs_nothing_queues_nothing() {
    let mut bench = Bench::new(Runners::Refuse);
    let review = bench.ready();
    bench.confirm(review);
    assert_eq!(bench.count(), 0);
    // The review stays, its plan untouched.
    let open = bench.app.reviews.open().expect("still open");
    assert!(matches!(open.plan(), Plan::Done(_)));
}

#[test]
fn the_progress_review_follows_the_action_it_queued() {
    let (mut bench, _script) = Bench::scripted();
    bench.app.look.review = review::Layout::Progress;
    let review = bench.ready();
    bench.confirm(review);
    let id = bench.only();
    let open = bench.app.reviews.open().expect("the review stays");
    assert!(matches!(open.plan(), Plan::Started(_, Some(shown)) if *shown == id));
}

/// The name of every message variant: no wildcard, so a new message is a
/// build error here until the fuzz below sends it.
fn variant(message: &Message) -> &'static str {
    match message {
        Message::Navigate(..) => "Navigate",
        Message::Back => "Back",
        Message::Forward => "Forward",
        Message::BackTo(_) => "BackTo",
        Message::Left(..) => "Left",
        Message::SearchChanged(_) => "SearchChanged",
        Message::SearchCleared => "SearchCleared",
        Message::SearchKey(_) => "SearchKey",
        Message::Shortcut(_) => "Shortcut",
        Message::FocusMoved(_) => "FocusMoved",
        Message::FocusNav(_) => "FocusNav",
        Message::ToggleMoreResults => "ToggleMoreResults",
        Message::ShowMore(_) => "ShowMore",
        Message::Refine(_) => "Refine",
        Message::Offer(..) => "Offer",
        Message::Inert => "Inert",
        Message::Launch(launch) => match launch {
            LaunchMsg::Start(_) => "Launch::Start",
            LaunchMsg::Ended(..) => "Launch::Ended",
        },
        Message::Action(action) => match action {
            ActionMsg::Review(..) => "Action::Review",
            ActionMsg::Planned(..) => "Action::Planned",
            ActionMsg::ToggleDetails => "Action::ToggleDetails",
            ActionMsg::Confirm(_) => "Action::Confirm",
            ActionMsg::CloseReview => "Action::CloseReview",
            ActionMsg::ReviewClosed => "Action::ReviewClosed",
            ActionMsg::Event(..) => "Action::Event",
            ActionMsg::Cancel(_) => "Action::Cancel",
            ActionMsg::SeeNewPlan(_) => "Action::SeeNewPlan",
            ActionMsg::Retry(_) => "Action::Retry",
            ActionMsg::UpdateKeys(..) => "Action::UpdateKeys",
            ActionMsg::Dismiss(_) => "Action::Dismiss",
            #[cfg(feature = "net")]
            ActionMsg::ReviewFlatpak(..) => "Action::ReviewFlatpak",
            #[cfg(feature = "net")]
            ActionMsg::FlatpakOnlyMe(..) => "Action::FlatpakOnlyMe",
            #[cfg(feature = "net")]
            ActionMsg::ReviewEverything => "Action::ReviewEverything",
            #[cfg(feature = "net")]
            ActionMsg::PlannedBeside(..) => "Action::PlannedBeside",
        },
        Message::Activity(activity) => match activity {
            ActivityMsg::Open => "Activity::Open",
            ActivityMsg::OpenSheet => "Activity::OpenSheet",
            ActivityMsg::CloseSheet => "Activity::CloseSheet",
            ActivityMsg::ToggleDetails(_) => "Activity::ToggleDetails",
            ActivityMsg::Log(..) => "Activity::Log",
        },
        Message::Aur(aur) => match aur {
            AurFlowMsg::Picker(..) => "Aur::Picker",
            AurFlowMsg::Variant(_) => "Aur::Variant",
            AurFlowMsg::Prepared(..) => "Aur::Prepared",
            AurFlowMsg::Review(_) => "Aur::Review",
            AurFlowMsg::Proceed => "Aur::Proceed",
            AurFlowMsg::ToggleDetails => "Aur::ToggleDetails",
            AurFlowMsg::Answer(..) => "Aur::Answer",
            AurFlowMsg::Retry => "Aur::Retry",
            AurFlowMsg::Close => "Aur::Close",
            AurFlowMsg::Closed => "Aur::Closed",
        },
        Message::Catalogue(catalogue) => match catalogue {
            CatalogueMsg::Checked(_) => "Catalogue::Checked",
            CatalogueMsg::Retry => "Catalogue::Retry",
        },
        Message::Shots(shots) => match shots {
            ShotsMsg::Allow => "Shots::Allow",
            ShotsMsg::Loaded(..) => "Shots::Loaded",
        },
        Message::Switch(switch) => match switch {
            crate::ui::switch::SwitchMsg::Ask(..) => "Switch::Ask",
            crate::ui::switch::SwitchMsg::Proceed => "Switch::Proceed",
            crate::ui::switch::SwitchMsg::Dismiss => "Switch::Dismiss",
            crate::ui::switch::SwitchMsg::EndClosed => "Switch::EndClosed",
        },
        Message::Queue(queue) => match queue {
            QueueMsg::Start(_) => "Queue::Start",
            QueueMsg::Stop => "Queue::Stop",
            QueueMsg::Retry => "Queue::Retry",
            QueueMsg::EndClosed => "Queue::EndClosed",
            QueueMsg::Revoked(..) => "Queue::Revoked",
        },
        Message::Sources(sources) => match sources {
            crate::ui::sources::SourcesMsg::AddFlatpak => "Sources::AddFlatpak",
            crate::ui::sources::SourcesMsg::OpenSettings => "Sources::OpenSettings",
            #[cfg(feature = "net")]
            crate::ui::sources::SourcesMsg::FlatpakDetected(_) => "Sources::FlatpakDetected",
        },
        #[cfg(feature = "net")]
        Message::Flathub(_) => "Flathub",
        #[cfg(feature = "net")]
        Message::FlatpakRead(_) => "FlatpakRead",
        #[cfg(feature = "net")]
        Message::FlatpakRefreshed(_) => "FlatpakRefreshed",
        #[cfg(feature = "net")]
        Message::FlatpakUpdatesRead(..) => "FlatpakUpdatesRead",
        #[cfg(feature = "net")]
        Message::DbRefreshed => "DbRefreshed",
        Message::FiltersOpen(_) => "FiltersOpen",
        Message::SkeletonTick(_) => "SkeletonTick",
        Message::ActionTick(_) => "ActionTick",
        Message::Frame => "Frame",
        Message::Chrome(_) => "Chrome",
        Message::ResizeWindow(_) => "ResizeWindow",
        Message::Close(_) => "Close",
        Message::WindowClosed(_) => "WindowClosed",
        Message::AppearanceChanged(_) => "AppearanceChanged",
        Message::SystemColorSchemeChanged(_) => "SystemColorSchemeChanged",
        Message::Done => "Done",
        Message::IconsChanged => "IconsChanged",
        Message::IconThemeRead(..) => "IconThemeRead",
        Message::SourcesUpdated(_) => "SourcesUpdated",
        Message::CatalogBuilt(..) => "CatalogBuilt",
        Message::Incoming(_) => "Incoming",
        Message::FlatpakRefRead(..) => "FlatpakRefRead",
        Message::NoticeClosed => "NoticeClosed",
        Message::LevelChanged(_) => "LevelChanged",
        Message::UpdatesRead(..) => "UpdatesRead",
    }
}

/// Every message the window takes (each action message too) but a Confirm
/// of the review on screen: a stale review's Confirm, the events of an
/// action that is not there, a link, a window event.
fn every_message_but_the_live_confirm(bench: &Bench, stale: ReviewId) -> Vec<Message> {
    let item = bench.item();
    let stranger: ActionId = "0123456789abcdef0123456789abcdef".parse().unwrap();
    let app: AppId = "org.videolan.VLC".parse().unwrap();
    let plan: Arc<planning::PlanResult> = Arc::new(Ok(bench.plan()));
    let action = Message::Action;
    let no_pacman = SourcesUpdate {
        config: Arc::new(EffectiveConfig {
            config: StoreConfig::default(),
            locks: LockState::Free,
            problems: Problems::default(),
        }),
        config_followed: false,
        sources: Err(RegistryError::Duplicate(SourceId::Pacman)),
    };
    let mut messages = vec![
        Message::Navigate(Route::Installed, None),
        Message::Back,
        Message::Forward,
        Message::BackTo(Route::Discover),
        Message::Left(Move::To(Route::App(item.clone()), None), None),
        Message::SearchChanged("vlc".into()),
        Message::SearchCleared,
        Message::SearchKey(SearchFieldKey::Enter),
        Message::Shortcut(Shortcut::Open(MainScreen::Installed)),
        Message::Shortcut(Shortcut::Open(MainScreen::Updates)),
        Message::Shortcut(Shortcut::Escape),
        Message::FocusMoved(iced::Rectangle::default()),
        Message::FocusNav(components::FocusDirection::Next),
        Message::ToggleMoreResults,
        Message::ShowMore(Route::Discover),
        Message::Refine(crate::ui::refine::Refine::FreeOnly(true)),
        Message::Offer(item.clone(), SourceId::Pacman),
        Message::Inert,
        // « Ouvrir » starts an app at most, never queues an action.
        Message::Launch(LaunchMsg::Start(item.clone())),
        Message::Launch(LaunchMsg::Ended(
            item.clone(),
            "Demo".into(),
            Err(crate::process::LaunchError::NoSession),
        )),
        // The Sources screen: « Activer Flatpak » opens a review at most,
        // « Gérer les sources » starts Settings (a fixture here).
        Message::Sources(crate::ui::sources::SourcesMsg::AddFlatpak),
        Message::Sources(crate::ui::sources::SourcesMsg::OpenSettings),
        action(ActionMsg::Review(
            Intent::Install(vec![name("vlc")]),
            Origin::Item(item.clone()),
        )),
        action(ActionMsg::Planned(stale, plan)),
        action(ActionMsg::ToggleDetails),
        action(ActionMsg::Confirm(stale)),
        action(ActionMsg::CloseReview),
        action(ActionMsg::ReviewClosed),
        action(ActionMsg::Event(
            stranger.clone(),
            Delivery::new(Event::Progress(Progress::WaitingForLock)),
        )),
        action(ActionMsg::Event(
            stranger.clone(),
            Delivery::new(Event::Done(Err(StoreError::Cancelled))),
        )),
        action(ActionMsg::Cancel(stranger.clone())),
        action(ActionMsg::SeeNewPlan(stranger.clone())),
        action(ActionMsg::Retry(stranger.clone())),
        action(ActionMsg::UpdateKeys(
            stranger.clone(),
            crate::planner::aur_runner::AskId(1),
        )),
        Message::Aur(AurFlowMsg::Picker(
            item.clone(),
            crate::ui::variant_picker::PickerMsg::Install,
        )),
        Message::Aur(AurFlowMsg::Variant(
            crate::catalog::community::VariantKind::Binary,
        )),
        Message::Aur(AurFlowMsg::Prepared(
            1,
            Err(Arc::new(
                crate::ui::review::aur_confirm::prepare::PrepareFailure::NoNetwork,
            )),
        )),
        Message::Aur(AurFlowMsg::Review(crate::ui::review::aur::AurMsg::Build)),
        Message::Aur(AurFlowMsg::ToggleDetails),
        Message::Aur(AurFlowMsg::Answer(
            stranger.clone(),
            crate::planner::aur_runner::AurAnswer::Confirm(crate::planner::aur_runner::AskId(1)),
        )),
        Message::Aur(AurFlowMsg::Retry),
        Message::Aur(AurFlowMsg::Close),
        Message::Aur(AurFlowMsg::Closed),
        action(ActionMsg::Dismiss(stranger.clone())),
        Message::Activity(ActivityMsg::Open),
        Message::Activity(ActivityMsg::OpenSheet),
        Message::Activity(ActivityMsg::CloseSheet),
        Message::Activity(ActivityMsg::Log(
            stranger.clone(),
            hyprnux_ui::components::LogViewEvent::CopyAll,
        )),
        Message::Activity(ActivityMsg::ToggleDetails(stranger)),
        Message::Catalogue(CatalogueMsg::Checked(crate::aur::check::End::Offline)),
        Message::Catalogue(CatalogueMsg::Retry),
        // « Afficher les images », and a picture no page asked for.
        Message::Shots(ShotsMsg::Allow),
        Message::Shots(ShotsMsg::Loaded(
            1,
            "https://img.example.org/shot.png".into(),
            Some(iced::widget::image::Handle::from_rgba(1, 1, vec![255; 4])),
        )),
        Message::Switch(crate::ui::switch::SwitchMsg::Ask(
            item.clone(),
            SourceId::Aur,
        )),
        Message::Switch(crate::ui::switch::SwitchMsg::Proceed),
        Message::Switch(crate::ui::switch::SwitchMsg::Dismiss),
        Message::Switch(crate::ui::switch::SwitchMsg::EndClosed),
        Message::Queue(QueueMsg::Start(Scope::Everything)),
        Message::Queue(QueueMsg::Start(Scope::Community)),
        Message::Queue(QueueMsg::Start(Scope::One(name("zqxpaint")))),
        Message::Queue(QueueMsg::Stop),
        Message::Queue(QueueMsg::Retry),
        Message::Queue(QueueMsg::EndClosed),
        Message::FiltersOpen(true),
        Message::SkeletonTick(Instant::now()),
        Message::ActionTick(Instant::now()),
        Message::Frame,
        Message::Chrome(chrome::Msg::Dispatched(Err("no compositor".into()))),
        Message::ResizeWindow(iced::window::Direction::North),
        Message::Close(CloseMsg::Request),
        Message::Close(CloseMsg::Stay),
        Message::Close(CloseMsg::Activity),
        Message::Close(CloseMsg::CloseNow),
        Message::WindowClosed(iced::window::Id::unique()),
        Message::AppearanceChanged(Box::default()),
        Message::SystemColorSchemeChanged(ColorScheme::Light),
        Message::Done,
        Message::IconsChanged,
        Message::IconThemeRead(1, "hicolor".into()),
        Message::CatalogBuilt(7, Arc::new(crate::ui::test_snapshot("en"))),
        Message::Incoming(Incoming {
            request: Some(OpenRequest::App(app)),
            token: None,
        }),
        Message::FlatpakRefRead(1, Err(Refusal::Unreadable)),
        Message::NoticeClosed,
        Message::LevelChanged(Level::Advanced),
        Message::UpdatesRead(0, None),
        Message::UpdatesRead(1, Some(Arc::new(crate::ui::updates::Pending::default()))),
    ];
    #[cfg(feature = "net")]
    messages.extend([
        action(ActionMsg::ReviewFlatpak(
            Intent::Install(vec![name("vlc")]),
            Origin::Item(item.clone()),
            "flathub".parse().unwrap(),
            crate::ident::FlatpakInstallation::System,
        )),
        action(ActionMsg::FlatpakOnlyMe(stale, true)),
        // « Tout mettre à jour » with Flatpak apps opens a review at most,
        // and a Flatpak plan beside a stale review is dropped.
        action(ActionMsg::ReviewEverything),
        action(ActionMsg::PlannedBeside(stale, Arc::new(Ok(bench.plan())))),
        Message::FlatpakUpdatesRead(
            1,
            crate::ui::updates::model::FlatpakLists {
                mine: crate::ui::updates::model::FlatpakListed::Read(Vec::new()),
                everyone: crate::ui::updates::model::FlatpakListed::Unread,
            },
        ),
        Message::Flathub(crate::ui::welcome::FlathubMsg::Dismiss),
        // « Activer Flatpak » opens a review at most: its confirm queues.
        Message::Flathub(crate::ui::welcome::FlathubMsg::Enable),
        Message::Flathub(crate::ui::welcome::FlathubMsg::Detected(None)),
        Message::Sources(crate::ui::sources::SourcesMsg::FlatpakDetected(None)),
        Message::FlatpakRead(Arc::new(super::flatpak_catalog::FlatpakRead::for_tests(1))),
        Message::FlatpakRefreshed(true),
        // The end of a refresh of pacman's lists does nothing itself.
        Message::DbRefreshed,
    ]);
    // Last: it loses pacman, and the catalog with it.
    messages.push(Message::SourcesUpdated(Arc::new(no_pacman)));
    messages
}

/// The message set covers every variant: Flatpak's nine (the review of a
/// Flatpak app, the "only me" choice, the card, a read of the apps, the
/// refresh, « Tout mettre à jour » with the Flatpak apps, their plan beside
/// the system's, the read of their updates and the Sources screen's
/// detection) and the end of a refresh of pacman's lists come with `net`.
const VARIANTS: usize = if cfg!(feature = "net") { 88 } else { 78 };

/// Nothing that reaches the window queues an action but the Confirm of
/// the review on screen, with its plan made: not a link, not another
/// launch, not a stale Confirm, not an action's event or button. Each
/// message alone over a fresh window, then all of them in a row.
#[test]
fn incoming_never_enqueues() {
    let fresh = || {
        let (mut bench, script) = Bench::scripted();
        let stale = bench.ready();
        let live = bench.ready();
        (bench, script, stale, live)
    };
    let (bench, _script, stale, _) = fresh();
    let all = every_message_but_the_live_confirm(&bench, stale);
    let covered: BTreeSet<&str> = all.iter().map(variant).collect();
    assert_eq!(covered.len(), VARIANTS, "{covered:?}");

    for index in 0..all.len() {
        let (mut bench, _script, stale, _) = fresh();
        let message = every_message_but_the_live_confirm(&bench, stale).remove(index);
        let name = variant(&message);
        bench.send(message);
        assert_eq!(bench.count(), 0, "{name} queued an action");
    }

    let (mut bench, _script, stale, _) = fresh();
    for message in every_message_but_the_live_confirm(&bench, stale) {
        let name = variant(&message);
        bench.send(message);
        assert_eq!(bench.count(), 0, "{name} queued an action");
    }
}

/// No message makes the engine stop taking actions (it does only on a
/// request to close the window that finds something to stop, and nothing
/// runs here): after every message, a Confirm still queues.
#[test]
fn no_message_requests_close() {
    let (mut bench, _script) = Bench::scripted();
    let stale = bench.ready();
    // Taken before: the sweep ends by losing pacman, and the catalog with it.
    let (subject, plan) = (bench.subject(), bench.plan());
    for message in every_message_but_the_live_confirm(&bench, stale) {
        bench.send(message);
    }
    assert!(!matches!(bench.app.catalog.view(), Catalog::Ready(_)));
    let review = bench
        .app
        .reviews
        .start_ready("VLC".into(), Level::Basic, subject, plan);
    bench.confirm(review);
    assert_eq!(bench.count(), 1);
}

/// A plan found changed in the queue is never run: the action ends, the
/// window waits for « Voir le nouveau plan », which only opens the review
/// of the new plan; its own Confirm queues a new action.
#[test]
fn plan_changed_requires_click() {
    let (mut bench, _script) = Bench::scripted();
    let review = bench.ready();
    bench.confirm(review);
    let id = bench.only();
    let fresh = bench.plan();
    bench.feed(
        &id,
        Event::Done(Err(StoreError::PlanChanged(Box::new(fresh.clone())))),
    );
    let state = bench.app.actions.get(&id).unwrap().action.state().clone();
    assert!(matches!(
        state,
        ActionState::Failed(Failure::PlanChanged(_))
    ));
    // Nothing opened by itself.
    assert!(!bench.app.reviews.is_open());
    assert_eq!(bench.count(), 1);

    bench.send(Message::Action(ActionMsg::SeeNewPlan(id.clone())));
    let open = bench.app.reviews.open().expect("the new plan's review");
    assert!(
        matches!(open.plan(), Plan::Done(result) if matches!(result.as_ref(), Ok(plan) if *plan == fresh))
    );
    let new_review = open.id();
    assert_eq!(bench.count(), 1, "seeing the plan queues nothing");

    bench.confirm(new_review);
    assert_eq!(bench.count(), 2);
}

/// « Mettre à jour les clés » answers the keyring question the window
/// shows, once: nothing is answered when the offer arrives, nor for a
/// question not shown, nor twice, nor after Cancel. Fails if the offer is
/// answered without the click, or a stale click is taken.
#[test]
fn update_keys_answers_the_offer_shown_once_and_only_on_the_click() {
    use crate::planner::aur_runner::AskId;
    use crate::planner::PasswordStep;

    let reach = |bench: &mut Bench| {
        let review = bench.ready();
        bench.confirm(review);
        let id = bench
            .app
            .actions
            .view()
            .actions()
            .last()
            .map(|action| action.id().clone())
            .unwrap();
        for step in [PasswordStep::Asked, PasswordStep::Given] {
            bench.feed(&id, Event::Progress(Progress::Password(step)));
        }
        id
    };
    let update_keys = |id: &ActionId, ask| Message::Action(ActionMsg::UpdateKeys(id.clone(), ask));
    let shows_the_button = |bench: &Bench, id: &ActionId| {
        let en = crate::i18n::I18n::builtin_for("en");
        let shown = bench.app.actions.get(id).unwrap();
        crate::ui::action_panel::Panel::of(shown, &en, Level::Basic)
            .keyring
            .is_some()
    };
    let (mut bench, _script) = Bench::scripted();
    let id = reach(&mut bench);
    // Before the offer, nothing to answer.
    bench.send(update_keys(&id, AskId(5)));
    bench.feed(
        &id,
        Event::Progress(Progress::KeyringOffer {
            ask: AskId(5),
            repair: false,
        }),
    );
    assert!(shows_the_button(&bench, &id));
    assert!(bench.app.actions.keyring_answers.is_empty(), "no click yet");
    bench.send(update_keys(&id, AskId(6)));
    assert!(
        bench.app.actions.keyring_answers.is_empty(),
        "another question"
    );
    bench.send(update_keys(&id, AskId(5)));
    bench.send(update_keys(&id, AskId(5)));
    assert_eq!(bench.app.actions.keyring_answers, [(id.clone(), AskId(5))]);
    assert!(!shows_the_button(&bench, &id));

    // Cancel instead: never an answer, and no button left to press.
    let (mut bench, _script) = Bench::scripted();
    let id = reach(&mut bench);
    bench.feed(
        &id,
        Event::Progress(Progress::KeyringOffer {
            ask: AskId(2),
            repair: false,
        }),
    );
    bench.send(Message::Action(ActionMsg::Cancel(id.clone())));
    assert!(!shows_the_button(&bench, &id));
    bench.send(update_keys(&id, AskId(2)));
    assert!(bench.app.actions.keyring_answers.is_empty());
    assert_eq!(bench.count(), 1);
}

/// « Réessayer » opens a new review, planned again; it queues nothing.
#[test]
fn retry_opens_a_review_and_queues_nothing() {
    let (mut bench, _script) = Bench::scripted();
    let review = bench.ready();
    bench.confirm(review);
    let id = bench.only();
    bench.feed(
        &id,
        Event::Done(Err(StoreError::Helper(
            crate::planner::HelperFailure::AuthFailed,
        ))),
    );
    bench.send(Message::Action(ActionMsg::Retry(id)));
    let open = bench.app.reviews.open().expect("a new review");
    assert!(matches!(open.plan(), Plan::Planning));
    assert_eq!(bench.count(), 1);
}

/// The system's update, confirmed from the Updates screen with its list
/// read, ended on `failure`, in `lang`.
fn system_update_ended(lang: &str, failure: crate::planner::HelperFailure) -> (Bench, ActionId) {
    use crate::backend::traits::{UpdateScope, Updater};

    let (mut bench, _script) = Bench::scripted();
    bench.app.i18n = I18n::builtin_for(lang);
    bench.app.lang_override = Some(lang.into());
    bench.app.browsing = Browsing::new(History::new(Route::Updates));
    let listed = updates::model::read(bench.backend.as_ref(), None, None, &CancelToken::new());
    bench.app.updates = updates::Listed::Read(Arc::new(listed.unwrap()));
    bench.send(Message::Action(ActionMsg::Review(
        Intent::Update(UpdateScope::All),
        Origin::System,
    )));
    let review = bench.app.reviews.open().expect("the update's review").id();
    let plan = bench
        .backend
        .plan_update(&UpdateScope::All, &CancelToken::new())
        .unwrap();
    bench.send(Message::Action(ActionMsg::Planned(
        review,
        Arc::new(Ok(plan)),
    )));
    bench.confirm(review);
    let id = bench.only();
    bench.feed(&id, Event::Done(Err(StoreError::Helper(failure))));
    (bench, id)
}

/// The window as `bench` draws it, 1200 by 800.
fn window(bench: &Bench) -> iced_test::Simulator<'_, Message> {
    iced_test::Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1200.0, 800.0),
        bench.app.view(bench.app.window_id),
    )
}

/// A keys failure under « Tout mettre à jour » shows one button: the end's
/// sentence stays, with its close button, and « Réessayer » is gone, fr and
/// en, on the Updates screen and under « Mettre à jour le système » on the
/// Installed one. « Tout mettre à jour » opens the system's update review
/// again. A refused password keeps its Retry. Fails while the keys failure
/// still draws Retry beside « Tout mettre à jour ».
#[test]
fn a_keys_failure_under_update_everything_shows_one_button() {
    use crate::backend::traits::UpdateScope;
    use crate::planner::HelperFailure;

    for lang in ["fr", "en"] {
        let i18n = I18n::builtin_for(lang);
        let (retry, everything, installed_update) = (
            i18n.t(keys::ACTION_RETRY),
            i18n.t(keys::UPDATES_ALL),
            i18n.t(keys::INSTALLED_UPDATE_SYSTEM),
        );
        for failure in [
            HelperFailure::KeyringNeeded,
            HelperFailure::KeyringUpdated,
            HelperFailure::KeyringUncertain,
        ] {
            let label = format!("{lang} {failure:?}");
            let (mut bench, id) = system_update_ended(lang, failure);
            let shown = bench.app.actions.get(&id).unwrap();
            let sentence = crate::ui::action_panel::Panel::of(shown, &i18n, Level::Basic)
                .end
                .expect("an end")
                .text;
            {
                let mut ui = window(&bench);
                assert!(ui.find(retry.as_str()).is_err(), "{label}: no Retry");
                assert!(ui.find(everything.as_str()).is_ok(), "{label}");
                assert!(
                    ui.find(sentence.as_str()).is_ok(),
                    "{label}: the sentence stays"
                );
            }
            bench.app.browsing = Browsing::new(History::new(Route::Installed));
            {
                let mut ui = window(&bench);
                assert!(ui.find(installed_update.as_str()).is_ok(), "{label}");
                assert!(ui.find(retry.as_str()).is_err(), "{label}: Installed");
            }
            bench.app.browsing = Browsing::new(History::new(Route::Updates));
            let sent: Vec<Message> = {
                let mut ui = window(&bench);
                ui.click(everything.as_str())
                    .expect("the button can be pressed");
                ui.into_messages().collect()
            };
            assert!(!sent.is_empty(), "{label}");
            for message in sent {
                bench.send(message);
            }
            let open = bench.app.reviews.open().expect("the update's review again");
            assert_eq!(open.intent(), &Intent::Update(UpdateScope::All), "{label}");
            assert_eq!(bench.count(), 1, "{label}: nothing queued before Confirm");
        }
        // Not a keys failure: its Retry stays as it was.
        let (bench, _) = system_update_ended(lang, HelperFailure::AuthFailed);
        assert!(window(&bench).find(retry.as_str()).is_ok(), "{lang}");
    }
}

/// A keys failure where no page button starts it again keeps « Réessayer »:
/// an app's install, on its page, on its button and in its panel. Fails if
/// the keys failure loses the panel's Retry everywhere.
#[test]
fn a_keys_failure_without_update_everything_keeps_retry() {
    for lang in ["fr", "en"] {
        let i18n = I18n::builtin_for(lang);
        let retry = i18n.t(keys::ACTION_RETRY);
        let (mut bench, _script) = Bench::scripted();
        bench.app.i18n = I18n::builtin_for(lang);
        bench.app.lang_override = Some(lang.into());
        let item = bench.item();
        bench.app.browsing = Browsing::new(History::new(Route::App(item)));
        let review = bench.ready();
        bench.confirm(review);
        let id = bench.only();
        bench.feed(
            &id,
            Event::Done(Err(StoreError::Helper(
                crate::planner::HelperFailure::KeyringNeeded,
            ))),
        );
        let mut ui = window(&bench);
        assert!(
            ui.find(i18n.t(keys::UPDATES_ALL).as_str()).is_err(),
            "{lang}"
        );
        // The app's button and, under it, its panel: the second Retry
        // drawn is the panel's.
        let mut seen = 0;
        let second = ui.find(
            |candidate: iced_test::selector::Candidate<'_>| match candidate {
                iced_test::selector::Candidate::Text { content, .. } if content == retry => {
                    seen += 1;
                    (seen == 2).then_some(())
                }
                _ => None,
            },
        );
        assert!(
            second.is_ok(),
            "{lang}: Retry stays on the button and the panel"
        );
    }
}

/// The bench under the simulation of `fixture` (one that never holds).
#[cfg(debug_assertions)]
fn simulated(fixture: &str) -> Bench {
    use crate::private_dir::RuntimeDirError;
    use crate::runners::sim_script::SimKit;

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sim")
        .join(fixture);
    let kit = SimKit::load(&path, || Err(RuntimeDirError::Unset)).unwrap();
    Bench::new(Runners::Sim(kit))
}

/// Whether the whole window, as `bench` draws it, shows `text`.
#[cfg(debug_assertions)]
fn window_shows(bench: &Bench, text: &str) -> bool {
    let mut ui = iced_test::Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1200.0, 800.0),
        bench.app.view(bench.app.window_id),
    );
    ui.find(text).is_ok()
}

/// A simulation says so on every page, over the review sheet and the
/// review dialog, and Advanced names its scenario; a run that is not one
/// says nothing. Fails if a page, or a sheet, draws without the banner.
#[cfg(debug_assertions)]
#[test]
fn banner_on_every_route() {
    let banner = "Simulation mode: nothing is really installed";
    let mut bench = simulated("stale.json");
    let app_page = Route::App(bench.item());
    let routes = [
        Route::Discover,
        Route::Category(crate::catalog::categories::Category::Internet),
        Route::Installed,
        Route::System,
        Route::Search,
        Route::Sources,
        app_page.clone(),
    ];
    for route in routes {
        bench.app.browsing = Browsing::new(History::new(route.clone()));
        assert!(window_shows(&bench, banner), "{route:?}");
    }

    // Over the review, as a sheet and as a dialog.
    bench.app.browsing = Browsing::new(History::new(app_page));
    let review = bench.ready();
    assert!(bench.app.reviews.is_open());
    assert!(window_shows(&bench, banner));
    assert!(window_shows(&bench, "Before you continue"));
    bench.app.look.review = review::Layout::Dialog;
    assert!(window_shows(&bench, banner));
    let _ = review;

    // Advanced names the scenario; Basic does not.
    assert!(!window_shows(&bench, "Scenario: "));
    bench.app.level = Level::Advanced;
    let scenario = format!(
        "{banner}\nScenario: {}",
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/sim/stale.json")
            .display()
    );
    assert!(window_shows(&bench, &scenario));

    // Not a simulation: no banner.
    let (bench, _script) = Bench::scripted();
    assert!(!window_shows(&bench, banner));
}

/// A simulation confirms with its script in every lane, and plans with
/// its sim: the app's confirm reaches the script (whose plan here ends
/// stale), never pacman's runner.
#[cfg(debug_assertions)]
#[test]
fn a_simulation_confirms_through_its_script() {
    let mut bench = simulated("stale.json");
    assert_eq!(bench.app.runners.can_confirm(), Ok(()));
    let review = bench.ready();
    bench.confirm(review);
    assert_eq!(bench.count(), 1);
}

/// « Mettre à jour le système » on the Installed screen, while the list
/// says something waits, opens the review of the whole system's update,
/// from the system; its confirm queues one action shown apart from every
/// app. A build that runs nothing still shows the button and the review,
/// with the confirm off, as an install. Fails if the update is filed under
/// an app, or queued without a review.
#[test]
fn the_system_update_goes_from_the_installed_screen_through_its_review() {
    use crate::backend::traits::{UpdateScope, Updater};

    let shows = |bench: &Bench, text: &str| {
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1200.0, 800.0),
            bench.app.view(bench.app.window_id),
        );
        ui.find(text).is_ok()
    };
    for runs in [true, false] {
        let (mut bench, _script) = Bench::scripted();
        if !runs {
            bench.app.runners = Runners::Refuse;
        }
        bench.app.browsing = Browsing::new(History::new(Route::Installed));
        // Not before the list is read: what waits is not known yet.
        assert!(!shows(&bench, "Update the system"));
        let listed = updates::model::read(bench.backend.as_ref(), None, None, &CancelToken::new());
        bench.app.updates = updates::Listed::Read(Arc::new(listed.unwrap()));
        assert!(shows(&bench, "Update the system"));
        bench.send(Message::Action(ActionMsg::Review(
            Intent::Update(UpdateScope::All),
            Origin::System,
        )));
        let review = bench.app.reviews.open().expect("the update's review").id();
        let plan = bench
            .backend
            .plan_update(&UpdateScope::All, &CancelToken::new())
            .unwrap();
        bench.send(Message::Action(ActionMsg::Planned(
            review,
            Arc::new(Ok(plan)),
        )));
        bench.confirm(review);
        if runs {
            let id = bench.only();
            assert_eq!(bench.app.actions.of_system().unwrap().action.id(), &id);
            assert!(bench.app.actions.of_item(&bench.item()).is_none());
            assert_eq!(
                bench.app.actions.subject(&id).unwrap().intent,
                Intent::Update(UpdateScope::All)
            );
        } else {
            assert_eq!(bench.count(), 0);
            assert!(bench.app.reviews.is_open());
            assert!(shows(
                &bench,
                "Updating the system isn’t available in this version."
            ));
        }
    }
}

/// A conflict found by the plan names the app in the way from the catalog,
/// and its « View » button, pressed in the window, leaves the review for
/// that app's page. Fails while the window offers no way to it.
#[test]
fn a_conflict_s_view_button_opens_the_page_of_the_app_in_the_way() {
    use crate::backend::pacman::questions::{PkgVersion, Refusal, ShownText};
    use crate::backend::types::BackendError;

    let (mut bench, _script) = Bench::scripted();
    let Catalog::Ready(snapshot) = bench.app.catalog.view() else {
        unreachable!("the bench's catalog is ready");
    };
    let (app, package) = snapshot
        .installed
        .apps
        .iter()
        .map(|at| &snapshot.items[*at])
        .find_map(|item| Some((item, review::remove_targets(item)?.remove(0))))
        .expect("an installed app in the fixtures");
    let (page, label) = (app.id.clone(), format!("View {}", app.name));
    let item = bench.item();
    bench.app.browsing = Browsing::new(History::new(Route::App(item.clone())));
    bench.send(Message::Action(ActionMsg::Review(
        Intent::Install(vec![name("vlc")]),
        Origin::Item(item),
    )));
    let review = bench.app.reviews.open().expect("the review").id();
    let conflict = Refusal::Conflict {
        a: PkgVersion {
            name: name("vlc"),
            version: ShownText::new("3.0.21-15"),
        },
        b: PkgVersion {
            name: package,
            version: ShownText::new("1.2.3-1"),
        },
        reason: None,
    };
    bench.send(Message::Action(ActionMsg::Planned(
        review,
        Arc::new(Err(StoreError::Backend(BackendError::PlanRefused(
            Box::new(conflict),
        )))),
    )));

    let mut ui = iced_test::Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1200.0, 800.0),
        bench.app.view(bench.app.window_id),
    );
    ui.click(label.as_str()).unwrap();
    let sent: Vec<Message> = ui.into_messages().collect();
    assert!(!sent.is_empty());
    for message in sent {
        let Message::Navigate(route, from) = message else {
            panic!("{message:?}");
        };
        assert_eq!(route, Route::App(page.clone()));
        bench.send(Message::Navigate(route.clone(), from.clone()));
        // The page's scroll offset is read, then the move happens.
        bench.send(Message::Left(Move::To(route, from), None));
    }
    assert_eq!(*bench.app.browsing.route(), Route::App(page));
    assert!(!bench.app.reviews.is_open());
    assert_eq!(bench.count(), 0);
}
