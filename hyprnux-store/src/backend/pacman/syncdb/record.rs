//! What the database readers return, and their bounds: the records, the
//! facts, the errors. Its own file so that the root helper, which reads its
//! own databases with [`read`](super::read), takes these types without the
//! user's copy and its index.

use std::fmt;
use std::io;
use std::path::PathBuf;

use crate::backend::pacman::questions::ShownText;
use crate::backend::pacman::vercmp::Depend;
use crate::backend::types::InstallReason;
use crate::ident::{GroupName, PackageName};

/// The largest compressed database read (the biggest on a full Arch install
/// is about 9 MB).
pub const MAX_COMPRESSED_BYTES: u64 = 256 * 1024 * 1024;
/// The most bytes one database may decompress to (the biggest real one is
/// about 36 MB): a gzip bomb stops here.
pub const MAX_DECOMPRESSED_BYTES: u64 = 256 * 1024 * 1024;
/// The most tar entries (headers, directories included) in one database, and
/// the most directory entries read from the local database.
pub const MAX_ENTRIES: u64 = 200_000;
/// The largest `desc` (the biggest real one is about 31 KB).
pub const MAX_DESC_BYTES: u64 = 64 * 1024;
/// The longest line kept from a `desc` (the longest real one is 74 bytes).
/// Lines of sections that are not read count only against [`MAX_DESC_BYTES`].
pub const MAX_LINE_BYTES: usize = 1024;
/// The longest `%PGPSIG%` line, base64 (the longest in a real database is
/// 6,292 bytes: several signatures in one).
pub const MAX_PGPSIG_BYTES: usize = 16 * 1024;
/// The most items in one list of a `desc` (the most in a real one is 1650).
pub const MAX_SECTION_ITEMS: usize = 8192;
/// The most groups one package may name (a real one names a few). More, or a
/// group that is not a [`GroupName`], and the package's facts are not taken.
pub const MAX_GROUPS: usize = 64;
/// The most `%LICENSE%` entries one package may name (the most in a real
/// database is 42). More, or an entry that is not a [`LicenseText`], and the
/// package's facts are not taken.
pub const MAX_LICENSES: usize = 64;
/// The longest `%LICENSE%` entry (the longest in a real database is 112
/// bytes: an SPDX expression with several operators).
pub const MAX_LICENSE_BYTES: usize = 256;
/// The latest `%BUILDDATE%` kept, 2100-01-01 in seconds since the epoch: a
/// package built later than that has no date.
pub const MAX_BUILD_DATE: u64 = 4_102_444_800;
/// The most list items (`%PROVIDES%`, `%CONFLICTS%`, `%REPLACES%`) kept over
/// all the records of one index, sync or local (a real full install has about
/// 11,000). Each costs a few dozen bytes, so this holds an index to about
/// 100 MB however its `desc` are packed.
pub const MAX_LIST_ITEMS: usize = 1_000_000;
/// The most `desc` bytes read from the local database: the real total is a
/// few MB.
pub const MAX_LOCAL_BYTES: u64 = 256 * 1024 * 1024;
/// The most records over all the databases of one index.
pub const MAX_PACKAGES: usize = 500_000;
/// The most sync databases read at once.
pub const MAX_REPOS: usize = 64;

/// Which bound was hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    CompressedBytes,
    DecompressedBytes,
    Entries,
    DescBytes,
    LineBytes,
    SectionItems,
    ListItems,
    Packages,
    Repos,
}

impl fmt::Display for Bound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::CompressedBytes => "the compressed size",
            Self::DecompressedBytes => "the decompressed size",
            Self::Entries => "the number of entries",
            Self::DescBytes => "the size of an entry",
            Self::LineBytes => "the length of a line",
            Self::SectionItems => "the length of a list",
            Self::ListItems => "the number of list items",
            Self::Packages => "the number of packages",
            Self::Repos => "the number of databases",
        })
    }
}

