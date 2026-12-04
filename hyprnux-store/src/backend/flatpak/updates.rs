//! The Flatpak apps' updates as one source: what the
//! Updates screen lists beside the system's, and what « Tout mettre à
//! jour » plans with them.
//!
//! Nothing new is read or run here: each of the person's remotes the store
//! uses ([`FlatpakBackend::for_remote`]) lists and plans its own apps
//! exactly as an app's own update does (`plan.rs`: the remote still follows
//! the app, the update is pinned to the commit whose permissions were read,
//! one that asks for more is left out of `All`), and the plans are put end
//! to end. An update run names its ref and commit, never its remote, so
//! the plans of two remotes are one plan of the person's installation.
//!
//! For an administrator's account, the apps installed for everyone
//! from the system's own Flathub are listed and planned the same way
//! ([`FlatpakBackend::for_system_updates`]): the same reads in the system
//! installation (Flatpak's own reads of the system's Flathub, the remote
//! the system's installs already read), the installed apps read on disk,
//! and each step the system's run of the same pinned update, which
//! Flatpak's own helper does under its own polkit rules. A system remote
//! that is not Flathub's, not checked or switched off is never asked: its
//! apps are not listed. Their list is kept apart from the person's
//! ([`FlatpakUpdates::lists`]), so one that cannot be read never hides the
//! other.

use std::sync::Arc;

use super::{FlatpakBackend, FlatpakRemoteBackend, SystemFlatpak};
use crate::backend::traits::{Backend, UpdateScope, Updater};
use crate::backend::transaction::{DbFingerprint, Transaction};
use crate::backend::types::{AvailableUpdate, BackendError, CancelToken, InstalledPackage};
use crate::ident::{FlatpakKind, PackageName, RemoteName, SourceId};

/// The Flatpak remotes the store lists updates from, as one source.
#[derive(Debug)]
pub struct FlatpakUpdates {
    inner: Arc<FlatpakBackend>,
    remotes: Vec<Arc<FlatpakRemoteBackend>>,
    /// The system's apps are listed and planned too (an administrator's
    /// account, a system Flathub the store uses).
    everyone: bool,
}

/// Each installation's list of updates, read apart: `None` for an
/// installation that is not listed.
#[derive(Debug)]
pub struct UpdateLists {
    pub mine: Option<Result<Vec<AvailableUpdate>, BackendError>>,
    pub everyone: Option<Result<Vec<AvailableUpdate>, BackendError>>,
}

/// The system's remotes whose apps' updates are listed: Flathub's (its
/// URL), checked, enabled, and not named like one of Flatpak's files.
fn system_remotes(system: &SystemFlatpak) -> impl Iterator<Item = &RemoteName> {
    system
        .remotes
        .iter()
        .filter(|remote| remote.is_flathub && remote.verified && !remote.disabled)
        .map(|remote| &remote.name)
        .filter(|name| !crate::flatpak_argv::names_a_file(name))
}

impl FlatpakBackend {
    /// The updates of the person's apps, from every remote of theirs the
    /// store uses (enabled, checked, not a name taken from Flathub), and,
    /// with `everyone` (an administrator's account), of the apps installed
    /// for everyone from a Flathub of the system's: `None` when there is
    /// nothing to list, so nothing is read.
    pub fn updates(self: &Arc<Self>, everyone: bool) -> Option<Arc<FlatpakUpdates>> {
        let remotes: Vec<_> = self
            .remotes
            .iter()
            .filter_map(|remote| self.for_remote(remote.name.clone()))
            .collect();
        let everyone = everyone && system_remotes(&self.system).next().is_some();
        (!remotes.is_empty() || everyone).then(|| {
            Arc::new(FlatpakUpdates {
                inner: Arc::clone(self),
                remotes,
                everyone,
            })
        })
    }
}

