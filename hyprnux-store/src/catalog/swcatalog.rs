//! The distribution's AppStream catalogs on disk: the folder
//! `/usr/share/swcatalog/xml` (from `archlinux-appstream-data`), one
//! collection per repository (`extra.xml.gz`), read into
//! [`appstream::Collection`]s.
//!
//! The folder is opened once, and every file is opened relative to it:
//!
//! - **Plain files only.** A name must be a [`CollectionName`]
//!   (`[a-z0-9_-]+.xml` or `.xml.gz`); the file is opened without following a
//!   link and without blocking, then checked to be a regular file before a
//!   byte is read, so a link, a fifo or a device is refused, never waited on.
//! - **Bounded.** At most [`MAX_ENTRIES`] names are looked at (past that the
//!   folder is [`State::Unreadable`]), at most [`MAX_COLLECTIONS`] files read
//!   (in name order, the rest refused) and each at most
//!   [`MAX_COLLECTION_BYTES`] as stored; [`appstream::parse`] bounds what
//!   one decompresses to.
//! - **One bad file costs only itself.** It is listed in
//!   [`SwCatalog::unread`] with why; the others are read.
//!
//! A missing folder is [`State::Missing`], not an error: the catalog data is
//! an optional package, and the store shows pacman's own fields without it.
//!
//! The user's AppStream cache is read by [`read_folder`], from a folder the
//! caller opened and checked: there every file must also be the user's and
//! not writable by the group or others. One file of such a folder, a Flatpak
//! remote's, is read by [`read_named`], and counted against the catalog's
//! byte budget.

use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::Arc;

use hyprnux_policy::owned_and_not_writable;
use rustix::fs::{Dir, Mode, OFlags};
use rustix::io::Errno;

use super::appstream::{self, Collection, CollectionError, IconTree, Origin};
use super::budget::RetainedBudget;
use super::Lang;
use crate::backend::SystemRoot;

/// The most collection files read (Arch ships 3: core, extra, multilib).
pub const MAX_COLLECTIONS: usize = 32;
/// The most bytes one collection file may hold as stored (Arch's `extra` is
/// 8 MB gzip'd).
pub const MAX_COLLECTION_BYTES: u64 = 64 * 1024 * 1024;
/// The most names of the folder looked at, whatever they are: past it the
/// folder is refused as a whole.
pub const MAX_ENTRIES: usize = 1024;
/// The longest name before `.xml` (a repository name).
pub const MAX_STEM_BYTES: usize = 64;

/// A collection's file name: `[a-z0-9_-]+` (at most [`MAX_STEM_BYTES`]),
/// then `.xml` or `.xml.gz`. One plain path component, never `.` or `..`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CollectionName(String);

impl CollectionName {
    pub fn parse(name: &str) -> Option<Self> {
        let stem = name
            .strip_suffix(".xml.gz")
            .or_else(|| name.strip_suffix(".xml"))?;
        let plain = !stem.is_empty()
            && stem.len() <= MAX_STEM_BYTES
            && stem
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        plain.then(|| Self(name.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CollectionName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a file, or the folder, was not read.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ReadError {
    #[error("the name is not a collection's (`[a-z0-9_-]+.xml(.gz)`)")]
    BadName,
    #[error("more than {MAX_COLLECTIONS} collections: the rest are not read")]
    TooMany,
    #[error("more than {MAX_ENTRIES} names in the folder")]
    TooManyEntries,
    #[error("a symbolic link")]
    Link,
    #[error("a link, or not a folder")]
    NotAFolder,
    #[error("not a regular file")]
    NotRegularFile,
    #[error("not the user's, or writable by others")]
    NotOwned,
    #[error("over {MAX_COLLECTION_BYTES} bytes")]
    TooLarge,
    #[error("it cannot be read: {0}")]
    Io(io::ErrorKind),
    #[error(transparent)]
    Collection(Arc<CollectionError>),
}

impl ReadError {
    /// A fixed word for the reason, for a report that names no file.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::BadName => "bad-name",
            Self::TooMany => "too-many",
            Self::TooManyEntries => "too-many-entries",
            Self::Link => "link",
            Self::NotAFolder => "not-a-folder",
            Self::NotRegularFile => "not-regular-file",
            Self::NotOwned => "not-owned",
            Self::TooLarge => "too-large",
            Self::Io(_) => "io",
            Self::Collection(why) => match why.as_ref() {
                CollectionError::Io(_) => "collection-io",
                CollectionError::Gzip(_) => "gzip",
                CollectionError::Bomb => "gzip-bomb",
                CollectionError::Doctype => "doctype",
                CollectionError::Entity => "entity",
                CollectionError::Encoding => "encoding",
                CollectionError::TokenTooLong => "token-too-long",
                CollectionError::Bound(_) => "bound",
                CollectionError::Malformed(_) => "malformed",
                CollectionError::NotACollection(_) => "not-a-collection",
            },
        }
    }
}

impl From<Errno> for ReadError {
    fn from(errno: Errno) -> Self {
        Self::Io(io::Error::from(errno).kind())
    }
}

/// What the folder was.
#[derive(Debug, Clone)]
pub enum State {
    /// Opened and listed (it may hold no collection that could be read).
    Present,
    /// Not there: the catalog data is not installed.
    Missing,
    /// There, but refused as a whole.
    Unreadable(ReadError),
}

impl State {
    /// A fixed word: `present`, `missing` or `unreadable`.
    pub fn word(&self) -> &'static str {
        match self {
            Self::Present => "present",
            Self::Missing => "missing",
            Self::Unreadable(_) => "unreadable",
        }
    }
}

/// The folder, read.
#[derive(Debug)]
pub struct SwCatalog {
    pub state: State,
    /// The collections read, in name order.
    pub collections: Vec<(CollectionName, Collection)>,
    /// The names that were not read, with why, in name order. A name that
    /// is not UTF-8 is kept lossily: it is never opened.
    pub unread: Vec<(String, ReadError)>,
}

impl SwCatalog {
    fn with_state(state: State) -> Self {
        Self {
            state,
            collections: Vec::new(),
            unread: Vec::new(),
        }
    }

