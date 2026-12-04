//! The pacman catalog in memory: search, package info and the installed
//! list, built from the databases of the private copy and the local one.
//!
//! **One entry per package name, from the first repository.** pacman
//! resolves a name in the order of `pacman.conf`'s repositories, and the
//! editions use that to gate updates (`hyprnux-pro` is listed before `extra`
//! and holds an older version until it is promoted). So the entry for `vlc`
//! is the one the first repository **of that order** lists, never the
//! alphabetical first, and a version the edition holds back is not offered at
//! all. The order comes from [`RepoOrder`]; when it is unknown (see
//! [`RepoOrderError`]) every database of the copy is read for browsing and no
//! install target is qualified.
//!
//! **Only the repositories an install by name consults.** With a known
//! order the index walks [`RepoOrder::install_repos`]: a repository whose
//! `Usage` has neither `Install` nor `Upgrade` is one `pacman -S name`
//! skips, so it offers nothing, is never pinned to (pacman would install
//! from it, as it does any `repo/name`) and never hides a later repository's
//! package, read or not. The walk is then exactly pacman's lookup, and a
//! pinned target names the package pacman would pick by name.
//!
//! **Install targets** ([`InstallTarget`]) are qualified `repo/name` only
//! when the index can prove `repo` is the first repository of the order that
//! lists the package and that every repository before it was read in full.
//! Any doubt (the order is unknown, a database before it could not be read or
//! had entries that were skipped, the last rebuild failed, the files are not
//! the ones the index was read from) gives the bare name, which pacman
//! resolves in its own order, correct by construction for gating. The reason
//! is kept for Advanced ([`UnpinnedReason`]).
//!
//! **A qualification is bound to the files it was read from.** The index
//! carries the [`DbFingerprint`] taken before its inputs were read, and
//! [`install_target`](PacmanIndex::install_target) takes the fingerprint of
//! the files as they are now: when they differ, the index is behind (a
//! rebuild is still to come, put off by `db.lck` or not yet run) and no
//! target is qualified. The fingerprint a plan is stamped with is the
//! index's, so a plan made from this index is refused once the files moved
//! on.
//!
//! **Origin.** An installed package's [`Origin`] is the first repository that
//! lists it ([`Origin::Repo`]), when its usage has `Upgrade`; [`Origin::Local`]
//! when the order is known, every repository of it is an install one, every
//! database was read and none lists it (pacman's foreign check looks in every
//! repository, whatever its usage, and the index does not read the others);
//! [`Origin::Unknown`] when that cannot be said. The local database records
//! no repository, so this is where `-Su` would update it from.
//!
//! **Updates.** [`available_updates`](PacmanIndex::available_updates) lists
//! the installed packages that `pacman -Su` would upgrade, as far as the
//! index can tell: the package has an [`Origin::Repo`] (the first repository
//! of the order, `Upgrade` in its usage, every repository before it read in
//! full), that repository offers a version, `vercmp` says it is newer, and
//! `IgnorePkg` and `IgnoreGroup` do not hold it back. Anything doubtful is
//! left out, never guessed in: a repository that could not be read, an
//! unknown order, a first repository that serves installs but not upgrades
//! and what a package `%REPLACES%`. The list is advisory; an install
//! recomputes everything from pacman. One test decides it
//! ([`update_of`](PacmanIndex::update_of)), for the list and for each
//! installed row ([`InstalledRow::update`]), so an app's card and the
//! Updates screen never disagree; and a list is only all there is once
//! every repository of the order was read in full
//! ([`updates_complete`](PacmanIndex::updates_complete)): before that, what
//! waits is unknown, never "nothing".
//!
//! **Search** is a linear scan over pre-folded keys ([`crate::search_text`]),
//! terms ANDed, ranked name first (equal, prefix, start of a word, inside)
//! then summary (start of a word, inside), ties by name, at most
//! [`MAX_SEARCH_RESULTS`] returned. At 15,000 packages it takes a few
//! milliseconds (`docs/architecture.md` section 2a). When the order is
//! unknown a name listed by several repositories with different contents is
//! shown without a version or a summary: no repository is first, so none is
//! claimed.
//!
//! **Rows.** [`PacmanIndex::rows`] gives every package name once, with what
//! the first repository offers and what is installed: what the catalog's
//! snapshot is built from (`crate::catalog::merge`).
//!
//! Building is pure: the caller reads the databases ([`RepoIndexCache`]) and
//! hands them in ([`IndexParts`]); nothing here touches a file or a process.

mod install_target;
mod repos;
mod target;

#[cfg(test)]
mod bench;
#[cfg(test)]
mod tests;

use std::cmp::Ordering;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;

