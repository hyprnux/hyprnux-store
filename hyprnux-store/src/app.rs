//! The store's window: Hyprnux window chrome around a content area. State,
//! messages, update and view.

use hyprnux_ui::appearance::{self, Appearance, ColorScheme};
use hyprnux_ui::chrome;
use hyprnux_ui::components::{self, ShellComposition};
use hyprnux_ui::hyprland::ThemeSignal;
use hyprnux_ui::primitives::SearchFieldKey;
use hyprnux_ui::theme::HyprnuxTheme;
use iced::widget::column;
use iced::{Element, Length, Subscription, Task, Theme};

use crate::actions::{ActionsState, Delivery, Origin, Planner, Subject};
use crate::aur::AurSource;
use crate::backend::pacman::backend::PacmanBackend;
use crate::backend::traits::{Action, Backend, Capabilities};
use crate::backend::SystemRoot;
use crate::catalog::editorial::EditorialSource;
use crate::catalog::snapshot::{self, ItemId, Snapshot, SnapshotHandle};
use crate::catalog::source::AppStreamSource;
use crate::catalog::watch::NameWatch;
use crate::cli::Options;
use crate::i18n::language::Scope;
use crate::i18n::{keys, I18n};
use aur_catalogue::Catalogue;
pub(crate) use aur_catalogue::CatalogueMsg;
pub(crate) use launch_flow::LaunchMsg;
pub(crate) use shots_flow::ShotsMsg;
use std::sync::Arc;
use std::time::Instant;
use switch_flow::ActionOver;

use crate::bus::application::Requests;
use crate::catalog::search::DocId;
use crate::icons;
use crate::ident::{ActionId, AppId, SourceId};
use crate::link::flatpakref::{self, Refusal};
use crate::link::reads::{self, LinkReads};
use crate::link::{ActivationToken, Incoming, OpenRequest};
use crate::planner::action::{ActionState, Failure, Intent, Lane, RemoveMode};
use crate::planner::engine::{CancelVerdict, Effect};
use crate::planner::job::Event;
use crate::planner::journal::Journal;
use crate::runners::{ConfirmBlocked, Runners};
use crate::settings_level;
use crate::sources::{self, SourcesUpdate, System};
use crate::ui::activity::ActivityMsg;
use crate::ui::browsing::{Browsing, Move, Restore, SearchStep};
use crate::ui::closing::{self, CloseMsg, Closing};
use crate::ui::format::Day;
use crate::ui::history::{History, Route};
use crate::ui::icons::Icons;
use crate::ui::level::Level;
use crate::ui::page::{self, Catalog, Ctx};
use crate::ui::refine::{Bar, Open, Refine};
use crate::ui::review::aur_confirm::prepare::{Preparer, RealPreparer};
use crate::ui::review::aur_confirm::state::{AurFlow, AurPick};
use crate::ui::review::aur_confirm::{self, AurFlowMsg};
use crate::ui::review::{self, planning, ActionMsg, ReviewId, Reviews};
use crate::ui::shortcuts::Shortcut;
#[cfg(feature = "net")]
use crate::ui::welcome;
use crate::ui::{
    activity, browse, cards, categories, discover, header, installed, nav, search, system, updates,
};

/// The window title's fixed start. Always `"Hyprnux "`, whatever the
/// language: Hyprland window rules match Hyprnux apps by title prefix, as
/// they do for the other Hyprnux apps (several leave the Wayland `app_id`
/// empty, so `class:` is no common ground). The rest is the translated app
/// name, like Settings.
pub const TITLE_PREFIX: &str = "Hyprnux ";

/// This app's own identity: `HyprnuxTheme::set_app_id` (lets a per-app glass
/// style, `glass.apps.hyprnux-store`, apply to the store) and the Wayland
/// `app_id`, which the launcher entry's `StartupWMClass` names.
pub const APP_ID: &str = "hyprnux-store";

/// The window's size when it opens, and the smallest it can be resized to.
const WINDOW_SIZE: iced::Size = iced::Size::new(1100.0, 760.0);
const WINDOW_MIN_SIZE: iced::Size = iced::Size::new(800.0, 560.0);

#[derive(Debug, Clone)]
pub enum Message {
    /// Go to a screen, from a card or an entry of the sidebar.
    Navigate(Route, Option<ItemId>),
    Back,
    Forward,
    /// Back to a parent screen (a sub-page's header).
    BackTo(Route),
    /// The scroll of the page being left was read: the move can be made.
    Left(Move, Option<iced::widget::scrollable::AbsoluteOffset>),
    /// The search field's text changed.
    SearchChanged(String),
    /// The search field's clear button.
    SearchCleared,
    /// A key the search field reports.
    SearchKey(SearchFieldKey),
    /// A keyboard shortcut.
    Shortcut(Shortcut),
    /// The arrow keys moved the focus in a grid, to this rectangle.
    FocusMoved(iced::Rectangle),
    /// Tab or Shift+Tab: the focus moves, the page follows.
    FocusNav(components::FocusDirection),
    /// « Plus de résultats » was opened or folded.
    ToggleMoreResults,
    /// « Afficher plus » under a long list, pressed on this screen.
    ShowMore(Route),
    /// The sort or the filters of the category page changed.
    Refine(Refine),
    /// « Une autre source » on the page of this app: this offer is shown.
    /// The app is the one whose page drew the choice, never "the page shown
    /// now": a link may change the page before the click is handled.
    Offer(ItemId, SourceId),
    /// The main button of an app page that has nothing to start: an installed
    /// app with nothing to open, or a source with no install. An app
    /// with an update has its button off instead: the system updates.
    Inert,
    /// What a review, or a button that opens one, asks for.
    Action(ActionMsg),
    /// The header's Activity button, its screen or sheet, and the ways to
    /// them.
    Activity(ActivityMsg),
    /// The AUR flow of an app: Install on its page, its review, and the
    /// questions of its build.
    Aur(AurFlowMsg),
    /// The window's check of the AUR's archive.
    Catalogue(CatalogueMsg),
    /// The screenshots of the app page shown.
    Shots(ShotsMsg),
    /// « Changer de version » on an installed app's page, and its question.
    Switch(crate::ui::switch::SwitchMsg),
    /// The Updates screen's queue: the system, then community apps.
    Queue(crate::ui::updates::queue::QueueMsg),
    /// The Flathub card (`ui::welcome`).
    #[cfg(feature = "net")]
    Flathub(crate::ui::welcome::FlathubMsg),
    /// The Sources screen's buttons and what it detected (`ui::sources`).
    Sources(crate::ui::sources::SourcesMsg),
    /// The person's Flatpak apps were read, for the read numbered so (see
    /// [`StoreApp::flatpak_read_ended`]), after a detection again when it
    /// was asked for.
    #[cfg(feature = "net")]
    FlatpakRead(Arc<flatpak_catalog::FlatpakRead>),
    /// Flathub's AppStream data was asked for again at startup: whether it
    /// ran, and the catalog must read the folders again.
    #[cfg(feature = "net")]
    FlatpakRefreshed(bool),
    /// The Filters window opened or closed.
    FiltersOpen(bool),
    /// A frame, while a skeleton shows.
    SkeletonTick(Instant),
    /// A frame, while an action is not over: its bar sweeps.
    ActionTick(Instant),
    /// The first frame after Back or Forward: the page has its size now.
    Frame,
    /// The window controls (close, float, pin, fullscreen, drag).
    Chrome(chrome::Msg),
    /// A resize grab strip was pressed while the window floats.
    ResizeWindow(iced::window::Direction),
    /// The window was asked to close, or the answer to the question that
    /// asks first (see [`closing`]).
    Close(CloseMsg),
    /// A window closed.
    WindowClosed(iced::window::Id),
    /// The appearance files changed on disk.
    AppearanceChanged(Box<Appearance>),
    /// The desktop's light/dark preference changed.
    SystemColorSchemeChanged(ColorScheme),
    /// A fire-and-forget window task finished (tags, glass attach).
    Done,
    /// The icon service has news: an icon arrived or the icon folders
    /// changed. Nothing to do but run `view` again, which asks for its
    /// icons again.
    IconsChanged,
    /// The icon theme the desktop names, read off the UI thread after an
    /// appearance change; the number orders the reads (see
    /// [`take_newer_read`]).
    IconThemeRead(u64, String),
    /// The sources as detected, at startup and after each change of the
    /// store's settings.
    SourcesUpdated(Arc<SourcesUpdate>),
    /// The catalog builder has a new snapshot: the first one, or one after
    /// a change of pacman's packages or of the language. The number is the
    /// builder's start (see [`take_built`]).
    CatalogBuilt(u64, Arc<Snapshot>),
    /// A page asked for from outside the window: this launch's command
    /// line, or another launch over the bus. Pages only, never an action.
    Incoming(Incoming),
    /// A link's `.flatpakref` was read, for the link numbered so (see
    /// [`LinkReads`]).
    FlatpakRefRead(u64, Result<AppId, Refusal>),
    /// « Ouvrir » on an installed app, and the end of its start.
    Launch(LaunchMsg),
    /// The line that says a link could not be opened was closed.
    NoticeClosed,
    /// Settings' Advanced switch was read again after a change of its file
    /// (`settings_level`): the level every screen draws at from now on.
    LevelChanged(Level),
    /// What waits to be updated was read, for the read numbered so (see
    /// [`StoreApp::read_updates`]); `None` when the source could not say.
    UpdatesRead(u64, Option<Arc<updates::Pending>>),
    /// The Flatpak apps that wait were read, the person's and the ones
    /// installed for everyone, for the read of the system's list numbered
    /// so (see [`StoreApp::read_flatpak_updates`]).
    #[cfg(feature = "net")]
    FlatpakUpdatesRead(u64, updates::model::FlatpakLists),
    /// A refresh of pacman's lists ended ([`StoreApp::refresh_dbs`]). A
    /// copy that changed reaches the window as a new catalog, not through
    /// this.
    #[cfg(feature = "net")]
    DbRefreshed,
}

/// The package managers as the app knows them. No screen reads them yet:
/// the Sources screen and Advanced will.
#[derive(Debug, Default)]
#[expect(dead_code)] // kept for the Sources screen and Advanced
pub enum SourcesState {
    /// The first detection has not answered yet.
    #[default]
    Detecting,
    /// The last detection, with the settings it was made for (a detection
    /// that failed keeps its reason inside).
    Detected(Arc<SourcesUpdate>),
    /// The detection thread could not be started.
    CannotStart(std::io::ErrorKind),
}

impl SourcesState {
    /// Whether the AUR's apps are shown, as the last detection's settings
    /// say (`EffectiveConfig::aur_shown`: `sources.aur.browse`, or
    /// `sources.aur.enabled` unless an administrator locked `browse` off);
    /// off until one answered.
    fn aur_shown(&self) -> bool {
        match self {
            Self::Detected(update) => update.config.aur_shown(),
            Self::Detecting | Self::CannotStart(_) => false,
        }
    }

    /// Starts following the sources of `system`: a thread that sends each
    /// detection, and the task that brings them to `update`. Nothing here
    /// waits for a detection.
    fn follow(system: System) -> (Self, Task<Message>) {
        let (sender, updates) = futures_channel::mpsc::unbounded();
        match sources::follow(system, move |update| sender.unbounded_send(update).is_ok()) {
            Ok(_thread) => (
                Self::Detecting,
                Task::run(updates, |update| Message::SourcesUpdated(Arc::new(update))),
            ),
            Err(why) => {
                eprintln!("hyprnux-store: the package managers cannot be detected: {why}");
                (Self::CannotStart(why.kind()), Task::none())
            }
        }
    }
}

/// The catalog the screens read.
#[derive(Debug, Default)]
pub enum CatalogState {
    /// No detection has answered yet.
    #[default]
    Waiting,
    /// pacman is there and a snapshot is being built. `last` is the one
    /// before, if any: it stays on screen until the new one arrives, so a
    /// rebuild shows the skeleton only when nothing was ever built.
    Building { last: Option<Arc<Snapshot>> },
    /// The last snapshot built. A rebuild for another language also leaves
    /// it here until the new one arrives.
    Ready(Arc<Snapshot>),
    /// The last detection found no pacman.
    NoPacman,
    /// The builder thread could not be started.
    CannotStart(#[expect(dead_code)] std::io::ErrorKind), // for Advanced
}

impl CatalogState {
    /// The catalog as a screen sees it.
    pub(crate) fn view(&self) -> Catalog<'_> {
        match self {
            Self::Building {
                last: Some(snapshot),
            }
            | Self::Ready(snapshot) => Catalog::Ready(snapshot),
            Self::Waiting | Self::Building { last: None } => Catalog::Loading,
            Self::NoPacman | Self::CannotStart(_) => Catalog::Unavailable,
        }
    }

    /// Whether a skeleton shows while the catalog is built.
    fn is_loading(&self) -> bool {
        matches!(self.view(), Catalog::Loading)
    }

    /// A builder was started: the snapshot on screen, if any, stays.
    pub(crate) fn start_building(&mut self) {
        let last = match std::mem::take(self) {
            Self::Ready(snapshot)
            | Self::Building {
                last: Some(snapshot),
            } => Some(snapshot),
            _ => None,
        };
        *self = Self::Building { last };
    }

