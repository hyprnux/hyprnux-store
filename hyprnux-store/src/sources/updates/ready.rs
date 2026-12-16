//! `ready`: the two numbers of `updates.json` the desktop's badge shows.
//!
//! [`split`] is THE function that sorts an update into one of them, and
//! [`ready_counts`] counts what it sorted. The check calls it on the list it
//! just made, and whatever recounts later calls the same one, never copying
//! a count from an older file.
//!
//! The split is deliberately simple: an update counts in `apps` when its
//! package is installed and its entry in pacman's local database lists a
//! desktop launcher (`usr/share/applications/<name>.desktop`, directly in
//! that folder), or when it is a community app's (source `aur`), which is
//! updated on its own line and never with the system, or when it is a
//! Flatpak app's (source `flatpak`: the store lists apps' updates only, and
//! pacman's local database knows nothing of them, so it is never asked);
//! every other update counts in `system`, tools and libraries included. The
//! window's Updates screen splits its list with the same
//! [`split`], so the screen and the desktop's badge never disagree. A
//! finer rule may replace it later with the same contract: two counts, an
//! update in exactly one of them.
//!
//! The local database is read with the bounds the daily, unattended check
//! needs: one `files` entry per update at most, [`MAX_FILES_BYTES`] bytes
//! for each, [`MAX_TOTAL_BYTES`] for all of them, and a read stops at its
//! first launcher. A bound reached, or an entry that is missing, a link or
//! not readable, counts the update as `system`; it never fails the check.
//! The `.desktop` files themselves are never opened.
//!
//! A check that makes no list keeps the last one, and recounts it here over
//! what still waits ([`InstalledLookup`]): an entry whose package is no
//! longer installed at its `from` (updated since, by the store or not) is
//! not counted again.

use std::cell::{Cell, OnceCell};
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::os::fd::OwnedFd;

use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};

use super::file::MAX_UPDATES;
use crate::backend::pacman::syncdb::LocalIndex;
use crate::backend::types::AvailableUpdate;
use crate::backend::SystemRoot;
use crate::ident::{PackageName, SourceId};

/// The bytes of one package's `files` entry read at most.
pub const MAX_FILES_BYTES: u64 = 2 * 1024 * 1024;
/// The bytes read at most from the `files` entries of one check.
pub const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
/// The `files` entries the catalog's pass reads at most: one per installed
/// package it looks at.
pub const CATALOG_FILES_MAX: usize = 8192;

const LAUNCHER_DIR: &str = "usr/share/applications/";
const LAUNCHER_SUFFIX: &str = ".desktop";

/// How many updates are ready, in two kinds. Each is a whole number from
/// 0 to [`MAX_UPDATES`]; a larger count is held at the bound.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ready {
    /// Updates of installed packages that provide a desktop launcher.
    pub apps: u32,
    /// Every other update.
    pub system: u32,
}

impl Ready {
    /// Both counts held to [`MAX_UPDATES`].
    pub fn clamped(apps: usize, system: usize) -> Self {
        let held = |count: usize| u32::try_from(count.min(MAX_UPDATES)).unwrap_or(u32::MAX);
        Self {
            apps: held(apps),
            system: held(system),
        }
    }

    /// Whether both counts are within their range (what a reader requires).
    pub fn in_range(self) -> bool {
        let max = u32::try_from(MAX_UPDATES).unwrap_or(u32::MAX);
        self.apps <= max && self.system <= max
    }
}

/// Whether an installed package provides a desktop launcher.
pub trait DesktopEntryLookup {
    /// `name` installed at `version`: does its local database entry list a
    /// launcher? `false` for any doubt (missing, unreadable, over a bound).
    fn provides_launcher(&self, name: &PackageName, version: &str) -> bool;
}

/// A list of updates in its two kinds, in the list's order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Split<'a> {
    pub apps: Vec<&'a AvailableUpdate>,
    pub system: Vec<&'a AvailableUpdate>,
}

impl Split<'_> {
    /// The two counts of `updates.json`.
    pub fn ready(&self) -> Ready {
        Ready::clamped(self.apps.len(), self.system.len())
    }
}

/// THE rule (module docs): each update in exactly one kind. A community
/// app's and a Flatpak app's update are apps (the lookup is not asked for
/// them: a Flatpak app's id is no pacman package); a pacman update is an app
/// when its local entry lists a launcher; any other is system. The window's
/// Updates screen and the file's counts both come from here.
pub fn split<'a>(updates: &'a [AvailableUpdate], lookup: &dyn DesktopEntryLookup) -> Split<'a> {
    let mut split = Split::default();
    for update in updates {
        let app = match update.source {
            SourceId::Aur | SourceId::Flatpak => true,
            SourceId::Pacman => lookup.provides_launcher(&update.name, &update.from),
            _ => false,
        };
        if app {
            split.apps.push(update);
        } else {
            split.system.push(update);
        }
    }
    split
}

