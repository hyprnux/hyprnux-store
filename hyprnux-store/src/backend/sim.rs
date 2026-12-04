//! An in-memory backend for tests and QA: it implements every trait from
//! data it is given, so the planner and the UI can be driven without a real
//! manager. Debug and test builds only (`cfg(any(test, debug_assertions))`
//! in `backend/mod.rs`): a release build has no sim, so an installed store
//! cannot be pointed at one.
//!
//! Its steps are [`SimStep`]s, which no runner turns into a process: they
//! are applied to this value's own state with [`SimBackend::apply`].

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use super::pacman::questions::{parse_removal_plan, Exit};
use super::traits::{
    Backend, Detection, Installer, LocalCatalog, RemoteSearch, Remover, UpdateScope, Updater,
};
use super::transaction::{
    ChangeAction, DbFingerprint, FingerprintInput, PackageChange, Privilege, Step, StepCommand,
    Transaction, Warning,
};
use super::types::{
    AvailableUpdate, BackendError, CancelToken, CatalogEntry, InstallReason, InstalledPackage,
    Origin, PackageInfo, PackageKind, SearchQuery,
};
use crate::helper::protocol::RemoveMode;
use crate::ident::{PackageName, SourceId};

/// What a sim step names as its program: a path that is not one, so the
/// value can never be mistaken for a real command.
pub const SIM_PROGRAM: &str = "/nonexistent/hyprnux-store-sim";

/// The size every sim package downloads.
pub const SIM_PACKAGE_BYTES: u64 = 1 << 20;

/// One step of a sim plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimStep {
    pub action: SimAction,
    pub targets: Vec<PackageName>,
    pub privilege: Privilege,
    /// What the step "downloads", reported as progress when not 0.
    pub download_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimAction {
    Install,
    Remove,
    Upgrade,
}

impl SimStep {
    pub fn display_for_reading(&self) -> String {
        let verb = match self.action {
            SimAction::Install => "install",
            SimAction::Remove => "remove",
            SimAction::Upgrade => "upgrade",
        };
        let mut line = format!("{SIM_PROGRAM} {verb} --");
        for target in &self.targets {
            line.push(' ');
            line.push_str(target.as_str());
        }
        line
    }
}

/// Which capabilities a [`SimBackend`] claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimCapabilities {
    pub local_catalog: bool,
    pub remote_search: bool,
    pub updates: bool,
    pub install: bool,
    pub remove: bool,
}

impl SimCapabilities {
    pub const ALL: Self = Self {
        local_catalog: true,
        remote_search: true,
        updates: true,
        install: true,
        remove: true,
    };
    pub const NONE: Self = Self {
        local_catalog: false,
        remote_search: false,
        updates: false,
        install: false,
        remove: false,
    };
}

#[derive(Debug, Default)]
struct SimState {
    installed: Vec<InstalledPackage>,
    catalog: Vec<CatalogEntry>,
    updates: Vec<AvailableUpdate>,
    /// Carried by every plan, for the review screens.
    warnings: Vec<Warning>,
    /// Bumped by every applied step: the fingerprint's first input.
    generation: u64,
    /// Files its plans stand for, like a manager's databases: their stamps
    /// join the fingerprint.
    input_files: Vec<PathBuf>,
    /// What each installed package needs, by name.
    depends: Vec<(PackageName, Vec<PackageName>)>,
}

impl SimState {
    /// Whether an installed package outside `going` needs `name`.
    fn needed_outside(&self, name: &PackageName, going: &[PackageName]) -> Option<&PackageName> {
        self.depends
            .iter()
            .filter(|(package, _)| !going.contains(package) && self.is_installed(package))
            .find(|(_, needs)| needs.contains(name))
            .map(|(package, _)| package)
    }

    fn is_installed(&self, name: &PackageName) -> bool {
        self.installed.iter().any(|package| package.name == *name)
    }
}

#[derive(Debug)]
pub struct SimBackend {
    source: SourceId,
    capabilities: SimCapabilities,
    state: Mutex<SimState>,
}

impl SimBackend {
    pub fn new(source: SourceId, capabilities: SimCapabilities) -> Self {
        Self {
            source,
            capabilities,
            state: Mutex::default(),
        }
    }

    /// What can be installed; [`plan_install`](Installer::plan_install)
    /// refuses a name not listed.
    pub fn with_catalog(self, catalog: Vec<CatalogEntry>) -> Self {
        self.state().catalog = catalog;
        self
    }

    pub fn with_installed(self, installed: Vec<InstalledPackage>) -> Self {
        self.state().installed = installed;
        self
    }

    pub fn with_updates(self, updates: Vec<AvailableUpdate>) -> Self {
        self.state().updates = updates;
        self
    }

    /// `package` needs `needs`, as pacman's dependencies: a removal that
    /// leaves `package` without one of them is refused, and `-Rs` takes the
    /// ones installed as a dependency that nothing else needs.
    pub fn with_depends(self, package: PackageName, needs: Vec<PackageName>) -> Self {
        self.state().depends.push((package, needs));
        self
    }

    pub fn with_warnings(self, warnings: Vec<Warning>) -> Self {
        self.state().warnings = warnings;
        self
    }

    /// A file the plans are computed from, as a database would be: a plan
    /// made before it is replaced or rewritten is stale.
    pub fn with_input_file(self, path: PathBuf) -> Self {
        self.state().input_files.push(path);
        self
    }

