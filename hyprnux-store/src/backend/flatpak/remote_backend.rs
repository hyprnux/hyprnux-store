//! One of the person's remotes as a source of its own: what plans an
//! install, a removal or an update from it. Each action's `Planner` is the
//! remote's, so a plan never mixes remotes, and `Intent` stays as it is.
//!
//! For everyone ([`FlatpakBackend::for_everyone`]): the same
//! person's Flathub remote is what the plan reads (the review), and the
//! steps it makes are runs of the system installation, from the system's
//! Flathub. Such a backend installs and removes; it plans no update.
//!
//! For the system's apps' updates (
//! [`FlatpakBackend::for_system_updates`]): one of the system's own
//! Flathub remotes, read in the system installation and planning its
//! updates only, never an install or a removal.

use std::sync::Arc;

use super::plan::name_of;
use super::FlatpakBackend;
use crate::backend::traits::{Backend, Installer, Remover, UpdateScope, Updater};
use crate::backend::transaction::{DbFingerprint, FingerprintInput, Transaction};
use crate::backend::types::{
    AvailableUpdate, BackendError, CancelToken, InstallReason, InstalledPackage, Origin,
    PackageKind,
};
use crate::helper::protocol::RemoveMode;
use crate::ident::{FlatpakInstallation, PackageName, RemoteName, SourceId};

/// The backend of one remote of the person's, enabled and checked.
#[derive(Debug)]
pub struct FlatpakRemoteBackend {
    pub(super) inner: Arc<FlatpakBackend>,
    pub(super) remote: RemoteName,
    /// For everyone: the system's remote its steps install from and remove
    /// the apps of. `None`: the person's own installation.
    pub(super) everyone: Option<RemoteName>,
    /// The system's apps' updates: `remote` is the system's own, read in
    /// the system installation.
    pub(super) system_reads: bool,
}

impl FlatpakBackend {
    /// The backend of `remote`, when it is one of the person's remotes,
    /// enabled and checked (its GPG checks on). A remote named `flathub`
    /// that is not at Flathub's address is not one: the store does not take
    /// it for Flathub, and does not use it as a source. Neither is a remote
    /// named like one of Flatpak's files (`.flatpakref`, `.flatpak`,
    /// `.flatpakrepo`): `flatpak install` would read its name
    /// as a file to install from, so no run names it
    /// ([`crate::flatpak_argv::names_a_file`]).
    pub fn for_remote(self: &Arc<Self>, remote: RemoteName) -> Option<Arc<FlatpakRemoteBackend>> {
        let known = self.remotes.iter().find(|known| known.name == remote)?;
        let named_flathub = remote.as_str() == hyprnux_flathub_file::FLATHUB_REMOTE_NAME;
        let usable = !known.disabled
            && known.verified
            && !crate::flatpak_argv::names_a_file(&remote)
            && (!named_flathub || hyprnux_flathub_file::is_flathub_url(&known.url));
        usable.then(|| {
            Arc::new(FlatpakRemoteBackend {
                inner: Arc::clone(self),
                remote,
                everyone: None,
                system_reads: false,
            })
        })
    }

    /// The backend of `remote` for everyone: one of the person's remotes as
    /// [`for_remote`](Self::for_remote) takes it, that is Flathub (its URL),
    /// and a system remote to install from ([`Self::everyone_origin`]).
    /// `None` otherwise: no app of another remote is installed for
    /// everyone ([`Self::everyone_refusal`] says why, when it can). Who may
    /// confirm such a plan is the runner's to check.
    pub fn for_everyone(self: &Arc<Self>, remote: RemoteName) -> Option<Arc<FlatpakRemoteBackend>> {
        if self.everyone_refusal(&remote).is_some() {
            return None;
        }
        let everyone = self.everyone_origin()?;
        let mine = self.for_remote(remote)?;
        Some(Arc::new(FlatpakRemoteBackend {
            inner: Arc::clone(&mine.inner),
            remote: mine.remote.clone(),
            everyone: Some(everyone),
            system_reads: false,
        }))
    }

