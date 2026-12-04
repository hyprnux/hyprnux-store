//! What a backend is: how it is detected, the one trait every backend
//! implements, and the optional capabilities it may add.
//!
//! A backend exposes only what it can do. Each capability is a sub-trait
//! reached through an `Option` accessor, so an action the backend lacks has
//! no method to call: there is no "unsupported" error to forget to handle.
//! [`Capabilities`] summarises the accessors for the UI, which offers an
//! action only when its capability is there.
//!
//! Every call is synchronous and may block (files, a child process later):
//! the planner runs them on a worker thread and reports through a job
//! channel (`planner::job`), never on the UI thread.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use super::transaction::{DbFingerprint, Transaction};
use super::types::{
    AvailableUpdate, BackendError, CancelToken, CatalogEntry, InstalledPackage, PackageInfo,
    SearchQuery,
};
use crate::ident::{AppId, PackageName, SourceId};

/// What a source's free `detect()` found. Detection reads files and
/// sockets only; it never runs the manager.
#[derive(Clone)]
pub enum Detection {
    Present(Arc<dyn Backend>),
    /// The manager is not on this system.
    Absent(AbsentInfo),
    /// The manager is there but something it needs is not. Not retried: a
    /// broken pacman (`Missing::RuntimeDir`, say) stays broken until the
    /// sources' order or a switch changes, or the store restarts.
    Broken(Missing),
    /// Turned off; nothing is detected behind it until it is turned on.
    Disabled(DisabledBy),
    /// This build of the store has no backend for the source yet: nothing
    /// was looked for, so it says neither that the manager is there nor that
    /// it is not.
    NotSupportedYet,
}

/// Who turned a source off, for its Sources card: a toggle the person can
/// flip, or one greyed as "Set by your administrator".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisabledBy {
    /// The person, in Settings (`sources.<id>.enabled`).
    User,
    /// The edition's policy or a lock file; the person cannot turn it on.
    Policy,
}

impl fmt::Debug for Detection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Present(backend) => write!(f, "Present({})", backend.source()),
            Self::Absent(info) => f.debug_tuple("Absent").field(info).finish(),
            Self::Broken(missing) => f.debug_tuple("Broken").field(missing).finish(),
            Self::Disabled(by) => f.debug_tuple("Disabled").field(by).finish(),
            Self::NotSupportedYet => f.write_str("NotSupportedYet"),
        }
    }
}

impl Detection {
    pub fn backend(&self) -> Option<&Arc<dyn Backend>> {
        match self {
            Self::Present(backend) => Some(backend),
            _ => None,
        }
    }

    /// What the source offers now: nothing unless it is present.
    pub fn capabilities(&self) -> Capabilities {
        self.backend()
            .map(|backend| Capabilities::of(backend.as_ref()))
            .unwrap_or_default()
    }
}

/// How a person gets an absent source, for the Sources card. Typed, not
/// text: the UI picks the plain-language sentence, so no shell command can
/// reach Basic from here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbsentInfo {
    pub how_to_add: HowToAdd,
    /// Where the card's button goes, if anywhere.
    pub link: Option<AddLink>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HowToAdd {
    /// Install the manager's package (Flatpak: `flatpak`), which the store
    /// can do.
    InstallPackage(PackageName),
    /// It needs a system setup the store does not make (snapd: an AUR
    /// package and AppArmor); the linked page explains it.
    SystemSetup,
    /// Not available on this system at all (apt on Arch).
    NotOnThisSystem,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddLink {
    /// A Settings page, by its compiled-in page path
    /// (`hyprnux-store/sources`).
    SettingsPage(&'static str),
    Store(StoreScreen),
}

/// A screen of the store itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreScreen {
    Sources,
    App(AppId),
}

/// What a broken source lacks; shown in Advanced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Missing {
    /// A program it runs, by absolute path (`/usr/bin/pacman-conf`).
    Program(&'static str),
    /// A file or folder it reads.
    Path(PathBuf),
    /// A service socket (`/run/snapd.socket`).
    Socket(PathBuf),
    /// A usable `$XDG_RUNTIME_DIR`, where the private copy of the package
    /// lists lives.
    RuntimeDir,
}

impl fmt::Display for Missing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Program(path) => write!(f, "the program {path} is missing"),
            Self::Path(path) => write!(f, "{} is missing", path.display()),
            Self::Socket(path) => write!(f, "the service socket {} is missing", path.display()),
            Self::RuntimeDir => f.write_str("a usable XDG_RUNTIME_DIR is missing"),
        }
    }
}

/// One package manager. Required: its id, what is installed, and the
/// fingerprint plans are checked against. Everything else is a capability.
pub trait Backend: Send + Sync {
    fn source(&self) -> SourceId;