    pub fn detection(self) -> Detection {
        Detection::Present(Arc::new(self))
    }

    /// Something changed behind the plans' back (a manager ran outside the
    /// store): plans made before are now stale.
    pub fn touch(&self) {
        self.state().generation += 1;
    }

    /// Replaces what it offers, what is installed and the updates at once
    /// (the debug simulation seeds it from the catalog): plans made before
    /// are stale.
    #[cfg(debug_assertions)]
    pub fn reseed(
        &self,
        catalog: Vec<CatalogEntry>,
        installed: Vec<InstalledPackage>,
        updates: Vec<AvailableUpdate>,
    ) {
        let mut state = self.state();
        state.catalog = catalog;
        state.installed = installed;
        state.updates = updates;
        state.generation += 1;
    }

    /// The installed packages it does not offer (or that came from no
    /// repository), as pacman's foreign ones: what the debug simulation
    /// shows as community apps.
    #[cfg(debug_assertions)]
    pub fn foreign(&self) -> Vec<InstalledPackage> {
        let state = self.state();
        state
            .installed
            .iter()
            .filter(|package| {
                package.origin == Origin::Local
                    || !state.catalog.iter().any(|entry| entry.name == package.name)
            })
            .cloned()
            .collect()
    }

    /// Gives `names` another version wherever they appear (offered,
    /// installed, as an update's target), and back on the next call: a plan
    /// of them made before is stale, and the plan made again is another
    /// one. The debug simulation's « the plan changed ».
    #[cfg(debug_assertions)]
    pub fn vary(&self, names: &[PackageName]) {
        const MARK: &str = "+sim";
        let toggle = |version: &mut String| match version.strip_suffix(MARK) {
            Some(plain) => *version = plain.to_string(),
            None => version.push_str(MARK),
        };
        let mut state = self.state();
        let state = &mut *state;
        for entry in state.catalog.iter_mut().filter(|e| names.contains(&e.name)) {
            toggle(&mut entry.version);
        }
        for package in state
            .installed
            .iter_mut()
            .filter(|p| names.contains(&p.name))
        {
            toggle(&mut package.version);
        }
        for update in state.updates.iter_mut().filter(|u| names.contains(&u.name)) {
            toggle(&mut update.to);
        }
        state.generation += 1;
    }

    /// Applies a step of one of its own plans to its state.
    pub fn apply(&self, step: &SimStep) -> Result<(), BackendError> {
        let mut state = self.state();
        for target in &step.targets {
            match step.action {
                SimAction::Install => {
                    let entry = state
                        .catalog
                        .iter()
                        .find(|entry| entry.name == *target)
                        .cloned()
                        .ok_or_else(|| BackendError::NotFound(target.clone()))?;
                    state.installed.push(InstalledPackage {
                        name: entry.name,
                        version: entry.version,
                        source: self.source,
                        kind: PackageKind::Unknown,
                        reason: InstallReason::Explicit,
                        origin: entry.origin,
                    });
                }
                SimAction::Remove => state.installed.retain(|package| package.name != *target),
                SimAction::Upgrade => {
                    let to = state
                        .updates
                        .iter()
                        .find(|update| update.name == *target)
                        .map(|update| update.to.clone())
                        .ok_or_else(|| BackendError::NotFound(target.clone()))?;
                    for package in state.installed.iter_mut().filter(|p| p.name == *target) {
                        package.version = to.clone();
                    }
                    state.updates.retain(|update| update.name != *target);
                }
            }
        }
        state.generation += 1;
        Ok(())
    }

    fn state(&self) -> MutexGuard<'_, SimState> {
        // A test that panicked while holding it leaves the data as it was.
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// pacman's steps run as root; the other sources' as the user.
    fn privilege(&self) -> Privilege {
        match self.source {
            SourceId::Pacman | SourceId::Aur => Privilege::Root,
            _ => Privilege::User,
        }
    }

    fn plan(
        &self,
        state: &SimState,
        action: SimAction,
        changes: Vec<PackageChange>,
    ) -> Result<Transaction, BackendError> {
        let targets: Vec<PackageName> = changes.iter().map(|change| change.name.clone()).collect();
        let download_bytes = changes
            .iter()
            .filter_map(|change| change.download_bytes)
            .fold(0, u64::saturating_add);
        let steps = if targets.is_empty() {
            Vec::new()
        } else {
            vec![Step::new(StepCommand::Sim(SimStep {
                action,
                targets,
                privilege: self.privilege(),
                download_bytes,
            }))]
        };
        // The state is locked for the whole plan, so the fingerprint is the
        // one of the data read.
        Ok(Transaction::new(
            self.source,
            fingerprint_of(state)?,
            changes,
            Vec::new(),
            state.warnings.clone(),
            steps,
        ))
    }
}

fn fingerprint_of(state: &SimState) -> Result<DbFingerprint, BackendError> {
    let mut inputs = vec![FingerprintInput::Contents(
        state.generation.to_le_bytes().to_vec(),
    )];
    for path in &state.input_files {
        let file = FingerprintInput::file(path.clone()).map_err(|why| BackendError::Read {
            path: path.clone(),
            why,
        })?;
        inputs.push(file);
    }
    Ok(DbFingerprint::of(&inputs))
}

