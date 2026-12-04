//! The pacman backend: the catalog read from the databases, command lines,
//! the private database copy and the plans that come out of them. The
//! processes it starts, through [`crate::process`], are `pacman-conf` (its
//! whole dump) and, with the network, `gpgv` (`sigcheck`); the network reads
//! are the refresh of the private copy and the AppStream package, through
//! the `Net` seam (`net` feature).
//!
//! - [`backend`]: [`PacmanBackend`](backend::PacmanBackend), detection and
//!   the `Backend` and `LocalCatalog` implementations.
//! - [`index`]: the in-memory catalog (search, info, installed packages with
//!   their reason and origin) and the install targets it qualifies.
//! - [`live`]: the thread that rebuilds it when a watched file changes.
//! - [`conf`]: the repositories in `pacman.conf`'s order, with their usage,
//!   and what `IgnorePkg` and `IgnoreGroup` hold back.
//! - [`fnmatch`]: libalpm's reading of those two lists (globs, last match
//!   decides, `!` exceptions).
//! - [`argv`]: [`Argv`] and its two builders. Install is always a full upgrade:
//!   `-Syu` shown, `-Syuw` then `-Su` run by root.
//! - [`helper_run`]: the root helper's commands for one transaction, in order.
//! - [`dbcopy`]: the copy of the sync databases that plans run against.
//! - `refresh`: that copy refreshed from the mirrors (`net` feature), each
//!   new database checked by its repository's `SigLevel`.
//! - `sigcheck`: `gpgv` and pacman's key lists, the check of a refreshed
//!   database and of the AppStream package (`net` feature).
//! - `appstream_fetch`: the AppStream data fetched, checked and unpacked
//!   into the user's cache by the same check (`net` feature).
//! - [`questions`]: pacman's questions turned into refusals (pure parsers).
//! - [`syncdb`]: bounded in-memory readers of the sync and local databases.
//! - [`early_conflict`]: a sure conflict refused at the preview, from them.
//! - [`vercmp`]: pacman's version comparison and dependency check, ported.
//! - [`keyring`]: the outdated-keyring pre-step's checks and steps;
//!   [`keyring_text`], its screens.
//! - [`EstimatedPlan`]: what a plan lists, labelled as an estimate.

#[cfg(feature = "net")]
pub mod appstream_fetch;
pub mod argv;
pub mod backend;
pub mod conf;
mod conf_text;
pub mod dbcopy;
pub mod early_conflict;
mod estimate;
pub mod fnmatch;
pub mod helper_run;
pub mod index;
pub mod keyring;
pub mod keyring_text;
pub mod live;
#[cfg(feature = "net")]
pub mod one_round;
pub mod questions;
#[cfg(feature = "net")]
pub mod refresh;
#[cfg(feature = "net")]
pub mod sigcheck;
pub mod syncdb;
pub mod vercmp;

pub use estimate::{EstimatedPackage, EstimatedPlan, PlanParseError};