    /// The catalog can no longer be built: pacman is gone ([`Self::NoPacman`])
    /// or its builder cannot start ([`Self::CannotStart`]). The snapshot goes
    /// with it: the installed lists and the versions it holds could no longer
    /// be acted on or trusted, and a store that looks fine but cannot install
    /// is worse than the plain « unavailable » state.
    fn lose(&mut self, unavailable: Self) {
        debug_assert!(matches!(unavailable, Self::NoPacman | Self::CannotStart(_)));
        *self = unavailable;
    }
}

/// The running builder and the backend it reads.
struct CatalogBuilder {
    backend: Arc<PacmanBackend>,
    handle: SnapshotHandle,
    /// Which start of the builder this is (see [`take_built`]).
    epoch: u64,
}

/// Keeps `snapshot` when it comes from the builder running now, the one
/// started `running` (`None`: none runs). A builder stopped by a restart
/// can still send one last snapshot through its old stream: that one is
/// dropped, and so is any once nothing is built any more. True when this
/// call took the first snapshot (the skeleton was showing), false for a
/// rebuild's and for one that was dropped.
fn take_built(
    catalog: &mut CatalogState,
    running: Option<u64>,
    epoch: u64,
    snapshot: Arc<Snapshot>,
) -> bool {
    if running != Some(epoch) {
        return false;
    }
    let first = catalog.is_loading();
    *catalog = CatalogState::Ready(snapshot);
    first
}

/// What a detection asks of the catalog builder.
#[derive(Debug, PartialEq, Eq)]
enum BuilderChange {
    /// The same pacman: the builder follows it already.
    Keep,
    /// pacman is there and not followed yet (the first detection, or one
    /// that built another backend after a settings change).
    Start,
    /// No pacman any more, or none yet.
    Stop,
}

fn builder_change(
    running: Option<&Arc<PacmanBackend>>,
    detected: Option<&Arc<PacmanBackend>>,
) -> BuilderChange {
    match (running, detected) {
        (_, None) => BuilderChange::Stop,
        (Some(running), Some(detected)) if Arc::ptr_eq(running, detected) => BuilderChange::Keep,
        (_, Some(_)) => BuilderChange::Start,
    }
}

pub struct StoreApp {
    window_id: iced::window::Id,
    /// Where the person is: the history, the search and its results.
    browsing: Browsing,
    /// The variants chosen with `--variant`.
    look: Look,
    /// When the skeleton started moving, and its phase now.
    skeleton_since: Instant,
    skeleton_phase: f32,
    theme: HyprnuxTheme,
    controller: chrome::Controller,
    /// The last cascade-loaded (or live-reloaded) appearance, kept so a
    /// system scheme change alone can re-resolve the theme.
    appearance: Appearance,
    /// The desktop portal's last-known preference; `None` until it answers.
    system_scheme: Option<ColorScheme>,
    /// `--theme`: renders in this scheme whatever the appearance says.
    theme_override: Option<bool>,
    /// The dark/light tag last sent to the compositor.
    theme_signal: ThemeSignal,
    /// Whether this process may tag its window: only inside a Hyprland
    /// session.
    window_tags: bool,
    /// `--lang`: pins the UI language for the whole run.
    lang_override: Option<String>,
    /// The UI language and its strings: resolved at startup, and again when
    /// the shell config changes while no `--lang` pins it.
    i18n: I18n,
    /// The app icons: their service and folders.
    icons: Icons,
    /// The screenshots' pictures of the app page shown, filled
    /// by the consent-gated loader ([`shots_flow`]).
    shot_images: crate::ui::shots::ShotImages,
    /// Icon theme reads started, and the last one applied.
    icon_theme_reads: u64,
    icon_theme_applied: u64,
    /// The package managers: detected off the UI thread, kept for the
    /// screens to come.
    sources: SourcesState,
    /// The catalog, built off the UI thread once pacman is detected.
    catalog: CatalogState,
    catalog_builder: Option<CatalogBuilder>,
    /// Builder starts so far: the epoch of the last one.
    catalog_epoch: u64,
    /// The AppStream data the catalog and its icons read: the system's (or
    /// the user's cache's, when newer), or `--qa-appstream-dir`'s (checked
    /// before the window opened).
    appstream: Arc<AppStreamSource>,
    /// The editorial file the catalog marks its picks from: the system's,
    /// or `--qa-editorial-dir`'s (checked before the window opened).
    editorial: Arc<EditorialSource>,
    /// The AUR's archive in the user's cache, which the catalog shows while
    /// the AUR is shown (`sources.aur.browse` or `sources.aur.enabled`).
    aur: Arc<AurSource>,
    /// Basic or Advanced: Settings' `showAdvanced`, followed, or
    /// `--qa-level`'s, fixed (`settings_level`).
    level: Level,
    /// The watch on Settings' file; `None` with `--qa-level`, with no
    /// config folder to read, or when it could not be made. Dropping it
    /// ends its thread.
    _level_watch: Option<NameWatch>,
    /// Which tool of the category page is open: the Filters window (the app
    /// owns it) and, for a QA capture, the sort menu.
    open: Open,
    /// The strings and flags the category page's tools draw, rebuilt after
    /// every update (see `ui::refine`).
    bar: Bar,
    /// Why the last link opened nothing, shown over the page until closed
    /// or until the next move.
    notice: Option<Refusal>,
    /// The links' numbers and their `.flatpakref` reads: the last link
    /// wins, a hung read costs one bounded slot.
    link_reads: LinkReads,
    /// `--qa-siglevel`: the signature policy the app page's safety line is
    /// drawn for (debug builds only; never set in a release build).
    qa_signature: Option<bool>,
    /// `--qa-date`: the day Discover's overline shows, frozen (debug builds
    /// only; never set in a release build). `None`: today.
    qa_date: Option<Day>,
    /// What the window may run: decided once, at startup.
    runners: Runners,
    /// What plans an install here and runs it: pacman's backend, beside
    /// the catalog builder that reads it.
    planner: Option<Planner>,
    /// What waits to be updated, read again with each snapshot, and the
    /// number of the last read asked (an older answer is dropped).
    updates: updates::Listed,
    updates_read: u64,
    /// The rewrite of the desktop badge's file after an update made here.
    badge: badge::Badge,
    /// The actions started from the window, and what each shows.
    actions: ActionsState,
    /// When the actions' bars started sweeping, and their phase now.
    actions_since: Instant,
    action_sweep: f32,
    /// The Activity sheet and the lines whose details are open.
    activity: activity::State,
    /// The review of an install, open or sliding out.
    reviews: Reviews,
    /// The AUR flow of one app: its review, then its action's questions.
    aur_flow: Option<AurFlow>,
    /// The variant picker of the AUR app page last used.
    aur_pick: Option<AurPick>,
    /// The change of version under way, from its question to the other
    /// version installed.
    switch: Option<crate::ui::switch::Switch>,
    /// How the last change of version ended, when it is not the other
    /// version installed: shown over the page until closed.
    switch_end: Option<crate::ui::switch::SwitchEnd>,
    /// The Updates screen's queue under way: never written anywhere, so
    /// it ends with the window and no launch resumes it.
    queue: Option<crate::ui::updates::queue::Queue>,
    /// How the last queue ended: shown over the page until closed.
    queue_end: Option<crate::ui::updates::queue::QueueEnd>,
    /// The packages each AUR install confirmed, kept as the store's once
    /// it ends `Done`.
    installs: update_queue::Installs,
    /// What revokes the password polkit keeps for the store's AUR install,
    /// around a queue's row installed outside the store.
    authority: Arc<dyn crate::bus::polkit::Authority>,
    /// Revokes started so far: the number of the last one.
    revoke_ticket: u64,
    /// The tests' revoke answer, kept for the test to hand back: no thread
    /// runs one.
    #[cfg(test)]
    revoke_answer: Option<(u64, crate::bus::polkit::RevokeResult)>,
    /// The state folder: the list of what the store installed from the
    /// community.
    state_dir: crate::state_dir::StateDir,
    /// Prepares started so far: the number of the last one.
    aur_epoch: u64,
    /// What prepares an AUR review (a test's own in the tests).
    aur_preparer: Arc<dyn Preparer>,
    /// Whether the AUR install entry point is installed
    /// ([`Runners::install_aur_installed`]): read at startup and again with
    /// each sources update. Without it the AUR offers no install.
    install_aur: bool,
    /// The window's own check of the AUR's archive, and what it shows.
    catalogue: Catalogue,
    /// The image and AUR gates, rechecked at each fetch: they follow the
    /// settings (and the session's « Afficher les images »).
    #[cfg(feature = "net")]
    consent: crate::net::consent::ConsentCells,
    /// What the app page shown asked for of its screenshots.
    #[cfg(feature = "net")]
    shots: shots_flow::ShotLoader,
    /// What the refresh of pacman's lists reads the network through
    /// ([`db_refresh`]): NetworkManager and the real network.
    #[cfg(feature = "net")]
    network: crate::sources::updates::db_refresh::SharedNetwork,
    /// The Flathub card: its stage and what the Flatpak flows say
    /// over the page.
    #[cfg(feature = "net")]
    flathub_ui: flathub_flow::FlathubUi,
    /// The Sources screen: what starts Settings, whether it is there, and
    /// what its last press said.
    sources_screen: sources_flow::SourcesScreen,
    /// The starts of installed apps (« Ouvrir »): the runner, the calls
    /// running and the line a failure leaves.
    launches: launch_flow::Launches,
    /// The Flatpak part of the catalog: its AppStream data, the apps
    /// installed and the backend detected again after an add.
    #[cfg(feature = "net")]
    flatpak: flatpak_catalog::FlatpakState,
    /// Where a request to close the window is: nowhere, stopping the
    /// actions, asking, or done.
    closing: Closing,
    /// `--qa-open-review` (debug builds only; never set in a release
    /// build): the app whose review opens once the catalog is built. It
    /// only opens the review: nothing is confirmed.
    qa_review: Option<AppId>,
    /// `--qa-confirm-review` (debug builds only): the review that
    /// `--qa-open-review` opens is to be confirmed. Set until that review
    /// opens.
    #[cfg(debug_assertions)]
    qa_confirm_wanted: bool,
    /// The review of `--qa-open-review` that is confirmed when its plan
    /// arrives; taken then, so it fires once and never for another review.
    #[cfg(debug_assertions)]
    qa_confirm_for: Option<ReviewId>,
    /// `--qa-queue` (debug builds only): the queue that starts, in a
    /// simulation only, once the Updates list is read with the catalog
    /// built. Taken then, so it starts once.
    #[cfg(debug_assertions)]
    qa_queue: Option<crate::ui::updates::queue::Scope>,
}

/// The `--variant` choices, resolved once.
#[derive(Debug, Clone, Copy, Default)]
struct Look {
    sidebar: nav::Layout,
    results: search::Layout,
    pill: cards::Pill,
    discover: discover::Layout,
    cards: categories::Cards,
    mark: cards::Mark,
    review: review::Layout,
    recent: installed::Recent,
    /// Where Activity opens, and how its indicator looks.
    activity: activity::Mode,
    activity_badge: activity::BadgeStyle,
    /// Where the Sources content lives.
    sources: crate::ui::sources::Placement,
    /// What goes on after « Pas maintenant » on the Flathub card: the
    /// banner over Discover, or nothing.
    #[cfg(feature = "net")]
    flathub_offer: welcome::Offer,
}

impl Look {
    /// The picks of `variants`; an axis not picked keeps its default.
    fn of(variants: &crate::cli::Variants) -> Self {
        Self {
            sidebar: nav::Layout::from_variant(variants.get("sidebar")),
            results: search::Layout::from_variant(variants.get("results")),
            pill: cards::Pill::from_variant(variants.get("pill")),
            discover: discover::Layout::from_variant(variants.get("discover")),
            cards: categories::Cards::from_variant(variants.get("cards")),
            mark: cards::Mark::from_variant(variants.get("pick")),
            review: review::Layout::from_variant(variants.get("review")),
            recent: installed::Recent::from_variant(variants.get("recent")),
            activity: activity::Mode::from_variant(variants.get("activity")),
            activity_badge: activity::BadgeStyle::from_variant(variants.get("activity_badge")),
            sources: crate::ui::sources::Placement::from_variant(variants.get("sources")),
            #[cfg(feature = "net")]
            flathub_offer: welcome::Offer::from_variant(variants.get("flathub-offer")),
        }
    }
}

/// A theme for this app, resolved from `appearance` and the desktop's
/// `system_scheme`, then pinned to `theme_override` when given. Never a
/// hard-coded color: the accent and dark/light come from the desktop.
fn resolve_theme(
    theme: &mut HyprnuxTheme,
    appearance: &Appearance,
    system_scheme: Option<ColorScheme>,
    theme_override: Option<bool>,
) {
    theme.apply_appearance(appearance, system_scheme);
    if let Some(dark) = theme_override {
        theme.set_dark(dark);
    }
}

/// Whether the icon theme read numbered `read` is newer than the last one
/// applied (`applied`), recording it when it is. Reads run off the UI thread
/// and may end out of order: an older one that ends last must not put the
/// theme back.
fn take_newer_read(applied: &mut u64, read: u64) -> bool {
    if read <= *applied {
        return false;
    }
    *applied = read;
    true
}

