//! The pacman backend: detection, and the catalog and installed-package
//! reads served from the in-memory [`PacmanIndex`](super::index::PacmanIndex).
//!
//! Detection reads files and looks for programs; it starts nothing and
//! spawns no thread. The index is built, and followed with inotify (see
//! [`live`](super::live)), on the first call that needs it, so a store that
//! never opens pacman's catalog pays nothing.
//!
//! **A qualified install target is bound to the files it came from.** The
//! index remembers the fingerprint taken before it read its inputs;
//! [`PacmanBackend::install_target`] compares it with the files as they are
//! now, qualifies nothing when they differ (a change not rebuilt yet, a
//! rebuild put off by `db.lck`), and hands back the index's fingerprint for
//! the plan to be stamped with, so a plan is refused once the files moved on.
//! A reader that finds the repository order readable while the index holds
//! it as unknown asks the watcher for one rebuild.
//!
//! **An install is planned by pacman itself, as the user.** The targets are
//! qualified as above, then `pacman -Sup` runs on the private copy of the
//! databases ([`PlanQuery`](super::argv::PlanQuery), through the process
//! seam's user query): what it prints is the whole plan, the pending updates
//! of the system included, since an install is a `-Syu`. The plan carries
//! the root helper's run and the `outcome` it must announce
//! ([`HelperRun`]).
//!
//! **A removal is planned the same way** ([`remove`]): `pacman -Rsp` on the
//! private copy, whose `local` is the system's, lists the targets and the
//! dependencies that go with them; the plan is refused when it touches a
//! protected package, then carries the helper's `remove` run.
//!
//! **The system update is planned the same way** ([`update`]): `pacman
//! -Sup` with no target on the private copy, the whole system or nothing,
//! checked against the protected list, then the helper's `update` run.
//!
//! The process seam and the system root go together: the real system is read
//! only with the real runner, and a sandbox only with a fixture or a refusing
//! runner. A pairing that crosses them is refused at detection, never
//! patched up: a sandbox must not read the real `/etc/pacman.conf` through
//! `pacman-conf`, and a fixture must not stand in for the real system.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[cfg(feature = "net")]
use super::appstream_fetch::{self, Fetch, Pick};
use super::argv::{Argv, Stage, SyncInstall};
use super::conf::{read_repo_order, RepoOrder, RepoOrderError};
use super::dbcopy::{DbCopyError, RuntimeDbCopy, SyncFreshness};
use super::estimate::EstimatedPlan;
use super::helper_run::HelperRun;
use super::index::{
    IndexError, IndexParts, InstallTarget, PackageRow, PacmanIndex, PacmanStatus, RepoIndexCache,
    UnpinnedReason,
};
use super::live::{lock_present, Build, IndexCell, IndexWatcher, WatchTargets};
use super::questions::{parse_print_plan, Exit, PlanProvider};
#[cfg(feature = "net")]
use super::refresh::{refresh, RefreshReport};
use super::syncdb::SyncIndex;
#[cfg(feature = "net")]
use crate::backend::stamp::FileStamp;
use crate::backend::traits::{
    AbsentInfo, Backend, Detection, HowToAdd, Installer, LocalCatalog, Missing, Remover,
};
use crate::backend::transaction::{
    ChangeAction, DbFingerprint, FingerprintInput, PackageChange, Replacement, Step, StepCommand,
    Transaction,
};
use crate::backend::types::{
    AvailableUpdate, BackendError, CancelToken, CatalogEntry, InstalledPackage, PackageInfo,
    SearchQuery,
};
use crate::backend::SystemRoot;
#[cfg(feature = "net")]
use crate::cache_dir::CacheDir;
use crate::helper::protocol::{Action, Outcome, PlanPackage};
use crate::helper::request::TARGETS_MAX;
#[cfg(feature = "net")]
use crate::helper::root::HelperRoot;
use crate::helper::third_party::ThirdParty;
use crate::helper::Family;
use crate::ident::{PackageName, RepoName, RepoPkg, SourceId};
#[cfg(feature = "net")]
use crate::net::Net;
use crate::private_dir::{RuntimeDir, RuntimeDirError};
use crate::process::{Exec, ExecKind, ExitKind, Output, Program, Query};

/// Whether a system root and a runner may be used together.
pub fn pairing_allowed(root_is_real: bool, exec: ExecKind) -> bool {
    match (root_is_real, exec) {
        (true, ExecKind::Real) => true,
        (false, ExecKind::Fixture | ExecKind::StandIn | ExecKind::Refuse) => true,
        (true, ExecKind::Fixture | ExecKind::StandIn | ExecKind::Refuse)
        | (false, ExecKind::Real) => false,
    }
}

/// What the index is read from: the system and the runner that gives the
/// repository order.
struct Inputs {
    root: SystemRoot,
    exec: Arc<Exec>,
}

impl Inputs {
    fn order(&self) -> Result<RepoOrder, RepoOrderError> {
        read_repo_order(&self.exec)
    }

