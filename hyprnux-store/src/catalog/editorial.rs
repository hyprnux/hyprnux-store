//! The editorial data: what the Hyprnux team says of a few apps (a pick, a
//! starter, a new app, a featured app, a popular one) and the themed
//! collections it groups some of them in, read from the one file of the
//! signed package `hyprnux-store-editorial` and matched against the catalog.
//! A pick marks the app's card
//! ([`Endorsement::Pick`](super::snapshot::Endorsement)) and lifts it one
//! step in search; the featured, picked, popular and new apps and the
//! collections are lists of the snapshot ([`Marks`]) that Discover draws;
//! the starters are a list no screen shows yet. Taglines and collection
//! titles are plain text, checked, drawn as text and never indexed.
//!
//! **Collections name apps, never sources**: a collection lists app ids,
//! each of which must be the id of an entry of the same file; a collection
//! shows an app only through that entry's match, so its sources are checked
//! exactly as the entry's are. Nothing in the file is a path, a URL, a
//! command or markup: it is ids, fixed words, `YYYY-MM-DD` days and plain
//! text.
//!
//! **One file, root's.** Only `/usr/share/hyprnux-store/editorial/editorial.json`
//! ([`SystemRoot::editorial_file`]) is opened: its folder is never listed,
//! and no variable, cache or user folder is read (not
//! `~/.local/share/hyprnux-store/`). Every folder from `/` down is opened by
//! `openat` with `O_NOFOLLOW` and held to root's ownership with no group or
//! other write bit ([`HelperRoot::open_dir`]); the file is opened from the
//! last one with `O_NOFOLLOW | O_NONBLOCK` and must be a regular file of
//! root's, closed to others, at most [`FILE_MAX`] bytes by its `fstat` and
//! by the read. pacman checked the package's signature at install, and
//! root's ownership keeps it; nothing is cached, copied or downloaded. A
//! debug build's sandbox root, or `--qa-editorial-dir <dir>` (that folder's
//! `editorial.json` alone, never the system's), runs the same walk with the
//! effective user as the owner; a release build has neither. A debug build
//! run from its source checkout (not installed, not as root) reads the
//! checkout's `hyprnux-store-editorial/editorial.json` the same way
//! when no QA folder is given ([`EditorialSource::choose`]), so Discover shows
//! the team's picks without the package installed; a dev folder that is
//! refused is refused, never swapped for the system's file.
//!
//! **All or nothing** ([`read`]): any fault refuses the whole file, which is
//! never partly applied. A missing file is normal ([`State::Missing`]); a
//! refused one ([`State::Refused`]) is said in one log line per change of
//! the file. Either way there is no editorial data at all, never the last
//! good read.
//!
//! **Matching** ([`apply`]): an entry's id resolves as [`Snapshot::item`]
//! does (an alias included), then its `(repo, package)` sources are checked
//! against the resolved app's own Offerings, whose repository must be the
//! one pacman certainly installs the name from (`OfferedRow::pinned`). A
//! name alone never matches, and an entry that marks nothing is never tried
//! on another item.
//!
//! **Followed by inotify**: the builder watches the file's name in its
//! folder ([`NameWatch`](super::watch::NameWatch)). pacman extracts
//! the new file to `alpmtmp.*` beside it and renames it over the old one,
//! so a read sees a whole file, the old or the new; the temporary name
//! wakes nothing.
//!
//! [`Snapshot::item`]: super::snapshot::Snapshot::item

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::Localized;
use crate::backend::stamp::FileStamp;
use crate::backend::SystemRoot;
use crate::helper::root::HelperRoot;
use crate::i18n::language::{checkout_sibling, Scope};
use crate::ident::{AppId, PackageName, RepoName};

pub use apply::{apply, unmatched_lines, CollectionMarks, Marks, Matched, Miss, Unmatched};
pub use gap::ShowcaseGap;

