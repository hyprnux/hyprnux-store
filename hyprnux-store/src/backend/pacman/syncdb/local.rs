//! The local database: one folder per installed package, each with a
//! `desc` (and `files`, `mtree`, which are never opened). Read from an
//! opened folder; the app's entry points, which open it under a
//! [`SystemRoot`](crate::backend::SystemRoot), are in `local_root.rs`.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use rustix::fs::{Dir, Mode, OFlags};
use rustix::io::Errno;

use super::desc;
use super::{
    Bound, DbReadError, DbReadKind, LocalFacts, PackageDetails, PackageRecord, Skipped,
    MAX_DESC_BYTES, MAX_ENTRIES, MAX_LIST_ITEMS, MAX_LOCAL_BYTES, MAX_PACKAGES,
};
use crate::backend::pacman::vercmp::Depend;
use crate::ident::PackageName;

/// The installed packages, by name, with the two reverse lookups the early
/// check needs: who provides a name and who conflicts with it.
#[derive(Debug)]
pub struct LocalIndex {
    packages: Vec<PackageRecord>,
    by_name: HashMap<PackageName, usize>,
    /// Provided name to the installed packages that provide it (a package's
    /// own name is not listed here; [`LocalIndex::get`] has it).
    providers: HashMap<PackageName, Vec<usize>>,
    /// Name to the installed packages with an unconstrained `%CONFLICTS%`
    /// entry for it.
    conflicted: HashMap<PackageName, Vec<usize>>,
    /// Only from [`LocalIndex::read_with_details`]: by name, the details of
    /// each installed package whose `desc` both readings accept.
    details: HashMap<PackageName, PackageDetails>,
    /// Only from [`LocalIndex::read_for_catalog`]: by name, the facts of each
    /// installed package.
    facts: HashMap<PackageName, LocalFacts>,
    skipped: Skipped,
}

impl LocalIndex {
    /// [`read_with_details`](Self::read_with_details) on a local database
    /// folder the caller opened (the root helper, by descriptor from `/`):
    /// the same reading, `dir` named in errors.
    pub fn read_with_details_in(dir_fd: OwnedFd, dir: &Path) -> Result<Self, DbReadError> {
        Self::read_dir(dir_fd, dir.to_path_buf(), MAX_LIST_ITEMS, true, false)
    }

    /// The one reader behind the others, on the opened folder: every step
    /// is relative to it and refuses a link (each package folder and each
    /// `desc`). `pub(super)` so a test can lower the bound.
    pub(super) fn read_dir(
        dir_fd: OwnedFd,
        dir: PathBuf,
        max_items: usize,
        with_details: bool,
        with_facts: bool,
    ) -> Result<Self, DbReadError> {
        let at = |kind| DbReadError::new(dir.clone(), kind);
        let listing = Dir::read_from(&dir_fd).map_err(|e| at(DbReadKind::Io(e.into())))?;

        let mut records = Vec::new();
        let mut details = HashMap::new();
        let mut facts = HashMap::new();
        let mut skipped = Skipped::default();
        let mut seen = 0u64;
        let mut total_bytes = 0u64;
        let mut items = 0usize;
        for entry in listing {
            let entry = entry.map_err(|e| at(DbReadKind::Io(e.into())))?;
            let name = entry.file_name().to_bytes();
            if name == b"." || name == b".." {
                continue;
            }
            seen += 1;
            if seen > MAX_ENTRIES {
                return Err(at(DbReadKind::Bound(Bound::Entries)));
            }
            let Ok(name) = std::str::from_utf8(name) else {
                skipped.entries += 1;
                continue;
            };
            let here = |kind| DbReadError::new(dir.join(name), kind);
            let package = match rustix::fs::openat(
                &dir_fd,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(fd) => fd,
                // `ALPM_DB_VERSION`, or a link: not a package folder.
                Err(Errno::NOTDIR | Errno::LOOP) => continue,
                Err(errno) => return Err(here(DbReadKind::Io(errno.into()))),
            };
            let Some(text) = read_desc(&package).map_err(here)? else {
                skipped.entries += 1;
                continue;
            };
            total_bytes += text.len() as u64;
            if total_bytes > MAX_LOCAL_BYTES {
                return Err(at(DbReadKind::Bound(Bound::DecompressedBytes)));
            }
            let parsed = desc::parse(&text).map_err(|bound| here(DbReadKind::Bound(bound)))?;
            let parsed =
                parsed.filter(|parsed| desc::is_folder_of(name.as_bytes(), &parsed.record));
            desc::count(&parsed, &mut skipped);
            if let Some(parsed) = parsed {
                if records.len() >= MAX_PACKAGES {
                    return Err(at(DbReadKind::Bound(Bound::Packages)));
                }
                items += parsed.list_items();
                if items > max_items {
                    return Err(at(DbReadKind::Bound(Bound::ListItems)));
                }
                if with_details {
                    let record = &parsed.record;
                    let more = desc::parse_details(&text)
                        .map_err(|bound| here(DbReadKind::Bound(bound)))?
                        .filter(|more| more.name == record.name && more.version == record.version);
                    if let Some(more) = more {
                        items += more.list_items();
                        if items > max_items {
                            return Err(at(DbReadKind::Bound(Bound::ListItems)));
                        }
                        details.insert(more.name.clone(), more);
                    }
                }
                if with_facts {
                    match desc::parse_catalog(&text) {
                        Some(read) => {
                            // The licenses it keeps count like any list.
                            items += read.facts.licenses.len();
                            if items > max_items {
                                return Err(at(DbReadKind::Bound(Bound::ListItems)));
                            }
                            // An odd `%REASON%` is counted, not hidden.
                            skipped.items += usize::from(read.odd_reason);
                            facts.insert(parsed.record.name.clone(), read.into_local());
                        }
                        None => skipped.items += 1,
                    }
                }
                records.push(parsed.record);
            }
        }
        let mut index = Self::from_records(records, skipped).map_err(at)?;
        index.details = details;
        index.facts = facts;
        Ok(index)
    }

