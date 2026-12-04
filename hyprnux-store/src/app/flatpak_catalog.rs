//! The window's side of the Flatpak part of the catalog: which
//! remotes' AppStream data the catalog reads, which Flatpak apps are
//! installed, and what runs when Flatpak's side changed under the window.
//!
//! - **One source, shared.** The AppStream data of the person's installation
//!   is one [`FlatpakAppStream`], made once at startup: the catalog's
//!   builder and the icon service read through the same one, so the remotes
//!   change in one place ([`StoreApp::flatpak_follow`]) and an icon is
//!   looked up only in the tree of the read it came from.
//! - **Only the person's usable remotes.** The list the source reads is the
//!   person's remotes that are enabled, checked and not a `flathub` that is
//!   not Flathub: the same rule as `FlatpakBackend::for_remote`, which is
//!   what a review is planned from.
//! - **Nothing runs before it is needed.** Following the sources and the
//!   end of an action read the installed apps (one local read of the
//!   person's installation, off the UI thread); the one run that reaches the
//!   network is the AppStream refresh, at most once per launch and only for
//!   Flathub's data older than a day, with the network up and not metered.
//!   No timer: every read is the answer to a message.
//! - **After an add, the backend is detected again.** The backend the
//!   sources hold keeps the remotes it read at detection, so the one that
//!   follows an add replaces it for this window ([`FlatpakState::fresh`]) as
//!   long as those sources are the ones it replaces.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iced::Task;

use super::flathub_flow::off_thread;
use super::{Message, StoreApp};
use crate::actions::Origin;
use crate::backend::flatpak::{
    FlathubState, FlatpakBackend, FlatpakReadError, FlatpakUserDir, SystemApp, UserApp,
};
use crate::catalog::flatpak_source::FlatpakAppStream;
use crate::ident::{ActionId, FlatpakInstallation, RemoteName, SourceId};
use crate::net::status::{Connectivity, Metered, NetSnapshot};
use crate::planner::action::{Intent, Lane};
use crate::ui::review::flatpak as flatpak_review;

/// How old Flathub's AppStream data is before the window asks for it again.
const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// The Flatpak apps installed: the person's, and the system's.
type Apps = (Vec<UserApp>, Vec<SystemApp>);

/// What one read of the installation brought, for the window.
#[derive(Debug)]
pub struct FlatpakRead {
    /// The number of the read: an older answer is dropped.
    read: u64,
    /// The backend detected again for this read, when it asked for one.
    fresh: Option<Arc<FlatpakBackend>>,
    apps: Result<Apps, FlatpakReadError>,
}

impl FlatpakRead {
    /// A read of a test: nothing installed, nothing detected again.
    #[cfg(test)]
    pub(super) fn for_tests(read: u64) -> Self {
        Self {
            read,
            fresh: None,
            apps: Ok((Vec::new(), Vec::new())),
        }
    }

    /// The same, with `fresh` detected again.
    #[cfg(all(test, feature = "net"))]
    pub(super) fn for_tests_fresh(read: u64, fresh: Arc<FlatpakBackend>) -> Self {
        Self {
            fresh: Some(fresh),
            ..Self::for_tests(read)
        }
    }
}

/// A backend detected after Flathub was added, and the one it replaces.
struct Fresh {
    replaces: Arc<FlatpakBackend>,
    backend: Arc<FlatpakBackend>,
}

/// What the window keeps of the Flatpak part of the catalog.
pub(super) struct FlatpakState {
    /// The AppStream data of the person's installation; `None` when their
    /// folders give no installation to read.
    stream: Option<Arc<FlatpakAppStream>>,
    /// What the running builder was last given: its start and the remotes.
    /// `None` until it was given anything.
    applied: Option<(u64, Vec<RemoteName>)>,
    fresh: Option<Fresh>,
    /// Reads asked so far: the number of the last.
    reads: u64,
    /// The apps of the last read, given again to a builder that restarts.
    apps: Option<Apps>,
    /// The startup refresh was decided (once per launch).
    refresh_decided: bool,
    /// The Flatpak apps that wait, the person's and the ones installed for
    /// everyone, as their last read left them: what each list of the
    /// system's read is shown with until the next one comes, and what the
    /// screen lists while the system's is unknown (`flatpak_updates`).
    pub(super) updates: crate::ui::updates::model::FlatpakLists,
}

impl FlatpakState {
    /// The real system's: the person's installation folder, read by the
    /// effective user.
    pub(super) fn real() -> Self {
        let owner = rustix::process::geteuid().as_raw();
        Self::with_stream(
            crate::sources::real_flatpak_user_dir()
                .map(|dir| Arc::new(FlatpakAppStream::new(dir, Vec::new(), owner))),
        )
    }