use super::conf::{RepoOrder, RepoOrderError};
use super::dbcopy::{DbCopyError, RuntimeDbCopy};
use super::live::LockHeld;
use super::questions::ShownText;
use super::syncdb::{
    Bound, CatalogFacts, DbReadError, LicenseText, LocalFacts, LocalIndex, Skipped, SyncIndex,
    SyncPackage, MAX_LIST_ITEMS, MAX_PACKAGES,
};
use super::vercmp::vercmp;
use crate::backend::transaction::DbFingerprint;
use crate::backend::types::{
    AvailableUpdate, BackendError, CatalogEntry, InstallReason, InstalledPackage, Origin,
    PackageInfo, PackageKind, SearchQuery,
};
use crate::backend::SystemRoot;
use crate::ident::{PackageName, RepoName, RepoPkg, SourceId};
use crate::search_text;

pub use install_target::{FirstRepoPkg, InstallTarget};
pub use repos::{Budget, RepoIndexCache};
pub use target::UnpinnedReason;

/// The most entries a search returns.
pub const MAX_SEARCH_RESULTS: usize = 500;

/// Why an index could not be built.
#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("the private copy of the package lists cannot be made: {0}")]
    Copy(DbCopyError),
    #[error("the installed packages cannot be read: {0}")]
    Local(DbReadError),
    #[error("the package lists are over a bound: {0}")]
    Bound(Bound),
    /// pacman held its lock while the index was read: the lists may have
    /// been half written. The index is kept, and a rebuild follows the
    /// lock's removal.
    #[error("pacman was changing the package lists while they were read")]
    Locked,
    /// The files cannot be followed (the watch or its thread could not be
    /// made, or failed): what the index holds is not kept up to date.
    #[error("the package lists cannot be followed for changes: {0}")]
    Follow(io::ErrorKind),
    /// The index is not rebuilt any more and none was built.
    #[error("the package lists are not being read")]
    Stopped,
}

impl IndexError {
    /// What went wrong, as a fixed word, for a report that must not carry a
    /// path or a name (a database's error names its file, and a duplicate
    /// entry its package).
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Copy(_) => "copy",
            Self::Local(_) => "local",
            Self::Bound(_) => "bound",
            Self::Locked => "locked",
            Self::Follow(_) => "follow",
            Self::Stopped => "stopped",
        }
    }

    /// The same failure for a caller that wants a [`BackendError`].
    pub fn to_backend(&self) -> BackendError {
        BackendError::Malformed {
            what: "the package lists".to_string(),
            why: self.to_string(),
        }
    }
}

/// Why a repository of the order has no usable list.
#[derive(Debug, Clone)]
pub enum UnreadDb {
    /// The copy has no database of that name.
    Missing,
    Unreadable(Arc<DbReadError>),
}

impl UnreadDb {
    /// A fixed word (see [`IndexError::kind`]).
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Unreadable(_) => "unreadable",
        }
    }
}

/// What reading one repository's database gave.
pub type RepoRead = Result<Arc<SyncIndex>, Arc<DbReadError>>;

/// Everything an index is built from.
pub struct IndexParts {
    pub order: Result<RepoOrder, RepoOrderError>,
    /// The repositories the copy holds a database for (alphabetical: not an
    /// order).
    pub copy_repos: Vec<RepoName>,
    /// What reading each of them gave. With a known order, the install
    /// repositories of the order that the copy holds; else every one of the
    /// copy.
    pub repos: Vec<(RepoName, RepoRead)>,
    pub local: LocalIndex,
    /// The state of the files, taken before any of the above was read: what
    /// a qualified target is bound to.
    pub fingerprint: DbFingerprint,
}

impl IndexParts {
    /// Reads what an index is built from: the databases of the order's
    /// install repositories (every database of the copy when the order is
    /// unknown), one repository at a time through `cache`, each within what
    /// the ones before it left of the bounds, and the installed packages of
    /// `root`.
    /// A database that cannot be read is kept as an error, not a failure of
    /// the whole: the others stay usable. `fingerprint` is the state of the
    /// files taken **before** this read.
    pub fn read(
        root: &SystemRoot,
        copy: &RuntimeDbCopy,
        order: Result<RepoOrder, RepoOrderError>,
        fingerprint: DbFingerprint,
        cache: &mut RepoIndexCache,
    ) -> Result<Self, IndexError> {
        let wanted: Vec<RepoName> = match &order {
            Ok(known) => known
                .install_repos()
                .filter(|repo| copy.repos().contains(repo))
                .cloned()
                .collect(),
            Err(_) => copy.repos().to_vec(),
        };
        cache.retain(&wanted);
        let mut budget = Budget {
            packages: MAX_PACKAGES,
            items: MAX_LIST_ITEMS,
        };
        let mut repos = Vec::with_capacity(wanted.len());
        for repo in wanted {
            let read = cache.read(copy, &repo, budget);
            if let Ok(index) = &read {
                budget.packages = budget.packages.saturating_sub(index.len());
                budget.items = budget.items.saturating_sub(index.list_items());
            }
            repos.push((repo, read));
        }
        let local = LocalIndex::read_for_catalog(root).map_err(IndexError::Local)?;
        Ok(Self {
            order,
            copy_repos: copy.repos().to_vec(),
            repos,
            local,
            fingerprint,
        })
    }
}

