//! The activation entries: which installed packages the Store turns on, and
//! how. A package that wants the Store to activate it ships one JSON file in
//! [`DIR`]; nothing about a package is compiled into the Store.
//!
//! ```json
//! { "v": 1, "id": "demo", "package": "hyprnux-example",
//!   "unit": "hyprnux-example.service", "file": "example/example.json",
//!   "key": "example.enabled", "version": 1 }
//! ```
//!
//! The folder and every file in it are read as the system's: opened one
//! level at a time from `/` without following a link, each one root's and
//! writable by nobody else ([`SystemRoot::trust`]; a test hands a sandbox
//! owned by the test's user). The content is not trusted: the grammar of
//! each field is closed, an unknown field is refused, and a file that is
//! not as expected is left out with a line on stderr, never guessed at.
//! Two entries with the same id are both left out.
//!
//! An entry names a package, not a permission. The package still has to
//! pass the Store's rule for a headless install, which holds it to the
//! Hyprnux repositories alone ([`Entry::passes_rule`]).

use std::fs::File;
use std::io::Read;
use std::num::NonZeroU32;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Mutex, PoisonError};

use hyprnux_policy::{owned_and_not_writable, Untrusted};
use rustix::fs::{Dir, FileType, Mode, OFlags};
use rustix::io::Errno;
use serde::Deserialize;

use crate::backend::SystemRoot;
use crate::headless::list::{Allowed, HYPRNUX};
use crate::headless::rule::{self, Facts, Reason};
use crate::helper::root::DirRefused;
use crate::ident::PackageName;

/// Where the entries are, as it is on the system: the trusted root puts it
/// under its own base, so a sandbox reads its own copy and never the real
/// one.
pub const DIR: &str = "/usr/share/hyprnux/store/activation.d";

/// The entry format this reader takes (the `v` field).
pub const FORMAT: u64 = 1;

/// The biggest entry file read.
pub const ENTRY_BYTES_MAX: u64 = 4096;
/// The most names read in the folder: more is a folder nobody made on
/// purpose, and nothing in it is taken.
pub const ENTRIES_MAX: usize = 64;

/// The longest id.
pub const ID_MAX: usize = 32;
/// The longest unit name, `.service` included.
pub const UNIT_MAX: usize = 64;
/// The longest `file` and `key`, and the longest part of each.
pub const FILE_MAX: usize = 255;
pub const KEY_MAX: usize = 255;
pub const PART_MAX: usize = 64;
/// The most parts, folders and file name together, of `file`; the most
/// segments of `key`.
pub const FILE_PARTS_MAX: usize = 8;
pub const KEY_PARTS_MAX: usize = 8;

/// How an entry is opened: never through a link, never waiting on a pipe or
/// a device, never inherited by a child.
const FILE_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);

/// The short word an entry goes by: the name of its file, without `.json`,
/// and the word the service's requests use. `[a-z][a-z0-9-]{0,31}`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntryId(String);

impl EntryId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for EntryId {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, &'static str> {
        let bytes = text.as_bytes();
        if bytes.is_empty() || bytes.len() > ID_MAX {
            return Err("must have 1 to 32 characters");
        }
        if !bytes[0].is_ascii_lowercase() {
            return Err("must start with a lowercase letter");
        }
        let plain = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-';
        if !bytes.iter().all(plain) {
            return Err("may hold only a-z, 0-9 and -");
        }
        Ok(Self(text.to_string()))
    }
}

/// The user unit the Store starts: a plain `.service` name, no path, no
/// template. `[a-z0-9][a-z0-9._-]*\.service`, at most 64 characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitName(String);

impl UnitName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for UnitName {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, &'static str> {
        let Some(base) = text.strip_suffix(".service") else {
            return Err("must end with .service");
        };
        if text.len() > UNIT_MAX {
            return Err("must have at most 64 characters");
        }
        let bytes = base.as_bytes();
        let Some(first) = bytes.first() else {
            return Err("has no name before .service");
        };
        if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
            return Err("must start with a lowercase letter or a digit");
        }
        let plain = |b: &u8| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(*b, b'.' | b'_' | b'-')
        };
        if !bytes.iter().all(plain) {
            return Err("may hold only a-z, 0-9, ., _ and -");
        }
        Ok(Self(text.to_string()))
    }
}