    /// A test's: no installation to read.
    #[cfg(test)]
    pub(super) fn for_tests() -> Self {
        Self::with_stream(None)
    }

    fn with_stream(stream: Option<Arc<FlatpakAppStream>>) -> Self {
        Self {
            stream,
            applied: None,
            fresh: None,
            reads: 0,
            apps: None,
            refresh_decided: false,
            updates: crate::ui::updates::model::FlatpakLists::default(),
        }
    }

    /// The reads asked so far (a test's view of what was started).
    #[cfg(test)]
    pub(super) fn reads(&self) -> u64 {
        self.reads
    }

    /// The source the icon service follows.
    pub(super) fn stream(&self) -> Option<&Arc<FlatpakAppStream>> {
        self.stream.as_ref()
    }

    /// The backend to use where the sources detected `detected`: the one
    /// detected again after an add while `detected` is the one it replaces,
    /// else `detected` itself.
    pub(super) fn backend_for<'a>(
        &'a self,
        detected: &'a Arc<FlatpakBackend>,
    ) -> &'a Arc<FlatpakBackend> {
        match &self.fresh {
            Some(fresh) if Arc::ptr_eq(&fresh.replaces, detected) => &fresh.backend,
            _ => detected,
        }
    }
}

impl StoreApp {
    /// The remotes the catalog reads: the person's that a review could be
    /// planned from.
    fn flatpak_remotes(&self) -> Vec<RemoteName> {
        let Some(backend) = self.flatpak_backend() else {
            return Vec::new();
        };
        backend
            .user_remotes()
            .iter()
            .filter(|remote| backend.for_remote(remote.name.clone()).is_some())
            .map(|remote| remote.name.clone())
            .collect()
    }

    /// Whether the person's installation has a remote an install or a
    /// removal can be planned from: what lets the pages offer Install and
    /// « Retirer » for a Flatpak app.
    pub(super) fn flatpak_can_act(&self) -> bool {
        self.flatpak_backend().is_some_and(|backend| {
            backend
                .user_remotes()
                .iter()
                .any(|remote| !remote.disabled && remote.verified)
        })
    }

    /// Gives the running builder the Flatpak AppStream data of the remotes
    /// there are now (and none when Flatpak is off or has no remote), and
    /// the apps last read. A builder that started since is given them too.
    /// The same remotes for the same builder change nothing.
    pub(super) fn flatpak_follow(&mut self) {
        let remotes = self.flatpak_remotes();
        let Some(builder) = &self.catalog_builder else {
            self.flatpak.applied = None;
            return;
        };
        let wanted = (builder.epoch, remotes);
        if self.flatpak.applied.as_ref() == Some(&wanted) {
            return;
        }
        let source = match (&self.flatpak.stream, wanted.1.is_empty()) {
            (Some(stream), false) => {
                stream.set_remotes(wanted.1.clone());
                Some(Arc::clone(stream))
            }
            _ => None,
        };
        // The same source with other remotes is a new read: it is taken out
        // and put back, so the builder reads the folders (and follows their
        // `active` links) again.
        builder.handle.set_flatpak(None);
        builder.handle.set_flatpak(source);
        let (user, system) = self.flatpak.apps.clone().unwrap_or_default();
        builder.handle.set_flatpak_apps(user, system);
        self.flatpak.applied = Some(wanted);
    }

    /// The Flatpak part follows the sources that were just detected: the
    /// catalog's remotes, the installed apps and, once, Flathub's data when
    /// it is old.
    pub(super) fn flatpak_sources_changed(&mut self) -> Task<Message> {
        self.flatpak_follow();
        Task::batch([self.flatpak_read(false), self.flatpak_refresh_if_stale()])
    }

    /// Flathub was added and its data fetched (`FlathubMsg::Added` in its
    /// last stage), or the fetch could not even start: the remotes are read
    /// again (the new one must be seen) with the installed apps, and the
    /// catalog follows them when the answer comes.
    pub(super) fn flatpak_catalog_changed(&mut self) -> Task<Message> {
        self.flatpak_read(true)
    }

    /// An action ended: one of the person's Flatpak installation changed the
    /// apps installed.
    pub(super) fn flatpak_after_action(&mut self, id: &ActionId) -> Task<Message> {
        let flatpak = self
            .actions
            .get(id)
            .is_some_and(|shown| shown.action.lane() == Lane::User(SourceId::Flatpak));
        if flatpak {
            self.flatpak_read(false)
        } else {
            Task::none()
        }
    }