/// How sure the first-repository claim of an offered package is.
#[derive(Debug, Clone)]
enum Pin {
    /// It is the first of the order that lists the package, and every
    /// repository before it was read.
    Certain,
    /// This repository comes before and could not be read.
    After(RepoName),
    /// This repository comes before and was read with entries skipped: it
    /// may list the package in an entry the reader refused, which pacman
    /// still sees.
    AfterPartial(RepoName),
    /// The order is unknown.
    OrderUnknown(Arc<RepoOrderError>),
}

#[derive(Debug, Clone)]
struct Offered {
    repo: RepoName,
    /// `None` when the order is unknown and the repositories listing the
    /// name disagree: none is first, so none is claimed.
    version: Option<ShownText>,
    facts: Option<CatalogFacts>,
    pin: Pin,
}

#[derive(Debug, Clone)]
struct Installed {
    version: ShownText,
    facts: Option<LocalFacts>,
}

#[derive(Debug, Clone)]
struct IndexedPackage {
    name: PackageName,
    offered: Option<Offered>,
    installed: Option<Installed>,
}

/// One package name, as the catalog builds on it: what the first repository
/// of the walk offers and what is installed, as of one build. At least one
/// of the two is there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageRow {
    pub name: PackageName,
    pub offered: Option<OfferedRow>,
    pub installed: Option<InstalledRow>,
}

/// What the first repository that lists a package says of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedRow {
    pub repo: RepoName,
    /// `None` when the order is unknown and the repositories that list the
    /// name disagree: none is first, so no version is claimed.
    pub version: Option<ShownText>,
    pub summary: Option<ShownText>,
    pub download_bytes: Option<u64>,
    pub installed_bytes: Option<u64>,
    /// `%LICENSE%`, as written; none when it is absent or its facts were
    /// not taken.
    pub licenses: Vec<LicenseText>,
    /// `%BUILDDATE%`, seconds since the epoch.
    pub build_date: Option<u64>,
    /// `repo` is certainly the first repository of the order that lists
    /// the name, every one before it read in full (`Pin::Certain`): what
    /// `pacman -S name` installs. The editorial marks need it.
    pub pinned: bool,
    /// `%URL%`, as written: only compared, never shown.
    pub url: Option<String>,
}

/// What the local database says of an installed package. Without usable
/// facts its reason is explicit, as [`PacmanIndex::installed`] has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledRow {
    pub version: ShownText,
    pub reason: InstallReason,
    pub summary: Option<ShownText>,
    pub installed_bytes: Option<u64>,
    /// `%INSTALLDATE%`, seconds since the epoch.
    pub install_date: Option<u64>,
    /// `%LICENSE%` and `%BUILDDATE%` of the installed copy, as the offered
    /// entry's.
    pub licenses: Vec<LicenseText>,
    pub build_date: Option<u64>,
    /// A full upgrade takes it to a newer version, and the index can tell
    /// what the whole upgrade takes
    /// ([`updates_complete`](PacmanIndex::updates_complete)): exactly the
    /// packages [`available_updates`](PacmanIndex::available_updates) lists
    /// while the Updates screen has a list, so a card and that screen never
    /// disagree.
    pub update: bool,
}

/// An installed package no repository lists (pacman's foreign one) with what
/// the local database says of where it came from. Kept apart from
/// [`InstalledPackage`], which the root helper compiles too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignPackage {
    pub package: InstalledPackage,
    /// `%BASE%`: the package base it was built from.
    pub base: Option<PackageName>,
    /// `%INSTALLDATE%`, seconds since the epoch: when this version went in.
    pub install_date: Option<u64>,
}

impl ForeignPackage {
    /// `package` with nothing known of where it came from: no base, no
    /// install date (a list that only compares versions, or the sim's).
    pub fn bare(package: InstalledPackage) -> Self {
        Self {
            package,
            base: None,
            install_date: None,
        }
    }
}

/// What a search compares, folded once at build.
#[derive(Debug, Clone)]
struct SearchKey {
    name: String,
    summary: String,
}

#[derive(Debug)]
struct Body {
    order: Result<RepoOrder, RepoOrderError>,
    packages: Vec<IndexedPackage>,
    by_name: HashMap<PackageName, usize>,
    keys: Vec<SearchKey>,
    unread: Vec<(RepoName, UnreadDb)>,
    /// Repositories read with entries skipped (see [`Pin::AfterPartial`]).
    partial: Vec<RepoName>,
    /// A package no database lists is local only when this is true: the
    /// order is known, every repository of it is an install one and was read
    /// in full.
    everything_read: bool,
    skipped: Skipped,
    /// The state of the files the index was read from.
    fingerprint: DbFingerprint,
    /// Each repository read, with its database's entries.
    sync_entries: Vec<(RepoName, usize)>,
    local_entries: usize,
}