impl StoreApp {
    /// `requests`: what other launches ask for, when this process owns the
    /// store's bus name. `journal`: where the actions are kept. `runners`:
    /// what may run here, decided before the window.
    pub fn new(
        has_compositor_blur: bool,
        options: Options,
        requests: Option<Requests>,
        journal: Journal,
        runners: Runners,
    ) -> (Self, Task<Message>) {
        let (window_id, open_window) = iced::window::open(iced::window::Settings {
            size: WINDOW_SIZE,
            min_size: Some(WINDOW_MIN_SIZE),
            decorations: false,
            transparent: true,
            // A request to close is answered by `Message::Close`: the
            // window closes when the engine says so.
            exit_on_close_request: false,
            platform_specific: iced::window::settings::PlatformSpecific {
                application_id: APP_ID.to_string(),
                ..Default::default()
            },
            ..Default::default()
        });

        let history = options.qa_page.as_ref().map_or_else(
            || {
                // A review to open starts on its app's page.
                History::new(
                    options
                        .qa_open_review
                        .as_ref()
                        .map_or(Route::Discover, |app| Route::App(DocId::App(app.clone()))),
                )
            },
            History::starting_at,
        );
        let look = Look::of(&options.variants);
        // With the sheet, `--qa-page activity` is Discover under the open
        // sheet: the screen it covers is the page the person was on.
        let sheet_start = look.activity.is_sheet()
            && options
                .qa_page
                .as_ref()
                .is_some_and(|page| page.route == Route::Activity);
        let history = if sheet_start {
            History::new(Route::Discover)
        } else {
            history
        };
        // Settings' switch, followed (armed before its first read), unless
        // `--qa-level` fixes the level: then the file is not read at all.
        let (level_sender, level_updates) = futures_channel::mpsc::unbounded();
        let (level, level_watch) = settings_level::start(
            options.qa_level,
            Scope::of_process().config_home(),
            move |level| {
                let _ = level_sender.unbounded_send(level);
            },
        );
        let level_task = if level_watch.is_some() {
            Task::run(level_updates, Message::LevelChanged)
        } else {
            Task::none()
        };
        let open = options.qa_open;
        let i18n = I18n::resolve(options.lang.as_deref());
        let mut browsing = Browsing::new(history);
        browsing.set_level(level);
        if let Some(filters) = options.qa_filters.clone() {
            let mut list = browsing.session().clone();
            list.filters = filters;
            browsing.start_list(list, Catalog::Loading);
        }
        let bar = Bar::new(&i18n, level, browsing.basis(), open);

        let appearance = appearance::cascade::load();
        let theme_override = options.theme.map(|theme| theme.is_dark());
        let mut theme = HyprnuxTheme::new(has_compositor_blur);
        theme.set_app_id(APP_ID);
        resolve_theme(&mut theme, &appearance, None, theme_override);

        // A QA run never dispatches to the live compositor.
        let window_tags =
            std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() && !options.qa_no_window_tags;
        let initial_dark = theme.is_dark();

        // Chained on `open_window`, not batched beside it: window-scoped
        // requests are dropped until the window exists.
        // This launch's own page, once the window is there (the move reads
        // its scroll first).
        let asked = options.open.clone().map(|request| Incoming {
            request: Some(request),
            token: None,
        });
        let window_tasks = open_window.then(move |_id| {
            let mut tasks = vec![
                appearance::system_theme::one_shot(Message::SystemColorSchemeChanged),
                // Opts this window into compositor liquid glass for glass
                // items; without it they keep the in-app fallback glass.
                hyprnux_ui::subsurface::attach(window_id, |_is_wayland| Message::Done),
            ];
            if window_tags {
                tasks.push(hyprnux_ui::hyprland::signal_theme(initial_dark, |_| {
                    Message::Done
                }));
            }
            if let Some(asked) = asked.clone() {
                tasks.push(Task::done(Message::Incoming(asked)));
            }
            Task::batch(tasks)
        });
        // Other launches' requests: a bounded channel the bus thread fills.
        let incoming = requests.map_or_else(Task::none, |requests| {
            Task::run(requests, Message::Incoming)
        });
        // The window's hyprglass preset; it waits for the window to map on
        // its own.
        let glass_preset = if window_tags {
            hyprnux_ui::hyprland::signal_app_glass_preset(&theme, |_| Message::Done)
        } else {
            Task::none()
        };
        // The real system, from here only (and `--check-sources`).
        let system = System::real();
        // The Flathub card detects Flatpak again with the same probe once
        // it installed it.
        #[cfg(feature = "net")]
        let flatpak_probe = system.probe.flatpak();
        let (sources, sources_task) = SourcesState::follow(system);
        let install_aur = runners.install_aur_installed();
        let appstream = Arc::new(AppStreamSource::real(
            &SystemRoot::real(),
            options.qa_appstream_dir.clone(),
        ));
        let editorial = Arc::new(EditorialSource::real(
            &SystemRoot::real(),
            options.qa_editorial_dir.clone(),
        ));
        let aur = Arc::new(AurSource::real());
        // The Flatpak AppStream data is one source, read by the catalog and
        // by the icon service alike.
        #[cfg(feature = "net")]
        let flatpak = flatpak_catalog::FlatpakState::real();
        let catalog_icons =
            icons::CatalogIcons::new(&SystemRoot::real()).following(Arc::clone(&appstream));
        #[cfg(feature = "net")]
        let catalog_icons = match flatpak.stream() {
            Some(stream) => catalog_icons.following_flatpak(Arc::clone(stream)),
            None => catalog_icons,
        };
        // The edition (os-release's `VARIANT_ID`; `HYPRNUX_EDITION` only in
        // a debug build) says on the card that Flathub's apps are not held
        // back: no edition locks Flatpak.
        #[cfg(feature = "net")]
        let flathub_ui = {
            let mut card = flathub_flow::FlathubUi::new();
            #[cfg(debug_assertions)]
            {
                card = card.with_qa(options.qa_flathub);
            }
            card.set_edition(flathub_flow::edition_note(crate::edition::current(
                std::path::Path::new("/"),
            )));
            card.set_probe(flatpak_probe);
            card
        };

        (
            Self {
                window_id,
                browsing,
                look,
                skeleton_since: Instant::now(),
                skeleton_phase: 0.0,
                theme,
                controller: chrome::Controller::new(window_id),
                appearance,
                system_scheme: None,
                theme_override,
                theme_signal: if window_tags {
                    ThemeSignal::sent(initial_dark)
                } else {
                    ThemeSignal::off()
                },
                window_tags,
                i18n,
                lang_override: options.lang,
                icons: Icons::new(&icons::desktop_theme(), catalog_icons),
                shot_images: Default::default(),
                icon_theme_reads: 0,
                icon_theme_applied: 0,
                sources,
                catalog: CatalogState::Waiting,
                catalog_builder: None,
                catalog_epoch: 0,
                appstream,
                editorial,
                aur,
                level,
                _level_watch: level_watch,
                open,
                bar,
                notice: None,
                link_reads: LinkReads::default(),
                qa_signature: options.qa_siglevel,
                qa_date: options.qa_date,
                runners,
                planner: None,
                updates: updates::Listed::default(),
                updates_read: 0,
                badge: badge::Badge::new(journal.state_dir()),
                state_dir: journal.state_dir(),
                actions: ActionsState::new(journal),
                actions_since: Instant::now(),
                action_sweep: 0.0,
                activity: activity::State::new(sheet_start),
                reviews: Reviews::default(),
                aur_flow: None,
                aur_pick: None,
                switch: None,
                switch_end: None,
                queue: None,
                queue_end: None,
                installs: update_queue::Installs::default(),
                authority: Arc::new(crate::bus::polkit::SystemAuthority::system()),
                revoke_ticket: 0,
                #[cfg(test)]
                revoke_answer: None,
                aur_epoch: 0,
                aur_preparer: Arc::new(RealPreparer),
                install_aur,
                catalogue: Catalogue::real(),
                #[cfg(feature = "net")]
                consent: crate::net::consent::ConsentCells::new(),
                #[cfg(feature = "net")]
                shots: shots_flow::ShotLoader::new(crate::cache_dir::CacheDir::real()),
                #[cfg(feature = "net")]
                network: Arc::new(crate::sources::updates::SystemNetwork),
                #[cfg(feature = "net")]
                flathub_ui,
                // Settings, as the person: the real runner in every build
                // run by the person, as the package (a test never builds
                // this window: `Exec::real` panics there).
                sources_screen: sources_flow::SourcesScreen::new(crate::process::Exec::real()),
                launches: launch_flow::Launches::new(crate::process::Exec::real()),
                #[cfg(feature = "net")]
                flatpak,
                closing: Closing::default(),
                qa_review: options.qa_open_review,
                #[cfg(debug_assertions)]
                qa_confirm_wanted: options.qa_confirm_review,
                #[cfg(debug_assertions)]
                qa_confirm_for: None,
                #[cfg(debug_assertions)]
                qa_queue: options.qa_queue,
            },
            Task::batch([
                window_tasks,
                glass_preset,
                sources_task,
                incoming,
                level_task,
            ]),
        )
    }

    pub fn title(&self, _window: iced::window::Id) -> String {
        window_title(&self.i18n)
    }

