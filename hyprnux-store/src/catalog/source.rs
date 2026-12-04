//! Which AppStream data the catalog reads: the system's folder
//! (`/usr/share/swcatalog`, from `archlinux-appstream-data`), or, in a
//! `net` build, the tree the update check left in the user's cache
//! (`backend/pacman/appstream_fetch`) when its version is newer than the
//! installed package's (pacman's `vercmp`) or that package is not
//! installed. One tree gives everything, its catalogs and their icons,
//! never a mix: each collection's cached icons carry the tree they were
//! read from ([`IconTree`](super::appstream::IconTree)), and the icon resolver looks them up there only.
//!
//! The cache's tree is read from one descriptor of its `current/` folder,
//! checked as the cache module says, each catalog file also the user's
//! ([`swcatalog::read_folder`]). Anything refused on the way, or a tree with
//! no catalog that reads, gives the system's folder: the cache never shows
//! less than the system does. A QA folder (`--qa-appstream-dir`) is read
//! alone, never the cache.
//!
//! A tree swapped in while the store runs (the update check's, in this
//! process or the timer's) is seen at once: [`watch`](super::watch) follows
//! the name `current` by inotify and wakes the catalog builder, which reads
//! it here like any other.

#[cfg(feature = "net")]
use std::cmp::Ordering;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(feature = "net")]
use std::sync::{Mutex, PoisonError};

#[cfg(feature = "net")]
use super::appstream::IconTree;
use super::swcatalog::{self, SwCatalog};
#[cfg(feature = "net")]
use crate::backend::pacman::appstream_fetch::{self, CurrentTree, Manifest};
use crate::backend::pacman::index::PackageRow;
#[cfg(feature = "net")]
use crate::backend::pacman::vercmp::vercmp;
use crate::backend::SystemRoot;
#[cfg(feature = "net")]
use crate::cache_dir::CacheDir;

/// The package that installs the system's folder.
pub const PACKAGE: &str = "archlinux-appstream-data";

/// The version of [`PACKAGE`] installed, among pacman's `rows`.
pub fn installed_version(rows: &[PackageRow]) -> Option<&str> {
    let row = rows.iter().find(|row| row.name.as_str() == PACKAGE)?;
    Some(row.installed.as_ref()?.version.as_str())
}

/// Where a read came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// `--qa-appstream-dir`'s folder.
    Qa,
    System,
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    Cache,
}

impl Place {
    /// A fixed word: `qa`, `system` or `cache`.
    pub fn word(self) -> &'static str {
        match self {
            Self::Qa => "qa",
            Self::System => "system",
            Self::Cache => "cache",
        }
    }
}

/// What a read stands on: the same basis reads the same data again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Basis {
    /// The folder, and the installed package's version (none for a QA
    /// folder, which is read once).
    Folder(Option<String>),
    /// The cache's tree, by its manifest.
    #[cfg(feature = "net")]
    Cache(Manifest),
}

/// The tree chosen, held open until it is read.
#[derive(Debug)]
pub struct Pick {
    basis: Basis,
    #[cfg(feature = "net")]
    tree: Option<CurrentTree>,
}

impl Pick {
    pub fn basis(&self) -> &Basis {
        &self.basis
    }
}

/// A read: the catalogs and where they came from.
#[derive(Debug)]
pub struct Read {
    pub catalog: SwCatalog,
    pub place: Place,
}

/// The icons of the cache's tree last read.
#[cfg(feature = "net")]
#[derive(Debug, Default)]
struct CacheIcons {
    /// How many cache reads there were: the last one's number.
    reads: u64,
    /// The last read's `icons/` and its owner, when it has one.
    folder: Option<(Arc<OwnedFd>, u32)>,
}

/// The AppStream data the catalog and its icons read.
#[derive(Debug)]
pub struct AppStreamSource {
    folder: PathBuf,
    place: Place,
    #[cfg(feature = "net")]
    cache: Option<CacheDir>,
    #[cfg(feature = "net")]
    icons: Mutex<CacheIcons>,
}

impl AppStreamSource {
    /// What the app and `--check-catalog` read: the QA folder `qa` alone
    /// when one is given, else `root`'s folder and, in a `net` build, the
    /// real cache ([`CacheDir::real`]).
    pub fn real(root: &SystemRoot, qa: Option<PathBuf>) -> Self {
        let Some(qa) = qa else {
            let source = Self::system(root);
            #[cfg(feature = "net")]
            let source = source.with_cache(CacheDir::real());
            return source;
        };
        Self::qa(qa)
    }