/// The catalog of the pacman databases, as of one build.
#[derive(Debug, Clone)]
pub struct PacmanIndex {
    body: Arc<Body>,
    /// Set when a rebuild failed and this is the last good index: its
    /// targets are not qualified, since what it holds may be out of date.
    stale: Option<Arc<IndexError>>,
}

/// What Advanced shows of an index.
#[derive(Debug, Clone)]
pub struct PacmanStatus {
    pub order: Result<RepoOrder, RepoOrderError>,
    pub unread: Vec<(RepoName, UnreadDb)>,
    /// Read, with entries skipped.
    pub partial: Vec<RepoName>,
    pub stale: Option<Arc<IndexError>>,
    pub skipped: Skipped,
    /// The lock the rebuild is waiting for. The index knows nothing of it:
    /// the backend fills it in from the loop.
    pub lock: Option<LockHeld>,
    pub counts: IndexCounts,
    /// The state of the files the index was read from.
    pub fingerprint: DbFingerprint,
}

/// How much an index holds: numbers only, never a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexCounts {
    /// Each repository of the walk that was read, in walk order, with the
    /// entries its database held (those a repository before it also lists
    /// included).
    pub sync_entries: Vec<(RepoName, usize)>,
    /// The installed packages read.
    pub local_entries: usize,
    /// The package names the index knows, offered or installed.
    pub names: usize,
}

/// The repositories in the order they are walked, each readable or not.
type Walk = Vec<(RepoName, Result<Arc<SyncIndex>, UnreadDb>)>;

/// The walk of an index: with a known order, its install repositories (one
/// the copy holds no database for is missing); else every one that was read.
fn walk_of(
    order: &Result<RepoOrder, RepoOrderError>,
    copy_repos: &[RepoName],
    repos: &[(RepoName, RepoRead)],
) -> Walk {
    let mut walk: Walk = Vec::new();
    match order {
        Ok(known) => {
            for repo in known.install_repos() {
                let found = if copy_repos.contains(repo) {
                    repos.iter().find(|(name, _)| name == repo)
                } else {
                    None
                };
                walk.push((
                    repo.clone(),
                    match found {
                        Some((_, Ok(index))) => Ok(Arc::clone(index)),
                        Some((_, Err(why))) => Err(UnreadDb::Unreadable(Arc::clone(why))),
                        None => Err(UnreadDb::Missing),
                    },
                ));
            }
        }
        Err(_) => {
            for (repo, read) in repos {
                walk.push((
                    repo.clone(),
                    match read {
                        Ok(index) => Ok(Arc::clone(index)),
                        Err(why) => Err(UnreadDb::Unreadable(Arc::clone(why))),
                    },
                ));
            }
        }
    }
    walk
}

/// Adds what is installed: a package a repository offers gains its installed
/// side, one no repository lists enters as local only.
fn merge_local(
    local: &LocalIndex,
    indexed: &mut Vec<IndexedPackage>,
    by_name: &mut HashMap<PackageName, usize>,
) {
    for record in local.iter() {
        let installed = Installed {
            version: record.version.clone(),
            facts: local.facts(&record.name).cloned(),
        };
        match by_name.get(&record.name) {
            Some(&at) => indexed[at].installed = Some(installed),
            None => {
                by_name.insert(record.name.clone(), indexed.len());
                indexed.push(IndexedPackage {
                    name: record.name.clone(),
                    offered: None,
                    installed: Some(installed),
                });
            }
        }
    }
}

impl PacmanIndex {
    pub fn build(parts: IndexParts) -> Result<Self, IndexError> {
        Self::build_bounded(parts, MAX_PACKAGES, MAX_LIST_ITEMS)
    }