fn matches(entry: &CatalogEntry, query: &SearchQuery) -> bool {
    let needle = query.as_str().to_lowercase();
    entry.name.as_str().to_lowercase().contains(&needle)
        || entry.summary.to_lowercase().contains(&needle)
}

impl Backend for SimBackend {
    fn source(&self) -> SourceId {
        self.source
    }

    fn installed(&self) -> Result<Vec<InstalledPackage>, BackendError> {
        Ok(self.state().installed.clone())
    }

    fn fingerprint(&self) -> Result<DbFingerprint, BackendError> {
        fingerprint_of(&self.state())
    }

    fn local_catalog(&self) -> Option<&dyn LocalCatalog> {
        self.capabilities
            .local_catalog
            .then_some(self as &dyn LocalCatalog)
    }

    fn remote_search(&self) -> Option<&dyn RemoteSearch> {
        self.capabilities
            .remote_search
            .then_some(self as &dyn RemoteSearch)
    }

    fn updater(&self) -> Option<&dyn Updater> {
        self.capabilities.updates.then_some(self as &dyn Updater)
    }

    fn installer(&self) -> Option<&dyn Installer> {
        self.capabilities.install.then_some(self as &dyn Installer)
    }

    fn remover(&self) -> Option<&dyn Remover> {
        self.capabilities.remove.then_some(self as &dyn Remover)
    }
}

impl LocalCatalog for SimBackend {
    fn search(&self, query: &SearchQuery) -> Result<Vec<CatalogEntry>, BackendError> {
        let state = self.state();
        Ok(state
            .catalog
            .iter()
            .filter(|entry| matches(entry, query))
            .cloned()
            .collect())
    }

    fn info(&self, name: &PackageName) -> Result<Option<PackageInfo>, BackendError> {
        let state = self.state();
        Ok(state
            .catalog
            .iter()
            .find(|entry| entry.name == *name)
            .map(|entry| PackageInfo {
                entry: entry.clone(),
                description: None,
                download_bytes: None,
                installed_bytes: None,
            }))
    }
}

impl RemoteSearch for SimBackend {
    fn search(
        &self,
        query: &SearchQuery,
        cancel: &CancelToken,
    ) -> Result<Vec<CatalogEntry>, BackendError> {
        let state = self.state();
        let mut found = Vec::new();
        for entry in &state.catalog {
            cancel.check()?;
            if matches(entry, query) {
                found.push(entry.clone());
            }
        }
        cancel.check()?;
        Ok(found)
    }
}

impl Updater for SimBackend {
    fn check_updates(&self, cancel: &CancelToken) -> Result<Vec<AvailableUpdate>, BackendError> {
        cancel.check()?;
        Ok(self.state().updates.clone())
    }

    /// What [`Self::plan_update`] honours: a part, except for a pacman sim.
    fn updates_apart(&self) -> bool {
        self.source != SourceId::Pacman
    }

    /// Like pacman, a pacman sim updates everything or nothing.
    fn plan_update(
        &self,
        scope: &UpdateScope,
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        cancel.check()?;
        let state = self.state();
        let wanted: Vec<&AvailableUpdate> = match scope {
            UpdateScope::All => state.updates.iter().collect(),
            UpdateScope::Only(_) if self.source == SourceId::Pacman => {
                return Err(BackendError::PartialUpdate)
            }
            UpdateScope::Only(targets) => targets
                .iter()
                .map(|target| {
                    state
                        .updates
                        .iter()
                        .find(|update| update.name == *target)
                        .ok_or_else(|| BackendError::NotFound(target.clone()))
                })
                .collect::<Result<_, _>>()?,
        };
        let changes = wanted
            .into_iter()
            .map(|update| PackageChange {
                name: update.name.clone(),
                action: ChangeAction::Upgrade {
                    from: update.from.clone(),
                    to: update.to.clone(),
                },
                provides_for: None,
                download_bytes: Some(SIM_PACKAGE_BYTES),
                installed_bytes: None,
                origin: None,
            })
            .collect();
        self.plan(&state, SimAction::Upgrade, changes)
    }
}

impl Installer for SimBackend {
    fn plan_install(
        &self,
        targets: &[PackageName],
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        cancel.check()?;
        let state = self.state();
        let mut changes = Vec::new();
        for target in targets {
            let entry = state
                .catalog
                .iter()
                .find(|entry| entry.name == *target)
                .ok_or_else(|| BackendError::NotFound(target.clone()))?;
            if state.installed.iter().any(|p| p.name == *target) {
                continue;
            }
            changes.push(PackageChange {
                name: target.clone(),
                action: ChangeAction::Add {
                    version: entry.version.clone(),
                },
                provides_for: None,
                download_bytes: Some(SIM_PACKAGE_BYTES),
                installed_bytes: None,
                origin: None,
            });
        }
        self.plan(&state, SimAction::Install, changes)
    }
}