/// The JSON file the key is written in, relative to `~/.config/hyprnux/`:
/// at most 8 parts of `[A-Za-z0-9][A-Za-z0-9._-]*` (no hidden part, no `..`)
/// and a name that ends with `.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigFile(String);

impl ConfigFile {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ConfigFile {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, &'static str> {
        if text.is_empty() || text.len() > FILE_MAX {
            return Err("must have 1 to 255 characters");
        }
        if text.starts_with('/') {
            return Err("must be relative");
        }
        if !text.ends_with(".json") {
            return Err("must end with .json");
        }
        let parts: Vec<&str> = text.split('/').collect();
        if parts.len() > FILE_PARTS_MAX {
            return Err("must have at most 8 parts");
        }
        for part in parts {
            if part.is_empty() {
                return Err("has an empty part");
            }
            if part.starts_with('.') {
                return Err("has a hidden part, `.` or `..`");
            }
            if part.len() > PART_MAX {
                return Err("has a part of more than 64 characters");
            }
            if part.contains("..") {
                return Err("has a part with `..`");
            }
            let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-');
            if !part.bytes().all(plain) {
                return Err("may hold only A-Z, a-z, 0-9, ., _ and - in a part");
            }
        }
        Ok(Self(text.to_string()))
    }
}

/// The boolean's dot path in that file: at most 8 segments of
/// `[A-Za-z][A-Za-z0-9_-]*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigKey(String);

impl ConfigKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ConfigKey {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, &'static str> {
        if text.is_empty() || text.len() > KEY_MAX {
            return Err("must have 1 to 255 characters");
        }
        let segments: Vec<&str> = text.split('.').collect();
        if segments.len() > KEY_PARTS_MAX {
            return Err("must have at most 8 segments");
        }
        for segment in segments {
            let bytes = segment.as_bytes();
            if bytes.is_empty() || bytes.len() > PART_MAX {
                return Err("has a segment of 0 or more than 64 characters");
            }
            if !bytes[0].is_ascii_alphabetic() {
                return Err("has a segment that does not start with a letter");
            }
            let plain = |b: &u8| b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'-');
            if !bytes.iter().all(plain) {
                return Err("may hold only letters, digits, _ and - in a segment");
            }
        }
        Ok(Self(text.to_string()))
    }
}

/// One package the Store may install and turn on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The word requests use; equal to the entry's file name.
    pub id: EntryId,
    /// The package installed, by the headless install.
    pub package: PackageName,
    /// The user unit started once it is installed.
    pub unit: UnitName,
    /// Where the key is written, under `~/.config/hyprnux/`.
    pub file: ConfigFile,
    /// The boolean set to `true` in that file.
    pub key: ConfigKey,
    /// The `version` the file is pinned at when the key is written.
    pub version: NonZeroU32,
}

/// The entry as the file spells it: every field, none more.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    v: u64,
    id: String,
    package: String,
    unit: String,
    file: String,
    key: String,
    version: u64,
}

/// A field of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Id,
    Package,
    Unit,
    File,
    Key,
    Version,
}

impl Field {
    fn word(self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::Package => "package",
            Self::Unit => "unit",
            Self::File => "file",
            Self::Key => "key",
            Self::Version => "version",
        }
    }
}

/// Why a file is not an entry.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EntryError {
    /// Not JSON, not an object, a field missing, of the wrong type or
    /// repeated, or one this reader does not know.
    #[error("not a valid entry: {0}")]
    Malformed(String),
    /// A `v` other than [`FORMAT`].
    #[error("format {0} is not known")]
    Format(u64),
    #[error("the field {} {reason}", .field.word())]
    Invalid { field: Field, reason: String },
    /// The `id` is not the name of the file.
    #[error("the id is not the name of the file")]
    IdMismatch,
}

impl EntryError {
    fn invalid(field: Field, reason: impl ToString) -> Self {
        Self::Invalid {
            field,
            reason: reason.to_string(),
        }
    }
}