/// Why a database could not be read.
#[derive(Debug)]
pub enum DbReadKind {
    Io(io::Error),
    /// A link, a folder or a device where a database or `desc` must be.
    NotRegularFile,
    /// The root helper's own database is not its owner's, or others may
    /// write it.
    NotOwned,
    /// Not gzip (the compression is named when the magic bytes say which:
    /// `zstd`, `xz`, `bzip2`, else `unknown`), or a tar this reader does not
    /// read the way libalpm does (what is named).
    Unsupported(&'static str),
    /// Gzip or tar that does not decode: truncated, damaged, or not an
    /// archive.
    Corrupt(io::Error),
    Bound(Bound),
    /// The same package name twice in one database.
    Duplicate(PackageName),
}

/// A database that could not be read, and where.
#[derive(Debug)]
pub struct DbReadError {
    pub path: PathBuf,
    pub kind: DbReadKind,
}

impl DbReadError {
    pub(crate) fn new(path: impl Into<PathBuf>, kind: DbReadKind) -> Self {
        Self {
            path: path.into(),
            kind,
        }
    }
}

impl fmt::Display for DbReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self.path.display();
        match &self.kind {
            DbReadKind::Io(why) => write!(f, "cannot read {path}: {why}"),
            DbReadKind::NotRegularFile => write!(f, "{path} is not a regular file"),
            DbReadKind::NotOwned => write!(f, "{path} is not the helper's own file"),
            DbReadKind::Unsupported(what) => {
                write!(f, "{path} is not a database that is read here ({what})")
            }
            DbReadKind::Corrupt(why) => write!(f, "{path} cannot be decoded: {why}"),
            DbReadKind::Bound(bound) => write!(f, "{path} is over a bound: {bound}"),
            DbReadKind::Duplicate(name) => write!(f, "{path} lists {name} twice"),
        }
    }
}

impl std::error::Error for DbReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.kind {
            DbReadKind::Io(why) | DbReadKind::Corrupt(why) => Some(why),
            _ => None,
        }
    }
}

/// One dependency-style entry of `%CONFLICTS%`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub name: PackageName,
    /// The string carried a version constraint (`<`, `>` or `=`). Such an
    /// entry is never acted on early; see the early conflict check.
    pub constrained: bool,
}

/// What a `desc` says that the early check uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageRecord {
    pub name: PackageName,
    /// `[epoch:]version-release`, as written.
    pub version: ShownText,
    /// The names it provides (their versions are dropped); the package's
    /// own name is not listed.
    pub provides: Vec<PackageName>,
    pub conflicts: Vec<Conflict>,
    /// The names it replaces, constraint or not.
    pub replaces: Vec<PackageName>,
}

/// What a `desc` says of one package for the keyring pre-step: the early
/// check's facts with every constraint kept, and the file the database names
/// for it. Text only: each field is bounded by the reader and validated by
/// its user ([`PackageFileName`](crate::ident::PackageFileName) and the
/// keyring module's parsers), never trusted as is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageDetails {
    pub name: PackageName,
    /// `[epoch:]version-release`, as written (plain characters only).
    pub version: ShownText,
    /// `%FILENAME%`, at most [`MAX_LINE_BYTES`].
    pub filename: Option<String>,
    /// `%PGPSIG%`, base64, at most [`MAX_PGPSIG_BYTES`].
    pub pgpsig: Option<String>,
    /// `%SHA256SUM%`, at most [`MAX_LINE_BYTES`].
    pub sha256sum: Option<String>,
    /// `%CSIZE%` and `%ISIZE%`, as the catalog reading takes them: the
    /// AppStream fetch holds the file to them.
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    pub download_bytes: Option<u64>,
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    pub installed_bytes: Option<u64>,
    pub depends: Vec<Depend>,
    pub provides: Vec<Depend>,
    pub conflicts: Vec<Depend>,
    pub replaces: Vec<Depend>,
    /// List items that are not understood (a name that is not valid, an
    /// operator without a plain version): what they say is unknown.
    pub unreadable_items: usize,
}