    /// The state the catalog comes from: the repository order (or why it is
    /// unknown), each system sync database by its stamp, and the state of the
    /// `local` folder (a package installed or removed changes it).
    fn fingerprint(&self, order: &Result<RepoOrder, RepoOrderError>) -> DbFingerprint {
        let mut inputs = vec![FingerprintInput::Contents(match order {
            Ok(order) => order.to_fingerprint_bytes(),
            Err(why) => why.fingerprint_tag(),
        })];
        let sync = self.root.pacman_sync_dir();
        match fs::read_dir(&sync) {
            Ok(entries) => {
                let mut names: Vec<String> = entries
                    .filter_map(Result::ok)
                    .filter_map(|entry| entry.file_name().into_string().ok())
                    .filter(|name| name.ends_with(".db"))
                    .collect();
                names.sort();
                for name in names {
                    inputs.push(match FingerprintInput::file(sync.join(&name)) {
                        Ok(input) => input,
                        Err(_) => FingerprintInput::Contents(
                            format!("unreadable-db\0{name}").into_bytes(),
                        ),
                    });
                }
            }
            Err(_) => inputs.push(FingerprintInput::Contents(b"sync-unreadable".to_vec())),
        }
        inputs.push(FingerprintInput::Contents(
            match fs::metadata(self.root.pacman_local_dir()) {
                Ok(meta) => format!(
                    "local\0{}\0{}\0{}\0{}\0{}",
                    meta.dev(),
                    meta.ino(),
                    meta.mtime(),
                    meta.mtime_nsec(),
                    meta.ctime_nsec(),
                )
                .into_bytes(),
                Err(_) => b"local-unreadable".to_vec(),
            },
        ));
        DbFingerprint::of(&inputs)
    }
}

/// What one read of the databases starts from: the repository order, the
/// state of the files as of that read, and the private copy prepared right
/// after. They are made together, by [`read`](Self::read) alone, so the
/// order that refreshes the copy and the one the index is built with are
/// one `pacman-conf` run, never two.
struct CheckInputs {
    order: Result<RepoOrder, RepoOrderError>,
    /// Taken with the order, before the copy is prepared or anything read:
    /// the index is behind this fingerprint, never ahead of it.
    fingerprint: DbFingerprint,
    copy: RuntimeDbCopy,
}

impl CheckInputs {
    /// Runs `pacman-conf` once, takes the fingerprint, prepares the copy.
    /// `_held` is the copy lock: the caller keeps it until it has read the
    /// copy (and refreshed it, for an update check).
    fn read(
        inputs: &Inputs,
        runtime: &RuntimeDir,
        _held: &MutexGuard<'_, ()>,
    ) -> Result<Self, DbCopyError> {
        let order = inputs.order();
        let fingerprint = inputs.fingerprint(&order);
        let copy = RuntimeDbCopy::prepare_for_refresh(runtime, &inputs.root, order.as_ref().ok())?;
        Ok(Self {
            order,
            fingerprint,
            copy,
        })
    }

    /// What the update check did to the copy: refreshed from the mirrors
    /// listed in this order (`net` feature, when given a `Net`), each new
    /// database's signature checked with `inputs`' runner and the key lists
    /// of its root, a database the copy lacked taken into it, and how fresh
    /// it is.
    fn copy_check(
        &mut self,
        #[cfg(feature = "net")] net: Option<&Net>,
        #[cfg(feature = "net")] inputs: &Inputs,
        #[cfg(feature = "net")] cancel: &CancelToken,
    ) -> CopyCheck {
        #[cfg(feature = "net")]
        let refresh = match (&self.order, net) {
            (Ok(order), Some(net)) => {
                let trust = inputs.root.trust();
                Some(refresh(
                    &self.copy,
                    order,
                    net,
                    &inputs.exec,
                    trust.as_ref(),
                    cancel,
                ))
            }
            _ => None,
        };
        #[cfg(feature = "net")]
        if let Some(report) = &refresh {
            self.copy.adopt(report.fetched());
        }
        CopyCheck {
            order_error: self.order.as_ref().err().map(RepoOrderError::kind),
            #[cfg(feature = "net")]
            refresh,
            as_of: self.copy.freshness().ok().flatten(),
        }
    }

    /// The AppStream package's entry in the copy, read with the order that
    /// refreshed it, before the copy lock goes (`net` feature); `None` when
    /// the order is unknown.
    #[cfg(feature = "net")]
    fn appstream_pick(&self, trust: Option<&HelperRoot>) -> Option<Pick> {
        let order = self.order.as_ref().ok()?;
        Some(appstream_fetch::pick(&self.copy, order, trust))
    }

    /// The one way an index is built, for the watcher's rebuilds and for the
    /// update check: the databases of the copy (through `cache`) and the
    /// installed packages of `root`, with this order. `held` is the copy
    /// lock: it goes once the copy is read, before the index is made from
    /// what was read, so no read meets a pair being replaced.
    fn into_index(
        self,
        root: &SystemRoot,
        cache: &mut RepoIndexCache,
        held: MutexGuard<'_, ()>,
    ) -> Result<PacmanIndex, IndexError> {
        let parts = IndexParts::read(root, &self.copy, self.order, self.fingerprint, cache);
        drop(held);
        PacmanIndex::build(parts?)
    }
}

/// The copy's lists as they were read (`net` feature): the live index
/// follows the system's files, so a copy refreshed under it (by the window
/// or by the daily check) is told by these instead.
#[cfg(feature = "net")]
#[derive(Debug, PartialEq, Eq)]
struct CopyStamp(Vec<(RepoName, Option<FileStamp>)>);

#[cfg(feature = "net")]
impl CopyStamp {
    fn of(copy: &RuntimeDbCopy) -> Self {
        Self(
            copy.repos()
                .iter()
                .map(|repo| {
                    let db = copy.sync_dir().join(format!("{repo}.db"));
                    (repo.clone(), FileStamp::open(&db).ok())
                })
                .collect(),
        )
    }
}

/// Reads everything an index is made of, again and again: the copy of the
/// databases, the repositories it keeps parsed, the installed packages.
struct IndexBuilder {
    inputs: Inputs,
    runtime: Arc<RuntimeDir>,
    cache: RepoIndexCache,
    /// Held across preparing the copy and reading it, so two readers of the
    /// copy never see a database mid-replacement.
    copy_lock: Arc<Mutex<()>>,
    /// The copy the last index was built from, for the window's refresh.
    #[cfg(feature = "net")]
    built_from: Arc<Mutex<Option<CopyStamp>>>,
}