impl Entry {
    /// The entry in `bytes`, the content of the file `<stem>.json`.
    pub fn parse(bytes: &[u8], stem: &str) -> Result<Self, EntryError> {
        // An object only: serde would also read the fields of an array of
        // the right length, in order.
        if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
            return Err(EntryError::Malformed("not an object".to_string()));
        }
        let raw: Raw =
            serde_json::from_slice(bytes).map_err(|why| EntryError::Malformed(why.to_string()))?;
        if raw.v != FORMAT {
            return Err(EntryError::Format(raw.v));
        }
        let id: EntryId = raw
            .id
            .parse()
            .map_err(|why| EntryError::invalid(Field::Id, why))?;
        if id.as_str() != stem {
            return Err(EntryError::IdMismatch);
        }
        let package: PackageName = raw
            .package
            .parse()
            .map_err(|why| EntryError::invalid(Field::Package, why))?;
        let unit: UnitName = raw
            .unit
            .parse()
            .map_err(|why| EntryError::invalid(Field::Unit, why))?;
        let file: ConfigFile = raw
            .file
            .parse()
            .map_err(|why| EntryError::invalid(Field::File, why))?;
        let key: ConfigKey = raw
            .key
            .parse()
            .map_err(|why| EntryError::invalid(Field::Key, why))?;
        let version = u32::try_from(raw.version)
            .ok()
            .and_then(NonZeroU32::new)
            .ok_or_else(|| EntryError::invalid(Field::Version, "must be 1 to 4294967295"))?;
        Ok(Self {
            id,
            package,
            unit,
            file,
            key,
            version,
        })
    }

    /// The package as the headless install's closed list holds it: its
    /// name, from the Hyprnux repositories alone. The name is kept for the
    /// life of the process (once per distinct name), as that list's
    /// `'static` entries are.
    pub fn allowed(&self) -> Allowed {
        Allowed {
            name: kept(self.package.as_str()),
            repos: HYPRNUX,
        }
    }

    /// The Store's rule for a headless install, as it is today and not
    /// copied: the reviewed plan or the helper's outcome (`facts`) must be
    /// this package alone, installed from a Hyprnux repository, with no
    /// removal, replacement, third-party line or pending upgrade
    /// (`headless::rule::check`). An entry cannot name a package from any
    /// other repository.
    pub fn passes_rule(&self, facts: &Facts) -> Result<(), Reason> {
        rule::check(&self.allowed(), facts)
    }
}

/// `name` as a `&'static str`, leaked once per distinct name.
fn kept(name: &str) -> &'static str {
    static NAMES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = names.iter().copied().find(|known| *known == name) {
        return known;
    }
    let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
    names.push(leaked);
    leaked
}

/// Why a name in the folder is not taken.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Skip {
    /// Not UTF-8, or not `<something>.json`.
    #[error("not a file named <id>.json")]
    Name,
    #[error("a symbolic link")]
    Link,
    #[error("not a regular file")]
    NotRegular,
    /// Not the owner's, or writable by the group or others.
    #[error("{0}")]
    Untrusted(Untrusted),
    #[error("too large")]
    TooLarge,
    /// More names than [`ENTRIES_MAX`]: the whole folder is left out.
    #[error("too many files")]
    TooMany,
    /// An error number.
    #[error("cannot be read (error {0})")]
    Unreadable(i32),
    #[error("{0}")]
    Entry(#[from] EntryError),
}

/// What the folder held.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Loaded {
    /// The valid entries whose id is unique, sorted by id.
    pub entries: Vec<Entry>,
    /// Each name left out, with why, in name order.
    pub skipped: Vec<(String, Skip)>,
    /// The ids held by more than one entry: none of those entries is in
    /// `entries`.
    pub duplicated: Vec<EntryId>,
}

/// The entries of the system under `root`, sorted by id; empty when the
/// folder is not there. A root that cannot be trusted
/// ([`SystemRoot::trust`] is `None`) reads nothing, and a folder, a file or
/// an entry that is not as expected is left out with a line on stderr.
pub fn read(root: &SystemRoot) -> Vec<Entry> {
    let Some(trust) = root.trust() else {
        return Vec::new();
    };
    let dir = match trust.open_dir(Path::new(DIR)) {
        Ok(dir) => dir,
        Err(DirRefused::Missing(_)) => return Vec::new(),
        Err(why) => {
            trace(DIR, &why);
            return Vec::new();
        }
    };
    read_dir(&dir, trust.owner())
}