impl Remover for SimBackend {
    /// As pacman plans it: the targets, then, in [`RemoveMode::WithOrphans`],
    /// each package installed as a dependency that only the removal needed,
    /// again until none is left. A target an installed package still needs
    /// is pacman's own refusal.
    fn plan_remove(
        &self,
        targets: &[PackageName],
        mode: RemoveMode,
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        cancel.check()?;
        let state = self.state();
        if let Some(missing) = targets.iter().find(|name| !state.is_installed(name)) {
            return Err(BackendError::NotFound(missing.clone()));
        }
        let mut going = targets.to_vec();
        if mode == RemoveMode::WithOrphans {
            while let Some(orphan) = state.installed.iter().find(|package| {
                package.reason == InstallReason::Dependency
                    && !going.contains(&package.name)
                    && state
                        .depends
                        .iter()
                        .any(|(by, needs)| going.contains(by) && needs.contains(&package.name))
                    && state.needed_outside(&package.name, &going).is_none()
            }) {
                going.push(orphan.name.clone());
            }
        }
        // pacman's own words: the error on stderr, what breaks on stdout.
        let stdout: String = targets
            .iter()
            .flat_map(|name| {
                state
                    .depends
                    .iter()
                    .filter(|(by, needs)| {
                        !going.contains(by) && state.is_installed(by) && needs.contains(name)
                    })
                    .map(move |(by, _)| {
                        format!(":: removing {name} breaks dependency '{name}' required by {by}\n")
                    })
            })
            .collect();
        if !stdout.is_empty() {
            let stderr = "error: failed to prepare transaction (could not satisfy dependencies)\n";
            let refusal = parse_removal_plan(stdout.as_bytes(), stderr.as_bytes(), Exit::Code(1))
                .expect_err("pacman's refusal reads as one");
            return Err(BackendError::PlanRefused(Box::new(refusal)));
        }
        let changes = going
            .iter()
            .filter_map(|name| state.installed.iter().find(|p| p.name == *name))
            .map(|package| PackageChange {
                name: package.name.clone(),
                action: ChangeAction::Remove {
                    version: package.version.clone(),
                },
                provides_for: None,
                download_bytes: Some(0),
                // What it frees, for the review's headline.
                installed_bytes: Some(SIM_PACKAGE_BYTES),
                origin: None,
            })
            .collect();
        self.plan(&state, SimAction::Remove, changes)
    }
}

#[cfg(test)]
pub mod fixtures {
    //! Small data sets the tests share.

    use super::*;
    use crate::backend::pacman::argv::SyncInstall;
    use crate::backend::pacman::helper_run::HelperRun;
    use crate::backend::pacman::index::InstallTarget;
    use crate::helper::third_party::ThirdParty;
    use crate::test_support::keyring;

    pub fn name(text: &str) -> PackageName {
        text.parse().unwrap()
    }

    /// The origin of a sim package: pacman-like data comes from `extra`, the
    /// rest of the sources have no repositories.
    fn origin(source: SourceId) -> Origin {
        match source {
            SourceId::Pacman => Origin::Repo("extra".parse().unwrap()),
            _ => Origin::None,
        }
    }

    pub fn entry(source: SourceId, text: &str, version: &str) -> CatalogEntry {
        CatalogEntry {
            name: name(text),
            source,
            version: version.into(),
            summary: format!("The {text} app"),
            app_id: None,
            origin: origin(source),
        }
    }

    pub fn installed(source: SourceId, text: &str, version: &str) -> InstalledPackage {
        InstalledPackage {
            name: name(text),
            version: version.into(),
            source,
            kind: PackageKind::App,
            reason: InstallReason::Explicit,
            origin: origin(source),
        }
    }

    /// A step of the real pacman kind, with the keyring pre-step, for the
    /// runners to refuse.
    pub fn pacman_step() -> Step {
        let install = SyncInstall::new(vec![InstallTarget::pinned_for_test(
            "extra/vlc".parse().unwrap(),
        )]);
        Step::new(StepCommand::PacmanHelper(
            HelperRun::new(install, &[], &ThirdParty::default())
                .unwrap()
                .accepted(keyring::id())
                .with_keyring(keyring::planned())
                .unwrap(),
        ))
    }

    fn sim_step(
        action: SimAction,
        target: &str,
        privilege: Privilege,
        download_bytes: u64,
    ) -> Step {
        Step::new(StepCommand::Sim(SimStep {
            action,
            targets: vec![name(target)],
            privilege,
            download_bytes,
        }))
    }