impl IndexBuilder {
    fn build(&mut self) -> Result<PacmanIndex, IndexError> {
        let held = self
            .copy_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let inputs =
            CheckInputs::read(&self.inputs, &self.runtime, &held).map_err(IndexError::Copy)?;
        #[cfg(feature = "net")]
        let read = CopyStamp::of(&inputs.copy);
        let index = inputs.into_index(&self.inputs.root, &mut self.cache, held)?;
        #[cfg(feature = "net")]
        {
            *self
                .built_from
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(read);
        }
        Ok(index)
    }
}

struct Pending {
    builder: IndexBuilder,
    targets: WatchTargets,
}

pub struct PacmanBackend {
    inputs: Arc<Inputs>,
    /// The index builder's, shared with the update check.
    runtime: Arc<RuntimeDir>,
    copy_lock: Arc<Mutex<()>>,
    cell: Arc<IndexCell>,
    pending: Mutex<Option<Pending>>,
    watcher: Mutex<Option<IndexWatcher>>,
    /// The window's refreshes of the copy, one round at a time
    /// ([`refresh_copy`](Self::refresh_copy)).
    #[cfg(feature = "net")]
    refresh_gate: super::one_round::OneRound<CopyRefresh>,
    /// The index builder's: the copy the live index was built from.
    #[cfg(feature = "net")]
    built_from: Arc<Mutex<Option<CopyStamp>>>,
}

impl std::fmt::Debug for PacmanBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PacmanBackend")
    }
}

/// What the catalog builder reads from the index in one go.
#[derive(Debug)]
pub struct CatalogInput {
    /// The generation the index was published at.
    pub generation: u64,
    pub rows: Vec<PackageRow>,
    /// The repositories whose packages are only installed when signed by a
    /// key this machine fully trusts (`SigLevel` Required and TrustedOnly);
    /// empty when the order, or one level, is unknown.
    pub verified_repos: Vec<RepoName>,
    /// Whether a repository of the order has no database in the copy (the
    /// system never synced it, [`PacmanIndex::lacks_a_database`]): what
    /// Discover tells when the editorial entries miss for it.
    pub lists_missing: bool,
}

/// Waits for the pacman index to change ([`PacmanBackend::catalog_changes`]).
#[derive(Debug, Clone)]
pub struct CatalogChanges(Arc<IndexCell>);

impl CatalogChanges {
    /// See [`PacmanBackend::wait_catalog_change`].
    pub fn wait(&self, seen: u64) -> Option<u64> {
        self.0.wait_change(seen)
    }

    /// The same wait, that also ends when `woken()` is true (see
    /// [`IndexCell::wait_change_or`]); answers the generation as of then.
    pub fn wait_or(&self, seen: u64, woken: impl Fn() -> bool) -> u64 {
        self.0.wait_change_or(seen, woken)
    }

    /// Makes a [`wait_or`](Self::wait_or) ask its `woken` again.
    pub fn wake(&self) {
        self.0.wake();
    }

    /// How many index results were published so far.
    pub fn generation(&self) -> u64 {
        self.0.generation()
    }
}

/// What an install of a package names, and what that is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Qualified {
    pub target: InstallTarget,
    /// Why the target names the package alone, when it does.
    pub unpinned: Option<UnpinnedReason>,
    /// The state of the files the target was qualified from: the plan made
    /// from it is stamped with this, so it is refused once they changed.
    pub fingerprint: DbFingerprint,
}

/// What the update check did to the private copy.
#[derive(Debug)]
pub struct CopyCheck {
    /// Why `pacman-conf`'s order (and its servers) could not be read
    /// ([`RepoOrderError::kind`]): nothing was fetched.
    pub order_error: Option<&'static str>,
    /// The round on the mirrors, when the order was read.
    #[cfg(feature = "net")]
    pub refresh: Option<RefreshReport>,
    /// How fresh the copy is after it.
    pub as_of: Option<SyncFreshness>,
}

/// What [`PacmanBackend::refresh_copy`] came to (`net` feature).
#[cfg(feature = "net")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyRefresh {
    /// pacman holds `db.lck`: nothing was fetched.
    Busy,
    /// The copy could not be prepared ([`DbCopyError::kind`]).
    Failed(&'static str),
    /// The caller's cancel fired while it waited for another's round:
    /// nothing was done for it.
    Cancelled,
    Done {
        /// The round on the mirrors; `None` when the order is unknown.
        refresh: Option<RefreshReport>,
        /// The copy is not the one the live index was built from: the
        /// watcher was asked to rebuild.
        rebuild: bool,
    },
}

/// What [`PacmanBackend::check_once`] came to.
#[derive(Debug)]
pub enum CheckOutcome {
    /// pacman holds `db.lck` (before the check, or when it ended): the
    /// databases may be half written, so no list is given.
    Busy,
    Done(Box<UpdateCheck>),
}