/// The counts of `ready`: [`split`]'s, over the whole list, whatever the
/// file later leaves out for its size or its entry rules.
pub fn ready_counts(updates: &[AvailableUpdate], lookup: &dyn DesktopEntryLookup) -> Ready {
    split(updates, lookup).ready()
}

/// A lookup that finds no launcher: everything counts as `system`.
pub struct NoLaunchers;

impl DesktopEntryLookup for NoLaunchers {
    fn provides_launcher(&self, _: &PackageName, _: &str) -> bool {
        false
    }
}

/// The apps of a list already sorted by [`split`]: an update is an app when
/// the sorted list holds one of that name and version. It lets a caller that
/// holds the two kinds, and not the local database, make the same counts by
/// the same [`split`].
pub struct SortedApps<'a>(pub &'a [AvailableUpdate]);

impl DesktopEntryLookup for SortedApps<'_> {
    fn provides_launcher(&self, name: &PackageName, version: &str) -> bool {
        self.0
            .iter()
            .any(|app| app.name == *name && app.from == version)
    }
}

/// The real lookup: pacman's local database under a [`SystemRoot`], opened
/// once on first use, every step relative to the opened folder and refusing
/// a link.
pub struct LocalLaunchers {
    dir: OnceCell<Option<OwnedFd>>,
    path: std::path::PathBuf,
    files_left: Cell<usize>,
    bytes_left: Cell<u64>,
    per_file: u64,
}

impl LocalLaunchers {
    /// Reads at most one entry per update (a check never lists more than
    /// [`MAX_UPDATES`]), within [`MAX_TOTAL_BYTES`].
    pub fn new(root: &SystemRoot) -> Self {
        Self::bounded(root, MAX_UPDATES, MAX_FILES_BYTES, MAX_TOTAL_BYTES)
    }

    /// [`new`](Self::new) with the three bounds given (a test reaches them).
    pub(super) fn bounded(root: &SystemRoot, files: usize, per_file: u64, total: u64) -> Self {
        Self {
            dir: OnceCell::new(),
            path: root.pacman_local_dir(),
            files_left: Cell::new(files),
            bytes_left: Cell::new(total),
            per_file,
        }
    }

    /// For the catalog's pass over the installed apps: at most
    /// [`CATALOG_FILES_MAX`] entries, within [`MAX_TOTAL_BYTES`].
    pub fn for_catalog(root: &SystemRoot) -> Self {
        Self::bounded(root, CATALOG_FILES_MAX, MAX_FILES_BYTES, MAX_TOTAL_BYTES)
    }

    /// The launcher files (`firefox.desktop`) `name` installed at `version`
    /// lists, in its entry's order, read as [`provides_launcher`] reads
    /// (bounded, no link followed) but to the end of the list. Empty for any
    /// doubt: a missing or unreadable entry, a bound reached.
    ///
    /// [`provides_launcher`]: DesktopEntryLookup::provides_launcher
    pub fn launcher_files(&self, name: &PackageName, version: &str) -> Vec<String> {
        if self.files_left.get() == 0 || self.bytes_left.get() == 0 {
            return Vec::new();
        }
        let Some(file) = self.open_files(name, version) else {
            return Vec::new();
        };
        self.files_left.set(self.files_left.get() - 1);
        let room = self.per_file.min(self.bytes_left.get());
        let mut read = BufReader::new(file.take(room));
        let mut used = 0u64;
        let found = launchers_in(&mut read, &mut used, room);
        self.bytes_left
            .set(self.bytes_left.get().saturating_sub(used));
        found
    }