    /// Keeps only the text the store can show in `lang` (see
    /// [`Component::retain_language`](appstream::Component::retain_language)).
    pub fn retain_language(&mut self, lang: &Lang) {
        for (_, collection) in &mut self.collections {
            for component in &mut collection.components {
                component.retain_language(lang);
            }
        }
    }
}

/// The catalogs of `root` (`usr/share/swcatalog/xml`).
pub fn read(root: &SystemRoot) -> SwCatalog {
    read_dir(&root.swcatalog_xml_dir())
}

/// The catalogs in `dir`, read the same way.
pub fn read_dir(dir: &Path) -> SwCatalog {
    read_bounded(dir, MAX_COLLECTION_BYTES)
}

/// What the folder `dir` is, without reading a collection: opened and
/// listed, as [`read_dir`] does first.
pub fn folder_state(dir: &Path) -> State {
    match open_listed(dir) {
        Ok(_) => State::Present,
        Err(state) => state,
    }
}

/// The folder, opened without following a link, and its names.
fn open_listed(dir: &Path) -> Result<(OwnedFd, Vec<Vec<u8>>), State> {
    let folder = rustix::fs::open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|errno| match errno {
        Errno::NOENT => State::Missing,
        Errno::LOOP | Errno::NOTDIR => State::Unreadable(ReadError::NotAFolder),
        other => State::Unreadable(other.into()),
    })?;
    let names = list(&folder).map_err(State::Unreadable)?;
    Ok((folder, names))
}

/// The catalogs in `folder`, a tree of the user's cache that the caller
/// opened and checked: read the same way, each file also checked to be
/// `owner`'s and not writable by others, their cached icons in `tree`.
#[cfg_attr(not(feature = "net"), allow(dead_code))]
pub fn read_folder(folder: OwnedFd, tree: IconTree, owner: u32) -> SwCatalog {
    let how = How {
        max_bytes: MAX_COLLECTION_BYTES,
        tree,
        owner: Some(owner),
    };
    match list(&folder) {
        Ok(names) => read_listed(&folder, names, &how),
        Err(why) => SwCatalog::with_state(State::Unreadable(why)),
    }
}

/// The one catalog `name` in `folder`, a folder of the person's that the
/// caller opened and checked (a Flatpak remote's `active/`): read the same
/// way, bounded the same (the name a [`CollectionName`], the file opened
/// without following a link, a regular file of at most
/// [`MAX_COLLECTION_BYTES`] as stored), the file `owner`'s and not writable
/// by others. What it keeps is counted against `budget`
/// ([`appstream::parse_budgeted`]), and `origin` names the folders its local
/// icons may be in and the tree its cached icons are looked up in: the
/// caller's, never the file's.
pub fn read_named(
    folder: &OwnedFd,
    name: &str,
    origin: &Origin,
    owner: u32,
    budget: &mut RetainedBudget,
) -> Result<Collection, ReadError> {
    let name = CollectionName::parse(name).ok_or(ReadError::BadName)?;
    let bytes = read_bytes(folder, name.as_str(), MAX_COLLECTION_BYTES, Some(owner))?;
    appstream::parse_budgeted(&bytes[..], origin, budget)
        .map_err(|why| ReadError::Collection(Arc::new(why)))
}