/// One finished update check.
#[derive(Debug)]
pub struct UpdateCheck {
    /// What it did to the private copy.
    pub copy: CopyCheck,
    /// The packages the first repository of the order offers a newer
    /// version of ([`PacmanIndex::available_updates`]); `None` when the order
    /// is unknown, since then no repository is first and an empty list would
    /// say "nothing to update".
    pub updates: Option<Vec<AvailableUpdate>>,
    /// The list is all that waits ([`PacmanIndex::updates_complete`], the
    /// rule the window's own list follows): the order is known and every
    /// repository of the walk was read in full. When it is not, the list
    /// may miss what an unread or partly read repository offers.
    pub complete: bool,
    /// The installed packages no repository lists
    /// ([`PacmanIndex::foreign`]): `None` unless every repository was read.
    pub foreign: Option<Vec<InstalledPackage>>,
    /// What the AppStream fetch came to; `None` when it was not asked for
    /// or the order is unknown.
    #[cfg(feature = "net")]
    pub appstream: Option<appstream_fetch::Outcome>,
}

/// What detection found of pacman on `root`, given the runtime folder the
/// private copy of the databases lives in and the runner for
/// `pacman-conf`.
pub fn detect(
    root: SystemRoot,
    runtime: Result<RuntimeDir, RuntimeDirError>,
    exec: impl Into<Arc<Exec>>,
) -> Detection {
    match probe(root, runtime, exec) {
        Ok(backend) => Detection::Present(backend),
        Err(detection) => detection,
    }
}

/// [`detect`], with the backend as itself when it is present, for a caller
/// that also reads what only pacman has ([`PacmanBackend::status`]); else
/// the detection that says why it is not.
pub fn probe(
    root: SystemRoot,
    runtime: Result<RuntimeDir, RuntimeDirError>,
    exec: impl Into<Arc<Exec>>,
) -> Result<Arc<PacmanBackend>, Detection> {
    let exec = exec.into();
    if !pairing_allowed(root.is_real(), exec.kind()) {
        eprintln!("hyprnux-store: pacman is not detected: the system root and the process runner do not go together");
        return Err(Detection::Broken(Missing::Program(
            Program::PacmanConf.path(),
        )));
    }
    if !root.pacman_program().is_file() {
        return Err(Detection::Absent(AbsentInfo {
            how_to_add: HowToAdd::NotOnThisSystem,
            link: None,
        }));
    }
    if !exec.has_program(Program::PacmanConf) {
        return Err(Detection::Broken(Missing::Program(
            Program::PacmanConf.path(),
        )));
    }
    if !root.pacman_local_dir().is_dir() {
        return Err(Detection::Broken(Missing::Path(root.pacman_local_dir())));
    }
    let Ok(runtime) = runtime else {
        return Err(Detection::Broken(Missing::RuntimeDir));
    };
    Ok(Arc::new(PacmanBackend::new(root, runtime, exec)))
}

impl PacmanBackend {
    pub(crate) fn new(root: SystemRoot, runtime: RuntimeDir, exec: impl Into<Arc<Exec>>) -> Self {
        let copy_lock = Arc::new(Mutex::new(()));
        #[cfg(feature = "net")]
        let built_from = Arc::new(Mutex::new(None));
        let runtime = Arc::new(runtime);
        let targets = WatchTargets::of(&root);
        let inputs = Arc::new(Inputs {
            root: root.clone(),
            exec: exec.into(),
        });
        let builder = IndexBuilder {
            inputs: Inputs {
                root,
                exec: Arc::clone(&inputs.exec),
            },
            runtime: Arc::clone(&runtime),
            cache: RepoIndexCache::new(),
            copy_lock: Arc::clone(&copy_lock),
            #[cfg(feature = "net")]
            built_from: Arc::clone(&built_from),
        };
        Self {
            inputs,
            runtime,
            copy_lock,
            cell: Arc::new(IndexCell::new()),
            pending: Mutex::new(Some(Pending { builder, targets })),
            watcher: Mutex::new(None),
            #[cfg(feature = "net")]
            refresh_gate: Default::default(),
            #[cfg(feature = "net")]
            built_from,
        }
    }

    /// Starts following the files, once.
    fn start(&self) {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(Pending {
            mut builder,
            targets,
        }) = pending
        else {
            return;
        };
        let build: Build = Box::new(move || builder.build());
        match IndexWatcher::spawn(targets, Arc::clone(&self.cell), build) {
            Ok(watcher) => {
                *self.watcher.lock().unwrap_or_else(PoisonError::into_inner) = Some(watcher);
            }
            Err(why) => {
                self.cell.publish(Err(IndexError::Follow(why.kind())));
                // No thread will publish again: a waiter for the next
                // change is told so instead of waiting for ever.
                self.cell.close();
            }
        }
    }

    /// The index as of now, built first if it was not.
    fn index(&self) -> Result<Arc<PacmanIndex>, Arc<IndexError>> {
        self.start();
        self.cell.current_blocking()
    }

    fn index_or_backend_error(&self) -> Result<Arc<PacmanIndex>, BackendError> {
        self.index().map_err(|why| why.to_backend())
    }

    /// The installed packages no repository lists, as of the current index
    /// ([`PacmanIndex::foreign`]): no command, no network.
    pub fn foreign(&self) -> Option<Vec<InstalledPackage>> {
        self.index().ok()?.foreign()
    }

    /// [`Self::foreign`], each with its `%BASE%` and `%INSTALLDATE%`
    /// ([`PacmanIndex::foreign_facts`]).
    pub fn foreign_facts(&self) -> Option<Vec<super::index::ForeignPackage>> {
        self.index().ok()?.foreign_facts()
    }

    /// What Advanced shows: the repository order (or why it is unknown), the
    /// databases that could not be read, whether the index is stale and the
    /// lock the rebuild is waiting for.
    pub fn status(&self) -> Result<PacmanStatus, Arc<IndexError>> {
        self.index().map(|index| PacmanStatus {
            lock: self.cell.lock_held(),
            ..index.status()
        })
    }