    pub fn theme(&self, _window: iced::window::Id) -> Theme {
        self.theme.iced_theme()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            appearance::subscription()
                .map(|appearance| Message::AppearanceChanged(Box::new(appearance))),
            appearance::system_color_scheme_subscription().map(Message::SystemColorSchemeChanged),
            self.controller.subscription().map(Message::Chrome),
            iced::window::close_requests().map(|_| Message::Close(CloseMsg::Request)),
            iced::window::close_events().map(Message::WindowClosed),
            self.icons.subscription().map(|()| Message::IconsChanged),
            iced::event::listen_with(|event, status, _window| {
                Shortcut::from_event(event, status).map(Message::Shortcut)
            }),
            components::navigation().map(Message::FocusNav),
            // Frames only while something needs them: a skeleton moving, or
            // a page waiting for its size to be put back where it was.
            if self.catalog.is_loading() {
                hyprnux_ui::primitives::skeleton_ticks(&self.theme).map(Message::SkeletonTick)
            } else {
                Subscription::none()
            },
            if self.browsing.is_restoring() {
                iced::window::frames().map(|_| Message::Frame)
            } else {
                Subscription::none()
            },
            if self.actions.any_live() || self.aur_preparing() {
                hyprnux_ui::primitives::spinner_ticks().map(Message::ActionTick)
            } else {
                Subscription::none()
            },
        ])
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.handle(message);
        let ended = self.switch_sync();
        let queued = self.queue_sync();
        self.sync_bar();
        self.aur_sync();
        self.activity_sync();
        let shots = self.shots_sync();
        Task::batch([task, ended, queued, shots])
    }

    /// Rebuilds what the category page's tools draw from the state as it is
    /// now.
    fn sync_bar(&mut self) {
        let basis = self.browsing.basis();
        if self
            .bar
            .is_built_from(&self.i18n, self.level, basis, self.open)
        {
            return;
        }
        self.bar = Bar::new(&self.i18n, self.level, basis, self.open);
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Navigate(route, focus) => self.leave(Move::To(route, focus)),
            Message::Back => self.leave(Move::Back),
            Message::Forward => self.leave(Move::Forward),
            Message::BackTo(route) => self.leave(Move::BackTo(route)),
            Message::Left(movement, offset) => {
                // Another screen: a window of this one does not follow, nor
                // the line about a link that opened nothing, nor the
                // Activity sheet.
                self.open = Open::default();
                self.activity.sheet = false;
                self.notice = None;
                self.launches.close_notice();
                // Another screen: its review goes (a link or the sidebar
                // moved the page under it), and a change's question.
                self.close_review();
                self.switch_left();
                let was = self.browsing.route().clone();
                self.browsing
                    .make_move(movement, offset.map_or(0.0, |o| o.y), self.catalog.view());
                let entered = |route: Route| was != route && *self.browsing.route() == route;
                // Entering Updates refreshes pacman's lists: what waits is
                // read again once they changed.
                #[cfg(feature = "net")]
                if entered(Route::Updates) {
                    return self.refresh_dbs();
                }
                // Entering Sources reads again what it shows.
                if entered(Route::Sources)
                    || (entered(Route::Installed)
                        && self.look.sources == crate::ui::sources::Placement::Installed)
                {
                    return self.sources_opened();
                }
                Task::none()
            }
            Message::SearchChanged(text) => self.search_changed(text),
            Message::SearchCleared => self.search_changed(String::new()),
            Message::SearchKey(key) => match key {
                SearchFieldKey::Escape => self.search_changed(String::new()),
                SearchFieldKey::Enter => match self.browsing.first_result(self.catalog.view()) {
                    Some(id) => self.update(Message::Navigate(Route::App(id.clone()), Some(id))),
                    None => Task::none(),
                },
                SearchFieldKey::Down => match self.browsing.first_result(self.catalog.view()) {
                    Some(id) => components::focus_into_view(page::item_id(&id), &self.theme),
                    None => Task::none(),
                },
                SearchFieldKey::Up => Task::none(),
            },
            // The status or the question over the page takes the keyboard:
            // Escape answers « Rester ouvert », no shortcut moves the page
            // under it.
            Message::Shortcut(shortcut) if self.closing.is_open() => {
                match closing::key(self.closing, shortcut) {
                    Some(answer) => self.update(Message::Close(answer)),
                    None => Task::none(),
                }
            }
            // The AUR flow's sheet takes the keyboard the same way: Escape
            // closes it (a question it asks is answered Cancel).
            // The variant picker's question too: Escape closes it.
            Message::Shortcut(shortcut) if self.switch_asking() => match shortcut {
                Shortcut::Escape => self.switch(crate::ui::switch::SwitchMsg::Dismiss),
                _ => Task::none(),
            },
            Message::Shortcut(shortcut) if self.aur_picker_asking() => match shortcut {
                Shortcut::Escape => self.aur_picker_escape(),
                _ => Task::none(),
            },
            Message::Shortcut(shortcut) if self.aur_sheet_open() => match shortcut {
                Shortcut::Escape => self.update(Message::Aur(AurFlowMsg::Close)),
                _ => Task::none(),
            },
            // A review open takes the keyboard: Escape closes it, and no
            // shortcut moves the page under it. It is drawn over the Activity
            // sheet (a Retry opens one from there), so it comes first.
            Message::Shortcut(shortcut) if self.reviews.is_open() => match review::key(shortcut) {
                Some(action) => self.update(Message::Action(action)),
                None => Task::none(),
            },
            // The Activity sheet takes the keyboard: Escape closes it.
            Message::Shortcut(shortcut) if self.activity.sheet => match shortcut {
                Shortcut::Escape => self.update(Message::Activity(ActivityMsg::CloseSheet)),
                _ => Task::none(),
            },
            // The Flathub card takes Escape (it closes for this run and
            // keeps nothing); every other shortcut goes on to the page.
            #[cfg(feature = "net")]
            Message::Shortcut(shortcut)
                if welcome::key(shortcut).is_some() && self.flathub_card().is_some() =>
            {
                match welcome::key(shortcut) {
                    Some(card) => self.flathub(card),
                    None => Task::none(),
                }
            }
            Message::Shortcut(shortcut) => match shortcut {
                Shortcut::FocusSearch => iced::widget::operation::focus(page::search_field_id()),
                Shortcut::Back => self.update(Message::Back),
                Shortcut::Forward => self.update(Message::Forward),
                Shortcut::Open(screen) => self.update(Message::Navigate(screen.route(), None)),
                Shortcut::Escape if !self.browsing.search_text().is_empty() => {
                    self.search_changed(String::new())
                }
                Shortcut::Escape => self.update(Message::Back),
            },
            Message::FocusMoved(bounds) => {
                components::scroll_into_view(page::scroll_id(), bounds, &self.theme)
            }
            Message::FocusNav(direction) => direction.task(&self.theme),
            Message::ToggleMoreResults => {
                self.browsing.toggle_more();
                Task::none()
            }
            Message::ShowMore(route) => {
                self.browsing.show_more(&route, self.catalog.view());
                Task::none()
            }
            Message::Refine(change) => {
                // A choice made in the sort menu closes it; the QA capture's
                // forced opening ends with the first choice.
                self.open = self.open.after_sort_choice();
                self.browsing.refine(&change, self.catalog.view());
                Task::none()
            }
            Message::Offer(id, source) => {
                self.browsing.pick_offer(id, source);
                Task::none()
            }
            Message::Inert => Task::none(),
            Message::Launch(msg) => self.launch(msg),
            Message::Action(action) => self.action(action),
            Message::Activity(message) => self.activity(message),
            Message::Aur(message) => self.aur(message),
            Message::Catalogue(message) => self.catalogue(message),
            Message::Shots(message) => self.shots(message),
            Message::Switch(message) => self.switch(message),
            Message::Queue(message) => self.queue(message),
            #[cfg(feature = "net")]
            Message::Flathub(message) => self.flathub(message),
            Message::Sources(message) => self.sources(message),
            #[cfg(feature = "net")]
            Message::FlatpakUpdatesRead(read, listed) => {
                self.flatpak_updates_read(read, listed);
                Task::none()
            }
            // A changed copy comes back as a new catalog; offline, busy or
            // failed, the lists stay as they are, and nothing is said.
            #[cfg(feature = "net")]
            Message::DbRefreshed => Task::none(),
            #[cfg(feature = "net")]
            Message::FlatpakRead(end) => {
                self.flatpak_read_ended(&end);
                Task::none()
            }
            #[cfg(feature = "net")]
            Message::FlatpakRefreshed(ran) => {
                self.flatpak_refreshed(ran);
                Task::none()
            }
            Message::FiltersOpen(open) => {
                self.open = self.open.with_filters(open);
                Task::none()
            }
            Message::SkeletonTick(now) => {
                self.skeleton_phase = hyprnux_ui::primitives::skeleton_phase(
                    now.saturating_duration_since(self.skeleton_since),
                );
                Task::none()
            }
            Message::ActionTick(now) => {
                self.action_sweep = hyprnux_ui::primitives::indeterminate_phase(
                    now.saturating_duration_since(self.actions_since),
                );
                Task::none()
            }
            Message::Frame => match self.browsing.take_restore() {
                Some(restore) => put_back(restore, &self.theme),
                // The list « Afficher plus » grew is drawn: the focus goes
                // to its first new card, which did not exist before.
                None => match self.browsing.take_after_more() {
                    Some(id) => components::focus_into_view(page::item_id(&id), &self.theme),
                    None => Task::none(),
                },
            },
            // The close button and the menu's close ask the window to close
            // like the compositor does; the controller would close it.
            Message::Chrome(chrome::Msg::Action(components::ChromeAction::Close)) => {
                self.update(Message::Close(CloseMsg::Request))
            }
            Message::Close(msg) => self.close(msg),
            Message::Chrome(msg) => {
                let task = self.controller.update(msg).map(Message::Chrome);
                // The sidebar's top row follows the window's real state.
                self.controller.sync_theme(&mut self.theme);
                task
            }
            Message::ResizeWindow(direction) => {
                if self.controller.state().floating {
                    iced::window::drag_resize(self.window_id, direction)
                } else {
                    Task::none()
                }
            }
            Message::WindowClosed(id) if id == self.window_id => iced::exit(),
            Message::WindowClosed(_) | Message::Done | Message::IconsChanged => Task::none(),
            Message::IconThemeRead(read, theme) => {
                if take_newer_read(&mut self.icon_theme_applied, read) {
                    self.icons.set_theme(&theme);
                }
                Task::none()
            }
            Message::AppearanceChanged(appearance) => {
                self.appearance = *appearance;
                // The shell config is what changed: it also holds the
                // language settings.
                if let Some(i18n) =
                    language_after_config_change(self.lang_override.as_deref(), || {
                        I18n::resolve(None)
                    })
                {
                    self.i18n = i18n;
                    if let Some(builder) = &self.catalog_builder {
                        builder.handle.set_language(self.i18n.catalog_lang());
                    }
                }
                // The icon theme is a key of the same files.
                self.icon_theme_reads += 1;
                let read = self.icon_theme_reads;
                Task::batch([
                    self.retheme(true),
                    Task::perform(async { icons::desktop_theme() }, move |theme| {
                        Message::IconThemeRead(read, theme)
                    }),
                ])
            }
            Message::SystemColorSchemeChanged(scheme) => {
                self.system_scheme = Some(scheme);
                self.retheme(false)
            }
            Message::SourcesUpdated(update) => {
                // A Flatpak the card installed stays found: these sources
                // detect it again only when the settings change.
                #[cfg(feature = "net")]
                let update = self.flatpak_keep_found(update);
                let detected = update
                    .sources
                    .as_ref()
                    .ok()
                    .and_then(|sources| sources.pacman())
                    .cloned();
                #[cfg(feature = "net")]
                self.consent.update(&update.config, self.shots.answer());
                let before = match &self.sources {
                    SourcesState::Detected(_) => Some(self.sources.aur_shown()),
                    SourcesState::Detecting | SourcesState::CannotStart(_) => None,
                };
                self.sources = SourcesState::Detected(update);
                self.follow_aur_in_basic();
                // The AUR install entry point may have been installed or
                // removed since.
                self.install_aur = self.runners.install_aur_installed();
                if let Some(builder) = &self.catalog_builder {
                    builder.handle.set_browse(self.sources.aur_shown());
                    builder.handle.set_link(self.aur_enabled());
                }
                let checking = self.catalogue_follow(before);
                let running = self
                    .catalog_builder
                    .as_ref()
                    .map(|builder| &builder.backend);
                let building = match (builder_change(running, detected.as_ref()), detected) {
                    (BuilderChange::Start, Some(backend)) => self.start_catalog(backend),
                    (BuilderChange::Keep, _) => Task::none(),
                    (BuilderChange::Start | BuilderChange::Stop, _) => {
                        self.catalog_builder = None;
                        self.planner = None;
                        self.catalog.lose(CatalogState::NoPacman);
                        self.catalogue_lost();
                        Task::none()
                    }
                };
                // The catalog's Flatpak part follows the sources, on the
                // builder that runs now.
                #[cfg(feature = "net")]
                let building = Task::batch([building, self.flatpak_sources_changed()]);
                Task::batch([checking, building])
            }
            Message::CatalogBuilt(epoch, snapshot) => {
                let running = self.catalog_builder.as_ref().map(|builder| builder.epoch);
                let current = running == Some(epoch);
                let apps = snapshot.counts.apps;
                // Said when the skeleton gives way, for a bench to wait on.
                let first = take_built(&mut self.catalog, running, epoch, snapshot);
                if first {
                    eprintln!("hyprnux-store: catalog ready ({apps} apps)");
                }
                // The window's start refreshes pacman's lists, once the
                // builder follows them.
                #[cfg(feature = "net")]
                let refreshing = if first {
                    self.refresh_dbs()
                } else {
                    Task::none()
                };
                #[cfg(not(feature = "net"))]
                let refreshing = Task::none();
                self.catalogue_built();
                // A simulation plans over the catalog shown.
                #[cfg(debug_assertions)]
                if let Some(kit) = self.runners.simulation() {
                    kit.seed(self.catalog.view().ready());
                }
                self.browsing.refresh_found(self.catalog.view());
                let reading = self.read_updates();
                // Only a snapshot that was taken tells what waits now.
                if current {
                    self.badge.catalog_built(self.updates_read);
                }
                Task::batch([reading, refreshing, self.open_qa_review()])
            }
            Message::UpdatesRead(read, pending) => {
                if read != self.updates_read {
                    return Task::none();
                }
                // What an update left waiting goes to the desktop's badge.
                let rewrite = self.badge.read_answered(read, pending.as_ref());
                self.updates = pending.map_or(updates::Listed::Unknown, updates::Listed::Read);
                // The Flatpak apps' last list, until theirs for this read.
                #[cfg(feature = "net")]
                self.show_flatpak_updates();
                let next = self.queue_read();
                #[cfg(debug_assertions)]
                let next = Task::batch([next, self.qa_queue_start()]);
                Task::batch([rewrite.map_or_else(Task::none, badge::Write::spawn), next])
            }
            Message::Incoming(incoming) => {
                let raise = self.raise(incoming.token.as_ref());
                match incoming.request {
                    Some(request) => Task::batch([raise, self.follow_link(request)]),
                    None => raise,
                }
            }
            Message::FlatpakRefRead(epoch, read) => {
                // Whatever its link, the read is over: its slot goes to
                // the pending one, if any.
                let (answer, next) = self.link_reads.answered(epoch, read);
                let next = next.map_or_else(Task::none, read_flatpakref);
                let shown = match answer {
                    reads::Answer::Open(id) => self.leave(Move::Link(Box::new(Move::To(
                        Route::App(DocId::App(id)),
                        None,
                    )))),
                    reads::Answer::Refused(refusal) => {
                        self.notice = Some(refusal);
                        Task::none()
                    }
                    reads::Answer::Stale => Task::none(),
                };
                Task::batch([shown, next])
            }
            Message::NoticeClosed => {
                self.notice = None;
                self.launches.close_notice();
                // The Flatpak flows' line over the page closes the same way.
                #[cfg(feature = "net")]
                self.flathub_ui.close_alert();
                Task::none()
            }
            Message::LevelChanged(level) => {
                self.set_level(level);
                Task::none()
            }
        }
    }

    /// The search follows `sources.aur.enabled`: with it on the AUR's apps
    /// show in Basic too, so the search runs again when it changed.
    fn follow_aur_in_basic(&mut self) {
        if self.browsing.set_community_in_basic(self.aur_enabled()) {
            self.browsing.refresh_found(self.catalog.view());
        }
    }

    /// Draws at `level` from now on: the search runs again at it, so the
    /// AUR's section comes or goes with Advanced (it stays in Basic while
    /// `sources.aur.enabled` is on). The same level again changes nothing
    /// (each save of Settings is read, changed or not).
    fn set_level(&mut self, level: Level) {
        if self.level == level {
            return;
        }
        self.level = level;
        self.browsing.set_level(level);
        self.browsing.refresh_found(self.catalog.view());
    }

    /// Whether the package manager the catalog is built from offers an
    /// install: the one gate of every Install button.
    fn can_install(&self) -> bool {
        self.planner.as_ref().is_some_and(|planner| {
            Capabilities::of(planner.backend.as_ref()).offers(Action::Install)
        })
    }

    /// Whether the person's Flatpak installation has a source an install or
    /// a removal can be planned from: with pacman's own gate, what shows
    /// Install and « Retirer ». No Flatpak, no `net`: no.
    fn flatpak_offers(&self) -> bool {
        #[cfg(feature = "net")]
        {
            self.flatpak_can_act()
        }
        #[cfg(not(feature = "net"))]
        {
            false
        }
    }

    /// The source order of the settings (`sources.order`): which offer an
    /// app's page shows first.
    fn source_order(&self) -> &crate::catalog::SourceOrder {
        match &self.sources {
            SourcesState::Detected(update) => &update.config.config.sources.order,
            _ => crate::ui::page::default_source_order(),
        }
    }

    /// `updates.includeApps` as the last detection's settings say: whether
    /// « Tout mettre à jour » also updates the community apps. The default
    /// (on) until one answered.
    fn include_apps(&self) -> bool {
        match &self.sources {
            SourcesState::Detected(update) => update.config.config.updates.include_apps,
            _ => crate::config::StoreConfig::default().updates.include_apps,
        }
    }

    /// Whether it offers a removal: the one gate of every « Retirer »
    /// button.
    fn can_remove(&self) -> bool {
        self.planner.as_ref().is_some_and(|planner| {
            Capabilities::of(planner.backend.as_ref()).offers(Action::Remove)
        })
    }

    /// Whether it offers the system update: the one gate of « Mettre à
    /// jour le système ».
    fn can_update(&self) -> bool {
        self.planner.as_ref().is_some_and(|planner| {
            Capabilities::of(planner.backend.as_ref()).offers(Action::Update)
        })
    }

    /// Whether the source offers what `intent` asks: a review of anything
    /// else does not open.
    fn can_review(&self, intent: &Intent) -> bool {
        match intent {
            Intent::Install(_) => self.can_install(),
            Intent::Remove(..) => self.can_remove(),
            Intent::Update(_) => self.can_update(),
        }
    }

    /// What a review's or an action's buttons ask for, and the actions'
    /// events. Only [`ActionMsg::Confirm`] queues an action.
    fn action(&mut self, action: ActionMsg) -> Task<Message> {
        match action {
            ActionMsg::Review(intent, origin) => self.review(intent, origin),
            ActionMsg::Planned(id, result) => {
                // A plan for a review that is closed, or replaced since, is
                // dropped by `planned`. A conflict names the app in the
                // way when the catalog has its page.
                if self.reviews.planned(id, result) {
                    if let Catalog::Ready(snapshot) = self.catalog.view() {
                        self.reviews.find_in_the_way(id, snapshot);
                    }
                }
                #[cfg(debug_assertions)]
                if self.qa_confirm_for.take() == Some(id) {
                    return self.qa_confirm(id);
                }
                Task::none()
            }
            ActionMsg::ToggleDetails => {
                self.reviews.toggle_details();
                Task::none()
            }
            ActionMsg::Confirm(review) => self.confirm(review),
            ActionMsg::CloseReview => {
                self.close_review();
                Task::none()
            }
            ActionMsg::ReviewClosed => {
                self.reviews.finish_closing();
                Task::none()
            }
            ActionMsg::Event(id, delivery) => match delivery.take() {
                Some(event) => {
                    let ended = matches!(event, Event::Done(_));
                    self.installs_noted(&id, &event);
                    let next = self.aur_event(&id, &event);
                    let prepares = next.is_some();
                    let effects = self.actions.on_event(&id, event);
                    if ended {
                        if let Some(shown) = self.actions.get(&id) {
                            self.badge
                                .action_ended(shown.action.intent(), shown.action.state());
                        }
                        self.installs_ended(&id);
                    }
                    let task = self.run_effects(effects);
                    let then = if ended {
                        let over = ActionOver::Ended { prepares };
                        Task::batch([self.switch_after(&id, over), self.queue_after(&id, over)])
                    } else {
                        Task::none()
                    };
                    // A Flatpak action changed the apps installed; Flatpak's
                    // own install goes on to Flathub.
                    #[cfg(feature = "net")]
                    let then = if ended {
                        Task::batch([
                            then,
                            self.flatpak_after_action(&id),
                            self.flatpak_enable_after(&id),
                        ])
                    } else {
                        then
                    };
                    Task::batch([task, self.aur_after_event(next), then])
                }
                None => Task::none(),
            },
            ActionMsg::Cancel(id) => {
                // Taken out of its lane before it started: no end will come,
                // so a change it was part of ends here.
                if self.actions.cancel(&id) == CancelVerdict::Removed {
                    self.installs.remove(&id);
                    #[cfg(feature = "net")]
                    self.flatpak_enable_unqueued(&id);
                    let over = ActionOver::Unqueued;
                    return Task::batch([
                        self.switch_after(&id, over),
                        self.queue_after(&id, over),
                    ]);
                }
                Task::none()
            }
            ActionMsg::SeeNewPlan(id) => {
                self.see_new_plan(&id);
                Task::none()
            }
            ActionMsg::Retry(id) => self.retry(&id),
            ActionMsg::UpdateKeys(id, ask) => {
                if let Err(error) = self.actions.answer_keyring(&id, ask) {
                    eprintln!("hyprnux-store: the keys' update was not taken: {error}");
                }
                Task::none()
            }
            #[cfg(feature = "net")]
            ActionMsg::ReviewFlatpak(intent, origin, remote, asked) => {
                self.review_flatpak(intent, origin, remote, asked, false)
            }
            #[cfg(feature = "net")]
            ActionMsg::FlatpakOnlyMe(id, only_me) => self.flatpak_only_me(id, only_me),
            #[cfg(feature = "net")]
            ActionMsg::ReviewEverything => self.review_everything(),
            #[cfg(feature = "net")]
            ActionMsg::PlannedBeside(id, result) => {
                self.reviews.planned_beside(id, result);
                Task::none()
            }
            ActionMsg::Dismiss(id) => {
                // Closing an end is seeing it.
                self.actions.see(&id);
                self.actions.dismiss(&id);
                Task::none()
            }
        }
    }

    /// The confirm of review `review`: its plan, taken out of it once, is
    /// queued with the runner this build allows for it. A build that may
    /// run nothing queues nothing, whatever sent the message.
    fn confirm(&mut self, review: ReviewId) -> Task<Message> {
        // A plan run as the person (Flatpak's) needs no root runner: the
        // lane of the plan under review says what this build must allow.
        let allowed = match self.reviews.open().filter(|state| state.id() == review) {
            Some(state) => self.confirm_allowed(state.lane()),
            None => self.runners.can_confirm(),
        };
        if allowed.is_err() {
            return Task::none();
        }
        let Some((subject, plan)) = self.reviews.take_confirmed(review) else {
            return Task::none();
        };
        let runner = self.confirmed_runner(&subject, &plan);
        let idle = !self.actions.any_live();
        #[cfg(feature = "net")]
        let origin = subject.origin.clone();
        match self.actions.enqueue(subject, plan, runner) {
            Ok((id, effects)) => {
                if idle {
                    // Nothing was sweeping: this action's bar starts now.
                    self.actions_since = Instant::now();
                }
                self.switch_confirmed(review, &id);
                self.queue_confirmed(review, &id);
                #[cfg(feature = "net")]
                self.flatpak_enable_confirmed(&origin, &id);
                // The Flatpak apps' plan beside it, queued in their lane.
                #[cfg(feature = "net")]
                let beside = self.confirm_beside(review);
                #[cfg(not(feature = "net"))]
                let beside = Task::none();
                if self.look.review.follows_the_action() {
                    self.reviews.follow(review, id);
                } else {
                    self.close_review();
                }
                Task::batch([self.run_effects(effects), beside])
            }
            Err(error) => {
                self.reviews.refuse(review, error);
                Task::none()
            }
        }
    }

    /// Whether a plan of `lane` (`None`: not made yet) may be confirmed here.
    fn confirm_allowed(&self, lane: Option<Lane>) -> Result<(), ConfirmBlocked> {
        match lane {
            Some(lane) => self.runners.can_confirm_in(lane),
            None => self.runners.can_confirm(),
        }
    }

    /// The Flatpak apps' last read, for the Updates screen: none without
    /// `net`.
    fn flatpak_lists(&self) -> &updates::FlatpakLists {
        #[cfg(feature = "net")]
        {
            &self.flatpak.updates
        }
        #[cfg(not(feature = "net"))]
        {
            static NONE: updates::FlatpakLists = updates::FlatpakLists {
                mine: updates::FlatpakListed::None,
                everyone: updates::FlatpakListed::None,
            };
            &NONE
        }
    }

    /// What the review on screen (or sliding out) draws its Confirm button
    /// from: whether its plan may be confirmed here.
    fn review_confirm(&self) -> Result<(), ConfirmBlocked> {
        self.confirm_allowed(self.reviews.shown().and_then(review::ReviewState::lane))
    }

    /// The runner of the confirmed `plan` of `subject`: Flatpak's own for a
    /// plan of the person's Flatpak installation, through the process
    /// runner of the backend that planned it; the lane's otherwise.
    fn confirmed_runner(
        &self,
        subject: &Subject,
        plan: &crate::backend::transaction::Transaction,
    ) -> Arc<dyn crate::planner::StepRunner> {
        #[cfg(feature = "net")]
        if Lane::of(plan) == Lane::User(SourceId::Flatpak) {
            if let Some(backend) = self.flatpak_backend() {
                let everyone = crate::planner::flatpak_runner::ForEveryone {
                    accounts: self.flathub_ui.accounts.clone(),
                    root: backend.root().clone(),
                    file_root: self.flathub_ui.file_root.clone(),
                };
                return self.runners.flatpak_runner(
                    Arc::clone(backend.exec()),
                    backend.user_dir().cloned(),
                    Some(everyone),
                    Arc::clone(&subject.planner.backend),
                    &subject.intent,
                );
            }
        }
        self.runners.runner_for(
            Lane::of(plan),
            subject.planner.pacman.as_ref(),
            &subject.intent,
        )
    }

    /// The engine's effects as tasks: a started action's events come back
    /// to `update`, one message each; the question to ask before closing
    /// shows; the window closes.
    fn run_effects(&mut self, effects: Vec<Effect>) -> Task<Message> {
        let tasks: Vec<_> = effects
            .into_iter()
            .map(|effect| match effect {
                Effect::Start(started) => {
                    let id = started.id;
                    Task::run(started.events, move |event| {
                        Message::Action(ActionMsg::Event(id.clone(), Delivery::new(event)))
                    })
                }
                Effect::AskToClose => {
                    self.closing = self.closing.after_ask();
                    Task::none()
                }
                Effect::DropQuestion => {
                    self.closing = self.closing.after_question_dropped();
                    Task::none()
                }
                Effect::CloseWindow => self.close_window(),
            })
            .collect();
        Task::batch(tasks)
    }

    /// A step of the close flow (see [`closing`]). The engine decides: this
    /// only shows its answer, and closes the window when it says so.
    fn close(&mut self, msg: CloseMsg) -> Task<Message> {
        match msg {
            CloseMsg::Request => {
                let verdict = self.actions.close_requested();
                match self.closing.after_verdict(verdict) {
                    Closing::Gone => self.close_window(),
                    shown => {
                        self.closing = shown;
                        Task::none()
                    }
                }
            }
            // « Voir l'activité »: only the question answers; it goes, and
            // nothing is stopped.
            CloseMsg::Activity => {
                if self.closing != Closing::Asking {
                    return Task::none();
                }
                self.closing = Closing::Idle;
                self.update(Message::Activity(ActivityMsg::Open))
            }
            // Only the question answers: a stale message does nothing.
            CloseMsg::Stay => {
                if self.closing == Closing::Asking {
                    self.closing = Closing::Idle;
                }
                Task::none()
            }
            CloseMsg::CloseNow => {
                if self.closing != Closing::Asking {
                    return Task::none();
                }
                let verdict = self.actions.close_now();
                match self.closing.after_verdict(verdict) {
                    Closing::Gone => self.close_window(),
                    shown => {
                        self.closing = shown;
                        Task::none()
                    }
                }
            }
        }
    }

    /// The engine says everything has ended: the window closes, once.
    fn close_window(&mut self) -> Task<Message> {
        if self.closing == Closing::Gone {
            return Task::none();
        }
        self.closing = Closing::Gone;
        let close = iced::window::close(self.window_id);
        // A queue at a row installed outside the store: the password polkit
        // keeps is revoked first, the window going either way.
        match self.queue_close_revoke() {
            Some(revoke) => revoke.discard().chain(close),
            None => close,
        }
    }

    /// « Voir le nouveau plan »: the review of the plan action `id` found
    /// changed, made already. It only opens the review; its confirm queues
    /// a new action.
    fn see_new_plan(&mut self, id: &ActionId) {
        let Some(shown) = self.actions.get(id) else {
            return;
        };
        let ActionState::Failed(Failure::PlanChanged(plan)) = shown.action.state() else {
            return;
        };
        let Some(subject) = self.actions.subject(id) else {
            return;
        };
        let Some(name) = self.origin_name(&subject.origin) else {
            return;
        };
        let (subject, plan) = (subject.clone(), plan.clone());
        self.reviews.start_ready(name, self.level, subject, plan);
    }

    /// « Réessayer »: a new review of what action `id` asked, planned
    /// again; only where its end offers it.
    fn retry(&mut self, id: &ActionId) -> Task<Message> {
        let offered = self.actions.get(id).is_some_and(|shown| {
            let action = shown.action;
            crate::actions::outcome::EndText::of(
                action.state(),
                action.marks(),
                action.intent(),
                shown.display,
            )
            .is_some_and(|end| end.retry)
        });
        if !offered {
            return Task::none();
        }
        if let Some(task) = self.aur_retry(id) {
            return task;
        }
        // An action of the person's Flatpak installation opens its review
        // through its remote's planner, never through pacman's.
        #[cfg(feature = "net")]
        if let Some(task) = self.flatpak_retry(id) {
            return task;
        }
        match self.actions.subject(id) {
            Some(subject) => {
                let (intent, origin) = (subject.intent.clone(), subject.origin.clone());
                self.review(intent, origin)
            }
            _ => Task::none(),
        }
    }

    /// The name of what `origin` is: an app's as the catalog shows it, the
    /// system's update, or Flatpak's.
    fn origin_name(&self, origin: &Origin) -> Option<String> {
        match origin {
            Origin::Item(item) => self
                .catalog
                .view()
                .ready()
                .and_then(|snapshot| snapshot.item(item))
                .map(|item| item.name.clone()),
            Origin::System => Some(self.i18n.t(keys::REVIEW_UPDATE_TITLE)),
            #[cfg(feature = "net")]
            Origin::Enabler(crate::actions::Enabler::Flatpak) => {
                Some(self.i18n.t(keys::WELCOME_FLATPAK_NAME))
            }
            #[cfg(feature = "net")]
            Origin::FlatpakUpdates => Some(self.i18n.t(keys::UPDATES_ALL)),
        }
    }

    /// Closes the review. A dialog has no slide-out to wait for. A change
    /// of version or an update queue whose review it was ends after the
    /// message ([`Self::switch_sync`], [`Self::queue_sync`]).
    fn close_review(&mut self) {
        self.reviews.close();
        if self.look.review == review::Layout::Dialog {
            self.reviews.finish_closing();
        }
    }

    /// Opens the review of `intent` for `origin`, and starts planning it
    /// off the UI thread. Nothing changes on the system.
    fn review(&mut self, intent: Intent, origin: Origin) -> Task<Message> {
        if !self.can_review(&intent) {
            return Task::none();
        }
        let Some(name) = self.origin_name(&origin) else {
            return Task::none();
        };
        let Some(planner) = self.planner.clone() else {
            return Task::none();
        };
        let backend = Arc::clone(&planner.backend);
        let subject = Subject {
            origin,
            intent: intent.clone(),
            planner,
        };
        self.start_planning(name, subject, backend, intent)
    }

    /// Opens the review of `subject` as `name`, and plans `intent` with
    /// `backend` off the UI thread: the end of every review's opening, the
    /// pacman one's and the Flatpak one's. The plan comes back as
    /// [`ActionMsg::Planned`]; a thread that cannot start comes back the same
    /// way, as a refused plan.
    fn start_planning(
        &mut self,
        name: String,
        subject: Subject,
        backend: Arc<dyn Backend>,
        intent: Intent,
    ) -> Task<Message> {
        // A pacman plan is made on lists refreshed first, on its thread.
        #[cfg(feature = "net")]
        let before = self.db_refresh(&subject.planner);
        #[cfg(not(feature = "net"))]
        let before = None;
        let (id, cancel) = self.reviews.start(name, self.level, subject);
        let planned = move |result: planning::PlanResult| {
            Message::Action(ActionMsg::Planned(id, Arc::new(result)))
        };
        match planning::spawn(backend, intent, cancel, before) {
            Ok(reply) => Task::perform(reply, move |reply| {
                planned(reply.unwrap_or_else(|_| Err(planning::lost())))
            }),
            Err(error) => Task::done(planned(Err(error))),
        }
    }

    /// Reads again what waits to be updated, off the UI thread, from the
    /// planner's source (its index: no command, no network) and pacman's
    /// local database (a simulation has none: all is system). The list shown
    /// stays until the answer comes.
    fn read_updates(&mut self) -> Task<Message> {
        self.updates_read += 1;
        let read = self.updates_read;
        let Some(planner) = &self.planner else {
            self.updates = updates::Listed::Unknown;
            return Task::none();
        };
        let root = planner.pacman.as_ref().map(|pacman| pacman.root().clone());
        let community = self.community_input();
        let system = match updates::model::spawn(Arc::clone(&planner.backend), root, community) {
            Ok(reply) => Task::perform(reply, move |reply| {
                Message::UpdatesRead(read, reply.ok().and_then(Result::ok).map(Arc::new))
            }),
            Err(_) => Task::done(Message::UpdatesRead(read, None)),
        };
        // The person's Flatpak apps, on their own: a Flatpak that cannot
        // tell never holds the system's list back.
        #[cfg(feature = "net")]
        let system = Task::batch([system, self.read_flatpak_updates(read)]);
        system
    }

    /// What the community lines are read from, while the AUR is shown and
    /// `sources.aur.enabled` is on, and this build may fetch the archive;
    /// `None` otherwise.
    fn community_input(&self) -> Option<updates::model::CommunityInput> {
        if !cfg!(feature = "net") || !self.sources.aur_shown() || !self.aur_enabled() {
            return None;
        }
        #[cfg(debug_assertions)]
        if let Some(kit) = self.runners.simulation() {
            return Some(updates::model::CommunityInput {
                foreign: updates::model::Foreign::Sim(kit.clone()),
                community: self.catalog.view().ready()?.community.clone()?,
                state: self.state_dir.clone(),
            });
        }
        Some(updates::model::CommunityInput {
            foreign: updates::model::Foreign::Pacman(self.planner.as_ref()?.pacman.clone()?),
            community: self.catalog.view().ready()?.community.clone()?,
            state: self.state_dir.clone(),
        })
    }

    /// `--qa-open-review`: once the catalog is built, the review of that
    /// app opens (once). Only `--qa-confirm-review` goes further: it arms
    /// the confirm of this review (see [`Self::qa_confirm`]).
    fn open_qa_review(&mut self) -> Task<Message> {
        let Some(app) = self.qa_review.clone() else {
            return Task::none();
        };
        let Some(snapshot) = self.catalog.view().ready() else {
            return Task::none();
        };
        self.qa_review = None;
        #[cfg(debug_assertions)]
        let (confirm, before) = (
            std::mem::take(&mut self.qa_confirm_wanted),
            self.reviews.open().map(review::ReviewState::id),
        );
        let Some(item) = snapshot.item(&DocId::App(app)) else {
            return Task::none();
        };
        // An app to install is reviewed as its install, an installed one as
        // its removal.
        let intent = review::install_targets(item, None)
            .map(Intent::Install)
            .or_else(|| {
                review::remove_targets(item)
                    .map(|targets| Intent::Remove(targets, RemoveMode::WithOrphans))
            });
        match intent {
            Some(intent) => {
                let id = item.id.clone();
                let opened = self.review(intent, Origin::Item(id));
                // Armed only if this call opened a review of its own.
                #[cfg(debug_assertions)]
                if confirm {
                    self.qa_confirm_for = self
                        .reviews
                        .open()
                        .map(review::ReviewState::id)
                        .filter(|open| Some(*open) != before);
                }
                opened
            }
            None => Task::none(),
        }
    }

    /// `--qa-confirm-review`: the plan of the review `--qa-open-review`
    /// opened is made, so the window confirms it as a press of « Installer »
    /// does (the same message, the same path). Only a simulation may be
    /// confirmed this way: with any other runners it says so on stderr and
    /// leaves the review open; it never falls back to a real action.
    #[cfg(debug_assertions)]
    fn qa_confirm(&mut self, review: ReviewId) -> Task<Message> {
        if self.runners.simulation().is_none() {
            eprintln!(
                "hyprnux-store: --qa-confirm-review refused: the runners are not the \
                 simulation; the review stays open"
            );
            return Task::none();
        }
        self.action(ActionMsg::Confirm(review))
    }

    /// Asks for the window to come forward. iced 0.14 cannot raise a
    /// window on Wayland: winit 0.30's `focus_window` (behind `gain_focus`)
    /// does nothing there, and nothing takes the caller's xdg-activation
    /// token, so `token` is only checked and kept for when one does. No
    /// process is ever started to move the focus.
    fn raise(&self, token: Option<&ActivationToken>) -> Task<Message> {
        let _ = token;
        iced::window::gain_focus(self.window_id)
    }

    /// Opens the page `request` names. Nothing else: no link starts an
    /// action, and the page reached gets no focus, so Enter there presses
    /// nothing (`Move::Link`).
    fn follow_link(&mut self, request: OpenRequest) -> Task<Message> {
        self.notice = None;
        if !matches!(request, OpenRequest::FlatpakRef(_)) {
            self.link_reads.link();
        }
        match request {
            OpenRequest::App(_) | OpenRequest::Updates | OpenRequest::Sources => {
                match page_of(&request) {
                    // The `sources` variant has no screen: Installed.
                    Some(Route::Sources) => self.leave(Move::Link(Box::new(Move::To(
                        self.look.sources.route(),
                        None,
                    )))),
                    Some(route) => self.leave(Move::Link(Box::new(Move::To(route, None)))),
                    None => Task::none(),
                }
            }
            OpenRequest::Search(text) => {
                let blank = text.trim().is_empty();
                match self.browsing.search_link(text, self.catalog.view()) {
                    SearchStep::Open(movement) => self.leave(movement),
                    // The empty search: the field, empty, takes the typing,
                    // unless a page is about to show (a search ended).
                    SearchStep::Done if blank && !self.browsing.is_restoring() => {
                        iced::widget::operation::focus(page::search_field_id())
                    }
                    SearchStep::Done => Task::none(),
                }
            }
            OpenRequest::FlatpakRef(path) => self
                .link_reads
                .flatpakref(path)
                .map_or_else(Task::none, read_flatpakref),
        }
    }

    /// Starts the catalog builder over `backend` (stopping the one before,
    /// if any), and the task that brings its snapshots to `update`.
    fn start_catalog(&mut self, backend: Arc<PacmanBackend>) -> Task<Message> {
        self.catalog_builder = None;
        self.planner = None;
        self.catalog_epoch += 1;
        let epoch = self.catalog_epoch;
        let (sender, snapshots) = futures_channel::mpsc::unbounded();
        match snapshot::spawn(
            Arc::clone(&backend),
            Arc::clone(&self.appstream),
            Arc::clone(&self.editorial),
            Arc::clone(&self.aur),
            self.i18n.catalog_lang(),
            move |snapshot| sender.unbounded_send(snapshot).is_ok(),
        ) {
            Ok(handle) => {
                handle.set_browse(self.sources.aur_shown());
                handle.set_link(self.aur_enabled());
                self.planner = Some(self.runners.planner_for(&backend));
                self.catalog_builder = Some(CatalogBuilder {
                    backend,
                    handle,
                    epoch,
                });
                self.catalog.start_building();
                self.skeleton_since = Instant::now();
                Task::run(snapshots, move |snapshot| {
                    Message::CatalogBuilt(epoch, snapshot)
                })
            }
            Err(why) => {
                eprintln!("hyprnux-store: the catalog cannot be built: {why}");
                self.catalog.lose(CatalogState::CannotStart(why.kind()));
                self.catalogue_lost();
                Task::none()
            }
        }
    }

    /// Re-applies the appearance, then tells the compositor when the
    /// dark/light tag changed. `preset`: the appearance itself changed, so
    /// the window's glass preset is re-resolved too; it does not depend on
    /// the desktop's light/dark scheme alone.
    fn retheme(&mut self, preset: bool) -> Task<Message> {
        resolve_theme(
            &mut self.theme,
            &self.appearance,
            self.system_scheme,
            self.theme_override,
        );
        if !self.window_tags {
            return Task::none();
        }
        let dark = self.theme.is_dark();
        let mut tasks = Vec::new();
        if preset {
            tasks.push(hyprnux_ui::hyprland::signal_app_glass_preset(
                &self.theme,
                |_| Message::Done,
            ));
        }
        tasks.push(self.theme_signal.signal(dark, |_| Message::Done));
        Task::batch(tasks)
    }

    pub fn view(&self, _window: iced::window::Id) -> Element<'_, Message> {
        let theme = &self.theme;
        let (nav_style, composition) = theme.shell_layout();
        let on_drag = Message::Chrome(chrome::Msg::Action(components::ChromeAction::Drag));
        let ctx = Ctx {
            theme,
            i18n: &self.i18n,
            icons: &self.icons,
            shots: &self.shot_images,
            route: self.browsing.route(),
            phase: self.skeleton_phase,
            limit: self.browsing.limit(),
            mark: self.look.mark,
            can_install: self.can_install() || self.flatpak_offers(),
            can_remove: self.can_remove() || self.flatpak_offers(),
            can_update: self.can_update(),
            updates: &self.updates,
            aur_install: self.aur_install(),
            include_apps: self.include_apps(),
            aur_pick: self.aur_pick.as_ref(),
            aur_preferred: self.aur_preferred(),
            source_order: self.source_order(),
            aur_catalogue: self.community_state_shown(),
            actions: &self.actions,
            sweep: self.action_sweep,
        };

        // `Flush` keeps the sidebar/rail's own recess; `Card`/`Panels` need
        // a bare one.
        let background = match composition {
            ShellComposition::Flush => Some(components::RecessStyle::Tint),
            ShellComposition::Card | ShellComposition::Panels => None,
        };
        let title = window_title(&self.i18n);
        let sidebar = nav::view(
            &ctx,
            &nav::Nav {
                current: self.browsing.route(),
                style: nav_style,
                layout: self.look.sidebar,
                catalog: self.catalog.view(),
                updates: self.updates.pending().and_then(updates::Pending::badge),
                search: self.browsing.search_text(),
                background,
                title: &title,
                activity: self.look.activity.has_sidebar_entry(),
                sources: self.look.sources.has_sidebar_entry(),
            },
            on_drag.clone(),
        );

        let controls_overlay = self.controller.controls_overlay_with_labels(
            theme,
            &chrome_menu_labels(&self.i18n),
            |action| Message::Chrome(chrome::Msg::Action(action)),
        );

        let content = self.content(&ctx, nav_style, on_drag);
        // The sheet only in its variant: the others open a screen.
        let content = if self.look.activity.is_sheet() {
            activity::sheet_around(content, &ctx, self.catalog.view(), self.activity_look())
        } else {
            content
        };
        let content = review::view::around(
            content,
            &self.reviews,
            &review::view::Env {
                layout: self.look.review,
                i18n: &self.i18n,
                confirm: self.review_confirm(),
                actions: &self.actions,
                level: self.level,
                sweep: self.action_sweep,
            },
            theme,
        );
        let content =
            aur_confirm::view::picker_around(content, self.aur_pick.as_ref(), &self.i18n, theme);
        let content = aur_confirm::view::around(
            content,
            self.aur_flow.as_ref(),
            &aur_confirm::view::Env {
                i18n: &self.i18n,
                level: self.level,
                sweep: self.action_sweep,
            },
            theme,
        );
        let content = crate::ui::switch::around(content, self.switch.as_ref(), &self.i18n, theme);
        let content = closing::around(
            content,
            self.closing,
            self.actions.close_question(),
            &self.i18n,
            theme,
        );
        // A simulation says so above every page and every sheet.
        #[cfg(debug_assertions)]
        let content = match self.runners.simulation() {
            Some(kit) => {
                crate::ui::sim_banner::above(content, kit.path(), &self.i18n, self.level, theme)
            }
            None => content,
        };

        let shell =
            components::app_shell_composed(composition, sidebar, content, controls_overlay, theme);

        // Always-present resize grab strips while floating; a tiled window
        // is compositor-managed. Keeping `shell` in the same tree either
        // way keeps scroll and focus across a float/tile toggle.
        components::resize_frame_when(
            shell,
            self.controller.state().floating,
            Message::ResizeWindow,
        )
    }
}

