//! The AUR: its apps shown among the search results and on their pages,
//! with what the AUR says of them (votes, popularity, maintainer, dates).
//! They show with `sources.aur.enabled` (Basic and Advanced) or read only
//! with `sources.aur.browse` (Advanced; both off by default), and the AUR
//! switch (`sources.aur.enabled`) alone installs: it starts the review an
//! install begins with. No request is made while the person types. The app runs no recipe
//! code in its own process: the recipe the person read is built by
//! `makepkg`, as that person ([`local`]), and what it made is installed by
//! the root helper (`docs/privileged-helper.md` section 9).
//!
//! - [`archive`]: the bounded, typed reader of the AUR's metadata archive.
//! - [`cache`]: the archive kept in the user's cache, and when it was fetched.
//! - `fetch` (`net` feature): the update check's one conditional GET of
//!   the archive, only while the setting is on.
//! - [`check`]: the window's own run of that check, when the setting turns
//!   on or no archive is kept, and what it shows meanwhile.
//! - [`snapshot`]: a recipe's cgit snapshot, unpacked in memory with its
//!   caps.
//! - [`recipes`]: the reviewed recipes kept in the cache, read again at the
//!   Build click.
//! - [`local`]: the build under the person's own account and the install of
//!   what it made.
//! - [`recipe`]: the review of a base and of the AUR packages it needs, and
//!   the build request it sends.
//! - [`AurSource`]: what the catalog reads, and the path its watch follows.
//!
//! The archive is a search index, never a trust source: the AUR does not
//! sign it, its text is shown as untrusted plain text, and no field of it
//! ever reaches a command.

pub mod archive;
pub mod cache;
pub mod check;
#[cfg(feature = "net")]
pub mod fetch;
// The window's AUR flow reads them, and it comes with the archive's fetch
// (`net` feature).
#[cfg_attr(not(feature = "net"), allow(dead_code))]
pub mod local;
#[cfg_attr(not(feature = "net"), allow(dead_code))]
pub mod recipe;
#[cfg_attr(not(feature = "net"), allow(dead_code))]
pub mod recipes;
#[cfg_attr(not(feature = "net"), allow(dead_code))]
pub mod snapshot;

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use crate::cache_dir::CacheDir;
use archive::{Archive, ArchiveError};
use cache::Stamp;

/// What the catalog reads the archive from: the user's cache, or nothing.
#[derive(Debug)]
pub struct AurSource {
    cache: Option<CacheDir>,
}

/// What [`AurSource::read`] found.
#[derive(Debug)]
pub enum Change {
    /// The archive is the one read last time: nothing was read.
    Same,
    /// There is none.
    Gone,
    /// One is kept that no reader takes (a link, not the user's, open to
    /// others, past its bound, or `aur/` itself so): nothing was read.
    Unreadable,
    /// A new archive, read (or refused whole).
    Read(Stamp, Result<Archive, ArchiveError>),
}

impl AurSource {
    /// The user's cache ([`CacheDir::real`]).
    pub fn real() -> Self {
        Self::of(CacheDir::real())
    }

    /// No archive at all.
    #[cfg(test)]
    pub fn none() -> Self {
        Self { cache: None }
    }

    /// The archive of `cache`.
    pub fn of(cache: CacheDir) -> Self {
        Self { cache: Some(cache) }
    }

    /// Where the archive is, for a watch to follow its rename; nothing is
    /// opened.
    pub fn archive_path(&self) -> Option<PathBuf> {
        self.cache.as_ref().and_then(cache::archive_path)
    }

    /// Whether an archive a reader would take is kept (nothing read).
    pub fn is_kept(&self) -> bool {
        self.cache
            .as_ref()
            .and_then(|cache| cache.open().ok().flatten())
            .is_some_and(|folder| cache::archive_kept(&folder))
    }

    /// The archive, read again unless it is the file `known` stands for.
    pub fn read(&self, known: Option<Stamp>) -> Change {
        let Some(folder) = self
            .cache
            .as_ref()
            .and_then(|cache| cache.open().ok().flatten())
        else {
            return Change::Gone;
        };
        match cache::read_archive(&folder, known) {
            None if cache::archive_present(&folder) => Change::Unreadable,
            None => Change::Gone,
            Some((_, None)) => Change::Same,
            Some((stamp, Some(bytes))) => Change::Read(stamp, archive::read(&bytes)),
        }
    }
}