    /// The catalog's rows ([`PacmanIndex::rows`]) as of the current index,
    /// with the generation it was published at; the index is built first if
    /// it was not, and followed from then on. A first build that failed is
    /// its error, whose [`kind`](IndexError::kind) is a fixed word.
    pub fn catalog_rows(&self) -> Result<(u64, Vec<PackageRow>), Arc<IndexError>> {
        self.catalog_input()
            .map(|input| (input.generation, input.rows))
    }

    /// [`catalog_rows`](Self::catalog_rows) with the repositories whose
    /// packages pacman only installs when a fully trusted key signed them,
    /// read from the same index (none when the order is unknown).
    pub fn catalog_input(&self) -> Result<CatalogInput, Arc<IndexError>> {
        self.start();
        let (generation, index) = self.cell.current_with_generation()?;
        Ok(CatalogInput {
            generation,
            rows: index.rows().collect(),
            verified_repos: index
                .order()
                .map(|order| order.verified_repos())
                .unwrap_or_default(),
            lists_missing: index.lacks_a_database(),
        })
    }

    /// Blocks until the index is published again after generation `seen`
    /// (a rebuild after a change of pacman's files, good or failed), and
    /// returns the new generation; `None` once the files are no longer
    /// followed. No timeout: the watcher's inotify wakes it.
    pub fn wait_catalog_change(&self, seen: u64) -> Option<u64> {
        self.catalog_changes().wait(seen)
    }

    /// The same wait, as a value that does not keep the backend alive: once
    /// the backend is dropped its watcher stops and the wait answers `None`.
    pub fn catalog_changes(&self) -> CatalogChanges {
        self.start();
        CatalogChanges(Arc::clone(&self.cell))
    }

    /// What an install of `name` names, and why it is not qualified when it
    /// is not (see [`PacmanIndex::install_target`]). The files are looked at
    /// now (this runs `pacman-conf`): an index that is behind qualifies
    /// nothing.
    pub fn install_target(&self, name: &PackageName) -> Result<Qualified, BackendError> {
        let (index, files_now) = self.index_and_files_now()?;
        let (target, unpinned) = index.install_target(name, files_now)?;
        Ok(Qualified {
            target,
            unpinned,
            fingerprint: index.fingerprint(),
        })
    }

    /// The index as of now, and the fingerprint of the files as they are
    /// now (this runs `pacman-conf`), which [`PacmanIndex::install_target`]
    /// compares with the index's.
    fn index_and_files_now(&self) -> Result<(Arc<PacmanIndex>, DbFingerprint), BackendError> {
        let index = self.index_or_backend_error()?;
        let order = self.inputs.order();
        self.rebuild_if_order_became_known(&order);
        Ok((index, self.inputs.fingerprint(&order)))
    }

    /// `pacman -Sup` of `install` on the private copy ([`Self::run_copy_query`]).
    fn run_plan_query(&self, install: &SyncInstall) -> Result<Output, BackendError> {
        self.run_copy_query(Stage::Plan, |copy| {
            copy.plan_query(install.targets().to_vec()).argv()
        })
    }

    /// The user query `argv` builds on the private copy, as `stage`,
    /// prepared now: the copy lock is held from the preparation to the end
    /// of the run, and the copy's `flock`, shared, across the run (pacman
    /// reads the copy in another process).
    fn run_copy_query(
        &self,
        stage: Stage,
        argv: impl FnOnce(&RuntimeDbCopy) -> Argv,
    ) -> Result<Output, BackendError> {
        let held = self
            .copy_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let copy = RuntimeDbCopy::prepare(&self.runtime, &self.inputs.root).map_err(copy_error)?;
        let query =
            Query::new(stage, argv(&copy)).map_err(|why| BackendError::Refused(why.to_string()))?;
        let reading = copy.hold_for_reading().map_err(copy_error)?;
        let output = self
            .inputs
            .exec
            .query(&query)
            .map_err(|why| BackendError::Refused(format!("pacman did not plan: {why}")))?;
        drop(reading);
        drop(held);
        Ok(output)
    }

    /// The third-party repositories, read as the root helper reads them
    /// ([`ThirdParty::read_as`]): its `outcome` marks their packages.
    fn third_party(&self) -> Result<ThirdParty, BackendError> {
        let refused =
            || BackendError::Refused("the third-party repositories cannot be read".to_string());
        let root = self.inputs.root.trust().ok_or_else(refused)?;
        ThirdParty::read_as(&root, "hyprnux-store").map_err(|_| refused())
    }