    /// Reads the installed apps off the UI thread, after detecting the
    /// backend again when `redetect`. The answer is [`Message::FlatpakRead`].
    fn flatpak_read(&mut self, redetect: bool) -> Task<Message> {
        self.flatpak.reads += 1;
        let read = self.flatpak.reads;
        let Some(backend) = self.flatpak_backend().cloned() else {
            // Flatpak is off or gone: no app of it is installed here.
            self.flatpak_apps_are(Apps::default());
            return Task::none();
        };
        let work = move || {
            let fresh = if redetect {
                backend.redetect().ok()
            } else {
                None
            };
            let source = fresh.as_ref().unwrap_or(&backend);
            let apps = source
                .installed_split()
                .map(|(user, system)| (user, system.to_vec()));
            (fresh, apps)
        };
        match off_thread(work) {
            Ok(reply) => Task::perform(reply, move |reply| {
                let (fresh, apps) = reply.unwrap_or((None, Err(FlatpakReadError::Failed)));
                Message::FlatpakRead(Arc::new(FlatpakRead { read, fresh, apps }))
            }),
            Err(why) => {
                eprintln!("hyprnux-store: the Flatpak apps cannot be read, no thread: {why}");
                Task::none()
            }
        }
    }

    /// The answer of a read: kept when it is the last asked. A backend
    /// detected again replaces the one the sources hold, and the catalog
    /// follows its remotes.
    pub(super) fn flatpak_read_ended(&mut self, end: &FlatpakRead) {
        if end.read != self.flatpak.reads {
            return;
        }
        if let Some(fresh) = &end.fresh {
            if let Some(detected) = self.flatpak_detected().cloned() {
                self.flatpak.fresh = Some(Fresh {
                    replaces: detected,
                    backend: Arc::clone(fresh),
                });
            }
            self.flatpak_follow();
        }
        match &end.apps {
            Ok(apps) => self.flatpak_apps_are(apps.clone()),
            Err(why) => eprintln!("hyprnux-store: the Flatpak apps were not read: {why}"),
        }
    }

    /// Says to the catalog which Flatpak apps are installed.
    fn flatpak_apps_are(&mut self, apps: Apps) {
        if let Some(builder) = &self.catalog_builder {
            builder
                .handle
                .set_flatpak_apps(apps.0.clone(), apps.1.clone());
        }
        self.flatpak.apps = Some(apps);
    }

    /// The first time the sources show Flathub as the person's: asks for its
    /// AppStream data again when it is more than a day old, off the UI
    /// thread. Never for a source that is off (there is no backend then),
    /// never twice in a launch.
    fn flatpak_refresh_if_stale(&mut self) -> Task<Message> {
        if self.flatpak.refresh_decided {
            return Task::none();
        }
        let Some(backend) = self.flatpak_backend().cloned() else {
            return Task::none();
        };
        let FlathubState::User { name, .. } = backend.flathub().clone() else {
            return Task::none();
        };
        self.flatpak.refresh_decided = true;
        let Some(user_dir) = backend.user_dir().cloned() else {
            return Task::none();
        };
        let work =
            move || refresh_if_stale(&backend, &name, &user_dir, SystemTime::now(), read_network);
        match off_thread(work) {
            Ok(reply) => Task::perform(reply, |reply| {
                Message::FlatpakRefreshed(reply.unwrap_or(false))
            }),
            Err(why) => {
                eprintln!("hyprnux-store: Flathub's data cannot be refreshed, no thread: {why}");
                Task::none()
            }
        }
    }

    /// The refresh ended: when it ran, the folders it made or swapped are
    /// followed again (a data folder that did not exist could not be).
    pub(super) fn flatpak_refreshed(&mut self, ran: bool) {
        if ran {
            self.flatpak.applied = None;
            self.flatpak_follow();
        }
    }

    /// « Réessayer » on a Flatpak action: a new review through the remote
    /// planner, in the installation the action changed. `None`
    /// when the action is not a Flatpak one, so pacman's retry goes on; a
    /// Flatpak action that cannot be asked again opens nothing, and never
    /// goes through pacman's planner.
    pub(super) fn flatpak_retry(&mut self, id: &ActionId) -> Option<Task<Message>> {
        let flatpak = self
            .actions
            .get(id)
            .is_some_and(|shown| shown.action.lane() == Lane::User(SourceId::Flatpak));
        if !flatpak {
            return None;
        }
        let Some(subject) = self.actions.subject(id) else {
            return Some(Task::none());
        };
        let (intent, origin) = (subject.intent.clone(), subject.origin.clone());
        // The Flatpak apps' update of « Tout mettre à jour »: theirs again,
        // read from what waits now.
        if origin == Origin::FlatpakUpdates {
            return Some(self.review_everything_flatpak());
        }
        // Where the action changed things, read off the plan it was reviewed
        // as; a plan that is not there asks for nothing.
        let was_in = self
            .actions
            .get(id)
            .and_then(|shown| shown.action.reviewed().map(flatpak_review::installation_of));
        let asked = was_in.and_then(|was_in| self.flatpak_retry_ask(&intent, &origin, was_in));
        Some(match asked {
            Some((remote, installation)) => {
                self.review_flatpak(intent, origin, remote, installation, false)
            }
            None => Task::none(),
        })
    }