    /// [`build`](Self::build) with the totals' bounds lowered, so a test can
    /// reach them. They hold over all the repositories together, as one
    /// [`SyncIndex`] holds them over its databases.
    pub fn build_bounded(
        parts: IndexParts,
        max_packages: usize,
        max_items: usize,
    ) -> Result<Self, IndexError> {
        let IndexParts {
            order,
            copy_repos,
            repos,
            local,
            fingerprint,
        } = parts;

        let walk = walk_of(&order, &copy_repos, &repos);

        let (mut packages_total, mut items_total) = (0usize, 0usize);
        for (_, read) in &walk {
            if let Ok(index) = read {
                packages_total += index.len();
                items_total += index.list_items();
            }
        }
        if packages_total > max_packages {
            return Err(IndexError::Bound(Bound::Packages));
        }
        if items_total > max_items {
            return Err(IndexError::Bound(Bound::ListItems));
        }

        let unknown: Option<Arc<RepoOrderError>> = order.as_ref().err().cloned().map(Arc::new);
        let mut skipped = local.skipped();
        let mut indexed: Vec<IndexedPackage> = Vec::with_capacity(packages_total + local.len());
        let mut by_name: HashMap<PackageName, usize> =
            HashMap::with_capacity(packages_total + local.len());
        let mut unread: Vec<(RepoName, UnreadDb)> = Vec::new();
        let mut partial: Vec<RepoName> = Vec::new();
        let mut sync_entries: Vec<(RepoName, usize)> = Vec::new();
        // The first repository whose list may hold what the index does not:
        // everything after it is claimed with that doubt.
        let mut first_doubt: Option<Pin> = None;
        for (repo, read) in walk {
            match read {
                Err(why) => {
                    first_doubt.get_or_insert_with(|| Pin::After(repo.clone()));
                    unread.push((repo, why));
                }
                Ok(index) => {
                    sync_entries.push((repo.clone(), index.len()));
                    skipped.add(index.skipped());
                    let pin = match (&unknown, &first_doubt) {
                        (Some(why), _) => Pin::OrderUnknown(Arc::clone(why)),
                        (None, Some(doubt)) => doubt.clone(),
                        (None, None) => Pin::Certain,
                    };
                    for (package, facts) in index.with_facts() {
                        let name = &package.record.name;
                        if let Some(&at) = by_name.get(name) {
                            // An earlier repository of the order lists it;
                            // with no order, none is first.
                            if unknown.is_some() {
                                disagree_unless_same(&mut indexed[at], package, facts);
                            }
                            continue;
                        }
                        by_name.insert(name.clone(), indexed.len());
                        indexed.push(IndexedPackage {
                            name: name.clone(),
                            offered: Some(Offered {
                                repo: repo.clone(),
                                version: Some(package.record.version.clone()),
                                facts: facts.cloned(),
                                pin: pin.clone(),
                            }),
                            installed: None,
                        });
                    }
                    // After this repository's own entries: they are first
                    // or not by the repositories before it only.
                    if index.skipped().entries > 0 {
                        first_doubt.get_or_insert_with(|| Pin::AfterPartial(repo.clone()));
                        partial.push(repo);
                    }
                }
            }
        }

        merge_local(&local, &mut indexed, &mut by_name);
        let local_entries = local.len();

        let keys = indexed
            .iter()
            .map(|package| SearchKey {
                name: search_text::fold(package.name.as_str()),
                summary: search_text::fold(summary_of(package).unwrap_or_default()),
            })
            .collect();

        Ok(Self {
            body: Arc::new(Body {
                everything_read: order
                    .as_ref()
                    .is_ok_and(|known| known.install_repos().count() == known.repos().len())
                    && unread.is_empty()
                    && partial.is_empty(),
                order,
                packages: indexed,
                by_name,
                keys,
                unread,
                partial,
                skipped,
                fingerprint,
                sync_entries,
                local_entries,
            }),
            stale: None,
        })
    }

    /// This index, marked as the last good one after a failed rebuild. Cheap:
    /// the packages are shared.
    pub fn marked_stale(&self, why: Arc<IndexError>) -> Self {
        Self {
            body: Arc::clone(&self.body),
            stale: Some(why),
        }
    }

    pub fn is_stale(&self) -> bool {
        self.stale.is_some()
    }

    /// Why the index is marked stale, when it is.
    pub fn stale(&self) -> Option<&IndexError> {
        self.stale.as_deref()
    }

    /// The state of the files this index was read from, taken before it was
    /// read. A plan made from a target of this index is stamped with it.
    pub fn fingerprint(&self) -> DbFingerprint {
        self.body.fingerprint
    }

    /// How many package names the index knows (offered or installed).
    pub fn len(&self) -> usize {
        self.body.packages.len()
    }

    pub fn order(&self) -> Result<&RepoOrder, &RepoOrderError> {
        self.body.order.as_ref()
    }

    pub fn status(&self) -> PacmanStatus {
        PacmanStatus {
            order: self.body.order.clone(),
            unread: self.body.unread.clone(),
            partial: self.body.partial.clone(),
            stale: self.stale.clone(),
            skipped: self.body.skipped,
            lock: None,
            counts: IndexCounts {
                sync_entries: self.body.sync_entries.clone(),
                local_entries: self.body.local_entries,
                names: self.body.packages.len(),
            },
            fingerprint: self.body.fingerprint,
        }
    }

    fn package(&self, name: &PackageName) -> Option<&IndexedPackage> {
        self.body
            .by_name
            .get(name)
            .map(|&at| &self.body.packages[at])
    }

    fn origin(&self, package: &IndexedPackage) -> Origin {
        match &package.offered {
            // `-Su` updates from it only when its usage has `Upgrade`; an
            // `Install`-only first repository leaves that to a later one.
            Some(Offered {
                pin: Pin::Certain,
                repo,
                ..
            }) if self.upgrades_from(repo) => Origin::Repo(repo.clone()),
            Some(_) => Origin::Unknown,
            None if self.body.everything_read => Origin::Local,
            None => Origin::Unknown,
        }
    }