/// The folder of the file, as it is on the system.
pub const EDITORIAL_DIR: &str = "/usr/share/hyprnux-store/editorial";
/// The source checkout's folder of the file, under this crate's `..`
/// (the repository's root): the package whose `editorial.json` is installed.
const DEV_TREE: &str = "hyprnux-store-editorial";
/// The one name opened in it.
pub const FILE_NAME: &str = "editorial.json";
/// The largest file read.
pub const FILE_MAX: u64 = 256 * 1024;
/// The only `version` this store reads.
pub const VERSION: u64 = 1;
/// The deepest nesting of objects and arrays, the file itself being 1: a
/// pacman source needs 6 (the file, `entries`, an entry, its `sources`, a
/// source, its `pacman` object).
pub const DEPTH_MAX: usize = 6;
/// The most entries in all.
pub const ENTRIES_MAX: usize = 1024;
/// The most `starter` entries, the most `new` ones and the most `popular`
/// ones.
pub const SHELF_MAX: usize = 48;
/// The most sources of one entry (at least one).
pub const SOURCES_MAX: usize = 8;
/// The most languages of one tagline (`en` among them).
pub const TAGLINE_LANGS_MAX: usize = 16;
/// The longest tagline, in Unicode scalars, then in bytes.
pub const TAGLINE_CHARS_MAX: usize = 60;
pub const TAGLINE_BYTES_MAX: usize = 240;
/// The most `featured` entries.
pub const FEATURED_MAX: usize = 8;
/// The most collections, and the most apps of one (at least one).
pub const COLLECTIONS_MAX: usize = 8;
pub const COLLECTION_APPS_MAX: usize = 24;
/// The longest collection id, in ASCII bytes (`a-z`, `0-9`, `-`).
pub const COLLECTION_ID_MAX: usize = 32;
/// The years an `added` day may fall in.
pub const ADDED_YEARS: std::ops::RangeInclusive<i64> = 2020..=2100;

/// What an entry says of its app. One app may be several (a pick and a
/// starter), each in an entry of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum EntryKind {
    /// « Choix de Hyprnux ».
    Pick,
    /// One of the apps a new system starts with.
    Starter,
    /// New on Hyprnux, with the day it was added.
    New,
    /// « À la une »: the app Discover opens on, its tagline as the
    /// headline.
    Featured,
    /// Among the most installed apps, by the public figures the team reads
    /// (never the store's own: there is no telemetry).
    Popular,
}

impl EntryKind {
    /// A fixed word, for the logs.
    pub fn word(self) -> &'static str {
        match self {
            Self::Pick => "pick",
            Self::Starter => "starter",
            Self::New => "new",
            Self::Featured => "featured",
            Self::Popular => "popular",
        }
    }
}

/// Where an entry's app comes from: one pacman package of one repository.
/// v1 knows no other source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub repo: RepoName,
    pub package: PackageName,
}

/// One entry of the file, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: AppId,
    pub kind: EntryKind,
    /// 1 to [`SOURCES_MAX`].
    pub sources: Vec<Source>,
    /// Held, never drawn or indexed yet; `en` always there.
    pub tagline: Option<Localized>,
    /// For [`EntryKind::New`] only, and always there: the day it was
    /// added, as days since 1970-01-01.
    pub added: Option<i64>,
}

/// A themed collection (« Pour dessiner »), checked: its id, its title and
/// its apps, in the file's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    /// `a-z`, `0-9` and `-`, 1 to [`COLLECTION_ID_MAX`] bytes; unique in
    /// the file.
    pub id: String,
    /// A tagline's rules: plain text, `en` always there.
    pub title: Localized,
    /// 1 to [`COLLECTION_APPS_MAX`], each once, each the id of an entry of
    /// the file.
    pub apps: Vec<AppId>,
}

/// The entries of one file, in its order, every one checked, and its
/// collections.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Editorial {
    entries: Vec<Entry>,
    collections: Vec<Collection>,
}

