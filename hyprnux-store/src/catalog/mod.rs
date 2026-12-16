//! The catalog layer: what the store shows, above the backends. Free of
//! iced and of the network, and it starts no process (it only holds the
//! typed `LaunchTarget` of the process seam; design: `docs/architecture.md`
//! section 2b, model: `docs/catalog-model.md`), so a `core` crate can be
//! split out later.
//!
//! - [`appstream`]: the bounded reader of AppStream collections, into
//!   [`appstream::Component`]s.
//! - `budget`: the bytes the catalog keeps, bounded across its sources.
//! - [`categories`]: the store's ten categories, from the freedesktop ones.
//! - [`check`]: `--check-catalog`, the catalog's counts as JSON.
//! - [`classify`]: the [`Kind`] of a package (application, tool or system
//!   component) and the rule that decided, from [`classify::Signals`].
//! - [`community`]: the AUR's apps, shown in a search (Advanced, or Basic
//!   with `sources.aur.enabled` on) while the AUR is shown
//!   (`sources.aur.browse` or `sources.aur.enabled`), apart from the
//!   catalog's own items.
//! - [`desktop`]: the bounded reader of one desktop file's text, into the
//!   facts the classifier needs.
//! - [`editorial`]: the bounded reader of the Hyprnux team's editorial file
//!   (picks, starters, new apps) and its matcher on the catalog's items.
//! - `flatpak_source` and `flatpak_link` (with `net`): the AppStream data of
//!   the person's Flatpak remotes, read from their installation, and its apps
//!   joined to the catalog's.
//! - [`key`]: [`PackageKey`], what one package is in its source.
//! - [`launch`]: what « Ouvrir » starts for an installed app: its launcher
//!   file or Flatpak ref, chosen once per snapshot ([`snapshot::Snapshot::with_launchers`]).
//! - [`license`]: the classifier of a package's license entries (SPDX
//!   expressions and legacy names) into a short text and a free / non free /
//!   unknown verdict, never guessing free.
//! - [`link`]: an app's community version, the AUR packages joined to a
//!   catalog app by name and upstream URL.
//! - [`listing`]: the pure sort and filters of a list of items (A–Z, recently
//!   updated, free software only, by source), with the counts the filters
//!   window and the « no result » page need.
//! - [`localized`]: [`Lang`] and [`Localized`], text per language with
//!   fallback.
//! - [`merge`]: pacman's packages joined with the components that name
//!   them, into classified [`merge::Entry`]s.
//! - [`model`]: the [`Offering`] (one package in one source, the atom) and
//!   the [`App`] (a grouping of Offerings, nothing more).
//! - [`prefer`]: [`SourceOrder`] and [`prefer::main_offering`], which Offering the
//!   main button follows.
//! - [`search`]: the search index: [`search::SearchDoc`]s in, typo-tolerant
//!   ranked results out, apps and tools apart from system components.
//! - [`snapshot`]: the catalog in one language, read-only, and the thread
//!   that builds it again when pacman's packages or the language change.
//! - [`source`]: which AppStream data is read, the system's or the newer
//!   tree of the user's cache, catalogs and icons from the same one.
//! - `suggest` (with `net`): a Flathub app and a catalog app that may be
//!   one app by name and upstream, suggested in Advanced, never merged.
//! - [`swcatalog`]: the bounded reader of the distribution's AppStream
//!   folder, one collection per repository.

pub mod appstream;
pub mod budget;
pub mod categories;
pub mod check;
pub mod classify;
pub mod community;
pub mod desktop;
pub mod editorial;
#[cfg(feature = "net")]
pub mod flatpak_link;
#[cfg(feature = "net")]
pub mod flatpak_source;
pub mod key;
pub mod launch;
pub mod license;
pub mod link;
pub mod listing;
pub mod localized;
pub mod merge;
pub mod model;
pub mod prefer;
pub mod search;
pub mod snapshot;
pub mod source;
#[cfg(feature = "net")]
pub mod suggest;
pub mod swcatalog;
pub mod watch;

#[cfg(test)]
mod tests;

pub use key::PackageKey;
pub use localized::{Lang, Localized};
pub use model::{App, AppError, Block, Kind, Listing, Offering, Shot, Status};
pub use prefer::SourceOrder;