    /// An index over records already read. Two installed packages with one
    /// name are a damaged database ([`DbReadKind::Duplicate`]).
    pub(crate) fn from_records(
        packages: Vec<PackageRecord>,
        skipped: Skipped,
    ) -> Result<Self, DbReadKind> {
        let mut by_name = HashMap::with_capacity(packages.len());
        let mut providers: HashMap<PackageName, Vec<usize>> = HashMap::new();
        let mut conflicted: HashMap<PackageName, Vec<usize>> = HashMap::new();
        for (index, package) in packages.iter().enumerate() {
            if by_name.insert(package.name.clone(), index).is_some() {
                return Err(DbReadKind::Duplicate(package.name.clone()));
            }
            for provided in &package.provides {
                providers.entry(provided.clone()).or_default().push(index);
            }
            for conflict in package.conflicts.iter().filter(|c| !c.constrained) {
                conflicted
                    .entry(conflict.name.clone())
                    .or_default()
                    .push(index);
            }
        }
        Ok(Self {
            packages,
            by_name,
            providers,
            conflicted,
            details: HashMap::new(),
            facts: HashMap::new(),
            skipped,
        })
    }

    /// The installed packages, in the order the folder listed them.
    pub fn iter(&self) -> impl Iterator<Item = &PackageRecord> {
        self.packages.iter()
    }

    /// The facts of an installed package, when the index was read
    /// [`for the catalog`](Self::read_for_catalog) and its `desc` gave them.
    pub fn facts(&self, name: &PackageName) -> Option<&LocalFacts> {
        self.facts.get(name)
    }

    pub fn get(&self, name: &PackageName) -> Option<&PackageRecord> {
        self.by_name.get(name).map(|index| &self.packages[*index])
    }

    /// The details of an installed package, when the index was read
    /// [`with them`](Self::read_with_details) and its `desc` gave them.
    pub fn details(&self, name: &PackageName) -> Option<&PackageDetails> {
        self.details.get(name)
    }