    /// The backend of the system's apps from `remote`, one of the system's
    /// remotes: it lists and plans their updates only, each
    /// read and each step in the system installation. Who may confirm such
    /// a plan is the runner's to check, as for an install for everyone.
    pub(super) fn for_system_updates(self: &Arc<Self>, remote: RemoteName) -> FlatpakRemoteBackend {
        FlatpakRemoteBackend {
            inner: Arc::clone(self),
            remote: remote.clone(),
            everyone: Some(remote),
            system_reads: true,
        }
    }
}

impl FlatpakRemoteBackend {
    /// The installation its steps change.
    pub fn installation(&self) -> FlatpakInstallation {
        match self.everyone {
            Some(_) => FlatpakInstallation::System,
            None => FlatpakInstallation::User,
        }
    }

    /// Whether its steps add Flathub to the system first: an install for
    /// everyone on a system with no Flathub of its own yet
    /// ([`FlatpakBackend::everyone_adds_flathub`]). Never for the person's
    /// installation. The review says it; the runner decides it again.
    pub fn adds_flathub_for_everyone(&self) -> bool {
        self.everyone.is_some() && !self.system_reads && self.inner.everyone_adds_flathub()
    }
}

impl FlatpakBackend {
    /// The person's installation's fingerprint with the system
    /// installation as read now: what a plan with steps for everyone is
    /// made against.
    pub(super) fn fingerprint_with_system(&self) -> Result<DbFingerprint, BackendError> {
        let mine = self.fingerprint()?;
        let system = super::system_read::read(self.root());
        Ok(DbFingerprint::of(&[
            FingerprintInput::Contents(mine.to_hex().into_bytes()),
            FingerprintInput::Contents(format!("{system:?}").into_bytes()),
        ]))
    }
}

impl Backend for FlatpakRemoteBackend {
    fn source(&self) -> SourceId {
        SourceId::Flatpak
    }

    /// The installation's apps from this remote (what its plans touch).
    fn installed(&self) -> Result<Vec<InstalledPackage>, BackendError> {
        self.apps_here(&CancelToken::new())?
            .into_iter()
            .map(|app| -> Result<InstalledPackage, BackendError> {
                Ok(InstalledPackage {
                    name: name_of(&app.reference)?,
                    version: app
                        .version
                        .unwrap_or_else(|| app.reference.branch().to_string()),
                    source: SourceId::Flatpak,
                    kind: PackageKind::App,
                    reason: InstallReason::Explicit,
                    origin: Origin::None,
                })
            })
            .collect()
    }

    /// The whole installation's: a plan made before any change to it is
    /// stale. For everyone, the system installation as read now too.
    fn fingerprint(&self) -> Result<DbFingerprint, BackendError> {
        if self.everyone.is_none() {
            return self.inner.fingerprint();
        }
        self.inner.fingerprint_with_system()
    }

    /// None for an install for everyone; the system's apps' updates are
    /// planned by their own backend ([`FlatpakBackend::for_system_updates`]).
    fn updater(&self) -> Option<&dyn Updater> {
        (self.everyone.is_none() || self.system_reads).then_some(self as &dyn Updater)
    }

    /// None for the system's apps' updates: they install nothing.
    fn installer(&self) -> Option<&dyn Installer> {
        (!self.system_reads).then_some(self as &dyn Installer)
    }

    /// None for the system's apps' updates: they remove nothing.
    fn remover(&self) -> Option<&dyn Remover> {
        (!self.system_reads).then_some(self as &dyn Remover)
    }
}

impl Installer for FlatpakRemoteBackend {
    fn plan_install(
        &self,
        targets: &[PackageName],
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        self.install_plan(targets, cancel)
    }
}