    fn folder(&self) -> Option<&OwnedFd> {
        self.dir
            .get_or_init(|| {
                rustix::fs::open(
                    &self.path,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .ok()
            })
            .as_ref()
    }

    /// The `files` entry of `<name>-<version>`, opened as a regular file.
    fn open_files(&self, name: &PackageName, version: &str) -> Option<File> {
        // The version is one path component: nothing that walks elsewhere.
        if version.is_empty() || version.contains(['/', '\0']) {
            return None;
        }
        let folder = rustix::fs::openat(
            self.folder()?,
            format!("{}-{version}", name.as_str()),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let fd = rustix::fs::openat(
            &folder,
            "files",
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let file = File::from(fd);
        file.metadata().ok()?.is_file().then_some(file)
    }
}

impl DesktopEntryLookup for LocalLaunchers {
    fn provides_launcher(&self, name: &PackageName, version: &str) -> bool {
        if self.files_left.get() == 0 || self.bytes_left.get() == 0 {
            return false;
        }
        let Some(file) = self.open_files(name, version) else {
            return false;
        };
        self.files_left.set(self.files_left.get() - 1);
        let room = self.per_file.min(self.bytes_left.get());
        let mut read = BufReader::new(file.take(room));
        let mut used = 0u64;
        let found = has_launcher(&mut read, &mut used);
        self.bytes_left
            .set(self.bytes_left.get().saturating_sub(used));
        found
    }
}

/// Whether an installed package is still at a version.
pub trait InstalledLookup {
    /// `name` is installed at exactly `version` (pacman's local database,
    /// which holds the community apps too). `false` for any doubt.
    fn installed_at(&self, name: &PackageName, version: &str) -> bool;
}

/// A test's answer, from a function.
#[cfg(test)]
impl<F: Fn(&PackageName, &str) -> bool> InstalledLookup for F {
    fn installed_at(&self, name: &PackageName, version: &str) -> bool {
        self(name, version)
    }
}

/// The real lookup: pacman's local database under a [`SystemRoot`], read
/// whole on first use as the index reads it ([`LocalIndex::read`]: bounded,
/// links refused, a folder whose `desc` disagrees with its name skipped).
/// A database that cannot be read confirms nothing.
pub struct LocalInstalled {
    root: SystemRoot,
    local: OnceCell<Option<LocalIndex>>,
}

impl LocalInstalled {
    pub fn new(root: &SystemRoot) -> Self {
        Self {
            root: root.clone(),
            local: OnceCell::new(),
        }
    }
}

impl InstalledLookup for LocalInstalled {
    fn installed_at(&self, name: &PackageName, version: &str) -> bool {
        self.local
            .get_or_init(|| LocalIndex::read(&self.root).ok())
            .as_ref()
            .and_then(|local| local.get(name))
            .is_some_and(|record| record.version.as_str() == version)
    }
}

/// Whether the `%FILES%` section of a `files` text lists a launcher, adding
/// the bytes read to `used`. Stops at the first one, at the section's end
/// and at the end of what the reader allows; a read error is no launcher.
fn has_launcher(reader: &mut impl BufRead, used: &mut u64) -> bool {
    let mut in_files = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return false,
            Ok(read) => *used += read as u64,
        }
        // A line the bound cut off is never trusted.
        let Some(text) = line.strip_suffix(b"\n") else {
            return false;
        };
        if text.starts_with(b"%") {
            if in_files {
                return false;
            }
            in_files = text == b"%FILES%";
        } else if in_files {
            // A blank line ends the section.
            if text.is_empty() {
                return false;
            }
            if is_launcher(text) {
                return true;
            }
        }
    }
}

/// Every launcher the `%FILES%` section of a `files` text lists, as the file
/// names (`firefox.desktop`), adding the bytes read to `used`. The whole
/// section is read: a read that stops before its end (an error, a line or
/// the text cut off by `room`, the bytes the reader allows) lists nothing,
/// since a launcher it did not see could change what the caller picks. At
/// most [`LAUNCHERS_MAX`] are kept; more than that lists nothing too.
fn launchers_in(reader: &mut impl BufRead, used: &mut u64, room: u64) -> Vec<String> {
    let mut found = Vec::new();
    let mut in_files = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => {
                // The end of the text: whole only when the bound did not
                // cut it.
                return if in_files && *used < room {
                    found
                } else {
                    Vec::new()
                };
            }
            Err(_) => return Vec::new(),
            Ok(read) => *used += read as u64,
        }
        let Some(text) = line.strip_suffix(b"\n") else {
            return Vec::new();
        };
        if text.starts_with(b"%") {
            if in_files {
                return found;
            }
            in_files = text == b"%FILES%";
        } else if in_files {
            if text.is_empty() {
                return found;
            }
            if let Some(name) = launcher_name(text) {
                if found.len() == LAUNCHERS_MAX {
                    return Vec::new();
                }
                found.push(name.to_string());
            }
        }
    }
}

/// The most launchers one package lists that [`launchers_in`] keeps.
pub const LAUNCHERS_MAX: usize = 64;

/// `usr/share/applications/<name>.desktop`, the name with no `/`.
fn is_launcher(path: &[u8]) -> bool {
    launcher_name(path).is_some()
}

/// The file name of `usr/share/applications/<name>.desktop`: `<name>` with
/// its suffix, no `/`, valid UTF-8.
fn launcher_name(path: &[u8]) -> Option<&str> {
    let rest = path.strip_prefix(LAUNCHER_DIR.as_bytes())?;
    let plain = rest.len() > LAUNCHER_SUFFIX.len()
        && rest.ends_with(LAUNCHER_SUFFIX.as_bytes())
        && !rest.contains(&b'/');
    if plain {
        std::str::from_utf8(rest).ok()
    } else {
        None
    }
}

#[cfg(test)]
mod tests;