    /// Whether an installed package meets `dependency`, as libalpm's
    /// `_alpm_depcmp` decides it: by its name and version, or by a
    /// provision. A versioned dependency met through a provision needs the
    /// provider's [`details`](Self::details) (the records drop provision
    /// versions), so without them only the package of that name and its own
    /// version count: never a guess in its favour. With details, a package
    /// that provides the name with `<` or `>` is a candidate too, as libalpm
    /// has it (an unversioned dependency takes any provision).
    pub fn satisfies(&self, dependency: &Depend) -> bool {
        let mut candidates = self
            .get(&dependency.name)
            .into_iter()
            .chain(self.indexed(self.providers.get(&dependency.name)))
            .chain(self.detail_providers(&dependency.name));
        candidates.any(|record| {
            match (&dependency.constraint, self.details(&record.name)) {
                (_, Some(more)) => {
                    dependency.is_met_by(&more.name, more.version.as_str(), &more.provides)
                }
                // Unversioned: the name or a provision is enough.
                (None, None) => true,
                (Some(_), None) => {
                    record.name == dependency.name
                        && dependency.accepts_version(record.version.as_str())
                }
            }
        })
    }

    /// The installed packages whose own `%CONFLICTS%` names `name`, with or
    /// without a version constraint. Sorted by name.
    pub fn conflicting_with_any(&self, name: &PackageName) -> Vec<&PackageRecord> {
        sorted_unique(
            self.packages
                .iter()
                .filter(|record| record.conflicts.iter().any(|c| c.name == *name))
                .collect(),
        )
    }

    pub fn len(&self) -> usize {
        self.packages.len()
    }

    /// What was left out, for a log line.
    pub fn skipped(&self) -> Skipped {
        self.skipped
    }

    /// The installed packages a dependency string with this name and no
    /// constraint is met by: the one named `name`, and every one that
    /// provides it (with [`details`](Self::details), whatever the
    /// provision's operator; a plain [`read`](Self::read) has none, so the
    /// early check's answer is unchanged). Sorted by name, each once.
    pub fn satisfying(&self, name: &PackageName) -> Vec<&PackageRecord> {
        let mut found: Vec<&PackageRecord> = self.get(name).into_iter().collect();
        found.extend(self.indexed(self.providers.get(name)));
        found.extend(self.detail_providers(name));
        sorted_unique(found)
    }

    /// The installed packages whose [`details`](Self::details) provide
    /// `name`, with any operator: the records drop a provision written with
    /// `<` or `>`, libalpm does not. Empty without details.
    fn detail_providers(&self, name: &PackageName) -> Vec<&PackageRecord> {
        self.details
            .values()
            .filter(|more| more.provides.iter().any(|p| p.name == *name))
            .filter_map(|more| self.get(&more.name))
            .collect()
    }

    /// The installed packages whose own `%CONFLICTS%` (unconstrained) names
    /// `name`. Sorted by name.
    pub fn conflicting_with(&self, name: &PackageName) -> Vec<&PackageRecord> {
        sorted_unique(self.indexed(self.conflicted.get(name)).collect())
    }

    fn indexed<'a>(
        &'a self,
        indices: Option<&'a Vec<usize>>,
    ) -> impl Iterator<Item = &'a PackageRecord> {
        indices
            .into_iter()
            .flatten()
            .map(|index| &self.packages[*index])
    }
}

fn sorted_unique(mut found: Vec<&PackageRecord>) -> Vec<&PackageRecord> {
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found.dedup_by(|a, b| a.name == b.name);
    found
}

/// The bytes of `desc` in an opened package folder: `Ok(None)` when it is
/// missing, a link or not a regular file.
fn read_desc(package: &impl std::os::fd::AsFd) -> Result<Option<Vec<u8>>, DbReadKind> {
    let fd = match rustix::fs::openat(
        package,
        "desc",
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT | Errno::LOOP) => return Ok(None),
        Err(errno) => return Err(DbReadKind::Io(errno.into())),
    };
    let file = File::from(fd);
    let meta = file.metadata().map_err(DbReadKind::Io)?;
    if !meta.is_file() {
        return Ok(None);
    }
    if meta.len() > MAX_DESC_BYTES {
        return Err(DbReadKind::Bound(Bound::DescBytes));
    }
    let mut text = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_DESC_BYTES + 1)
        .read_to_end(&mut text)
        .map_err(DbReadKind::Io)?;
    if text.len() as u64 > MAX_DESC_BYTES {
        return Err(DbReadKind::Bound(Bound::DescBytes));
    }
    Ok(Some(text))
}