    /// The whole update check, once, without following the files: the
    /// private copy prepared and (`net` feature, with a `Net`; `None` skips
    /// the network and works from the system's databases) refreshed, then the
    /// index built from that copy and the installed packages, and the list
    /// of updates read from it. **One `pacman-conf` run** serves the refresh
    /// and the index ([`CheckInputs`]). No watcher starts and nothing is
    /// published to the cell the app reads.
    ///
    /// `db.lck` (the rule of the watcher) gives [`CheckOutcome::Busy`]
    /// before anything runs, and again when it appeared during the read.
    /// Blocking: a job thread or the headless check. The copy lock is
    /// held while the copy is prepared, refreshed and read and `pacman-conf`
    /// run, and released before the index is built from what was read and
    /// the list computed. `/var/lib/pacman` is only read.
    ///
    /// With `appstream` (`net` feature), the AppStream data is fetched into
    /// that cache too ([`appstream_fetch`]): its entry is picked under the
    /// copy lock, and the fetch runs once the lock is released and the
    /// index built, as the last step.
    pub fn check_once(
        &self,
        #[cfg(feature = "net")] net: Option<&Net>,
        #[cfg(feature = "net")] cancel: &CancelToken,
        #[cfg(feature = "net")] appstream: Option<&CacheDir>,
    ) -> Result<CheckOutcome, IndexError> {
        let lock = self.inputs.root.pacman_lock();
        if lock_present(&lock) {
            return Ok(CheckOutcome::Busy);
        }
        let held = self
            .copy_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut inputs =
            CheckInputs::read(&self.inputs, &self.runtime, &held).map_err(IndexError::Copy)?;
        #[cfg(feature = "net")]
        let copy = inputs.copy_check(net, &self.inputs, cancel);
        #[cfg(not(feature = "net"))]
        let copy = inputs.copy_check();
        #[cfg(feature = "net")]
        let trust = appstream.and_then(|_| appstream_fetch::trust_root(&self.inputs.root));
        #[cfg(feature = "net")]
        let pick = appstream.and_then(|_| inputs.appstream_pick(trust.as_ref()));
        let order_known = inputs.order.is_ok();
        let index = inputs.into_index(&self.inputs.root, &mut RepoIndexCache::new(), held)?;
        if lock_present(&lock) {
            return Ok(CheckOutcome::Busy);
        }
        #[cfg(feature = "net")]
        let appstream = appstream.zip(pick).map(|(cache, pick)| {
            let name: PackageName = appstream_fetch::PACKAGE.parse().expect("a valid name");
            let with = Fetch {
                cache,
                net,
                exec: &self.inputs.exec,
                trust: trust.as_ref(),
                cancel,
            };
            appstream_fetch::fetch(pick, index.installed_version(&name), &with)
        });
        Ok(CheckOutcome::Done(Box::new(UpdateCheck {
            copy,
            updates: order_known.then(|| index.available_updates()),
            complete: index.updates_complete(),
            foreign: index.foreign(),
            #[cfg(feature = "net")]
            appstream,
        })))
    }

    /// The order was unknown at the last build and `now` reads: nothing in
    /// the watched files says so, so ask the watcher for one rebuild.
    fn rebuild_if_order_became_known(&self, now: &Result<RepoOrder, RepoOrderError>) {
        if now.is_err() {
            return;
        }
        let Some(index) = self.cell.current() else {
            return;
        };
        if index.order().is_ok() {
            return;
        }
        self.ask_rebuild();
    }

    /// Asks the watcher for one rebuild; false when none follows the files.
    fn ask_rebuild(&self) -> bool {
        let watcher = self.watcher.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(watcher) = watcher.as_ref() {
            watcher.rebuild();
        }
        watcher.is_some()
    }

    /// The process runner the backend reads with: the root helper's runner
    /// asks the account's groups through the same one.
    pub(crate) fn exec(&self) -> &Arc<Exec> {
        &self.inputs.exec
    }

    /// The system the backend reads: the runner waits on its `db.lck`.
    pub(crate) fn root(&self) -> &SystemRoot {
        &self.inputs.root
    }

    /// The runtime folder the private copy lives in (the window gate's
    /// FIFO and the root lane's lock are in it too).
    pub(crate) fn runtime(&self) -> &RuntimeDir {
        &self.runtime
    }

    /// `read` over the private copy of the sync databases, prepared now
    /// under the copy lock and held for reading across it: the AUR review
    /// checks a recipe's needs against it.
    #[cfg(feature = "net")]
    pub(crate) fn read_db_copy<T>(
        &self,
        read: impl FnOnce(&RuntimeDbCopy) -> T,
    ) -> Result<T, DbCopyError> {
        let _held = self
            .copy_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let copy = RuntimeDbCopy::prepare(&self.runtime, &self.inputs.root)?;
        let _reading = copy.hold_for_reading()?;
        Ok(read(&copy))
    }

    /// The names each package of a helper's plan provides, read from the
    /// private copy of the sync databases, prepared now under the copy
    /// lock: a package or a database that cannot be read provides nothing.
    /// Display only ([`ignored_replaced`](super::questions::ignored_replaced)).
    pub(crate) fn plan_providers(&self, plan: &[PlanPackage]) -> Vec<PlanProvider> {
        let held = self
            .copy_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Ok(copy) = RuntimeDbCopy::prepare(&self.runtime, &self.inputs.root) else {
            return Vec::new();
        };
        let Ok(reading) = copy.hold_for_reading() else {
            return Vec::new();
        };
        let mut repos: Vec<(&RepoName, Option<SyncIndex>)> = Vec::new();
        for package in plan {
            if !repos.iter().any(|(repo, _)| *repo == &package.repo) {
                repos.push((
                    &package.repo,
                    SyncIndex::read_repo(&copy, &package.repo).ok(),
                ));
            }
        }
        let providers = plan
            .iter()
            .map(|package| PlanProvider {
                name: package.name.clone(),
                provides: repos
                    .iter()
                    .find(|(repo, _)| *repo == &package.repo)
                    .and_then(|(_, index)| index.as_ref())
                    .and_then(|index| {
                        index.get(&RepoPkg::new(package.repo.clone(), package.name.clone()))
                    })
                    .map(|found| found.record.provides.clone())
                    .unwrap_or_default(),
            })
            .collect();
        drop(reading);
        drop(held);
        providers
    }

    /// The window's refresh of the private copy (`net` feature): the update
    /// check's round on the mirrors ([`CheckInputs::copy_check`]: the
    /// repositories and servers `pacman-conf` prints, so an edition's gated
    /// ones, with conditional requests), and nothing else: no index is
    /// built here, no list read. A call while one runs waits for it and
    /// answers what it found, unless that round's caller was cancelled
    /// ([`OneRound`](super::one_round::OneRound)).
    ///
    /// Blocking: a thread of the window's. `db.lck` gives
    /// [`CopyRefresh::Busy`] before anything runs.
    #[cfg(feature = "net")]
    pub fn refresh_copy(&self, net: &Net, cancel: &CancelToken) -> CopyRefresh {
        self.refresh_gate
            .run_or_join(cancel, || self.refresh_copy_now(net, cancel))
            .unwrap_or(CopyRefresh::Cancelled)
    }