impl FlatpakUpdates {
    /// The system's remotes listed, as read on disk now, each holding at
    /// least one app: none without `everyone`.
    fn system(&self) -> Vec<Arc<FlatpakRemoteBackend>> {
        if !self.everyone {
            return Vec::new();
        }
        let read = super::system_read::read(self.inner.root());
        system_remotes(&read)
            .filter(|name| {
                read.apps
                    .iter()
                    .any(|app| app.origin == **name && app.reference.kind() == FlatpakKind::App)
            })
            .map(|name| Arc::new(self.inner.for_system_updates(name.clone())))
            .collect()
    }

    /// Each installation's list, apart: the person's, then the system's.
    /// Within one, one remote that cannot tell makes that list unknown,
    /// never a list that says less than what waits.
    pub fn lists(&self, cancel: &CancelToken) -> UpdateLists {
        let each = |remotes: &[Arc<FlatpakRemoteBackend>]| {
            let mut all = Vec::new();
            for remote in remotes {
                all.extend(remote.check_updates(cancel)?);
            }
            Ok(all)
        };
        let system = self.system();
        UpdateLists {
            mine: (!self.remotes.is_empty()).then(|| each(&self.remotes)),
            everyone: (!system.is_empty()).then(|| each(&system)),
        }
    }
}

impl Backend for FlatpakUpdates {
    fn source(&self) -> SourceId {
        SourceId::Flatpak
    }

    /// The apps of these remotes, the person's then the system's.
    fn installed(&self) -> Result<Vec<InstalledPackage>, BackendError> {
        let mut all = Vec::new();
        for remote in self.remotes.iter().chain(&self.system()) {
            all.extend(remote.installed()?);
        }
        Ok(all)
    }

    /// The person's whole installation, as each remote's plans take it,
    /// and the system's as read now when its apps are planned too.
    fn fingerprint(&self) -> Result<DbFingerprint, BackendError> {
        if self.everyone {
            self.inner.fingerprint_with_system()
        } else {
            self.inner.fingerprint()
        }
    }

    fn updater(&self) -> Option<&dyn Updater> {
        Some(self)
    }
}

impl Updater for FlatpakUpdates {
    /// Each remote's apps that wait, the person's remotes in their order,
    /// then the system's. One remote that cannot tell makes the whole list
    /// unknown ([`FlatpakUpdates::lists`] keeps the two apart).
    fn check_updates(&self, cancel: &CancelToken) -> Result<Vec<AvailableUpdate>, BackendError> {
        let mut all = Vec::new();
        for remote in self.remotes.iter().chain(&self.system()) {
            all.extend(remote.check_updates(cancel)?);
        }
        Ok(all)
    }

    /// Each remote's plan, end to end, the person's then the system's:
    /// [`UpdateScope::All`] is each one's own `All` (an update that asks
    /// for more waits for its own review); [`UpdateScope::Only`] asks each
    /// remote for the names of the apps it holds, and a name no remote
    /// holds is not found.
    fn plan_update(
        &self,
        scope: &UpdateScope,
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        cancel.check()?;
        // Before any plan reads what it is made from.
        let fingerprint = self.fingerprint()?;
        let system = self.system();
        let remotes: Vec<&Arc<FlatpakRemoteBackend>> = self.remotes.iter().chain(&system).collect();
        let mut plans = Vec::new();
        match scope {
            UpdateScope::All => {
                for remote in remotes {
                    plans.push(remote.plan_update(&UpdateScope::All, cancel)?);
                }
            }
            UpdateScope::Only(names) => {
                let mut left: Vec<&PackageName> = names.iter().collect();
                for remote in remotes {
                    let held: Vec<PackageName> = remote
                        .apps_here(cancel)?
                        .iter()
                        .filter_map(|app| super::plan::name_of(&app.reference).ok())
                        .filter(|name| left.contains(&name))
                        .collect();
                    if held.is_empty() {
                        continue;
                    }
                    left.retain(|name| !held.contains(name));
                    plans.push(remote.plan_update(&UpdateScope::Only(held), cancel)?);
                }
                if let Some(name) = left.first() {
                    return Err(BackendError::NotFound((*name).clone()));
                }
                if names.is_empty() {
                    return Err(BackendError::Refused("no app to update".to_string()));
                }
            }
        }
        Ok(Transaction::joined(SourceId::Flatpak, fingerprint, plans))
    }

