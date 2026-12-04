//! Bounded, in-memory readers of pacman's databases: the sync databases
//! (`<repo>.db`, gzip'd tars) and the local one (`/var/lib/pacman/local/
//! <name>-<version>/desc`). They feed the early conflict check; nothing here
//! writes, spawns a process or reads the network.
//!
//! **Everything read is untrusted.** The sync databases are unsigned unless
//! the repository asks for signatures, and a database copied for the user is
//! only as good as its mirror. So:
//!
//! - **Nothing is extracted.** A tar entry is read into memory or skipped;
//!   no path of the archive is ever joined to a folder (`clippy.toml` bans
//!   the `tar` crate's extraction methods, so the lint gate keeps it so).
//!   Only a regular file whose path is exactly `<dir>/desc` (one single
//!   component, then `desc`) is read; `mtree`, links, `..`, absolute and
//!   nested paths are ignored, and `<dir>` must be `<name>-<version>` of
//!   what the `desc` says, else the entry is skipped.
//! - **The tar must be the plain kind libalpm reads the same way.** Regular
//!   files, folders and links (the last two without data) are all there is.
//!   A GNU long-name, long-link or pax header, a Solaris `X` one, a sparse,
//!   device or other special entry, a folder or link that carries data, and
//!   a `<dir>/depends` or `<dir>/files` (libalpm merges those into the
//!   package, `%REPLACES%` included) make the whole database
//!   [`DbReadKind::Unsupported`]: the tar crate in raw mode and libarchive
//!   would not agree on where the next entry starts or what it says.
//! - **Everything is bounded**, and a bound that is hit ends the read with a
//!   typed [`DbReadError`], never a panic or an unbounded allocation: the
//!   compressed size ([`MAX_COMPRESSED_BYTES`]), the decompressed bytes
//!   ([`MAX_DECOMPRESSED_BYTES`], gzip bombs), the number of tar entries
//!   ([`MAX_ENTRIES`]), each `desc` ([`MAX_DESC_BYTES`]), each line that is
//!   kept ([`MAX_LINE_BYTES`]), the items of one list ([`MAX_SECTION_ITEMS`]),
//!   the list items of all the records of an index together
//!   ([`MAX_LIST_ITEMS`]: every bound above holds alone, and a few thousand
//!   small `desc` of full lists still add up to gigabytes of memory), the
//!   records of all databases together ([`MAX_PACKAGES`]) and the databases
//!   themselves ([`MAX_REPOS`]).
//! - **Names are validated.** Names go through [`PackageName`]; an entry
//!   whose own name or version is not valid is skipped and counted, an item
//!   of a list that is not valid is dropped and counted. Dropping can only
//!   hide a fact, never invent one.
//! - **Only gzip.** A database is recognised by its magic bytes, never by
//!   its extension; zstd, xz and the rest are [`DbReadKind::Unsupported`].
//!   Concatenated gzip members are read as one stream, as libarchive does.
//! - **One grammar.** A `desc` header is only recognised at the top level;
//!   see [`desc`].
//!
//! The early check's reading keeps what it needs and nothing else: `%NAME%`,
//! `%VERSION%`, `%PROVIDES%`, `%CONFLICTS%` and `%REPLACES%`. A dependency
//! string is split into a name and whether it carries a version constraint
//! (`<`, `>` or `=`); versions are never compared there.
//!
//! The store's lists read a little more, only when asked: `%DESC%`, `%CSIZE%`,
//! `%ISIZE%` or `%SIZE%`, `%GROUPS%` (sync only), `%LICENSE%`, `%BUILDDATE%`,
//! `%URL%` (sync only), `%REASON%`, `%INSTALLDATE%` and `%BASE%` (installed
//! only; a fault in `%BASE%` is a missing base, never the loss of the other
//! facts) ([`CatalogFacts`], [`LocalFacts`]), in the same tar walk and with
//! the same `desc` grammar, so the same files are usable. A fact that breaks a bound (a `%DESC%` line over
//! [`MAX_LINE_BYTES`], a single value on two lines, a license that is not
//! plain ASCII text) drops that package's facts
//! only, counted in [`Skipped::items`], never the package or the database.
//! What a license means is not decided here: [`LicenseText`] is the text as
//! the package wrote it, and `catalog::license` classifies it.
//!
//! [`SyncIndexCache`] keeps the last [`SyncIndex`] for as long as the copy's
//! databases are the same files, size and time.
//!
//! [`SyncIndex`] reads the user's [`RuntimeDbCopy`](super::dbcopy::RuntimeDbCopy),
//! the copy plans run against, never `/var/lib/pacman/sync` (the system copy
//! is only its seed). [`LocalIndex`] reads the installed packages under a
//! [`SystemRoot`](crate::backend::SystemRoot), or from a folder the root
//! helper opened ([`LocalIndex::read_with_details_in`]), file descriptor by
//! file descriptor, refusing to follow a link.
//!
//! **The root helper's narrow entry point.** [`read_helper_package`] reads
//! one package, with [`PackageDetails`] (`%FILENAME%`, `%PGPSIG%`,
//! `%SHA256SUM%`, `%DEPENDS%` and every list with its constraints), from the
//! helper's own download-step databases, by the descriptor of its run
//! folder's `db/sync/` (the root-owned folder), never from the user's copy;
//! and [`LocalIndex::read_with_details_in`] adds the same details to the
//! installed packages. Both go through the same tar walk, the same `desc` grammar and
//! the same bounds as the early check, which reads exactly what it read
//! before. The helper never uses the early check's answer.

mod cache;
mod desc;
mod local;
mod local_root;
mod read;
mod record;
mod sync;

#[cfg(test)]
mod tests;

pub use cache::SyncIndexCache;
pub use local::LocalIndex;
#[cfg(test)]
pub(crate) use read::read_helper_package_in;
pub use read::{read_database_in, read_helper_package};
pub use record::*;
pub use sync::{SyncIndex, SyncPackage};