/// How the files of a folder are read.
struct How {
    max_bytes: u64,
    tree: IconTree,
    /// The owner every file must have, when it is checked.
    owner: Option<u32>,
}

fn read_bounded(dir: &Path, max_bytes: u64) -> SwCatalog {
    let (folder, names) = match open_listed(dir) {
        Ok(opened) => opened,
        Err(state) => return SwCatalog::with_state(state),
    };
    let how = How {
        max_bytes,
        tree: IconTree::System,
        owner: None,
    };
    read_listed(&folder, names, &how)
}

fn read_listed(folder: &OwnedFd, names: Vec<Vec<u8>>, how: &How) -> SwCatalog {
    let mut catalog = SwCatalog::with_state(State::Present);
    let mut read = 0usize;
    for name in names {
        let Some(collection_name) = std::str::from_utf8(&name)
            .ok()
            .and_then(CollectionName::parse)
        else {
            let shown = String::from_utf8_lossy(&name).into_owned();
            catalog.unread.push((shown, ReadError::BadName));
            continue;
        };
        if read == MAX_COLLECTIONS {
            catalog.unread.push((collection_name.0, ReadError::TooMany));
            continue;
        }
        read += 1;
        match read_one(folder, &collection_name, how) {
            Ok(collection) => catalog.collections.push((collection_name, collection)),
            Err(why) => catalog.unread.push((collection_name.0, why)),
        }
    }
    catalog
}

/// The folder's names but `.` and `..`, sorted, at most [`MAX_ENTRIES`].
fn list(folder: &impl std::os::fd::AsFd) -> Result<Vec<Vec<u8>>, ReadError> {
    let listing = Dir::read_from(folder)?;
    let mut names = Vec::new();
    for entry in listing {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        if names.len() == MAX_ENTRIES {
            return Err(ReadError::TooManyEntries);
        }
        names.push(name.to_vec());
    }
    names.sort();
    Ok(names)
}

/// One collection file, opened relative to the folder.
fn read_one(folder: &OwnedFd, name: &CollectionName, how: &How) -> Result<Collection, ReadError> {
    let bytes = read_bytes(folder, name.as_str(), how.max_bytes, how.owner)?;
    // No local icon folder is trusted yet: stock, cached and remote icons
    // only (cached ones resolve under the collection's origin, in its tree,
    // `src/icons/`). `<provides><id>` is read as Flathub's is, under the
    // same bounds: the ids an app was known by, which the Flathub link
    // compares.
    appstream::parse(
        &bytes[..],
        &Origin::default().in_tree(how.tree).with_provides(),
    )
    .map_err(|why| ReadError::Collection(Arc::new(why)))
}

/// The file `name` of `folder`, opened relative to it without following a
/// link or blocking, checked (the `owner`'s and not writable by others,
/// when one is given; a regular file; at most `max_bytes`) and read whole.
fn read_bytes(
    folder: &OwnedFd,
    name: &str,
    max_bytes: u64,
    owner: Option<u32>,
) -> Result<Vec<u8>, ReadError> {
    let fd = rustix::fs::openat(
        folder,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|errno| match errno {
        Errno::LOOP => ReadError::Link,
        other => other.into(),
    })?;
    if let Some(owner) = owner {
        let stat = rustix::fs::fstat(&fd)?;
        owned_and_not_writable(&stat, owner).map_err(|_| ReadError::NotOwned)?;
    }
    let file = File::from(fd);
    let meta = file.metadata().map_err(|e| ReadError::Io(e.kind()))?;
    if !meta.is_file() {
        return Err(ReadError::NotRegularFile);
    }
    if meta.len() > max_bytes {
        return Err(ReadError::TooLarge);
    }
    // Read whole, bounded again: the file may grow after the check.
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| ReadError::Io(e.kind()))?;
    if bytes.len() as u64 > max_bytes {
        return Err(ReadError::TooLarge);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests;