impl StoreApp {
    /// Leaves the screen shown for `movement`: reads how far the page is
    /// scrolled first, the history keeps it.
    fn leave(&self, movement: Move) -> Task<Message> {
        if !self.browsing.can(&movement) {
            return Task::none();
        }
        components::scroll_offset(page::scroll_id(), move |offset| {
            Message::Left(movement.clone(), offset)
        })
    }

    /// The search field's text changed to `text`.
    fn search_changed(&mut self, text: String) -> Task<Message> {
        match self.browsing.search_changed(text, self.catalog.view()) {
            SearchStep::Done => Task::none(),
            SearchStep::Open(movement) => self.leave(movement),
        }
    }

    /// The content area: the header over the screen's body.
    fn content<'a>(
        &'a self,
        ctx: &Ctx<'a>,
        nav_style: components::NavStyle,
        on_drag: Message,
    ) -> Element<'a, Message> {
        let browsing = &self.browsing;
        let catalog = self.catalog.view();
        let state = header::State {
            heading: header::heading(
                browsing.route(),
                browsing.query(),
                catalog,
                browsing.found(),
                browsing.shown(),
                self.qa_date.unwrap_or_else(Day::today),
                &self.i18n,
            ),
            // The tools of a category page or a search, once there is
            // something to sort.
            refine: (matches!(browsing.route(), Route::Category(_) | Route::Search)
                && catalog.ready().is_some()
                && browsing.basis().counts.candidates > 0)
                .then_some(&self.bar),
            search: browsing.search_text().to_string(),
            back_label: match (browsing.route(), browsing.history().peek_back()) {
                (Route::App(_), Some(entry)) => {
                    Some(header::back_label(entry, catalog, &self.i18n))
                }
                _ => None,
            },
            // The rail is too narrow for the field: it is in the header.
            field_here: nav_style == components::NavStyle::Rail,
            can_back: browsing.history().can_go_back(),
            can_forward: browsing.history().can_go_forward(),
            indicator: self.activity_indicator(),
        };
        let header = header::view(ctx, &state, on_drag);

        let screen = match browsing.route() {
            Route::Discover => discover::view(ctx, catalog, self.look.discover, self.look.pill),
            Route::Category(category) => categories::page(
                ctx,
                catalog,
                *category,
                categories::PageLook {
                    pill: self.look.pill,
                    cards: self.look.cards,
                    level: self.level,
                    shown: browsing.shown(),
                    bar: &self.bar,
                },
            ),
            Route::Installed => installed::view(
                ctx,
                catalog,
                self.look.pill,
                self.look.recent,
                browsing.more_open(),
                self.level,
                (self.look.sources == crate::ui::sources::Placement::Installed)
                    .then(|| crate::ui::sources::view(ctx, &self.sources_page())),
            ),
            Route::Updates => updates::view(
                ctx,
                catalog,
                &self.updates,
                self.flatpak_lists(),
                self.queue.as_ref(),
                updates::PageLook {
                    level: self.level,
                    unfolded: browsing.more_open(),
                },
            ),
            Route::System => system::view(ctx, catalog),
            Route::Activity => activity::view(ctx, catalog, self.activity_look()),
            Route::Sources => crate::ui::sources::view(ctx, &self.sources_page()),
            Route::Search => search::view(
                ctx,
                catalog,
                browsing.query(),
                browsing.found(),
                browsing.more_open(),
                search::PageLook {
                    layout: self.look.results,
                    pill: self.look.pill,
                    level: self.level,
                    bar: &self.bar,
                },
            ),
            Route::App(id) => browse::app(
                ctx,
                catalog,
                id,
                &browse::PageLook {
                    level: self.level,
                    pill: self.look.pill,
                    qa_signature: self.qa_signature,
                    offer: browsing.offer_for(id, catalog).or_else(|| {
                        let item = catalog.ready()?.item(id)?;
                        browse::default_offer(item, self.source_order()).map(|offer| offer.source)
                    }),
                },
            ),
        };
        let mut content = column![header];
        let gutter = ctx.theme.sizing().gutter;
        let over_page = |line: Element<'a, Message>| {
            iced::widget::container(line).padding(iced::Padding {
                top: 0.0,
                right: gutter,
                bottom: ctx.theme.spacing().md,
                left: gutter,
            })
        };
        if let Some(refusal) = self.notice {
            content = content.push(over_page(components::alert(
                hyprnux_ui::icons::IconName::LinkBreak,
                &notice_text(&self.i18n, self.level, refusal),
                components::AlertVariant::Warning,
                Some(Message::NoticeClosed),
                ctx.theme,
            )));
        }
        if let Some(notice) = self.launches.notice() {
            content = content.push(over_page(components::alert(
                hyprnux_ui::icons::IconName::Warning,
                &launch_flow::notice_text(&self.i18n, self.level, notice),
                components::AlertVariant::Warning,
                Some(Message::NoticeClosed),
                ctx.theme,
            )));
        }
        // What the Flatpak flows say: the Flathub card, and why a source
        // was not used.
        #[cfg(feature = "net")]
        if let Some(card) = self.flathub_card() {
            let look = welcome::Look { level: self.level };
            content = content.push(over_page(
                welcome::view_with(&card, look, &self.i18n, ctx.theme).map(Message::Flathub),
            ));
        }
        // The card put aside, the offer goes on over Discover alone.
        #[cfg(feature = "net")]
        if let (Route::Discover, Some(banner)) = (browsing.route(), self.flathub_banner()) {
            content = content.push(over_page(
                welcome::banner::view(&banner, &self.i18n, ctx.theme).map(Message::Flathub),
            ));
        }
        #[cfg(feature = "net")]
        if let Some(alert) = self.flathub_ui.alert() {
            content = content.push(over_page(components::alert(
                hyprnux_ui::icons::IconName::Warning,
                &flatpak_alert_text(&self.i18n, self.level, alert),
                components::AlertVariant::Warning,
                Some(Message::NoticeClosed),
                ctx.theme,
            )));
        }
        if let Some(end) = &self.switch_end {
            content = content.push(over_page(end.view(&self.i18n, ctx.theme)));
        }
        if let Some(end) = &self.queue_end {
            content = content.push(over_page(end.view(&self.i18n, ctx.theme)));
        }
        content
            .push(page::body(ctx.theme, screen))
            .height(Length::Fill)
            .into()
    }
}

