//! App icons from the local icon theme, else from the catalog's cached
//! icons, iced-free: an `Icon=` value, cached icons and a pixel size in, a
//! bitmap or "missing" out, drawn off the caller's thread, cached and kept
//! current by inotify. Local files only: no network, no process (remote
//! icons are never read).
//!
//! - `service.rs`: [`IconService`], the workers, the request queue and the
//!   bounds ([`MAX_ENTRIES`], [`MAX_BYTES`], [`MAX_QUEUE`]).
//! - `catalog.rs`: [`CatalogIcons`], AppStream's cached icons of an app
//!   that is not installed, read by file descriptor from one trust root.
//! - `cache.rs`: the LRU bounded by entries and bytes.
//! - `watch.rs`: the thread that follows the folders by inotify and clears
//!   the cache on a change.
//! - `dirs.rs`: the theme name and the folders, as hyprnux-settings reads
//!   them (the user's `iconTheme` of the `appearance` store).
//!
//! Every icon is untrusted (a `.desktop` file, a theme and a package chose
//! it): the lookup and the drawing are hyprnux-icons', and only its
//! `render_bounded` is used. `src/ui/icons.rs` turns a bitmap into an iced
//! image and an icon into a widget.

mod cache;
pub mod catalog;
mod dirs;
mod service;
mod watch;

pub use catalog::CatalogIcons;
pub use dirs::{desktop_theme, IconDirs};
pub use service::{Answer, IconService, MAX_SIZE};