impl Editorial {
    /// No editorial data: what a missing or refused file gives.
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn collections(&self) -> &[Collection] {
        &self.collections
    }
}

/// Why a file was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Another schema version than [`VERSION`].
    Version(u64),
    /// Any other fault, as a fixed word.
    Fault(&'static str),
}

impl Refused {
    /// A fixed word: `version`, or the fault's.
    pub fn word(self) -> &'static str {
        match self {
            Self::Version(_) => "version",
            Self::Fault(word) => word,
        }
    }
}

/// What the file was at a read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// No folder or no file: the normal case without the package.
    Missing,
    Refused(Refused),
    Present,
}

impl State {
    /// A fixed word: `missing`, `refused` or `present`.
    pub fn word(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Refused(_) => "refused",
            Self::Present => "present",
        }
    }

    /// Why it was refused, as a fixed word.
    pub fn error(self) -> Option<&'static str> {
        match self {
            Self::Refused(why) => Some(why.word()),
            _ => None,
        }
    }
}

/// A read: the state, the data (empty unless present) and the file it was
/// read from, by its `fstat` stamp.
#[derive(Debug, Clone)]
pub struct Read {
    pub state: State,
    pub editorial: Arc<Editorial>,
    stamp: Option<FileStamp>,
}

impl Read {
    fn without(state: State, stamp: Option<FileStamp>) -> Self {
        Self {
            state,
            editorial: Arc::new(Editorial::empty()),
            stamp,
        }
    }

    /// Whether `other` gives what this one does: the same state of the same
    /// file (by its stamp). A snapshot built on one stands for the other.
    pub fn same(&self, other: &Read) -> bool {
        self.state == other.state && self.stamp == other.stamp
    }

    /// The line to log for this read after `before`: a refusal, once per
    /// change of the file (its state or its stamp). Fixed words and the
    /// version number only, never the file's text.
    pub fn log_line(&self, before: Option<&Read>) -> Option<String> {
        let State::Refused(why) = self.state else {
            return None;
        };
        if before.is_some_and(|before| before.same(self)) {
            return None;
        }
        Some(match why {
            Refused::Version(found) => format!(
                "hyprnux-store: the editorial file is version {found}, this store reads \
                 {VERSION}: no app is marked"
            ),
            Refused::Fault(word) => {
                format!("hyprnux-store: the editorial file is refused ({word}): no app is marked")
            }
        })
    }
}

/// Where the file is read.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// `root`'s [`SystemRoot::editorial_file`], as root's (as the user's
    /// under a sandbox root, debug and test builds only).
    System(SystemRoot),
    /// `--qa-editorial-dir`'s folder, the developer's; refused in a release
    /// build.
    Qa(PathBuf),
    /// The source checkout's own `hyprnux-store-editorial` folder, read as
    /// the developer's like the QA folder: a debug build run from a build
    /// tree, never as root ([`EditorialSource::dev_tree`]).
    Dev(PathBuf),
}

/// The editorial file the catalog reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorialSource {
    place: Place,
}

impl EditorialSource {
    /// What the app and `--check-catalog` read: [`choose`](Self::choose)
    /// with this process's scope and this checkout's own folder.
    pub fn real(root: &SystemRoot, qa: Option<PathBuf>) -> Self {
        Self::choose(root, qa, &Scope::of_process(), Self::dev_tree())
    }

    /// The one place read, by precedence: the QA folder `qa` alone when one
    /// is given, else the source checkout's `checkout` folder when `scope`
    /// may read a dev tier (a debug build run from a build tree, never as
    /// root, see [`Scope::dev_checkout`]), else `root`'s file. A dev folder
    /// that is refused is refused: the system's file is never read in its
    /// place.
    pub fn choose(
        root: &SystemRoot,
        qa: Option<PathBuf>,
        scope: &Scope,
        checkout: Option<PathBuf>,
    ) -> Self {
        match (qa, checkout.and_then(|dir| scope.dev_checkout(dir))) {
            (Some(dir), _) => Self::qa(dir),
            (None, Some(dir)) => Self::dev(dir),
            (None, None) => Self::system(root),
        }
    }