    #[cfg(feature = "net")]
    fn refresh_copy_now(&self, net: &Net, cancel: &CancelToken) -> CopyRefresh {
        if lock_present(&self.inputs.root.pacman_lock()) {
            return CopyRefresh::Busy;
        }
        let held = self
            .copy_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut inputs = match CheckInputs::read(&self.inputs, &self.runtime, &held) {
            Ok(inputs) => inputs,
            Err(why) => return CopyRefresh::Failed(why.kind()),
        };
        let refresh = inputs.copy_check(Some(net), &self.inputs, cancel).refresh;
        let now = CopyStamp::of(&inputs.copy);
        drop(held);
        // Not the copy the live index was built from (replaced now, or by
        // the daily check since): the watcher, which follows the system's
        // files, builds it again. No index yet: its first build reads this.
        let behind = self
            .built_from
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|built| *built != now);
        CopyRefresh::Done {
            refresh,
            rebuild: behind && self.ask_rebuild(),
        }
    }

    #[cfg(test)]
    pub(crate) fn cell(&self) -> &Arc<IndexCell> {
        &self.cell
    }
}

impl Backend for PacmanBackend {
    fn source(&self) -> SourceId {
        SourceId::Pacman
    }

    fn installed(&self) -> Result<Vec<InstalledPackage>, BackendError> {
        Ok(self.index_or_backend_error()?.installed())
    }

    /// Taken from the files now, not from the index: a plan is refused once
    /// the files are not the ones it was made from.
    fn fingerprint(&self) -> Result<DbFingerprint, BackendError> {
        let order = self.inputs.order();
        self.rebuild_if_order_became_known(&order);
        Ok(self.inputs.fingerprint(&order))
    }

    fn local_catalog(&self) -> Option<&dyn LocalCatalog> {
        Some(self)
    }

    fn installer(&self) -> Option<&dyn Installer> {
        Some(self)
    }

    fn remover(&self) -> Option<&dyn Remover> {
        Some(self)
    }

    fn updater(&self) -> Option<&dyn crate::backend::traits::Updater> {
        Some(self)
    }
}

/// Refuses a request no helper takes: no target, more than
/// [`TARGETS_MAX`], or a name given twice. `verb` says what it was for.
fn check_targets(targets: &[PackageName], verb: &str) -> Result<(), BackendError> {
    if targets.is_empty() {
        return Err(BackendError::Refused(format!("no package to {verb}")));
    }
    if targets.len() > TARGETS_MAX {
        return Err(BackendError::Refused(format!(
            "{} packages at once, more than {TARGETS_MAX}",
            targets.len()
        )));
    }
    if let Some(twice) = targets
        .iter()
        .enumerate()
        .find(|(at, name)| targets[..*at].contains(name))
    {
        return Err(BackendError::Refused(format!("{} is named twice", twice.1)));
    }
    Ok(())
}

impl Installer for PacmanBackend {
    /// pacman's plan of installing `targets` (module docs), at most
    /// [`TARGETS_MAX`] of them, as the helper takes: each target
    /// qualified from the index, whose fingerprint the plan is stamped with;
    /// the third-party repositories read; then `-Sup` on the private copy,
    /// read whole or refused ([`parse_print_plan`]; a failure is
    /// [`BackendError::PlanRefused`]). Every line is a change, an upgrade
    /// when the index has the package installed, from the line's
    /// repository. A plan with no line has no step: there is nothing to do.
    fn plan_install(
        &self,
        targets: &[PackageName],
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        cancel.check()?;
        check_targets(targets, "install")?;
        let (index, files_now) = self.index_and_files_now()?;
        let install = SyncInstall::new(
            targets
                .iter()
                .map(|name| {
                    index
                        .install_target(name, files_now)
                        .map(|(target, _)| target)
                })
                .collect::<Result<_, _>>()?,
        );
        let third_party = self.third_party()?;
        let output = self.run_plan_query(&install)?;
        cancel.check()?;
        let exit = match output.status {
            ExitKind::Code(code) => Exit::Code(code),
            ExitKind::Signal(_) => Exit::Signal,
        };
        let plan = parse_print_plan(&output.stdout, &output.stderr, exit)
            .map_err(|refusal| BackendError::PlanRefused(Box::new(refusal)))?;
        let changes = changes_of(&plan, &index)?;
        let steps = if changes.is_empty() {
            Vec::new()
        } else {
            let run = HelperRun::new(install, &changes, &third_party)
                .map_err(|why| BackendError::Refused(why.to_string()))?;
            vec![Step::new(StepCommand::PacmanHelper(run))]
        };
        Ok(Transaction::new(
            SourceId::Pacman,
            index.fingerprint(),
            changes,
            Vec::new(),
            Vec::new(),
            steps,
        ))
    }

    /// The helper's `outcome` as the plan to review (module docs of
    /// [`HelperRun::adopt`]): its packages, an upgrade when the index has
    /// the package installed, its removals, and its replacements, which
    /// Basic shows; the fingerprint is the files' now. Refused when it does
    /// not answer the reviewed request (another verb, other targets,
    /// another commit), or names an upgrade of a package not installed.
    fn adopt_helper_plan(
        &self,
        reviewed: &Transaction,
        outcome: Outcome,
    ) -> Result<Transaction, BackendError> {
        self.adopt(reviewed, outcome, Family::Install)
    }
}

