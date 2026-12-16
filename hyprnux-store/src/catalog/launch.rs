//! What « Ouvrir » starts for an installed app: its [`LaunchTarget`], chosen
//! once per snapshot, off the UI thread, so a card knows what its pill says
//! before it is drawn ([`Snapshot::with_launchers`]).
//!
//! The rule, in order, over the app's installed Offerings (pacman's first,
//! as the keys sort):
//!
//! - **A Flatpak app** opens by its ref, in the installation it is
//!   installed in. Nothing is read.
//! - **A pacman package** opens by one launcher file of
//!   `/usr/share/applications` that the package itself lists in the local
//!   database. The file is the one its AppStream component declares
//!   (`<launchable type="desktop-id">`, in order) or that carries the
//!   component's id (`<id>.desktop`), when the package lists it; the choice
//!   is then that file only, and when it is hidden, for another desktop or
//!   runs in a terminal the app has nothing to open. With none of them
//!   listed, the package's one visible launcher; two or none give nothing,
//!   never a guess.
//! - **Anything else** (a terminal app, a tool with no launcher, an app of
//!   the AUR shown read only, an AppImage or a snap) has nothing to open: its
//!   pill says it is installed and still opens its page.
//!
//! A launcher file counts only when it is read as an ordinary file (no link
//! followed, bounded, `catalog::desktop::parse`) and is
//! [`launchable`](DesktopEntry::launchable) and not a terminal app. The names
//! come from untrusted text and pass [`DesktopFileName`] before they name a
//! file. The same checks run again when the app is started
//! (`process_launch.rs`).

use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::PathBuf;

use rustix::fs::{Mode, OFlags};

use super::desktop::{self, DesktopEntry};
use super::{Offering, PackageKey, Status};
use crate::backend::SystemRoot;
use crate::ident::{DesktopFileName, PackageName};
use crate::process::LaunchTarget;
use crate::sources::updates::ready::LocalLaunchers;

/// Where the launcher files and the packages' file lists are read from.
pub trait Launchers {
    /// The launcher files (`firefox.desktop`) the installed package `name` at
    /// `version` lists; empty for any doubt.
    fn package_launchers(&self, name: &PackageName, version: &str) -> Vec<String>;

    /// The entry of one launcher file of the applications folder, read as an
    /// ordinary file; `None` when it is not one, or cannot be read.
    fn entry(&self, file: &DesktopFileName) -> Option<DesktopEntry>;
}

/// The real lookup: pacman's local database and the applications folder
/// under a [`SystemRoot`].
pub struct SystemLaunchers {
    packages: LocalLaunchers,
    applications: PathBuf,
}

impl SystemLaunchers {
    pub fn new(root: &SystemRoot) -> Self {
        Self {
            packages: LocalLaunchers::for_catalog(root),
            applications: root.applications_dir(),
        }
    }
}

impl Launchers for SystemLaunchers {
    fn package_launchers(&self, name: &PackageName, version: &str) -> Vec<String> {
        self.packages.launcher_files(name, version)
    }

    fn entry(&self, file: &DesktopFileName) -> Option<DesktopEntry> {
        let fd: OwnedFd = rustix::fs::open(
            self.applications.join(file.as_str()),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let file = File::from(fd);
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        // One byte more than the reader takes, so a larger file is refused.
        let mut bytes = Vec::new();
        file.take(desktop::MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        desktop::parse(bytes).ok()
    }
}

/// What opens the app whose Offerings are `offerings`, if anything does: see
/// the module.
pub fn resolve(offerings: &[Offering], files: &dyn Launchers) -> Option<LaunchTarget> {
    offerings
        .iter()
        .filter(|offering| offering.is_installed())
        .find_map(|offering| match (&offering.key, &offering.status) {
            #[cfg(feature = "net")]
            (
                PackageKey::Flatpak {
                    installation,
                    flatpak_ref,
                    ..
                },
                _,
            ) => LaunchTarget::flatpak(*installation, flatpak_ref.clone()).ok(),
            (PackageKey::Pacman { name, .. }, Status::Installed { version, .. }) => {
                desktop_launcher(offering, name, version, files).map(LaunchTarget::Desktop)
            }
            _ => None,
        })
}

/// The launcher file of the installed pacman package `name` that opens the
/// app `offering` is, if there is one.
fn desktop_launcher(
    offering: &Offering,
    name: &PackageName,
    version: &str,
    files: &dyn Launchers,
) -> Option<DesktopFileName> {
    let listed: Vec<DesktopFileName> = files
        .package_launchers(name, version)
        .iter()
        .filter_map(|file| file.parse().ok())
        .collect();
    let opens = |file: &DesktopFileName| {
        files
            .entry(file)
            .is_some_and(|entry| entry.launchable() && !entry.terminal)
    };

    // What the component names: its launchables in order, then its id.
    let listing = &offering.listing;
    let mut named: Vec<String> = listing.launchables.clone();
    if let Some(id) = &listing.component {
        named.push(format!("{id}.desktop"));
        if id.as_str().ends_with(".desktop") {
            named.push(id.as_str().to_string());
        }
    }
    let designated: Vec<&DesktopFileName> = named
        .iter()
        .filter_map(|text| listed.iter().find(|file| file.as_str() == text.as_str()))
        .collect();
    if !designated.is_empty() {
        return designated.into_iter().find(|file| opens(file)).cloned();
    }

    let mut visible = listed.iter().filter(|file| opens(file));
    match (visible.next(), visible.next()) {
        (Some(only), None) => Some(only.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