impl Remover for FlatpakRemoteBackend {
    /// Flatpak has no orphans to take with an app: `mode` changes nothing.
    fn plan_remove(
        &self,
        targets: &[PackageName],
        _mode: RemoveMode,
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        self.remove_plan(targets, cancel)
    }
}

impl Updater for FlatpakRemoteBackend {
    fn check_updates(&self, cancel: &CancelToken) -> Result<Vec<AvailableUpdate>, BackendError> {
        self.updates_here(cancel)
    }

    fn plan_update(
        &self,
        scope: &UpdateScope,
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        self.update_plan(scope, cancel)
    }

    /// An app's own update is a plan of its own ([`UpdateScope::Only`]).
    fn updates_apart(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::plan::bench::*;
    use super::super::SystemRemote;
    use super::*;
    use crate::backend::traits::{Action, Capabilities};
    use crate::test_support::Scratch;

    fn system_remote(name: &str, is_flathub: bool, disabled: bool) -> SystemRemote {
        SystemRemote {
            name: name.parse().unwrap(),
            is_flathub,
            verified: true,
            disabled,
        }
    }

    /// The person's remotes: Flathub, one that is switched off, one with
    /// its GPG checks off, and another one that is on.
    fn remotes() -> Vec<super::super::UserRemote> {
        vec![
            user_remote("flathub", hyprnux_flathub_file::FLATHUB_URL, false, true),
            user_remote(
                "flathub-beta",
                "https://dl.flathub.org/beta-repo/",
                true,
                true,
            ),
            user_remote("unsigned", "https://example.org/repo/", false, false),
            user_remote(
                "gnome-nightly",
                "https://nightly.gnome.org/repo/",
                false,
                true,
            ),
        ]
    }

    #[test]
    fn a_backend_exists_only_for_an_enabled_checked_remote_of_the_person() {
        let scratch = Scratch::new("flatpak-for-remote");
        let fixture = fixture(Vec::new()).into_shared();
        let inner = backend_over(&fixture, &scratch, remotes(), &[]);
        let known = |name: &str| inner.for_remote(name.parse().unwrap());
        assert!(known("flathub").is_some());
        assert!(known("gnome-nightly").is_some());
        // Switched off, GPG checks off, not one of the person's.
        assert!(known("flathub-beta").is_none());
        assert!(known("unsigned").is_none());
        assert!(known("elsewhere").is_none());
        // Building one reads nothing and runs nothing.
        assert_eq!(fixture.runs(), 0);
    }

    #[test]
    fn a_remote_named_flathub_that_is_not_at_flathubs_address_is_not_used() {
        let scratch = Scratch::new("flatpak-foreign");
        let fixture = fixture(Vec::new()).into_shared();
        let foreign = vec![user_remote(
            "flathub",
            "https://example.org/repo/",
            false,
            true,
        )];
        let inner = backend_over(&fixture, &scratch, foreign, &[]);
        assert!(inner.for_remote(flathub()).is_none());
        // Flathub's address under another name is Flathub's.
        let renamed = vec![user_remote(
            "my-flathub",
            hyprnux_flathub_file::FLATHUB_URL,
            false,
            true,
        )];
        let inner = backend_over(&fixture, &scratch, renamed, &[]);
        assert!(inner.for_remote("my-flathub".parse().unwrap()).is_some());
    }

    /// A remote of the person's, enabled and checked, but named
    /// like one of Flatpak's files, is no source: `flatpak install` would
    /// take its name for a file to install from. Fails while the name is
    /// taken on its shape alone.
    #[test]
    fn a_remote_named_like_a_file_is_not_used() {
        let scratch = Scratch::new("flatpak-file-named");
        let fixture = fixture(Vec::new()).into_shared();
        let named = [
            "evil.flatpakref",
            "evil.flatpak",
            "evil.flatpakrepo",
            "Evil.FLATPAK",
        ];
        let remotes = named
            .iter()
            .map(|name| user_remote(name, "https://example.org/repo/", false, true))
            .chain([user_remote(
                "my.flatpak-apps",
                "https://example.org/repo/",
                false,
                true,
            )])
            .collect();
        let inner = backend_over(&fixture, &scratch, remotes, &[]);
        for name in named {
            assert!(inner.for_remote(name.parse().unwrap()).is_none(), "{name}");
        }
        // A name that only holds the word is one.
        assert!(inner
            .for_remote("my.flatpak-apps".parse().unwrap())
            .is_some());
        assert_eq!(fixture.runs(), 0);
    }

    /// The review says Flathub is added for everyone exactly when
    /// the runner will add it: the system has no remote of Flathub's name
    /// (the backend's origin is then `flathub`, not in the system's list).
    /// Never when a usable Flathub is there, under any name; never for the
    /// person's installation; a remote of that name that is not Flathub, or
    /// is off, gives no backend for everyone at all. Fails while the answer
    /// is `false` for a system with none.
    #[test]
    fn an_install_for_everyone_adds_flathub_only_where_the_system_has_none() {
        let scratch = Scratch::new("flatpak-adds-flathub");
        let fixture = fixture(Vec::new()).into_shared();
        let person = || {
            vec![user_remote(
                "flathub",
                hyprnux_flathub_file::FLATHUB_URL,
                false,
                true,
            )]
        };
        let over = |system: Vec<SystemRemote>| {
            backend_with_system(&fixture, &scratch, person(), system, &[])
        };
        let adds = |system: Vec<SystemRemote>| {
            let inner = over(system);
            assert!(!inner
                .for_remote(flathub())
                .unwrap()
                .adds_flathub_for_everyone());
            inner
                .for_everyone(flathub())
                .map(|backend| backend.adds_flathub_for_everyone())
        };
        // No remote at all, or only others: it is added.
        assert_eq!(adds(Vec::new()), Some(true));
        assert_eq!(
            adds(vec![system_remote("gnome-nightly", false, false)]),
            Some(true)
        );
        // A usable Flathub: nothing is added, under its own name or another.
        assert_eq!(
            adds(vec![system_remote("flathub", true, false)]),
            Some(false)
        );
        assert_eq!(
            adds(vec![system_remote("flathub-system", true, false)]),
            Some(false)
        );
        // A `flathub` that is not Flathub or is off: never repaired, no
        // backend for everyone, so nothing to say.
        assert_eq!(adds(vec![system_remote("flathub", false, false)]), None);
        assert_eq!(adds(vec![system_remote("flathub", true, true)]), None);
        // Reading it runs nothing.
        assert_eq!(fixture.runs(), 0);
    }

    /// A system installation's remotes, each `(name, is_flathub, verified,
    /// disabled)`.
    type SystemRemotes<'a> = &'a [(&'a str, bool, bool, bool)];

    /// The rows of [`SystemRemotes`] as the system's remotes.
    fn system_remotes(system: SystemRemotes<'_>) -> Vec<SystemRemote> {
        system
            .iter()
            .map(|&(name, is_flathub, verified, disabled)| SystemRemote {
                name: name.parse().unwrap(),
                is_flathub,
                verified,
                disabled,
            })
            .collect()
    }

    /// When an app cannot be installed for everyone, the backend
    /// says which of the reasons it can tell apart is the one, and says none
    /// when nothing refuses. Each reason is the system's remote named
    /// `flathub` (the one that blocks the install: a usable remote under
    /// another name is a source), the address first, then the signatures,
    /// then the switch; or an app that is not Flathub's. `for_everyone` and
    /// the reason always agree, and nothing runs. Fails while the
    /// backend gives no reason.
    #[test]
    fn an_app_that_cannot_be_installed_for_everyone_has_the_reason_the_backend_can_tell() {
        use super::super::EveryoneRefused::{Disabled, Elsewhere, NotFlathub, Unsigned};

        let scratch = Scratch::new("flatpak-everyone-refusal");
        let fixture = fixture(Vec::new()).into_shared();
        // (the system's remotes, the app's remote, the reason).
        let cases: [(SystemRemotes<'_>, &str, Option<_>); 12] = [
            (&[("flathub", true, true, false)], "flathub", None),
            (&[], "flathub", None),
            (
                &[("flathub", false, true, false)],
                "flathub",
                Some(Elsewhere),
            ),
            (
                &[("flathub", true, false, false)],
                "flathub",
                Some(Unsigned),
            ),
            (&[("flathub", true, true, true)], "flathub", Some(Disabled)),
            // Several things wrong: the address is told first, the
            // signatures next.
            (
                &[("flathub", false, false, true)],
                "flathub",
                Some(Elsewhere),
            ),
            (&[("flathub", true, false, true)], "flathub", Some(Unsigned)),
            // A usable Flathub under another name is the source: the one
            // named `flathub` that is foreign does not block it.
            (
                &[
                    ("flathub", false, true, false),
                    ("my-hub", true, true, false),
                ],
                "flathub",
                None,
            ),
            // A remote of another name that is off or foreign is no
            // `flathub`: the runner adds the real one.
            (&[("other", false, false, true)], "flathub", None),
            // An app that is not Flathub's is not installed for everyone,
            // whatever the system has.
            (
                &[("flathub", true, true, false)],
                "gnome-nightly",
                Some(NotFlathub),
            ),
            (&[], "gnome-nightly", Some(NotFlathub)),
            (
                &[("flathub", true, true, true)],
                "gnome-nightly",
                Some(NotFlathub),
            ),
        ];
        for (system, remote, expected) in cases {
            let inner =
                backend_with_system(&fixture, &scratch, remotes(), system_remotes(system), &[]);
            let remote: RemoteName = remote.parse().unwrap();
            assert_eq!(inner.everyone_refusal(&remote), expected, "{system:?}");
            assert_eq!(
                inner.for_everyone(remote.clone()).is_none(),
                expected.is_some(),
                "{system:?} {remote}"
            );
        }
        assert_eq!(fixture.runs(), 0);
    }

    #[test]
    fn the_remotes_backend_is_a_flatpak_source_with_install_remove_and_update() {
        let bench = bench_for(Vec::new(), &[]);
        let backend = &bench.backend;
        assert_eq!(backend.source(), SourceId::Flatpak);
        let capabilities = Capabilities::of(&**backend);
        for action in [Action::Install, Action::Remove, Action::Update] {
            assert!(capabilities.offers(action), "{action:?}");
        }
        // Not a catalog of its own: AppStream is the catalog's.
        assert!(!capabilities.offers(Action::Browse));
        assert!(!capabilities.offers(Action::SearchOnline));
        assert!(backend.updater().unwrap().updates_apart());
        // Its fingerprint is the whole installation's.
        assert_eq!(
            backend.fingerprint().unwrap(),
            bench.inner.fingerprint().unwrap()
        );
    }

    #[test]
    fn its_installed_list_is_the_persons_apps_from_this_remote_only() {
        let bench = bench_for(Vec::new(), &[]);
        let installed = bench.backend.installed().unwrap();
        let names: Vec<&str> = installed.iter().map(|app| app.name.as_str()).collect();
        // Weather is the person's too, but from `gnome-nightly`.
        assert!(names.contains(&"org.gnome.Maps"));
        assert!(names.contains(&"org.videolan.VLC"));
        assert!(!names.contains(&"org.gnome.Weather"));
        let maps = installed
            .iter()
            .find(|app| app.name.as_str() == "org.gnome.Maps")
            .unwrap();
        assert_eq!(maps.version, "47.1");
        assert_eq!(maps.source, SourceId::Flatpak);
        bench.assert_only_user_reads();
    }
}