impl PacmanBackend {
    /// [`Installer::adopt_helper_plan`], [`Remover::adopt_helper_plan`] and
    /// the updater's: `reviewed` must be a pacman plan of one helper run of
    /// `family`. An adopted removal or update is checked against the
    /// protected list again, as its plan was, the update with what only the
    /// helper sees (its replacements and removals).
    fn adopt(
        &self,
        reviewed: &Transaction,
        outcome: Outcome,
        family: Family,
    ) -> Result<Transaction, BackendError> {
        let refused = |why: &str| BackendError::Refused(format!("the helper's plan: {why}"));
        let run = match reviewed.steps() {
            [step] if reviewed.source() == SourceId::Pacman => match step.command() {
                StepCommand::PacmanHelper(run) => run,
                #[cfg(any(test, debug_assertions))]
                StepCommand::Sim(_) => return Err(refused("not a pacman plan")),
                #[cfg(feature = "net")]
                StepCommand::Flatpak(_) => return Err(refused("not a pacman plan")),
            },
            _ => return Err(refused("not a pacman plan of one step")),
        };
        if run.family() != family {
            return Err(refused("not a plan of this kind"));
        }
        if family == Family::Remove {
            if !outcome.plan.is_empty() || !outcome.replacements.is_empty() {
                return Err(refused("a removal that installs"));
            }
            remove::check_protected(
                &run.expected()
                    .targets()
                    .iter()
                    .map(|name| name.parse())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| refused("a removal of a name it cannot read"))?,
                &outcome
                    .removals
                    .iter()
                    .map(|removal| removal.name.clone())
                    .collect::<Vec<_>>(),
            )?;
        }
        if family == Family::Update {
            update::check_outcome(&outcome)?;
        }
        let adopted = run
            .adopt(&outcome)
            .map_err(|why| refused(&why.to_string()))?;
        let fingerprint = self.fingerprint()?;
        let index = self.index_or_backend_error()?;
        let mut changes = Vec::with_capacity(outcome.plan.len() + outcome.removals.len());
        for package in &outcome.plan {
            let to = package.version.clone();
            let action = match (package.action, index.installed_version(&package.name)) {
                (Action::Install, _) => ChangeAction::Add { version: to },
                (Action::Upgrade, Some(from)) => ChangeAction::Upgrade {
                    from: from.to_string(),
                    to,
                },
                (Action::Upgrade, None) => {
                    return Err(refused(&format!("{} is not installed", package.name)))
                }
            };
            changes.push(PackageChange {
                name: package.name.clone(),
                action,
                provides_for: None,
                download_bytes: None,
                installed_bytes: None,
                origin: Some(package.repo.clone()),
            });
        }
        for removal in &outcome.removals {
            changes.push(PackageChange {
                name: removal.name.clone(),
                action: ChangeAction::Remove {
                    version: removal.version.clone(),
                },
                provides_for: None,
                download_bytes: None,
                // What a removal frees, as its review says.
                installed_bytes: (family == Family::Remove)
                    .then(|| index.installed_size(&removal.name))
                    .flatten(),
                origin: None,
            });
        }
        let replacements = outcome
            .replacements
            .iter()
            .map(|replacement| Replacement {
                old: replacement.old.clone(),
                new: replacement.new.name().clone(),
            })
            .collect();
        let delta = (family == Family::Update)
            .then(|| update::installed_delta(&changes, &index))
            .flatten();
        Ok(Transaction::new(
            SourceId::Pacman,
            fingerprint,
            changes,
            replacements,
            reviewed.warnings().to_vec(),
            vec![Step::new(StepCommand::PacmanHelper(adopted))],
        )
        .with_installed_delta(delta))
    }
}

/// The changes of a print-mode plan, in its order: an upgrade from the
/// installed version when `index` has the package installed, else an add;
/// each from its line's repository, with its download size. A package
/// listed twice is not a plan pacman prints, and refuses it.
fn changes_of(
    plan: &EstimatedPlan,
    index: &PacmanIndex,
) -> Result<Vec<PackageChange>, BackendError> {
    let mut changes: Vec<PackageChange> = Vec::with_capacity(plan.packages().len());
    for line in plan.packages() {
        let name = line.package.name();
        if changes.iter().any(|change| change.name == *name) {
            return Err(BackendError::Malformed {
                what: "pacman's plan".to_string(),
                why: format!("{name} is listed twice"),
            });
        }
        let to = line.version.clone();
        changes.push(PackageChange {
            name: name.clone(),
            action: match index.installed_version(name) {
                Some(from) => ChangeAction::Upgrade {
                    from: from.to_string(),
                    to,
                },
                None => ChangeAction::Add { version: to },
            },
            provides_for: None,
            download_bytes: Some(line.download_bytes),
            installed_bytes: None,
            origin: Some(line.package.repo().clone()),
        });
    }
    Ok(changes)
}

fn copy_error(why: DbCopyError) -> BackendError {
    BackendError::Refused(format!("the private copy of the databases: {why}"))
}

impl LocalCatalog for PacmanBackend {
    fn search(&self, query: &SearchQuery) -> Result<Vec<CatalogEntry>, BackendError> {
        Ok(self.index_or_backend_error()?.search(query))
    }

    fn info(&self, name: &PackageName) -> Result<Option<PackageInfo>, BackendError> {
        Ok(self.index_or_backend_error()?.info(name))
    }
}

mod remove;
mod update;

#[cfg(test)]
mod check_tests;
#[cfg(test)]
mod tests;