    /// What the review of a retried Flatpak action asks for: the remote and
    /// the installation.
    ///
    /// - An install asks for everyone again, from the person's remote the
    ///   app's offers name: the review reads who it is for again.
    /// - A removal keeps the installation of the action, `was_in`. The
    ///   person's own: the remote of the app's offers, as the « Retirer »
    ///   button takes it. For everyone: the system's remote, as the
    ///   « Retirer » of an install for everyone takes it (the origin its
    ///   plan installed from, [`FlatpakBackend::everyone_origin`]); never
    ///   the person's copy, and nothing when the system has none to use.
    fn flatpak_retry_ask(
        &self,
        intent: &Intent,
        origin: &Origin,
        was_in: FlatpakInstallation,
    ) -> Option<(RemoteName, FlatpakInstallation)> {
        match (origin, intent) {
            (Origin::Item(item), Intent::Install(_)) => {
                let item = self.flatpak_item(item)?;
                let (_, remote) = flatpak_review::install_target(item, Some(SourceId::Flatpak))?;
                Some((remote, FlatpakInstallation::System))
            }
            (Origin::Item(item), Intent::Remove(..)) => match was_in {
                FlatpakInstallation::User => {
                    let (_, remote) = flatpak_review::remove_target(self.flatpak_item(item)?)?;
                    Some((remote, FlatpakInstallation::User))
                }
                FlatpakInstallation::System => {
                    let remote = self.flatpak_backend()?.everyone_origin()?;
                    Some((remote, FlatpakInstallation::System))
                }
            },
            _ => None,
        }
    }

    /// The catalog's item `id`, when the catalog is built.
    fn flatpak_item(
        &self,
        id: &crate::catalog::snapshot::ItemId,
    ) -> Option<&crate::catalog::snapshot::Item> {
        self.catalog.view().ready()?.item(id)
    }
}

/// NetworkManager's state, read once.
#[cfg(not(test))]
fn read_network() -> NetSnapshot {
    crate::bus::nm::read_once(&crate::bus::Bus::system())
}

/// A test never reads the real bus: the network is of no known state, which
/// is tried.
#[cfg(test)]
fn read_network() -> NetSnapshot {
    NetSnapshot {
        connectivity: Connectivity::Unknown,
        metered: Metered::Unknown,
        unreachable: false,
    }
}

/// Whether Flathub's data, last swapped in at `modified` (`None`: it has
/// none), is old enough to ask for again at `now`. A time in the future
/// (the clock was set back) is not old.
fn is_stale(modified: Option<SystemTime>, now: SystemTime) -> bool {
    match modified {
        None => true,
        Some(at) => now.duration_since(at).is_ok_and(|age| age > STALE_AFTER),
    }
}

/// Refreshes the AppStream data of `remote` when its `active` link (read
/// without following it) says it is old, and the network is up and not
/// metered (`network` reads it only then). Blocks. Whether the refresh ran
/// and succeeded.
fn refresh_if_stale(
    backend: &FlatpakBackend,
    remote: &RemoteName,
    user_dir: &FlatpakUserDir,
    now: SystemTime,
    network: impl FnOnce() -> NetSnapshot,
) -> bool {
    let link = user_dir
        .path()
        .join("appstream")
        .join(remote.as_str())
        .join("x86_64")
        .join("active");
    let modified = std::fs::symlink_metadata(link)
        .and_then(|meta| meta.modified())
        .ok();
    if !is_stale(modified, now) {
        return false;
    }
    let net = network();
    if net.connectivity == Connectivity::None || net.metered == Metered::Yes {
        return false;
    }
    match backend.refresh_appstream(remote) {
        Ok(()) => true,
        Err(why) => {
            eprintln!("hyprnux-store: Flathub's app data was not refreshed: {why}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
    }

    /// Data older than a day, or none, is asked for again; data from the
    /// last day, or dated in the future, is not. Fails on a refresh at each
    /// start, or on data that is never refreshed.
    #[test]
    fn data_is_stale_after_a_day_or_when_there_is_none() {
        let now = at(10 * DAY.as_secs());
        assert!(is_stale(None, now));
        assert!(is_stale(Some(at(0)), now));
        assert!(is_stale(Some(now - DAY - Duration::from_secs(1)), now));
        assert!(!is_stale(Some(now - DAY), now));
        assert!(!is_stale(Some(now - Duration::from_secs(60)), now));
        assert!(!is_stale(Some(now + Duration::from_secs(60)), now));
    }
}