impl PackageDetails {
    /// The items of the lists kept, against [`MAX_LIST_ITEMS`].
    pub(super) fn list_items(&self) -> usize {
        self.depends.len() + self.provides.len() + self.conflicts.len() + self.replaces.len()
    }
}

/// One `%LICENSE%` entry as the package wrote it: an SPDX identifier or
/// expression (`GPL-2.0-or-later`, `MIT OR Apache-2.0`), a legacy Arch name
/// (`GPL2`, `custom`) or free text (`custom:Some License`). Printable ASCII
/// only (every real entry is), at most [`MAX_LICENSE_BYTES`], with a visible
/// character. It is **not** checked as SPDX: the catalog's classifier reads
/// it and never trusts it for more than a label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseText(String);

impl LicenseText {
    /// The entry, or `None` when it is empty or blank, too long, or holds a
    /// control character, a direction override or anything outside printable
    /// ASCII.
    pub fn new(text: &str) -> Option<Self> {
        let plain = text.len() <= MAX_LICENSE_BYTES
            && text.bytes().all(|byte| (b' '..=b'~').contains(&byte))
            && text.bytes().any(|byte| byte != b' ');
        plain.then(|| Self(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a `desc` says that the store's lists show: read on top of the
/// identity only when the caller asks (`SyncIndex::read_repo`,
/// `LocalIndex::read_for_catalog`). The early check never reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogFacts {
    /// `%DESC%`, through the output scanner (no control character, escape
    /// sequence or direction override) and capped at 256 characters.
    pub summary: Option<ShownText>,
    /// `%CSIZE%`: the package file's size, sync entries only.
    pub download_bytes: Option<u64>,
    /// `%ISIZE%` of a sync entry, `%SIZE%` of an installed one.
    pub installed_bytes: Option<u64>,
    /// `%GROUPS%`, at most [`MAX_GROUPS`]: sync entries only, where libalpm
    /// reads them for `IgnoreGroup`. They count against [`MAX_LIST_ITEMS`].
    pub groups: Vec<GroupName>,
    /// `%LICENSE%`, at most [`MAX_LICENSES`], in the order written. They
    /// count against [`MAX_LIST_ITEMS`] with the groups. An installed entry
    /// keeps its own.
    pub licenses: Vec<LicenseText>,
    /// `%BUILDDATE%`, seconds since the epoch, when it is plain digits and
    /// within `1..=`[`MAX_BUILD_DATE`].
    pub build_date: Option<u64>,
    /// `%URL%`, the upstream project's address as written: never shown,
    /// only compared (an AUR package's link to the app). Sync entries only.
    pub url: Option<String>,
}

/// An installed package's facts: its [`CatalogFacts`] and why it is there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFacts {
    pub catalog: CatalogFacts,
    /// `%REASON%`: absent or `0` is explicit, `1` a dependency.
    pub reason: InstallReason,
    /// `%REASON%` held another value. The package is explicit then, so an
    /// installed package is never hidden; the case is counted.
    pub odd_reason: bool,
    /// `%INSTALLDATE%`, seconds since the epoch, when it is a number.
    pub install_date: Option<u64>,
    /// `%BASE%`: the package base it was built from, when the entry has
    /// exactly one and it is a valid name. The store compares it with the
    /// AUR's own, to tell a package built from that recipe from a namesake.
    pub base: Option<PackageName>,
}

/// What reading a set of databases left out, for a log line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Skipped {
    /// Entries that were not usable: no valid name or version, a name
    /// listed twice in a `desc`, text that is not UTF-8, no `desc`.
    pub entries: usize,
    /// Items of a list dropped for an invalid name.
    pub items: usize,
}

impl Skipped {
    pub(crate) fn add(&mut self, other: Skipped) {
        self.entries += other.entries;
        self.items += other.items;
    }
}