    /// An app's own update is a plan of its own.
    fn updates_apart(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::plan::bench::*;
    use super::*;
    use crate::backend::transaction::ChangeAction;
    use crate::flatpak_argv::FlatpakArgv;
    use crate::test_support::Scratch;

    /// What Flatpak answers when Maps (Flathub) has an update and Weather
    /// (`gnome-nightly`, another of the person's remotes) has one too.
    fn two_remotes_answers() -> Vec<Answer> {
        let nightly: crate::ident::RemoteName = "gnome-nightly".parse().unwrap();
        let updates = format!("{MAPS}\tflathub\n{WEATHER}\tgnome-nightly\n");
        vec![
            ok(FlatpakArgv::ListUpdates, &updates),
            ok(FlatpakArgv::ListRemote { origin: flathub() }, REMOTE_REFS),
            ok(
                FlatpakArgv::ListRemote {
                    origin: nightly.clone(),
                },
                &format!("{WEATHER}\n"),
            ),
            ok(
                FlatpakArgv::RemoteCommit {
                    origin: flathub(),
                    reference: app_ref(MAPS),
                },
                &format!("{NEW_COMMIT}\n"),
            ),
            ok(
                FlatpakArgv::RemoteCommit {
                    origin: nightly.clone(),
                    reference: app_ref(WEATHER),
                },
                &format!("{NEW_COMMIT}\n"),
            ),
            ok(
                FlatpakArgv::RemoteMetadata {
                    origin: flathub(),
                    reference: app_ref(MAPS),
                    commit: hex(NEW_COMMIT),
                },
                INSTALLED_METADATA,
            ),
            ok(
                FlatpakArgv::RemoteMetadata {
                    origin: nightly,
                    reference: app_ref(WEATHER),
                    commit: hex(NEW_COMMIT),
                },
                INSTALLED_METADATA,
            ),
            ok(
                FlatpakArgv::InstalledMetadata {
                    reference: app_ref(MAPS),
                },
                INSTALLED_METADATA,
            ),
            ok(
                FlatpakArgv::InstalledMetadata {
                    reference: app_ref(WEATHER),
                },
                INSTALLED_METADATA,
            ),
        ]
    }

    fn both_remotes(scratch: &Scratch) -> (Arc<crate::process::FixtureExec>, Arc<FlatpakUpdates>) {
        let fixture = fixture(two_remotes_answers()).into_shared();
        let remotes = vec![
            user_remote("flathub", hyprnux_flathub_file::FLATHUB_URL, false, true),
            user_remote(
                "gnome-nightly",
                "https://nightly.gnome.org/repo/",
                false,
                true,
            ),
        ];
        let inner = backend_over(&fixture, scratch, remotes, &[]);
        (
            fixture,
            inner.updates(false).expect("two remotes the store uses"),
        )
    }

    /// The updates of every remote the person uses are one list and one
    /// plan, each app pinned to the commit read for it. Fails if a remote's
    /// apps are left out, or a plan names another run than an update.
    #[test]
    fn the_updates_of_every_remote_of_the_person_are_one_list_and_one_plan() {
        let scratch = Scratch::new("flatpak-updates");
        let (fixture, updates) = both_remotes(&scratch);
        let cancel = CancelToken::new();
        let names: Vec<String> = updates
            .check_updates(&cancel)
            .unwrap()
            .into_iter()
            .map(|update| update.name.to_string())
            .collect();
        assert_eq!(names, ["org.gnome.Maps", "org.gnome.Weather"]);
        let plan = updates.plan_update(&UpdateScope::All, &cancel).unwrap();
        assert_eq!(plan.source(), SourceId::Flatpak);
        let runs: Vec<FlatpakArgv> = plan
            .steps()
            .iter()
            .map(|step| step.flatpak().expect("a Flatpak step").run().clone())
            .collect();
        assert_eq!(
            runs,
            [
                FlatpakArgv::Update {
                    reference: app_ref(MAPS),
                    commit: hex(NEW_COMMIT),
                },
                FlatpakArgv::Update {
                    reference: app_ref(WEATHER),
                    commit: hex(NEW_COMMIT),
                },
            ]
        );
        assert!(plan
            .changes()
            .iter()
            .all(|change| matches!(change.action, ChangeAction::Upgrade { .. })));
        // Only reads of the person's installation were made.
        for argv in fixture.queries() {
            let words: Vec<String> = argv
                .iter()
                .map(|word| word.to_string_lossy().into_owned())
                .collect();
            assert!(words.iter().any(|word| word == "--user"), "{words:?}");
            assert!(!words.iter().any(|word| word == "update"), "{words:?}");
        }
    }

    /// An app asked by name is planned by the remote it comes from; a name
    /// no remote holds is not found.
    #[test]
    fn an_app_asked_by_name_is_planned_by_its_own_remote() {
        let scratch = Scratch::new("flatpak-updates-only");
        let (_fixture, updates) = both_remotes(&scratch);
        let cancel = CancelToken::new();
        let plan = updates
            .plan_update(
                &UpdateScope::Only(vec![package("org.gnome.Weather")]),
                &cancel,
            )
            .unwrap();
        assert_eq!(plan.changes().len(), 1);
        assert_eq!(plan.changes()[0].name, package("org.gnome.Weather"));
        let err = updates
            .plan_update(
                &UpdateScope::Only(vec![package("org.nowhere.App")]),
                &cancel,
            )
            .unwrap_err();
        assert!(matches!(err, BackendError::NotFound(_)), "{err:?}");
    }

    /// No remote the store uses: no source of updates, so nothing is read;
    /// the same remote enabled is one. Fails if a remote switched off is
    /// read, or if a remote the store uses gives no source.
    #[test]
    fn without_a_remote_the_store_uses_there_is_nothing_to_read() {
        let scratch = Scratch::new("flatpak-updates-none");
        let fixture = fixture(Vec::new()).into_shared();
        let remote = |disabled| {
            vec![user_remote(
                "flathub",
                hyprnux_flathub_file::FLATHUB_URL,
                disabled,
                true,
            )]
        };
        let off = backend_over(&fixture, &scratch, remote(true), &[]);
        assert!(off.updates(false).is_none());
        assert!(fixture.queries().is_empty());
        let on = backend_over(&fixture, &scratch, remote(false), &[]);
        assert!(on.updates(false).is_some(), "the control: Flathub, used");
        assert!(
            fixture.queries().is_empty(),
            "making the source reads nothing"
        );
    }

    /// (c) A list Flatpak cannot give is unread, never an empty list (which
    /// the screen would take for « à jour »); a list given is read whole.
    #[test]
    fn a_list_flatpak_cannot_give_is_unread_never_empty() {
        use crate::ui::updates::model::{read_flatpak, FlatpakListed};

        let scratch = Scratch::new("flatpak-updates-unread");
        let fixture = fixture(vec![failing(FlatpakArgv::ListUpdates, 1)]).into_shared();
        let remotes = vec![user_remote(
            "flathub",
            hyprnux_flathub_file::FLATHUB_URL,
            false,
            true,
        )];
        let inner = backend_over(&fixture, &scratch, remotes, &[]);
        let updates = inner.updates(false).expect("Flathub, used");
        assert_eq!(
            read_flatpak(updates.as_ref(), &CancelToken::new()).mine,
            FlatpakListed::Unread
        );
        let (_fixture, both) = both_remotes(&scratch);
        match read_flatpak(both.as_ref(), &CancelToken::new()).mine {
            FlatpakListed::Read(list) => assert_eq!(list.len(), 2),
            other => panic!("{other:?}"),
        }
    }
}