    fn upgrades_from(&self, repo: &RepoName) -> bool {
        self.body
            .order
            .as_ref()
            .ok()
            .and_then(|order| order.usage(repo))
            .is_some_and(|usage| usage.serves_upgrades())
    }

    fn entry(&self, package: &IndexedPackage) -> CatalogEntry {
        let version = match (&package.offered, &package.installed) {
            (Some(offered), _) => offered
                .version
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
            (None, Some(installed)) => installed.version.to_string(),
            (None, None) => String::new(),
        };
        CatalogEntry {
            name: package.name.clone(),
            source: SourceId::Pacman,
            version,
            summary: summary_of(package).unwrap_or_default().to_string(),
            app_id: None,
            origin: self.origin(package),
        }
    }

    /// The packages matching `query`, best first (see the module docs).
    pub fn search(&self, query: &SearchQuery) -> Vec<CatalogEntry> {
        let terms = search_text::terms(query.as_str());
        if terms.is_empty() {
            return Vec::new();
        }
        let whole = terms.join(" ");
        let mut hits: Vec<(u8, usize)> = Vec::new();
        for (at, key) in self.body.keys.iter().enumerate() {
            if let Some(rank) = rank_of(key, &terms, &whole) {
                hits.push((rank, at));
            }
        }
        let packages = &self.body.packages;
        let by_rank_then_name = |a: &(u8, usize), b: &(u8, usize)| {
            a.0.cmp(&b.0)
                .then_with(|| packages[a.1].name.cmp(&packages[b.1].name))
        };
        if hits.len() > MAX_SEARCH_RESULTS {
            hits.select_nth_unstable_by(MAX_SEARCH_RESULTS, by_rank_then_name);
            hits.truncate(MAX_SEARCH_RESULTS);
        }
        hits.sort_by(by_rank_then_name);
        hits.into_iter()
            .map(|(_, at)| self.entry(&packages[at]))
            .collect()
    }

    /// What is known of `name`, or `None` when no database lists it and it
    /// is not installed.
    pub fn info(&self, name: &PackageName) -> Option<PackageInfo> {
        let package = self.package(name)?;
        let offered_facts = package
            .offered
            .as_ref()
            .and_then(|offered| offered.facts.as_ref());
        let installed_facts = package
            .installed
            .as_ref()
            .and_then(|installed| installed.facts.as_ref());
        Some(PackageInfo {
            entry: self.entry(package),
            description: None,
            download_bytes: offered_facts.and_then(|facts| facts.download_bytes),
            installed_bytes: offered_facts
                .and_then(|facts| facts.installed_bytes)
                .or_else(|| installed_facts.and_then(|facts| facts.catalog.installed_bytes)),
        })
    }