    /// `root`'s folder (`usr/share/swcatalog/xml`).
    pub fn system(root: &SystemRoot) -> Self {
        Self::folder(root.swcatalog_xml_dir(), Place::System)
    }

    /// A QA folder, read alone.
    pub fn qa(folder: PathBuf) -> Self {
        Self::folder(folder, Place::Qa)
    }

    fn folder(folder: PathBuf, place: Place) -> Self {
        Self {
            folder,
            place,
            #[cfg(feature = "net")]
            cache: None,
            #[cfg(feature = "net")]
            icons: Mutex::new(CacheIcons::default()),
        }
    }

    /// The same, with the tree of `cache` when it is newer. A QA folder
    /// keeps no cache.
    #[cfg(feature = "net")]
    pub fn with_cache(self, cache: CacheDir) -> Self {
        let cache = (self.place != Place::Qa).then_some(cache);
        Self { cache, ..self }
    }

    pub fn is_qa(&self) -> bool {
        self.place == Place::Qa
    }

    /// Where the cache's tree in use is, for a watch to follow its swap
    /// ([`watch`](super::watch)); nothing is opened. `None` for a QA folder,
    /// with no cache, and in a build with no network.
    pub fn tree_path(&self) -> Option<PathBuf> {
        #[cfg(feature = "net")]
        return self.cache.as_ref().and_then(appstream_fetch::current_path);
        #[cfg(not(feature = "net"))]
        None
    }

    /// The tree to read when the system package installed is `installed`.
    pub fn pick(&self, installed: Option<&str>) -> Pick {
        if self.is_qa() {
            return self.folder_pick(None);
        }
        #[cfg(feature = "net")]
        if let Some(tree) = self.cache.as_ref().and_then(appstream_fetch::current_tree) {
            let newer = installed.is_none_or(|installed| {
                vercmp(&tree.manifest().version, installed) == Ordering::Greater
            });
            if newer {
                return Pick {
                    basis: Basis::Cache(tree.manifest().clone()),
                    tree: Some(tree),
                };
            }
        }
        self.folder_pick(installed)
    }

    fn folder_pick(&self, installed: Option<&str>) -> Pick {
        Pick {
            basis: Basis::Folder(installed.map(str::to_owned)),
            #[cfg(feature = "net")]
            tree: None,
        }
    }

    /// Reads what `pick` chose; the cache's tree falls back to the folder.
    pub fn read(&self, pick: Pick) -> Read {
        #[cfg(feature = "net")]
        if let Some(read) = pick.tree.and_then(|tree| self.read_cache(&tree)) {
            return read;
        }
        #[cfg(not(feature = "net"))]
        let _ = pick;
        Read {
            catalog: swcatalog::read_dir(&self.folder),
            place: self.place,
        }
    }

    /// The tree's catalogs, numbered as a new [`IconTree::Cache`], and its
    /// icons kept for the resolver; `None` when no catalog of it reads.
    #[cfg(feature = "net")]
    fn read_cache(&self, tree: &CurrentTree) -> Option<Read> {
        let xml = tree.xml()?;
        let read = {
            let mut icons = self.icons();
            icons.reads += 1;
            icons.folder = None;
            icons.reads
        };
        let catalog = swcatalog::read_folder(xml, IconTree::Cache(read), tree.uid());
        if catalog.collections.is_empty() {
            return None;
        }
        let folder = tree.icons().map(|fd| (Arc::new(fd), tree.uid()));
        let mut icons = self.icons();
        // A later read numbered after this one keeps its own icons.
        if icons.reads == read {
            icons.folder = folder;
        }
        Some(Read {
            catalog,
            place: Place::Cache,
        })
    }

    /// The `icons/` folder of the cache read `read` and the user it
    /// belongs to, while it is the last read; `None` otherwise, and in a
    /// build with no network.
    pub fn cache_icons(&self, read: u64) -> Option<(Arc<OwnedFd>, u32)> {
        #[cfg(feature = "net")]
        {
            let icons = self.icons();
            if icons.reads == read {
                return icons.folder.clone();
            }
        }
        #[cfg(not(feature = "net"))]
        let _ = read;
        None
    }

    #[cfg(feature = "net")]
    fn icons(&self) -> std::sync::MutexGuard<'_, CacheIcons> {
        self.icons.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests;
