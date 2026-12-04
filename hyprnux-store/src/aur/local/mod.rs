//! The AUR install of a person's own account: the recipe they read is built
//! by `makepkg` as themselves, and what it made is installed by the root
//! helper's `install_local` once they confirmed that very file.
//!
//! Nothing here runs as root and nothing here runs a recipe: this is the
//! data and the files around the run.
//!
//! - [`input`]: what the review hands the run: each recipe's files read
//!   again, in the order to build them, and the repository packages they
//!   need.
//! - [`dirs`]: the folders of the user's cache the build uses
//!   (`aur/build/<base>/`, `aur/pkg/<run>/<node>/`), private and fresh.
//! - [`built`]: what a build made, opened without following a link, as a
//!   regular file, hashed and read once ([`check_package`](crate::aurcheck::package::check_package))
//!   for what the person confirms.
//! - [`install`]: the seam the confirmed file leaves through: one call
//!   that streams it to the root helper.

pub mod built;
pub mod dirs;
#[cfg(test)]
pub(crate) mod fixture;
pub mod input;
pub mod install;

/// Why a local build or its install did not go on.
#[derive(Debug, thiserror::Error)]
pub enum LocalError {
    /// No private cache folder to build in (a refusing seam, or no home).
    #[error("no cache folder to build in")]
    NoCache,
    #[error(transparent)]
    Cache(#[from] crate::cache_dir::CacheDirError),
    #[error(transparent)]
    Folder(#[from] crate::private_dir::PrivateDirError),
    /// A path the build would use is not a plain absolute one.
    #[error(transparent)]
    Path(#[from] crate::process::MakepkgRefused),
}