/// The entries in `dir`, which must belong to `owner` as every file in it
/// must; what is left out is traced on stderr.
pub fn read_dir(dir: &OwnedFd, owner: u32) -> Vec<Entry> {
    let loaded = match load(dir, owner) {
        Ok(loaded) => loaded,
        Err(why) => {
            trace(DIR, &why);
            return Vec::new();
        }
    };
    for (name, why) in &loaded.skipped {
        trace(name, why);
    }
    for id in &loaded.duplicated {
        trace(id.as_str(), &"more than one entry has this id");
    }
    loaded.entries
}

/// One line on stderr: `what` and `why` come from files, so both are
/// escaped.
fn trace(what: &str, why: &dyn std::fmt::Display) {
    eprintln!(
        "hyprnux-store: activation entries: {}: {}",
        what.escape_debug(),
        why.to_string().escape_debug()
    );
}

/// Every name in `dir`, read and checked. `Err` when the folder itself
/// cannot be used (unreadable, or more than [`ENTRIES_MAX`] names).
pub fn load(dir: &OwnedFd, owner: u32) -> Result<Loaded, Skip> {
    let mut candidates = Vec::new();
    let mut skipped = Vec::new();
    for name in list(dir)? {
        match read_one(dir, &name, owner) {
            Ok(entry) => candidates.push(entry),
            Err(why) => skipped.push((String::from_utf8_lossy(&name).into_owned(), why)),
        }
    }
    let (entries, duplicated) = select(candidates);
    Ok(Loaded {
        entries,
        skipped,
        duplicated,
    })
}

/// The names in `dir` but `.` and `..`, sorted.
fn list(dir: &OwnedFd) -> Result<Vec<Vec<u8>>, Skip> {
    let unreadable = |errno: Errno| Skip::Unreadable(errno.raw_os_error());
    let mut listing = Dir::read_from(dir).map_err(unreadable)?;
    let mut names = Vec::new();
    while let Some(entry) = listing.read() {
        let name = entry.map_err(unreadable)?.file_name().to_bytes().to_vec();
        if name == b"." || name == b".." {
            continue;
        }
        if names.len() == ENTRIES_MAX {
            return Err(Skip::TooMany);
        }
        names.push(name);
    }
    names.sort();
    Ok(names)
}

/// The entry in the file `name` of `dir`.
fn read_one(dir: &OwnedFd, name: &[u8], owner: u32) -> Result<Entry, Skip> {
    let name = std::str::from_utf8(name).map_err(|_| Skip::Name)?;
    let stem = name.strip_suffix(".json").ok_or(Skip::Name)?;
    let fd = match rustix::fs::openat(dir, name, FILE_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::LOOP) => return Err(Skip::Link),
        Err(errno) => return Err(Skip::Unreadable(errno.raw_os_error())),
    };
    let stat = rustix::fs::fstat(&fd).map_err(|errno| Skip::Unreadable(errno.raw_os_error()))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(Skip::NotRegular);
    }
    owned_and_not_writable(&stat, owner).map_err(Skip::Untrusted)?;
    if u64::try_from(stat.st_size).unwrap_or(u64::MAX) > ENTRY_BYTES_MAX {
        return Err(Skip::TooLarge);
    }
    // The file may grow after the check: the cap holds anyway.
    let mut bytes = Vec::new();
    File::from(fd)
        .take(ENTRY_BYTES_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|why| Skip::Unreadable(why.raw_os_error().unwrap_or(0)))?;
    if bytes.len() as u64 > ENTRY_BYTES_MAX {
        return Err(Skip::TooLarge);
    }
    Ok(Entry::parse(&bytes, stem)?)
}

/// `candidates` sorted by id, with every entry whose id another entry also
/// has left out (none of them is taken, none is preferred), and the ids
/// that were.
pub fn select(mut candidates: Vec<Entry>) -> (Vec<Entry>, Vec<EntryId>) {
    candidates.sort_by(|a, b| a.id.cmp(&b.id));
    let mut kept = Vec::new();
    let mut duplicated = Vec::new();
    let mut rest = candidates.into_iter().peekable();
    while let Some(entry) = rest.next() {
        if rest.peek().is_some_and(|next| next.id == entry.id) {
            while rest.peek().is_some_and(|next| next.id == entry.id) {
                rest.next();
            }
            duplicated.push(entry.id);
        } else {
            kept.push(entry);
        }
    }
    (kept, duplicated)
}

#[cfg(test)]
mod tests;