/// The line over the page when a link opened nothing: plain words in
/// Basic (a source the store does not know, or a link it cannot open), and
/// in Advanced the reason after them.
fn notice_text(i18n: &I18n, level: Level, refusal: Refusal) -> String {
    let basic = i18n.t(if refusal.is_unknown_source() {
        keys::LINK_UNKNOWN_SOURCE
    } else {
        keys::LINK_UNREADABLE
    });
    if !level.is_advanced() {
        return basic;
    }
    let reason = match refusal {
        Refusal::Unreadable => i18n.t(keys::LINK_ADVANCED_UNREADABLE),
        Refusal::Link => i18n.t(keys::LINK_ADVANCED_LINK),
        Refusal::NotRegular => i18n.t(keys::LINK_ADVANCED_NOT_REGULAR),
        Refusal::TooLarge => i18n.t_with(
            keys::LINK_ADVANCED_TOO_LARGE,
            &[("max", &i18n.format_number(flatpakref::MAX_BYTES / 1024))],
        ),
        Refusal::NotText => i18n.t(keys::LINK_ADVANCED_NOT_TEXT),
        Refusal::Malformed => i18n.t(keys::LINK_ADVANCED_MALFORMED),
        Refusal::Name => i18n.t(keys::LINK_ADVANCED_NAME),
        Refusal::NoUrl | Refusal::OtherSource => i18n.t_with(
            keys::LINK_ADVANCED_OTHER_SOURCE,
            &[("flathub", flatpakref::FLATHUB_REPO)],
        ),
    };
    format!("{basic}\n{reason}")
}