    /// Every package name the index knows, once, in the order it was read
    /// (the walk's repositories, then the packages only installed).
    pub fn rows(&self) -> impl Iterator<Item = PackageRow> + '_ {
        let complete = self.updates_complete();
        self.body.packages.iter().map(move |package| PackageRow {
            name: package.name.clone(),
            offered: package.offered.as_ref().map(|offered| {
                let facts = offered.facts.as_ref();
                OfferedRow {
                    repo: offered.repo.clone(),
                    version: offered.version.clone(),
                    summary: facts.and_then(|facts| facts.summary.clone()),
                    download_bytes: facts.and_then(|facts| facts.download_bytes),
                    installed_bytes: facts.and_then(|facts| facts.installed_bytes),
                    licenses: facts
                        .map(|facts| facts.licenses.clone())
                        .unwrap_or_default(),
                    build_date: facts.and_then(|facts| facts.build_date),
                    pinned: matches!(offered.pin, Pin::Certain),
                    url: facts.and_then(|facts| facts.url.clone()),
                }
            }),
            installed: package.installed.as_ref().map(|installed| {
                let facts = installed.facts.as_ref();
                InstalledRow {
                    version: installed.version.clone(),
                    reason: facts.map_or(InstallReason::Explicit, |facts| facts.reason),
                    summary: facts.and_then(|facts| facts.catalog.summary.clone()),
                    installed_bytes: facts.and_then(|facts| facts.catalog.installed_bytes),
                    install_date: facts.and_then(|facts| facts.install_date),
                    licenses: facts
                        .map(|facts| facts.catalog.licenses.clone())
                        .unwrap_or_default(),
                    build_date: facts.and_then(|facts| facts.catalog.build_date),
                    update: complete && self.update_of(package).is_some(),
                }
            }),
        })
    }

    /// The installed version of `name`, as the local database says.
    pub fn installed_version(&self, name: &PackageName) -> Option<&str> {
        let installed = self.package(name)?.installed.as_ref()?;
        Some(installed.version.as_str())
    }

    /// The size of `name` on the disk, as the local database says
    /// (`%SIZE%`): what removing it frees. `None` when it is not installed
    /// or its facts were not read.
    pub fn installed_size(&self, name: &PackageName) -> Option<u64> {
        let installed = self.package(name)?.installed.as_ref()?;
        installed.facts.as_ref()?.catalog.installed_bytes
    }

    /// The size on the disk of `name` at `version` from `repo` (`%ISIZE%`),
    /// when that is exactly the entry the index offers. `None` for another
    /// repository or version, or when its facts were not read.
    pub fn offered_size(&self, repo: &RepoName, name: &PackageName, version: &str) -> Option<u64> {
        let offered = self.package(name)?.offered.as_ref()?;
        if offered.repo != *repo || offered.version.as_ref()?.as_str() != version {
            return None;
        }
        offered.facts.as_ref()?.installed_bytes
    }

    /// The installed packages, by name.
    pub fn installed(&self) -> Vec<InstalledPackage> {
        let mut list: Vec<InstalledPackage> = self
            .body
            .packages
            .iter()
            .filter_map(|package| {
                let installed = package.installed.as_ref()?;
                Some(InstalledPackage {
                    name: package.name.clone(),
                    version: installed.version.to_string(),
                    source: SourceId::Pacman,
                    kind: PackageKind::Unknown,
                    reason: installed
                        .facts
                        .as_ref()
                        .map_or(InstallReason::Explicit, |facts| facts.reason),
                    origin: self.origin(package),
                })
            })
            .collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list
    }

    /// The installed packages no repository lists (pacman's foreign ones),
    /// by name, `IgnorePkg` applied (their groups are not read, so
    /// `IgnoreGroup` cannot be). `None` unless the order is known and every
    /// repository of it was read in full: a package of an unread one would
    /// look foreign.
    pub fn foreign(&self) -> Option<Vec<InstalledPackage>> {
        let order = self.body.order.as_ref().ok()?;
        if !self.body.everything_read {
            return None;
        }
        Some(
            self.installed()
                .into_iter()
                .filter(|package| package.origin == Origin::Local)
                .filter(|package| !order.ignore().ignores(&package.name, Some(&[])))
                .collect(),
        )
    }

    /// [`foreign`](Self::foreign), each with its `%BASE%` and `%INSTALLDATE%`.
    /// The same `None`, the same list: this only adds what the local
    /// database says.
    pub fn foreign_facts(&self) -> Option<Vec<ForeignPackage>> {
        Some(
            self.foreign()?
                .into_iter()
                .map(|package| {
                    let facts = self
                        .package(&package.name)
                        .and_then(|indexed| indexed.installed.as_ref())
                        .and_then(|installed| installed.facts.as_ref());
                    ForeignPackage {
                        base: facts.and_then(|facts| facts.base.clone()),
                        install_date: facts.and_then(|facts| facts.install_date),
                        package,
                    }
                })
                .collect(),
        )
    }

    /// Whether the index sees everything a full upgrade takes: the order is
    /// known and every repository of the walk was read in full. Otherwise a
    /// package of an unread or partly read repository, or of one after it,
    /// may wait for a version the index cannot see, and an empty list would
    /// say "nothing to update" when that is not known. A repository the walk
    /// skips by its usage serves no upgrade, so it takes nothing from this.
    pub fn updates_complete(&self) -> bool {
        self.body.order.is_ok() && self.body.unread.is_empty() && self.body.partial.is_empty()
    }

    /// Whether a repository of the walk has no database in the copy
    /// ([`UnreadDb::Missing`]: the system never synced it). pacman's own
    /// plan on the copy passes over such a repository with a warning, so an
    /// empty plan would not mean "nothing to update".
    pub fn lacks_a_database(&self) -> bool {
        self.body
            .unread
            .iter()
            .any(|(_, why)| matches!(why, UnreadDb::Missing))
    }

    /// The installed packages a full upgrade would take to a newer version,
    /// by name: [`update_of`](Self::update_of) on each (see the module
    /// docs). Computed from this build alone, so a caller that wants the
    /// state of the files now builds its own index
    /// ([`PacmanBackend::check_once`](super::backend::PacmanBackend::check_once));
    /// a stale index lists what it held. What the index cannot see is not
    /// listed (an unknown order lists nothing), which is not "nothing to
    /// update": a caller that shows the list as all there is checks
    /// [`updates_complete`](Self::updates_complete) first.
    pub fn available_updates(&self) -> Vec<AvailableUpdate> {
        let mut updates: Vec<AvailableUpdate> = self
            .body
            .packages
            .iter()
            .filter_map(|package| self.update_of(package))
            .collect();
        updates.sort_by(|a, b| a.name.cmp(&b.name));
        updates
    }

    /// What a full upgrade does to `package`, by the module docs' rule: it is
    /// installed, its [`Origin`] is a repository (first of the order, certain,
    /// `Upgrade` in its usage), that repository offers a version `vercmp`
    /// says is newer, and `IgnorePkg` and `IgnoreGroup` do not hold it back.
    /// `None` on any doubt, and with no order. The one test behind
    /// [`available_updates`](Self::available_updates) and each row's
    /// [`InstalledRow::update`].
    fn update_of(&self, package: &IndexedPackage) -> Option<AvailableUpdate> {
        let order = self.body.order.as_ref().ok()?;
        let (Some(offered), Some(installed)) = (&package.offered, &package.installed) else {
            return None;
        };
        let to = offered.version.as_ref()?;
        let origin @ Origin::Repo(_) = self.origin(package) else {
            return None;
        };
        if vercmp(to.as_str(), installed.version.as_str()) != Ordering::Greater {
            return None;
        }
        // libalpm asks the entry it would upgrade to, name and groups;
        // groups that were not taken are not known.
        let groups = offered.facts.as_ref().map(|facts| facts.groups.as_slice());
        if order.ignore().ignores(&package.name, groups) {
            return None;
        }
        Some(AvailableUpdate {
            name: package.name.clone(),
            source: SourceId::Pacman,
            from: installed.version.to_string(),
            to: to.to_string(),
            kind: PackageKind::Unknown,
            origin,
        })
    }

    /// What an install of `name` names: `repo/name` when the first
    /// repository of the order that lists it is certain, else the bare name
    /// with the reason it is bare. `NotFound` when no database offers it
    /// (an installed package no repository lists has nothing to install).
    ///
    /// `files_now` is the fingerprint of the files as they are at this call.
    /// When it is not the one this index was read from, the index is behind
    /// (a change was drained and not yet rebuilt, or the rebuild waits for
    /// `db.lck`), and nothing is qualified from it.
    pub fn install_target(
        &self,
        name: &PackageName,
        files_now: DbFingerprint,
    ) -> Result<(InstallTarget, Option<UnpinnedReason>), BackendError> {
        let offered = self
            .package(name)
            .and_then(|package| package.offered.as_ref())
            .ok_or_else(|| BackendError::NotFound(name.clone()))?;
        let by_name = |reason| (InstallTarget::ByName(name.clone()), Some(reason));
        if self.stale.is_some() || files_now != self.body.fingerprint {
            return Ok(by_name(UnpinnedReason::StaleIndex));
        }
        Ok(match &offered.pin {
            Pin::Certain => (
                InstallTarget::Pinned(FirstRepoPkg::new(RepoPkg::new(
                    offered.repo.clone(),
                    name.clone(),
                ))),
                None,
            ),
            Pin::After(repo) => by_name(UnpinnedReason::UnreadBefore(repo.clone())),
            Pin::AfterPartial(repo) => by_name(UnpinnedReason::PartialBefore(repo.clone())),
            Pin::OrderUnknown(why) => by_name(UnpinnedReason::Order((**why).clone())),
        })
    }
}