    fn installed(&self) -> Result<Vec<InstalledPackage>, BackendError>;

    /// The state a plan made now would come from. The planner compares it
    /// with a plan's own before running it.
    ///
    /// The contract:
    /// - a planning call takes the fingerprint it stamps on its plan *before*
    ///   it reads the inputs: a file replaced in between then leaves the
    ///   plan older than the backend, so it is refused as stale, never taken
    ///   as fresh;
    /// - it changes whenever an input file is replaced or rewritten: each
    ///   file goes in with its [`FileStamp`](super::stamp::FileStamp)
    ///   (a rename changes the inode, an in-place rewrite the change time,
    ///   whatever the size and modification time);
    /// - a backend may also hash the contents of inputs that are small
    ///   ([`FingerprintInput::Contents`](super::transaction::FingerprintInput::Contents));
    /// - the kernel may stamp the change time at a coarse tick, so a rewrite
    ///   in place within the tick of the stamp, with the same size and
    ///   modification time, is only seen at the next change.
    fn fingerprint(&self) -> Result<DbFingerprint, BackendError>;

    /// Listing and searching without the network (AppStream, package lists).
    fn local_catalog(&self) -> Option<&dyn LocalCatalog> {
        None
    }

    /// Searching over the network (snapd, AUR).
    fn remote_search(&self) -> Option<&dyn RemoteSearch> {
        None
    }

    fn updater(&self) -> Option<&dyn Updater> {
        None
    }

    /// Installing by name.
    fn installer(&self) -> Option<&dyn Installer> {
        None
    }

    /// Removing what is installed: a source may remove what it cannot
    /// install by name (an AppImage arrives as a dropped file).
    fn remover(&self) -> Option<&dyn Remover> {
        None
    }
}

pub trait LocalCatalog: Send + Sync {
    fn search(&self, query: &SearchQuery) -> Result<Vec<CatalogEntry>, BackendError>;

    /// `Ok(None)` when the source has no such package.
    fn info(&self, name: &PackageName) -> Result<Option<PackageInfo>, BackendError>;
}

pub trait RemoteSearch: Send + Sync {
    /// Stops with [`BackendError::Cancelled`] once `cancel` is set.
    fn search(
        &self,
        query: &SearchQuery,
        cancel: &CancelToken,
    ) -> Result<Vec<CatalogEntry>, BackendError>;
}

// The calls below may use the network (Flatpak's remotes, the AUR RPC,
// snapd), so each takes the job's cancel token and stops with
// `BackendError::Cancelled` once it is set.

pub trait Updater: Send + Sync {
    /// What waits to be updated. An error when the source cannot tell,
    /// never an empty list: that one says "up to date".
    fn check_updates(&self, cancel: &CancelToken) -> Result<Vec<AvailableUpdate>, BackendError>;

    /// The plan that updates `scope`. pacman refuses
    /// [`UpdateScope::Only`]: it updates the whole system, never a partial
    /// upgrade.
    fn plan_update(
        &self,
        scope: &UpdateScope,
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError>;

    /// [`Installer::adopt_helper_plan`], for an update.
    fn adopt_helper_plan(
        &self,
        reviewed: &Transaction,
        outcome: crate::helper::protocol::Outcome,
    ) -> Result<Transaction, BackendError> {
        let _ = (reviewed, outcome);
        Err(BackendError::Refused(
            "this source has no root helper plan to adopt".to_string(),
        ))
    }

    /// Whether this source updates the packages it is given and nothing
    /// else ([`UpdateScope::Only`] is a plan of its own): only then may the
    /// UI offer to update a part, such as the apps apart from the system.
    /// `false` by default, and always for pacman, which updates the whole
    /// system at once.
    fn updates_apart(&self) -> bool {
        false
    }

    /// How what [`check_updates`](Self::check_updates) reads stands to the
    /// packages as they are now. [`Listing::Current`] by default.
    fn listing(&self) -> Listing {
        Listing::Current
    }
}

/// How the list an [`Updater`] reads stands to the packages as they are now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Listing {
    /// Read from the packages as they are now.
    #[default]
    Current,
    /// A change of them waits to be read again, and a rebuild that reads
    /// it is to come.
    Behind,
    /// Behind, and nothing will read them again by itself: a rebuild that
    /// failed, files that cannot be read or followed.
    Stuck,
}

/// What an update plan covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateScope {
    /// Everything this source would update ("Update everything"); a source
    /// leaves out what it holds back (a Flatpak update that adds
    /// permissions).
    All,
    /// These packages only (a held-back app's own button).
    Only(Vec<PackageName>),
}