/// The line over the page when a Flatpak flow did not use a source: plain
/// words in Basic, and in Advanced the reason after them.
#[cfg(feature = "net")]
fn flatpak_alert_text(i18n: &I18n, level: Level, alert: flathub_flow::FlatpakAlert) -> String {
    match alert {
        flathub_flow::FlatpakAlert::NotFlathub => i18n.t(keys::FLATHUB_ALERT_NOT_FLATHUB),
        #[cfg(debug_assertions)]
        flathub_flow::FlatpakAlert::Simulated => i18n.t(keys::FLATHUB_ALERT_SIMULATED),
        flathub_flow::FlatpakAlert::SourceUnusable => {
            let basic = i18n.t(keys::FLATHUB_ALERT_SOURCE_UNUSABLE_BASIC);
            if level.is_advanced() {
                format!(
                    "{basic}\n{}",
                    i18n.t(keys::FLATHUB_ALERT_SOURCE_UNUSABLE_DETAIL)
                )
            } else {
                basic
            }
        }
    }
}

/// The page a request names, for the requests that name one directly (a
/// search and a `.flatpakref` take their own ways).
fn page_of(request: &OpenRequest) -> Option<Route> {
    match request {
        OpenRequest::App(id) => Some(Route::App(DocId::App(id.clone()))),
        OpenRequest::Updates => Some(Route::Updates),
        OpenRequest::Sources => Some(Route::Sources),
        OpenRequest::Search(_) | OpenRequest::FlatpakRef(_) => None,
    }
}

/// Reads a link's `.flatpakref` on a thread of its own: a slow or stuck
/// file system never stalls the window, and holds only its slot of
/// [`reads::IN_FLIGHT_MAX`]. A thread that cannot start, or ends without an
/// answer, answers « unreadable ».
fn read_flatpakref(read: reads::Read) -> Task<Message> {
    let reads::Read { epoch, path } = read;
    let (sender, answer) = futures_channel::oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("hyprnux-store-link".into())
        .spawn(move || {
            let _ = sender.send(flatpakref::read(&path));
        });
    match spawned {
        Ok(_) => Task::perform(answer, move |answer| {
            Message::FlatpakRefRead(epoch, answer.unwrap_or(Err(Refusal::Unreadable)))
        }),
        Err(_) => Task::done(Message::FlatpakRefRead(epoch, Err(Refusal::Unreadable))),
    }
}

/// Puts a page back where it was: scrolled, and the card it was left by
/// focused. A page a link opened is scrolled to the top with nothing
/// focused, whatever held the focus before (`Restore::blur`).
fn put_back(restore: Restore, theme: &HyprnuxTheme) -> Task<Message> {
    let scroll = iced::widget::operation::scroll_to(
        page::scroll_id(),
        iced::widget::scrollable::AbsoluteOffset {
            x: 0.0,
            y: restore.scroll_y,
        },
    );
    if restore.blur {
        return scroll.chain(iced::advanced::widget::operate(
            iced::advanced::widget::operation::focusable::unfocus(),
        ));
    }
    match restore.focus {
        Some(id) => scroll.chain(components::focus_into_view(page::item_id(&id), theme)),
        None => scroll,
    }
}