/// With no repository order, `package` (read from a later repository) is
/// another offer of a name already held: when it differs from the held one
/// in version or facts, which one pacman installs is not known, so the held
/// offer says neither.
fn disagree_unless_same(
    held: &mut IndexedPackage,
    package: &SyncPackage,
    facts: Option<&CatalogFacts>,
) {
    let Some(offered) = held.offered.as_mut() else {
        return;
    };
    let same = offered.version.as_ref() == Some(&package.record.version)
        && offered.facts.as_ref() == facts;
    if !same {
        offered.version = None;
        offered.facts = None;
    }
}

/// The one line a package is shown with: the offered entry's, else the
/// installed one's.
fn summary_of(package: &IndexedPackage) -> Option<&str> {
    let offered = package
        .offered
        .as_ref()
        .and_then(|offered| offered.facts.as_ref())
        .and_then(|facts| facts.summary.as_ref());
    let installed = || {
        package
            .installed
            .as_ref()
            .and_then(|installed| installed.facts.as_ref())
            .and_then(|facts| facts.catalog.summary.as_ref())
    };
    offered.or_else(installed).map(ShownText::as_str)
}

/// How well `key` matches: lower is better, `None` when it does not. Every
/// term must be in the name or the summary.
fn rank_of(key: &SearchKey, terms: &[String], whole: &str) -> Option<u8> {
    let mut worst = 0u8;
    for term in terms {
        let level = if key.name.contains(term.as_str()) {
            if starts_a_word(&key.name, term) {
                2
            } else {
                3
            }
        } else if key.summary.contains(term.as_str()) {
            if starts_a_word(&key.summary, term) {
                4
            } else {
                5
            }
        } else {
            return None;
        };
        worst = worst.max(level);
    }
    if key.name == whole {
        Some(0)
    } else if key.name.starts_with(whole) {
        Some(1)
    } else {
        Some(worst)
    }
}

/// Whether `term` occurs in `text` at its start or after a character that is
/// not a letter or a digit (`-`, `_`, `.`, a space).
fn starts_a_word(text: &str, term: &str) -> bool {
    text.match_indices(term).any(|(at, _)| {
        text[..at]
            .chars()
            .next_back()
            .is_none_or(|before| !before.is_alphanumeric())
    })
}