    /// `dir`'s [`FILE_NAME`], read alone as a developer's own, like a QA
    /// folder, but the choice of the checkout, never a stop of the run.
    pub fn dev(dir: PathBuf) -> Self {
        Self {
            place: Place::Dev(dir),
        }
    }

    /// `hyprnux-store-editorial`'s folder in the source checkout this build
    /// was compiled in (the folder whose `editorial.json` the package
    /// installs); `None` in a release build, which holds no checkout path.
    /// A plain absolute path (no `..`): the trust walk takes no other.
    pub fn dev_tree() -> Option<PathBuf> {
        checkout_sibling(DEV_TREE, "")
    }

    pub fn system(root: &SystemRoot) -> Self {
        Self {
            place: Place::System(root.clone()),
        }
    }

    /// `dir`'s [`FILE_NAME`], read alone.
    pub fn qa(dir: PathBuf) -> Self {
        Self {
            place: Place::Qa(dir),
        }
    }

    pub fn is_qa(&self) -> bool {
        matches!(self.place, Place::Qa(_))
    }

    /// For a QA folder only: why its file cannot stand in for the system's
    /// (`missing`, or the refusal's word). A QA run then stops: the
    /// system's file is never read instead.
    pub fn qa_refusal(&self) -> Option<&'static str> {
        self.qa_refusal_of(&self.read())
    }

    /// [`qa_refusal`](Self::qa_refusal) for a read made already.
    pub fn qa_refusal_of(&self, read: &Read) -> Option<&'static str> {
        match read.state {
            _ if !self.is_qa() => None,
            State::Present => None,
            State::Missing => Some("missing"),
            State::Refused(why) => Some(why.word()),
        }
    }

    /// The file's path, for the watch to follow; nothing is opened.
    pub fn file_path(&self) -> PathBuf {
        match &self.place {
            Place::System(root) => root.editorial_file(),
            Place::Qa(dir) | Place::Dev(dir) => dir.join(FILE_NAME),
        }
    }

    /// Reads the file (see the module docs).
    pub fn read(&self) -> Read {
        self.read_after(None)
    }

    /// Reads the file again, unless it is the very file `last` was read
    /// from (its stamp): then `last` stands. The trust walk runs every
    /// time.
    pub fn read_after(&self, last: Option<&Read>) -> Read {
        let opened = match &self.place {
            Place::System(root) => read::open(root.trust(), std::path::Path::new(EDITORIAL_DIR)),
            // The QA or dev folder stands in for `/`: `None` in a release
            // build, so it is refused, never swapped for the system's.
            Place::Qa(dir) | Place::Dev(dir) => {
                read::open(HelperRoot::sandbox_as_user(dir), std::path::Path::new("/"))
            }
        };
        let (file, stamp) = match opened {
            Ok(Some(opened)) => opened,
            Ok(None) => return Read::without(State::Missing, None),
            Err(word) => return Read::without(State::Refused(Refused::Fault(word)), None),
        };
        if let Some(last) = last.filter(|last| last.stamp == Some(stamp)) {
            return last.clone();
        }
        match read::bytes(file)
            .map_err(Refused::Fault)
            .and_then(|bytes| read::parse(&bytes))
        {
            Ok(editorial) => Read {
                state: State::Present,
                editorial: Arc::new(editorial),
                stamp: Some(stamp),
            },
            Err(why) => Read::without(State::Refused(why), Some(stamp)),
        }
    }
}

mod apply;
mod gap;
mod read;

/// Whether a character may stand in plain text (the taglines' rule; the
/// AUR archive's text is held to it too).
pub(crate) use read::plain_char;

#[cfg(test)]
mod tests;