/// The strings after the shell config changed: a fresh resolution (via
/// `reresolve`) when the setting decides the language, `None` while `--lang`
/// pins it for the run.
fn language_after_config_change(
    lang_override: Option<&str>,
    reresolve: impl FnOnce() -> I18n,
) -> Option<I18n> {
    lang_override.is_none().then(reresolve)
}

/// The window title: `Hyprnux ` and the translated app name.
fn window_title(i18n: &I18n) -> String {
    format!("{TITLE_PREFIX}{}", i18n.t(keys::APP_TITLE))
}

/// The window controls' menu, from the app's strings.
fn chrome_menu_labels(i18n: &I18n) -> components::ChromeMenuLabels {
    components::ChromeMenuLabels::new(
        i18n.t(keys::MENU_FULLSCREEN),
        i18n.t(keys::MENU_PIN),
        i18n.t(keys::MENU_FLOAT),
        i18n.t(keys::MENU_CLOSE),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalog_builder_starts_once_per_pacman_and_stops_without_one() {
        use crate::backend::pacman::backend::probe;
        use crate::test_support::{conf_dump_all, pacman_sandbox};

        let sandbox = pacman_sandbox("app-catalog", &[], &[]);
        let backend = || {
            probe(
                sandbox.root.clone(),
                Ok(sandbox.runtime()),
                conf_dump_all(&[]),
            )
            .unwrap()
        };
        let (first, second) = (backend(), backend());
        assert_eq!(builder_change(None, Some(&first)), BuilderChange::Start);
        assert_eq!(
            builder_change(Some(&first), Some(&first)),
            BuilderChange::Keep
        );
        // Another detection built another backend: follow that one.
        assert_eq!(
            builder_change(Some(&first), Some(&second)),
            BuilderChange::Start
        );
        assert_eq!(builder_change(Some(&first), None), BuilderChange::Stop);
        assert_eq!(builder_change(None, None), BuilderChange::Stop);
    }

    /// A snapshot that tells itself apart by its generation.
    fn built(generation: u64) -> Arc<Snapshot> {
        use crate::catalog::swcatalog::{State, SwCatalog};

        let empty = SwCatalog {
            state: State::Missing,
            collections: Vec::new(),
            unread: Vec::new(),
        };
        Arc::new(Snapshot::build(
            &[],
            &empty,
            &"en".parse().unwrap(),
            generation,
            None,
        ))
    }

    /// The generation of the snapshot the screens get, if they get one.
    fn shown(catalog: &CatalogState) -> Option<u64> {
        match catalog.view() {
            Catalog::Ready(snapshot) => Some(snapshot.generation),
            Catalog::Loading | Catalog::Unavailable => None,
        }
    }

    #[test]
    fn only_the_running_builder_s_snapshot_is_kept() {
        // Restarted: the builder of epoch 1 was stopped, the one of epoch 2
        // runs and has built nothing yet.
        let mut catalog = CatalogState::Building { last: None };
        assert!(!take_built(&mut catalog, Some(2), 1, built(7)));
        assert_eq!(shown(&catalog), None, "the stopped builder's");
        assert!(take_built(&mut catalog, Some(2), 2, built(8)), "the first");
        assert_eq!(shown(&catalog), Some(8));
        assert!(!take_built(&mut catalog, Some(2), 1, built(9)));
        assert_eq!(shown(&catalog), Some(8), "late, after the new one");
        // Stopped with no pacman: nothing is kept.
        let mut catalog = CatalogState::NoPacman;
        assert!(!take_built(&mut catalog, None, 2, built(10)));
        assert_eq!(shown(&catalog), None);
    }

    #[test]
    fn the_first_build_shows_the_skeleton_and_a_rebuild_keeps_the_snapshot() {
        let mut catalog = CatalogState::Waiting;
        assert!(catalog.is_loading());
        catalog.start_building();
        assert!(catalog.is_loading(), "the very first build");
        assert!(take_built(&mut catalog, Some(1), 1, built(1)), "the first");
        assert_eq!(shown(&catalog), Some(1));

        // A new pacman backend restarts the builder (epoch 2): the old
        // snapshot stays, with no skeleton and no frames for one.
        catalog.start_building();
        assert_eq!(shown(&catalog), Some(1), "kept while rebuilding");
        assert!(!catalog.is_loading());
        // Restarted again before the first rebuild answered.
        catalog.start_building();
        assert_eq!(shown(&catalog), Some(1), "kept over two restarts");
        // The stopped builder's late result changes nothing.
        assert!(!take_built(&mut catalog, Some(3), 2, built(2)));
        assert_eq!(shown(&catalog), Some(1), "a stale epoch");
        assert!(
            !take_built(&mut catalog, Some(3), 3, built(3)),
            "a rebuild is not the first snapshot"
        );
        assert_eq!(shown(&catalog), Some(3), "the new one replaces it");
    }

    #[test]
    fn a_language_rebuild_keeps_the_old_snapshot_until_the_new_one_arrives() {
        // `set_language` makes the running builder build again under the
        // same epoch and leaves the state alone.
        let mut catalog = CatalogState::Ready(built(4));
        assert_eq!(shown(&catalog), Some(4), "while the builder works");
        assert!(!catalog.is_loading());
        assert!(!take_built(&mut catalog, Some(1), 1, built(5)));
        assert_eq!(shown(&catalog), Some(5));
    }

    #[test]
    fn losing_pacman_drops_the_snapshot_and_a_new_one_starts_from_the_skeleton() {
        let mut catalog = CatalogState::Ready(built(1));
        catalog.lose(CatalogState::NoPacman);
        assert!(matches!(catalog.view(), Catalog::Unavailable));
        // A snapshot that was still on its way is not taken either.
        assert!(!take_built(&mut catalog, None, 1, built(2)));
        assert!(matches!(catalog.view(), Catalog::Unavailable));
        catalog.start_building();
        assert!(catalog.is_loading(), "nothing to keep from before");

        let mut catalog = CatalogState::Building {
            last: Some(built(1)),
        };
        catalog.lose(CatalogState::NoPacman);
        assert!(matches!(catalog.view(), Catalog::Unavailable));
    }

    #[test]
    fn a_swap_of_snapshot_keeps_the_route_and_the_list_it_was_opened_to() {
        use crate::ui::browsing::Browsing;
        use crate::ui::history::History;

        let route = Route::Category(crate::catalog::categories::Category::Games);
        let mut browsing = Browsing::new(History::new(route.clone()));
        let mut catalog = CatalogState::Ready(built(1));
        browsing.show_more(&route, catalog.view());
        assert_eq!(browsing.limit(), 2 * page::LIST_STEP);

        // What the app does for a restart, then for the answer.
        catalog.start_building();
        browsing.refresh_found(catalog.view());
        assert_eq!(browsing.route(), &route);
        assert_eq!(browsing.limit(), 2 * page::LIST_STEP);
        assert!(!take_built(&mut catalog, Some(2), 2, built(2)));
        browsing.refresh_found(catalog.view());
        assert_eq!(shown(&catalog), Some(2));
        assert_eq!(browsing.route(), &route, "the route");
        assert_eq!(browsing.limit(), 2 * page::LIST_STEP, "« Afficher plus »");
    }

    #[test]
    fn window_title_starts_with_hyprnux_for_the_hyprland_rules() {
        assert!(TITLE_PREFIX.starts_with("Hyprnux "));
        assert_eq!(window_title(&I18n::builtin_for("en")), "Hyprnux Store");
        for tag in ["en", "fr", "fr-CA", "de"] {
            let title = window_title(&I18n::builtin_for(tag));
            assert!(title.starts_with(TITLE_PREFIX), "{tag}: {title}");
        }
    }

    #[test]
    fn the_language_setting_is_followed_unless_lang_pins_it() {
        let followed = language_after_config_change(None, || I18n::builtin_for("fr"));
        assert_eq!(
            followed.map(|i18n| i18n.t(keys::NAV_DISCOVER)).as_deref(),
            Some("Découvrir")
        );
        let mut asked = false;
        let pinned = language_after_config_change(Some("de"), || {
            asked = true;
            I18n::builtin_for("fr")
        });
        assert!(pinned.is_none());
        assert!(!asked, "a pinned language must not even be re-resolved");
    }

    #[test]
    fn the_theme_override_pins_dark_and_light_over_the_appearance() {
        let appearance = Appearance::default();
        let mut theme = HyprnuxTheme::new(false);
        resolve_theme(&mut theme, &appearance, None, Some(false));
        assert!(!theme.is_dark());
        resolve_theme(&mut theme, &appearance, None, Some(true));
        assert!(theme.is_dark());
    }

    #[test]
    fn the_theme_override_survives_a_system_scheme_change() {
        let appearance = Appearance::default();
        let mut theme = HyprnuxTheme::new(false);
        resolve_theme(
            &mut theme,
            &appearance,
            Some(ColorScheme::Light),
            Some(true),
        );
        assert!(theme.is_dark());
    }

    #[test]
    fn an_older_icon_theme_read_never_replaces_a_newer_one() {
        let mut applied = 0;
        assert!(take_newer_read(&mut applied, 1));
        assert!(take_newer_read(&mut applied, 3));
        assert!(!take_newer_read(&mut applied, 2), "ended late");
        assert!(!take_newer_read(&mut applied, 3), "not twice");
        assert!(take_newer_read(&mut applied, 4));
    }

    #[test]
    fn the_updates_action_lands_on_the_updates_screen() {
        assert_eq!(page_of(&OpenRequest::Updates), Some(Route::Updates));
        let gimp: AppId = "org.gimp.GIMP".parse().unwrap();
        assert_eq!(
            page_of(&OpenRequest::App(gimp.clone())),
            Some(Route::App(DocId::App(gimp)))
        );
        assert_eq!(page_of(&OpenRequest::Search("x".into())), None);
        assert_eq!(page_of(&OpenRequest::Sources), Some(Route::Sources));
    }

    #[test]
    fn a_refused_link_says_so_plainly_and_the_reason_only_in_advanced() {
        let refusals = [
            Refusal::Unreadable,
            Refusal::Link,
            Refusal::NotRegular,
            Refusal::TooLarge,
            Refusal::NotText,
            Refusal::Malformed,
            Refusal::Name,
            Refusal::NoUrl,
            Refusal::OtherSource,
        ];
        for tag in ["en", "fr"] {
            let i18n = I18n::builtin_for(tag);
            for refusal in refusals {
                let basic = notice_text(&i18n, Level::Basic, refusal);
                let advanced = notice_text(&i18n, Level::Advanced, refusal);
                assert!(
                    !basic.contains('\n') && !basic.contains("store."),
                    "{tag} {basic}"
                );
                assert!(
                    !basic.contains(".flatpakref"),
                    "{tag}: Basic stays plain: {basic}"
                );
                let (first, reason) = advanced.split_once('\n').expect("a reason in Advanced");
                assert_eq!(first, basic);
                assert!(
                    reason.contains(".flatpakref") && !reason.contains("{{"),
                    "{tag} {reason}"
                );
            }
            let other = notice_text(&i18n, Level::Advanced, Refusal::OtherSource);
            assert!(other.contains(flatpakref::FLATHUB_REPO), "{other}");
            let large = notice_text(&i18n, Level::Advanced, Refusal::TooLarge);
            assert!(large.contains("64"), "{large}");
        }
        let fr = I18n::builtin_for("fr");
        assert_eq!(
            notice_text(&fr, Level::Basic, Refusal::OtherSource),
            "Ce lien vient d’une source que la Boutique ne connaît pas."
        );
        for basic in [
            notice_text(&fr, Level::Basic, Refusal::OtherSource),
            notice_text(&fr, Level::Basic, Refusal::Malformed),
        ] {
            for word in ["D-Bus", "URI", "dépôt", "paquet", "flatpak"] {
                assert!(!basic.contains(word), "{basic}");
            }
        }
    }
}

#[cfg(test)]
mod action_tests;
mod activity_flow;
#[cfg(test)]
mod activity_tests;
mod aur_catalogue;
#[cfg(all(test, feature = "net"))]
mod aur_catalogue_tests;
mod aur_flow;
#[cfg(all(test, feature = "net"))]
mod aur_flow_tests;
mod badge;
#[cfg(test)]
mod badge_tests;
#[cfg(test)]
mod close_tests;
#[cfg(feature = "net")]
mod db_refresh;
#[cfg(all(test, feature = "net"))]
mod db_refresh_tests;
#[cfg(feature = "net")]
mod flathub_flow;
#[cfg(all(test, feature = "net"))]
mod flathub_flow_tests;
#[cfg(feature = "net")]
mod flatpak_catalog;
#[cfg(feature = "net")]
mod flatpak_flow;
#[cfg(feature = "net")]
mod flatpak_updates;
mod launch_flow;
#[cfg(test)]
mod launch_tests;
#[cfg(test)]
mod level_tests;
#[cfg(all(test, debug_assertions))]
mod qa_confirm_tests;
mod shots_flow;
#[cfg(all(test, feature = "net"))]
mod shots_tests;
mod sources_flow;
mod switch_flow;
#[cfg(test)]
mod switch_tests;
mod update_queue;
#[cfg(all(test, feature = "net"))]
mod update_queue_tests;