pub trait Installer: Send + Sync {
    fn plan_install(
        &self,
        targets: &[PackageName],
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError>;

    /// The plan a root helper announced instead of `reviewed` (its
    /// `outcome`, which it did not commit), as a plan to review: the same
    /// source and request, the helper's changes, and the fingerprint read
    /// now. A source without a root helper has none to adopt.
    fn adopt_helper_plan(
        &self,
        reviewed: &Transaction,
        outcome: crate::helper::protocol::Outcome,
    ) -> Result<Transaction, BackendError> {
        let _ = (reviewed, outcome);
        Err(BackendError::Refused(
            "this source has no root helper plan to adopt".to_string(),
        ))
    }
}

pub trait Remover: Send + Sync {
    /// The plan of removing `targets`, with what `mode` says goes with them.
    fn plan_remove(
        &self,
        targets: &[PackageName],
        mode: crate::helper::protocol::RemoveMode,
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError>;

    /// [`Installer::adopt_helper_plan`], for a removal.
    fn adopt_helper_plan(
        &self,
        reviewed: &Transaction,
        outcome: crate::helper::protocol::Outcome,
    ) -> Result<Transaction, BackendError> {
        let _ = (reviewed, outcome);
        Err(BackendError::Refused(
            "this source has no root helper plan to adopt".to_string(),
        ))
    }
}

/// Something a person can ask a source to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    /// See what is installed: every present source.
    ListInstalled,
    /// Browse and search offline ([`LocalCatalog`]).
    Browse,
    /// Search online ([`RemoteSearch`]).
    SearchOnline,
    /// Look for updates and plan them ([`Updater`]).
    Update,
    /// Plan an install by name ([`Installer`]).
    Install,
    /// Plan a removal ([`Remover`]).
    Remove,
}

impl Action {
    pub const ALL: [Action; 6] = [
        Self::ListInstalled,
        Self::Browse,
        Self::SearchOnline,
        Self::Update,
        Self::Install,
        Self::Remove,
    ];
}

/// Which capabilities a source has right now, read from its accessors so
/// the two can never disagree. All `false` for a source that is not
/// present.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub installed: bool,
    pub local_catalog: bool,
    pub remote_search: bool,
    pub updates: bool,
    pub install: bool,
    pub remove: bool,
}

impl Capabilities {
    pub fn of(backend: &dyn Backend) -> Self {
        Self {
            installed: true,
            local_catalog: backend.local_catalog().is_some(),
            remote_search: backend.remote_search().is_some(),
            updates: backend.updater().is_some(),
            install: backend.installer().is_some(),
            remove: backend.remover().is_some(),
        }
    }

    /// Whether the UI may offer `action`. The only gate it uses.
    pub fn offers(self, action: Action) -> bool {
        match action {
            Action::ListInstalled => self.installed,
            Action::Browse => self.local_catalog,
            Action::SearchOnline => self.remote_search,
            Action::Update => self.updates,
            Action::Install => self.install,
            Action::Remove => self.remove,
        }
    }

    /// The actions offered, in [`Action::ALL`] order.
    pub fn actions(self) -> impl Iterator<Item = Action> {
        Action::ALL
            .into_iter()
            .filter(move |action| self.offers(*action))
    }
}

/// Why an action cannot be asked of a source. The UI never offers such an
/// action; this is the check behind that, for the planner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NotOffered {
    #[error("the source {0} is not available")]
    Unavailable(SourceId),
    #[error("the source {source_id} cannot do {action:?}")]
    Capability { source_id: SourceId, action: Action },
}

impl dyn Backend {
    fn lacks(&self, action: Action) -> NotOffered {
        NotOffered::Capability {
            source_id: self.source(),
            action,
        }
    }

    pub fn require_local_catalog(&self) -> Result<&dyn LocalCatalog, NotOffered> {
        self.local_catalog()
            .ok_or_else(|| self.lacks(Action::Browse))
    }

    pub fn require_remote_search(&self) -> Result<&dyn RemoteSearch, NotOffered> {
        self.remote_search()
            .ok_or_else(|| self.lacks(Action::SearchOnline))
    }

    pub fn require_updater(&self) -> Result<&dyn Updater, NotOffered> {
        self.updater().ok_or_else(|| self.lacks(Action::Update))
    }

    pub fn require_installer(&self) -> Result<&dyn Installer, NotOffered> {
        self.installer().ok_or_else(|| self.lacks(Action::Install))
    }

    pub fn require_remover(&self) -> Result<&dyn Remover, NotOffered> {
        self.remover().ok_or_else(|| self.lacks(Action::Remove))
    }
}
