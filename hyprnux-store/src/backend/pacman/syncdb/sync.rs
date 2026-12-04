//! The index over the sync databases of the user's copy, each read by
//! [`read`](super::read).

use std::collections::HashMap;
use std::path::Path;

use super::read::read_database;
use super::{
    Bound, CatalogFacts, DbReadError, DbReadKind, PackageRecord, Skipped, MAX_LIST_ITEMS,
    MAX_PACKAGES, MAX_REPOS,
};
use crate::backend::pacman::dbcopy::RuntimeDbCopy;
use crate::ident::{RepoName, RepoPkg};

/// A package of one sync database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncPackage {
    pub repo: RepoName,
    pub record: PackageRecord,
}

/// Every package of the sync databases of a [`RuntimeDbCopy`], by
/// repository and name. All or nothing: one database that cannot be read
/// fails the whole read, because a package of the plan that lives there could
/// replace an installed one and the check could not know.
#[derive(Debug)]
pub struct SyncIndex {
    packages: Vec<SyncPackage>,
    by_pkg: HashMap<RepoPkg, usize>,
    /// Parallel to `packages` when read with facts ([`SyncIndex::read_repo`]),
    /// else empty.
    facts: Vec<Option<CatalogFacts>>,
    skipped: Skipped,
}

impl SyncIndex {
    /// Reads the databases of the user's copy (the one plans run against),
    /// never the system's folder.
    pub fn read(copy: &RuntimeDbCopy) -> Result<Self, DbReadError> {
        Self::read_dir(copy.sync_dir(), copy.repos())
    }

    pub(super) fn read_dir(dir: &Path, repos: &[RepoName]) -> Result<Self, DbReadError> {
        Self::read_dir_bounded(dir, repos, MAX_PACKAGES, MAX_LIST_ITEMS)
    }

    /// [`read_dir`](Self::read_dir) with the package and list item bounds
    /// lowered, so a test can reach them. The item bound is shared by all the
    /// databases: each one reads with what the previous ones left.
    pub(super) fn read_dir_bounded(
        dir: &Path,
        repos: &[RepoName],
        max_packages: usize,
        max_items: usize,
    ) -> Result<Self, DbReadError> {
        Self::read_dir_bounded_with(dir, repos, max_packages, max_items, false)
    }

    /// [`read_dir_bounded`](Self::read_dir_bounded), also taking each
    /// package's [`CatalogFacts`] when `with_facts`.
    pub(super) fn read_dir_bounded_with(
        dir: &Path,
        repos: &[RepoName],
        max_packages: usize,
        max_items: usize,
        with_facts: bool,
    ) -> Result<Self, DbReadError> {
        if repos.len() > MAX_REPOS {
            return Err(DbReadError::new(dir, DbReadKind::Bound(Bound::Repos)));
        }
        let mut packages = Vec::new();
        let mut facts = Vec::new();
        let mut skipped = Skipped::default();
        let mut items_left = max_items;
        for repo in repos {
            let path = dir.join(format!("{repo}.db"));
            let database = read_database(&path, items_left, with_facts)
                .map_err(|kind| DbReadError::new(path.clone(), kind))?;
            items_left -= database.items;
            skipped.add(database.skipped);
            if packages.len() + database.records.len() > max_packages {
                return Err(DbReadError::new(path, DbReadKind::Bound(Bound::Packages)));
            }
            facts.extend(database.facts);
            packages.extend(database.records.into_iter().map(|record| SyncPackage {
                repo: repo.clone(),
                record,
            }));
        }
        let mut index = Self::from_packages(packages, skipped);
        index.facts = facts;
        Ok(index)
    }

    /// One database of the copy with its [`CatalogFacts`]: what the store's
    /// lists are built from, one repository at a time so that one that cannot
    /// be read leaves the others usable.
    pub fn read_repo(copy: &RuntimeDbCopy, repo: &RepoName) -> Result<Self, DbReadError> {
        Self::read_repo_bounded(copy, repo, MAX_PACKAGES, MAX_LIST_ITEMS)
    }

    /// [`read_repo`](Self::read_repo) with the package and list item bounds
    /// of the budget that is left (the caller shares them over all the
    /// databases).
    pub fn read_repo_bounded(
        copy: &RuntimeDbCopy,
        repo: &RepoName,
        max_packages: usize,
        max_items: usize,
    ) -> Result<Self, DbReadError> {
        Self::read_dir_bounded_with(
            copy.sync_dir(),
            std::slice::from_ref(repo),
            max_packages,
            max_items,
            true,
        )
    }

    /// An index over packages already read. A name listed twice in one
    /// repository keeps its first entry (the readers refuse that case
    /// before they get here).
    pub(crate) fn from_packages(packages: Vec<SyncPackage>, skipped: Skipped) -> Self {
        let mut by_pkg = HashMap::with_capacity(packages.len());
        for (index, package) in packages.iter().enumerate() {
            let key = RepoPkg::new(package.repo.clone(), package.record.name.clone());
            by_pkg.entry(key).or_insert(index);
        }
        Self {
            packages,
            by_pkg,
            facts: Vec::new(),
            skipped,
        }
    }

    /// The packages, in the order the databases listed them.
    pub fn packages(&self) -> &[SyncPackage] {
        &self.packages
    }

    /// Each package with its facts (`None` when none were read or a fact
    /// could not be taken), in [`packages`](Self::packages) order.
    pub fn with_facts(&self) -> impl Iterator<Item = (&SyncPackage, Option<&CatalogFacts>)> {
        self.packages
            .iter()
            .enumerate()
            .map(|(index, package)| (package, self.facts.get(index).and_then(Option::as_ref)))
    }

    /// The facts of `package`, if they were read.
    pub fn facts(&self, package: &RepoPkg) -> Option<&CatalogFacts> {
        let index = *self.by_pkg.get(package)?;
        self.facts.get(index)?.as_ref()
    }

    /// The list items the records and the groups and licenses of their
    /// facts hold, against [`MAX_LIST_ITEMS`].
    pub fn list_items(&self) -> usize {
        let records: usize = self
            .packages
            .iter()
            .map(|package| {
                let record = &package.record;
                record.provides.len() + record.conflicts.len() + record.replaces.len()
            })
            .sum();
        let facts: usize = self
            .facts
            .iter()
            .flatten()
            .map(|f| f.groups.len() + f.licenses.len())
            .sum();
        records + facts
    }

    /// The package `repo/name`, if a database lists it.
    pub fn get(&self, package: &RepoPkg) -> Option<&SyncPackage> {
        self.by_pkg.get(package).map(|index| &self.packages[*index])
    }

    pub fn len(&self) -> usize {
        self.packages.len()
    }

    /// What was left out, for a log line.
    pub fn skipped(&self) -> Skipped {
        self.skipped
    }
}