    /// A plan of `sim`'s with `steps`.
    fn plan_of(sim: &SimBackend, steps: Vec<Step>) -> Transaction {
        let state = sim.state();
        Transaction::new(
            sim.source,
            fingerprint_of(&state).unwrap(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            steps,
        )
    }

    /// A pacman removal of `vlc` that takes `libvlc` with it, each freeing
    /// `freed` bytes: one run of the helper's `remove`, for the review.
    pub fn pacman_removal_plan(sim: &SimBackend, freed: u64) -> Transaction {
        use crate::backend::pacman::argv::PackageRemove;
        let change = |text: &str| PackageChange {
            name: name(text),
            action: ChangeAction::Remove {
                version: "3.0.21-8".into(),
            },
            provides_for: None,
            download_bytes: None,
            installed_bytes: Some(freed),
            origin: None,
        };
        let changes = vec![change("vlc"), change("libvlc")];
        let run = HelperRun::remove(
            PackageRemove::new(vec![name("vlc")], RemoveMode::WithOrphans),
            &changes,
        )
        .unwrap();
        let state = sim.state();
        Transaction::new(
            SourceId::Pacman,
            fingerprint_of(&state).unwrap(),
            changes,
            Vec::new(),
            Vec::new(),
            vec![Step::new(StepCommand::PacmanHelper(run))],
        )
    }

    /// A pacman system update: `gimp` and `babl` upgraded from `extra`,
    /// each downloading `bytes`, the disk holding
    /// `delta` more once it ran: one run of the helper's `sysupgrade`.
    pub fn pacman_update_plan(sim: &SimBackend, bytes: u64, delta: i64) -> Transaction {
        let change = |text: &str, repo: &str, from: &str, to: &str| PackageChange {
            name: name(text),
            action: ChangeAction::Upgrade {
                from: from.into(),
                to: to.into(),
            },
            provides_for: None,
            download_bytes: Some(bytes),
            installed_bytes: None,
            origin: Some(repo.parse().unwrap()),
        };
        let changes = vec![
            change("gimp", "extra", "3.0.4-1", "3.0.4-2"),
            change("babl", "extra", "0.1.112-1", "0.1.114-1"),
        ];
        let run = HelperRun::update(&changes, &crate::helper::third_party::ThirdParty::default())
            .unwrap();
        let state = sim.state();
        Transaction::new(
            SourceId::Pacman,
            fingerprint_of(&state).unwrap(),
            changes,
            Vec::new(),
            Vec::new(),
            vec![Step::new(StepCommand::PacmanHelper(run))],
        )
        .with_installed_delta(Some(delta))
    }

    /// An install of `adds` on a system that is behind, as pacman plans it
    /// (`-Syu`): each of `adds` added, then `upgrades` components of the
    /// system brought to a newer version, each downloading `bytes`; one
    /// root step of the sim's.
    pub fn install_with_updates_plan(
        sim: &SimBackend,
        adds: &[&str],
        upgrades: usize,
        bytes: u64,
    ) -> Transaction {
        let change = |text: String, action: ChangeAction| PackageChange {
            name: name(&text),
            action,
            provides_for: None,
            download_bytes: Some(bytes),
            installed_bytes: None,
            origin: Some("extra".parse().unwrap()),
        };
        let mut changes: Vec<PackageChange> = adds
            .iter()
            .map(|text| {
                let version = "1.16.1-1".to_string();
                change(text.to_string(), ChangeAction::Add { version })
            })
            .collect();
        changes.extend((0..upgrades).map(|n| {
            let action = ChangeAction::Upgrade {
                from: "1-1".into(),
                to: "2-1".into(),
            };
            change(format!("zqxlib{n}"), action)
        }));
        let state = sim.state();
        Transaction::new(
            sim.source,
            fingerprint_of(&state).unwrap(),
            changes,
            Vec::new(),
            Vec::new(),
            vec![sim_step(
                SimAction::Install,
                adds[0],
                Privilege::Root,
                bytes,
            )],
        )
    }

    /// A plan of `sim`'s with several steps: install `vlc`, upgrade `gimp`,
    /// then [`pacman_step`], which no sim runner may run.
    pub fn multi_step_plan(sim: &SimBackend) -> Transaction {
        plan_of(
            sim,
            vec![
                sim_step(
                    SimAction::Install,
                    "vlc",
                    Privilege::Root,
                    SIM_PACKAGE_BYTES,
                ),
                sim_step(SimAction::Upgrade, "gimp", Privilege::Root, 0),
                pacman_step(),
            ],
        )
    }

    /// A plan of `sim`'s with two steps the sim runner runs, both with
    /// `privilege`: install `vlc` (it downloads), then upgrade `gimp`.
    pub fn two_step_plan(sim: &SimBackend, privilege: Privilege) -> Transaction {
        plan_of(
            sim,
            vec![
                sim_step(SimAction::Install, "vlc", privilege, SIM_PACKAGE_BYTES),
                sim_step(SimAction::Upgrade, "gimp", privilege, 0),
            ],
        )
    }

    /// A pacman-like sim: `vlc` and `gimp` in the catalog, `gimp` installed
    /// with an update, and `babl`, a library, installed as its dependency.
    pub fn pacman_like(capabilities: SimCapabilities) -> SimBackend {
        SimBackend::new(SourceId::Pacman, capabilities)
            .with_catalog(vec![
                entry(SourceId::Pacman, "vlc", "3.0.21-8"),
                entry(SourceId::Pacman, "gimp", "3.0.4-2"),
            ])
            .with_installed(vec![
                installed(SourceId::Pacman, "gimp", "3.0.4-1"),
                InstalledPackage {
                    kind: PackageKind::System,
                    reason: InstallReason::Dependency,
                    ..installed(SourceId::Pacman, "babl", "0.1.112-1")
                },
            ])
            .with_updates(vec![AvailableUpdate {
                name: name("gimp"),
                source: SourceId::Pacman,
                from: "3.0.4-1".into(),
                to: "3.0.4-2".into(),
                kind: PackageKind::App,
                origin: origin(SourceId::Pacman),
            }])
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use crate::backend::registry::{Registry, RegistryError};
    use crate::backend::traits::{
        AbsentInfo, Action, AddLink, Capabilities, DisabledBy, HowToAdd, Missing, NotOffered,
        StoreScreen,
    };

    fn registry() -> Registry {
        Registry::new([
            (
                SourceId::Pacman,
                pacman_like(SimCapabilities::ALL).detection(),
            ),
            (
                SourceId::AppImage,
                SimBackend::new(
                    SourceId::AppImage,
                    // The matrix's AppImage: no install by name (it is a
                    // dropped file), but remove and update.
                    SimCapabilities {
                        local_catalog: false,
                        remote_search: false,
                        updates: true,
                        install: false,
                        remove: true,
                    },
                )
                .detection(),
            ),
            (
                SourceId::Flatpak,
                Detection::Absent(AbsentInfo {
                    how_to_add: HowToAdd::InstallPackage(name("flatpak")),
                    link: Some(AddLink::Store(StoreScreen::Sources)),
                }),
            ),
            (
                SourceId::Snap,
                Detection::Broken(Missing::Socket("/run/snapd.socket".into())),
            ),
            (SourceId::Aur, Detection::Disabled(DisabledBy::Policy)),
            (
                SourceId::Apt,
                Detection::Absent(AbsentInfo {
                    how_to_add: HowToAdd::NotOnThisSystem,
                    link: None,
                }),
            ),
        ])
        .unwrap()
    }

    /// The dependency model: `-Rs` takes what only the target needed,
    /// `-R` does not, and both refuse a target something else still needs,
    /// in pacman's own words.
    #[test]
    fn a_removal_follows_the_dependencies_in_its_mode() {
        let dependency = |text: &str| InstalledPackage {
            reason: InstallReason::Dependency,
            ..installed(SourceId::Pacman, text, "1-1")
        };
        let sim = SimBackend::new(SourceId::Pacman, SimCapabilities::ALL)
            .with_installed(vec![
                installed(SourceId::Pacman, "telegram-desktop", "6.1-1"),
                dependency("qt6-base"),
                installed(SourceId::Pacman, "obs-studio", "31-1"),
                dependency("libshared"),
            ])
            .with_depends(
                name("telegram-desktop"),
                vec![name("qt6-base"), name("libshared")],
            )
            .with_depends(name("obs-studio"), vec![name("libshared")]);
        let removed = |mode| -> Vec<String> {
            sim.plan_remove(&[name("telegram-desktop")], mode, &CancelToken::new())
                .unwrap()
                .changes()
                .iter()
                .map(|change| change.name.to_string())
                .collect()
        };
        assert_eq!(
            removed(RemoveMode::WithOrphans),
            ["telegram-desktop", "qt6-base"]
        );
        assert_eq!(removed(RemoveMode::TargetsOnly), ["telegram-desktop"]);
        for mode in [RemoveMode::WithOrphans, RemoveMode::TargetsOnly] {
            match sim.plan_remove(&[name("libshared")], mode, &CancelToken::new()) {
                Err(BackendError::PlanRefused(refusal)) => match *refusal {
                    crate::backend::pacman::questions::Refusal::Needed { breaks } => {
                        assert_eq!(breaks.len(), 2, "{mode:?}");
                        assert_eq!(breaks[0].removing, name("libshared"));
                    }
                    other => panic!("{mode:?}: {other:?}"),
                },
                other => panic!("{mode:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn capabilities_follow_the_accessors() {
        let full = pacman_like(SimCapabilities::ALL);
        assert_eq!(
            Capabilities::of(&full).actions().collect::<Vec<_>>(),
            Action::ALL.to_vec()
        );
        let bare = pacman_like(SimCapabilities::NONE);
        assert_eq!(
            Capabilities::of(&bare).actions().collect::<Vec<_>>(),
            vec![Action::ListInstalled]
        );
        assert!(bare.local_catalog().is_none());
        assert!(bare.remote_search().is_none());
        assert!(bare.updater().is_none());
        assert!(bare.installer().is_none());
        assert!(bare.remover().is_none());
    }

    #[test]
    fn an_action_is_offered_only_where_its_capability_exists() {
        let registry = registry();
        let offering = |action| registry.offering(action).collect::<Vec<_>>();
        assert_eq!(offering(Action::Install), vec![SourceId::Pacman]);
        assert_eq!(
            offering(Action::Remove),
            vec![SourceId::Pacman, SourceId::AppImage]
        );
        assert_eq!(
            offering(Action::Update),
            vec![SourceId::Pacman, SourceId::AppImage]
        );
        assert_eq!(
            offering(Action::ListInstalled),
            vec![SourceId::Pacman, SourceId::AppImage]
        );
        assert_eq!(offering(Action::Browse), vec![SourceId::Pacman]);

        assert!(registry
            .backend_for(SourceId::Pacman, Action::Install)
            .is_ok());
        assert_eq!(
            registry
                .backend_for(SourceId::AppImage, Action::Install)
                .err(),
            Some(NotOffered::Capability {
                source_id: SourceId::AppImage,
                action: Action::Install
            })
        );
        let appimage = registry
            .backend_for(SourceId::AppImage, Action::Update)
            .unwrap();
        assert!(appimage.require_updater().is_ok());
        assert!(appimage.require_remover().is_ok());
        assert!(matches!(
            appimage.require_installer(),
            Err(NotOffered::Capability {
                action: Action::Install,
                ..
            })
        ));
        assert!(appimage.require_local_catalog().is_err());
        assert!(appimage.require_remote_search().is_err());
    }

    #[test]
    fn a_source_that_is_not_present_offers_nothing() {
        let registry = registry();
        for source in [
            SourceId::Flatpak,
            SourceId::Snap,
            SourceId::Aur,
            SourceId::Apt,
        ] {
            assert_eq!(registry.capabilities(source), Capabilities::default());
            for action in Action::ALL {
                assert_eq!(
                    registry.backend_for(source, action).err(),
                    Some(NotOffered::Unavailable(source)),
                    "{source} {action:?}"
                );
            }
        }
        assert!(matches!(
            registry.detection(SourceId::Flatpak),
            Some(Detection::Absent(AbsentInfo {
                how_to_add: HowToAdd::InstallPackage(_),
                link: Some(AddLink::Store(StoreScreen::Sources)),
            }))
        ));
        assert!(matches!(
            registry.detection(SourceId::Snap),
            Some(Detection::Broken(Missing::Socket(_)))
        ));
        assert!(matches!(
            registry.detection(SourceId::Aur),
            Some(Detection::Disabled(DisabledBy::Policy))
        ));
        assert_eq!(
            Missing::Program("/usr/bin/pacman-conf").to_string(),
            "the program /usr/bin/pacman-conf is missing"
        );
    }

    #[test]
    fn the_registry_keeps_one_entry_per_source_in_order() {
        let registry = Registry::new([
            (
                SourceId::Flatpak,
                SimBackend::new(SourceId::Flatpak, SimCapabilities::ALL).detection(),
            ),
            (
                SourceId::Pacman,
                pacman_like(SimCapabilities::ALL).detection(),
            ),
        ])
        .unwrap();
        let order: Vec<_> = registry.entries().map(|(source, _)| source).collect();
        assert_eq!(order, vec![SourceId::Flatpak, SourceId::Pacman]);
        assert!(registry.capabilities(SourceId::Flatpak).install);
        assert!(registry.detection(SourceId::Snap).is_none());
        assert_eq!(
            registry.capabilities(SourceId::Snap),
            Capabilities::default()
        );
    }

    #[test]
    fn plans_change_nothing_and_name_their_steps() {
        let sim = pacman_like(SimCapabilities::ALL);
        let before = sim.fingerprint().unwrap();
        let plan = sim
            .plan_install(&[name("vlc"), name("gimp")], &CancelToken::new())
            .unwrap();
        // `gimp` is already there: only `vlc` is added.
        assert_eq!(plan.changes().len(), 1);
        assert_eq!(plan.changes()[0].name, name("vlc"));
        assert_eq!(plan.fingerprint(), before);
        assert_eq!(plan.steps().len(), 1);
        assert_eq!(plan.steps()[0].privilege(), Privilege::Root);
        assert_eq!(plan.steps()[0].program(), SIM_PROGRAM);
        assert_eq!(
            plan.steps()[0].display_for_reading(),
            "/nonexistent/hyprnux-store-sim install -- vlc"
        );
        assert_eq!(sim.installed().unwrap().len(), 2);
        assert_eq!(sim.fingerprint().unwrap(), before);

        assert!(matches!(
            sim.plan_install(&[name("nope")], &CancelToken::new()),
            Err(BackendError::NotFound(_))
        ));
        assert!(matches!(
            sim.plan_remove(&[name("vlc")], RemoveMode::WithOrphans, &CancelToken::new()),
            Err(BackendError::NotFound(_))
        ));
        assert!(sim
            .plan_install(&[name("gimp")], &CancelToken::new())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn searches_and_updates_read_the_data() {
        let sim = pacman_like(SimCapabilities::ALL);
        let query = SearchQuery::new("VLC").unwrap();
        let local = LocalCatalog::search(&sim, &query).unwrap();
        assert_eq!(local.len(), 1);
        assert!(sim.info(&name("gimp")).unwrap().is_some());
        assert!(sim.info(&name("nope")).unwrap().is_none());
        let cancel = CancelToken::new();
        assert_eq!(RemoteSearch::search(&sim, &query, &cancel).unwrap(), local);
        cancel.cancel();
        assert!(matches!(
            RemoteSearch::search(&sim, &query, &cancel),
            Err(BackendError::Cancelled)
        ));
        assert_eq!(sim.check_updates(&CancelToken::new()).unwrap().len(), 1);
        let update = sim
            .plan_update(&UpdateScope::All, &CancelToken::new())
            .unwrap();
        assert!(matches!(
            update.changes()[0].action,
            ChangeAction::Upgrade { .. }
        ));
    }

    #[test]
    fn every_plan_carries_the_warnings_and_sizes_for_review() {
        let warnings = vec![
            Warning::RestartNeeded,
            Warning::NewPermissions(name("vlc")),
            Warning::ProtectedPackage(name("gimp")),
        ];
        let sim = pacman_like(SimCapabilities::ALL).with_warnings(warnings.clone());
        let install = sim
            .plan_install(&[name("vlc")], &CancelToken::new())
            .unwrap();
        assert_eq!(install.warnings(), warnings);
        assert_eq!(install.download_bytes(), Some(SIM_PACKAGE_BYTES));
        assert_eq!(
            sim.plan_update(&UpdateScope::All, &CancelToken::new())
                .unwrap()
                .warnings(),
            warnings
        );
        let installed = sim.installed().unwrap();
        assert!(installed
            .iter()
            .any(|package| package.kind == PackageKind::System
                && package.reason == InstallReason::Dependency));
    }

    #[test]
    fn absent_and_broken_sources_say_what_is_missing() {
        let snap = AbsentInfo {
            how_to_add: HowToAdd::SystemSetup,
            link: Some(AddLink::SettingsPage("hyprnux-store/sources")),
        };
        assert_ne!(snap.how_to_add, HowToAdd::NotOnThisSystem);
        let flatpak_app = AddLink::Store(StoreScreen::App("org.gnome.Maps".parse().unwrap()));
        assert_ne!(flatpak_app, AddLink::Store(StoreScreen::Sources));
        assert_eq!(
            Missing::Path("/var/lib/pacman/local".into()).to_string(),
            "/var/lib/pacman/local is missing"
        );
        assert_eq!(
            Missing::Socket("/run/snapd.socket".into()).to_string(),
            "the service socket /run/snapd.socket is missing"
        );
        assert_eq!(
            format!("{:?}", Detection::Absent(snap)),
            "Absent(AbsentInfo { how_to_add: SystemSetup, link: Some(SettingsPage(\"hyprnux-store/sources\")) })"
        );
        assert_eq!(
            format!("{:?}", pacman_like(SimCapabilities::NONE).detection()),
            "Present(pacman)"
        );
    }

    #[test]
    fn a_user_source_plans_user_steps() {
        let sim = SimBackend::new(SourceId::Flatpak, SimCapabilities::ALL)
            .with_catalog(vec![entry(SourceId::Flatpak, "org.gnome.Maps", "49.1")]);
        let plan = sim
            .plan_install(&[name("org.gnome.Maps")], &CancelToken::new())
            .unwrap();
        assert_eq!(plan.steps()[0].privilege(), Privilege::User);
    }

    #[test]
    fn a_backend_filed_under_another_source_is_refused() {
        let refused = Registry::new([(
            SourceId::Flatpak,
            pacman_like(SimCapabilities::ALL).detection(),
        )]);
        assert_eq!(
            refused.err(),
            Some(RegistryError::SourceMismatch {
                key: SourceId::Flatpak,
                backend: SourceId::Pacman,
            })
        );
    }

    #[test]
    fn a_source_detected_twice_is_refused() {
        let twice = Registry::new([
            (SourceId::Flatpak, Detection::Disabled(DisabledBy::User)),
            (
                SourceId::Pacman,
                pacman_like(SimCapabilities::ALL).detection(),
            ),
            (
                SourceId::Flatpak,
                SimBackend::new(SourceId::Flatpak, SimCapabilities::ALL).detection(),
            ),
        ]);
        assert_eq!(
            twice.err(),
            Some(RegistryError::Duplicate(SourceId::Flatpak))
        );
        assert_eq!(
            RegistryError::Duplicate(SourceId::Flatpak).to_string(),
            "the source flatpak was detected twice"
        );
    }

    #[test]
    fn a_disabled_source_says_who_turned_it_off() {
        let registry = Registry::new([
            (SourceId::Snap, Detection::Disabled(DisabledBy::User)),
            (SourceId::Aur, Detection::Disabled(DisabledBy::Policy)),
        ])
        .unwrap();
        assert!(matches!(
            registry.detection(SourceId::Snap),
            Some(Detection::Disabled(DisabledBy::User))
        ));
        assert_eq!(
            format!("{:?}", registry.detection(SourceId::Aur).unwrap()),
            "Disabled(Policy)"
        );
    }

    #[test]
    fn an_update_can_cover_some_packages_except_on_pacman() {
        let updates = vec![
            AvailableUpdate {
                name: name("org.gnome.Maps"),
                source: SourceId::Flatpak,
                from: "49.0".into(),
                to: "49.1".into(),
                kind: PackageKind::App,
                origin: Origin::None,
            },
            AvailableUpdate {
                name: name("org.gnome.Weather"),
                source: SourceId::Flatpak,
                from: "49.0".into(),
                to: "49.2".into(),
                kind: PackageKind::App,
                origin: Origin::None,
            },
        ];
        let flatpak =
            SimBackend::new(SourceId::Flatpak, SimCapabilities::ALL).with_updates(updates);
        let cancel = CancelToken::new();
        let only = flatpak
            .plan_update(&UpdateScope::Only(vec![name("org.gnome.Weather")]), &cancel)
            .unwrap();
        assert_eq!(only.changes().len(), 1);
        assert_eq!(only.changes()[0].name, name("org.gnome.Weather"));
        let all = flatpak.plan_update(&UpdateScope::All, &cancel).unwrap();
        assert_eq!(all.changes().len(), 2);
        assert!(matches!(
            flatpak.plan_update(&UpdateScope::Only(vec![name("nope")]), &cancel),
            Err(BackendError::NotFound(_))
        ));

        let pacman = pacman_like(SimCapabilities::ALL);
        assert!(matches!(
            pacman.plan_update(&UpdateScope::Only(vec![name("gimp")]), &cancel),
            Err(BackendError::PartialUpdate)
        ));
        // What each says it can do is what its plans do.
        assert!(flatpak.updates_apart());
        assert!(!pacman.updates_apart());
    }

    #[test]
    fn a_cancelled_check_or_plan_stops() {
        let sim = pacman_like(SimCapabilities::ALL);
        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(matches!(
            sim.check_updates(&cancel),
            Err(BackendError::Cancelled)
        ));
        assert!(matches!(
            sim.plan_update(&UpdateScope::All, &cancel),
            Err(BackendError::Cancelled)
        ));
        assert!(matches!(
            sim.plan_install(&[name("vlc")], &cancel),
            Err(BackendError::Cancelled)
        ));
        assert!(matches!(
            sim.plan_remove(&[name("gimp")], RemoveMode::WithOrphans, &cancel),
            Err(BackendError::Cancelled)
        ));
    }
}
