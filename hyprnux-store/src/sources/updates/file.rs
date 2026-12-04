//! `updates.json`, version 2: the last update check's list, written by the
//! store alone and read by the shell's badge (inotify on the folder; the
//! rename replaces the inode). Advisory: no install path takes a name or a
//! version from it.
//!
//! ```json
//! { "version": 2, "checkedAt": 1759400000, "state": "ok", "copyAsOf": 1759390000,
//!   "ready": { "apps": 3, "system": 309 },
//!   "repos": [ { "repo": "core", "outcome": "not-modified" } ],
//!   "updates": [ { "source": "pacman", "name": "zqxtool", "from": "1.0-1", "to": "1.1-1",
//!                  "repo": "core", "seenAt": 1759400000 } ],
//!   "skipped": 0, "truncated": false, "notifiedAt": 1759400000, "notificationId": 12,
//!   "notificationServer": "<bus id>/:1.42" }
//! ```
//!
//! Never a server, a URL, a proxy or a program's text: names, versions and
//! fixed words, each held to [`entry_text`] when written and again when
//! read. At most [`MAX_UPDATES`] entries and [`MAX_FILE`] bytes.
//! `ready` is the badge's two counts, made by [`ready_counts`] (the one
//! function, see `ready.rs`) over the whole list: the cut that keeps the
//! file within [`MAX_UPDATES`] and [`MAX_FILE`] never touches them.
//! `notifiedAt`, `notificationId` and `notificationServer` belong to the
//! notification (`notify.rs`): a write carries them over untouched, and
//! they are set only after a server answered, in the same write as the
//! list. The list's byte budget leaves room for them at their largest
//! ([`NOTIFICATION_ROOM`]), so setting them never leaves out one more entry.
//!
//! The check is not the only writer: after an update made in the store's
//! window, the window rewrites the file with what still waits
//! ([`UpdatesFile::after_update`]), the check's other fields kept.
//!
//! **Reading** never fails: a file that is missing, not a regular file, a
//! link, not ours or open to others, too large, not version 2 (version 1
//! has no `ready`), with a `ready` count missing or outside 0..=[`MAX_UPDATES`],
//! or with one entry out of the rules reads as absent.
//!
//! **Writing** goes through the shared `private_dir` atomic write: a
//! temporary `.updates.json.tmp-<pid>` made `O_EXCL|O_NOFOLLOW` 0600 in the
//! held folder, written, flushed, renamed over the name (a link there is
//! replaced, never followed), then the folder flushed; the temporary file
//! is removed on any error.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;

use rustix::fs::{FileType, Mode, OFlags};
use serde::{Deserialize, Serialize};

use super::ready::{ready_counts, DesktopEntryLookup, InstalledLookup, Ready, SortedApps};
use crate::backend::types::{AvailableUpdate, Origin, PackageKind};
use crate::ident::{PackageName, RepoName, SourceId, PACKAGE_NAME_MAX};
use crate::private_dir::{private, unlink_if_present, PrivateDirError, TempFile};
use crate::state_dir::StateFolder;

/// The file's name in the state folder.
pub const NAME: &str = "updates.json";
pub const VERSION: u32 = 2;
/// The entries kept at most (a whole Arch system has about 2,000).
pub const MAX_UPDATES: usize = 4096;
/// The file's size at most, checked before it is written and when read.
pub const MAX_FILE: usize = 1024 * 1024;
/// A version's length at most (the database reader's own bound).
const VERSION_MAX: usize = 128;
/// A fixed word's length at most (an outcome, a stage, a cause).
const WORD_MAX: usize = 128;
/// The notification server's identity at most: the bus's id (32 hex
/// digits), a slash and a unique name (at most 255 bytes, the D-Bus bound).
pub const SERVER_MAX: usize = 32 + 1 + 255;
/// The bytes kept free for the three notification fields at their largest.
pub const NOTIFICATION_ROOM: usize = 512;

/// What the last check came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckState {
    /// Checked, with the network when it was needed.
    Ok,
    /// NetworkManager says offline: the list is from the local copy.
    Offline,
    /// A captive portal: the same.
    Portal,
    /// A metered link the settings keep the check off: the same.
    Metered,
    /// Another check, or pacman, held the files: nothing was written.
    Busy,
    /// No list could be made: the previous one is kept.
    Failed,
}

impl CheckState {
    pub fn word(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Offline => "offline",
            Self::Portal => "portal",
            Self::Metered => "metered",
            Self::Busy => "busy",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatesFile {
    pub version: u32,
    pub checked_at: u64,
    pub state: CheckState,
    /// For `failed`: what could not be read, a fixed word.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    /// The oldest database of the copy the list was made from.
    pub copy_as_of: Option<u64>,
    /// How many updates are ready, for the badge (never cut by `truncated`).
    pub ready: Ready,
    pub repos: Vec<RepoEntry>,
    pub updates: Vec<UpdateEntry>,
    /// Entries left out for breaking the rules.
    pub skipped: u32,
    /// Entries left out past [`MAX_UPDATES`] or [`MAX_FILE`].
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notified_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification_id: Option<u32>,
    /// The server that gave `notificationId`: an id means nothing to
    /// another server, or to the same one restarted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification_server: Option<String>,
}

/// What the refresh did to one repository: its name and fixed words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoEntry {
    pub repo: String,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateEntry {
    pub source: String,
    pub name: String,
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// When this `(source, name, to)` was first listed.
    pub seen_at: u64,
}

/// The one rule for a text of the file: not empty, at most `max` bytes,
/// printable ASCII with no space (no control, no bidirectional mark).
pub fn entry_text(text: &str, max: usize) -> bool {
    !text.is_empty() && text.len() <= max && text.bytes().all(|byte| byte.is_ascii_graphic())
}

/// A fixed word (an outcome, a stage, a cause) follows the same rule.
fn word_text(text: &str) -> bool {
    entry_text(text, WORD_MAX)
}

/// A notification server's identity follows it too.
pub fn server_text(text: &str) -> bool {
    entry_text(text, SERVER_MAX)
}

impl UpdateEntry {
    fn valid(&self) -> bool {
        self.source.parse::<SourceId>().is_ok()
            && entry_text(&self.name, PACKAGE_NAME_MAX)
            && entry_text(&self.from, VERSION_MAX)
            && entry_text(&self.to, VERSION_MAX)
            && self
                .repo
                .as_deref()
                .is_none_or(|repo| repo.parse::<RepoName>().is_ok())
    }
}

impl UpdateEntry {
    /// The update this entry lists, as [`ready_counts`] reads one; `None`
    /// when its source or name no longer parses.
    fn as_update(&self) -> Option<AvailableUpdate> {
        Some(AvailableUpdate {
            name: self.name.parse().ok()?,
            source: self.source.parse().ok()?,
            from: self.from.clone(),
            to: self.to.clone(),
            kind: PackageKind::Unknown,
            origin: match &self.repo {
                Some(repo) => Origin::Repo(repo.parse().ok()?),
                None => Origin::None,
            },
        })
    }
}

impl RepoEntry {
    fn valid(&self) -> bool {
        self.repo.parse::<RepoName>().is_ok()
            && word_text(&self.outcome)
            && self.stage.as_deref().is_none_or(word_text)
            && self.cause.as_deref().is_none_or(word_text)
    }
}

/// What this check found, before it meets the previous file.
#[derive(Debug)]
pub struct Found {
    pub state: CheckState,
    pub cause: Option<&'static str>,
    pub copy_as_of: Option<u64>,
    pub repos: Vec<RepoEntry>,
    /// `None` when no list could be made (or not all of it): the previous
    /// one is kept, through [`UpdatesFile::still_waiting`] first.
    pub updates: Option<Vec<AvailableUpdate>>,
}

impl UpdatesFile {
    /// The file to write at `now`: what was `found`, with the previous
    /// file's `seenAt` kept for every `(source, name, to)` it already
    /// listed, and its notification fields carried over. Without a list,
    /// the previous list (and the copy date it was made from) stays: the
    /// caller passes it through [`still_waiting`](Self::still_waiting)
    /// first, so what was updated since is not counted again.
    pub fn next(
        previous: Option<&UpdatesFile>,
        found: Found,
        now: u64,
        launchers: &dyn DesktopEntryLookup,
    ) -> Self {
        let mut skipped = found.repos.iter().filter(|repo| !repo.valid()).count();
        let repos = found.repos.into_iter().filter(RepoEntry::valid).collect();
        let (updates, copy_as_of, truncated, ready) = match found.updates {
            Some(list) => {
                let ready = ready_counts(&list, launchers);
                let seen: HashMap<(&str, &str, &str), u64> = previous
                    .into_iter()
                    .flat_map(|previous| &previous.updates)
                    .map(|known| {
                        (
                            (
                                known.source.as_str(),
                                known.name.as_str(),
                                known.to.as_str(),
                            ),
                            known.seen_at,
                        )
                    })
                    .collect();
                let mut kept = Vec::with_capacity(list.len().min(MAX_UPDATES));
                for update in &list {
                    let mut entry = UpdateEntry {
                        source: update.source.to_string(),
                        name: update.name.as_str().to_string(),
                        from: update.from.clone(),
                        to: update.to.clone(),
                        repo: match &update.origin {
                            Origin::Repo(repo) => Some(repo.as_str().to_string()),
                            _ => None,
                        },
                        seen_at: now,
                    };
                    if !entry.valid() {
                        skipped += 1;
                        continue;
                    }
                    // Kept while the same version is offered: a new `to` is
                    // a new update.
                    let key = (
                        entry.source.as_str(),
                        entry.name.as_str(),
                        entry.to.as_str(),
                    );
                    if let Some(&seen_at) = seen.get(&key) {
                        entry.seen_at = seen_at;
                    }
                    kept.push(entry);
                }
                let truncated = kept.len() > MAX_UPDATES;
                kept.truncate(MAX_UPDATES);
                (kept, found.copy_as_of, truncated, ready)
            }
            None => match previous {
                Some(previous) => (
                    previous.updates.clone(),
                    previous.copy_as_of,
                    previous.truncated,
                    previous.ready,
                ),
                None => (Vec::new(), None, false, Ready::default()),
            },
        };
        Self {
            version: VERSION,
            checked_at: now,
            state: found.state,
            cause: found.cause.map(str::to_string),
            copy_as_of,
            ready,
            repos,
            updates,
            skipped: u32::try_from(skipped).unwrap_or(u32::MAX),
            truncated,
            notified_at: previous.and_then(|previous| previous.notified_at),
            notification_id: previous.and_then(|previous| previous.notification_id),
            notification_server: previous.and_then(|previous| previous.notification_server.clone()),
        }
    }

    /// This file as a check that makes no list keeps it: only the entries
    /// whose package is still installed at their `from` stay (an update
    /// made since, in the store or not, leaves its entry out; so does a
    /// package removed, and any entry the local database cannot confirm).
    /// With nothing left out, `ready` stays the last list's own; otherwise it
    /// is counted again by [`ready_counts`] over what stays (a cut list,
    /// `truncated`, then counts only what it lists). Everything else is
    /// as it was, `seenAt` included.
    pub fn still_waiting(
        &self,
        installed: &dyn InstalledLookup,
        launchers: &dyn DesktopEntryLookup,
    ) -> Self {
        let updates: Vec<UpdateEntry> = self
            .updates
            .iter()
            .filter(|entry| {
                entry
                    .name
                    .parse::<PackageName>()
                    .is_ok_and(|name| installed.installed_at(&name, &entry.from))
            })
            .cloned()
            .collect();
        let ready = if updates.len() == self.updates.len() {
            self.ready
        } else {
            let list: Vec<AvailableUpdate> =
                updates.iter().filter_map(UpdateEntry::as_update).collect();
            ready_counts(&list, launchers)
        };
        Self {
            updates,
            ready,
            ..self.clone()
        }
    }

    /// This file once an update made in the store has run: what still waits,
    /// `apps` and `system` as the store's Updates screen sorts them, with
    /// everything else as the last check left it (`checkedAt`, `state`,
    /// `cause`, `copyAsOf`, `repos` and the notification fields). The list
    /// and its `ready` counts go through [`UpdatesFile::next`], so the
    /// counts are the check's own ([`ready_counts`] over the whole list),
    /// `seenAt` is kept and the size limits apply.
    pub fn after_update(&self, apps: &[AvailableUpdate], system: &[AvailableUpdate]) -> Self {
        let found = Found {
            state: self.state,
            cause: None,
            copy_as_of: self.copy_as_of,
            repos: self.repos.clone(),
            updates: Some(apps.iter().chain(system).cloned().collect()),
        };
        let mut file = Self::next(Some(self), found, self.checked_at, &SortedApps(apps));
        file.cause.clone_from(&self.cause);
        file
    }

    /// The file's bytes, at most [`MAX_FILE`]: entries past what fits
    /// (with [`NOTIFICATION_ROOM`] kept free) are left out, and the file says
    /// it is truncated. The budget is measured without the notification
    /// fields, so a second encode once they are set leaves the list as is.
    pub fn encode(&mut self) -> Result<Vec<u8>, serde_json::Error> {
        if self.len_without_notification()? + NOTIFICATION_ROOM <= MAX_FILE {
            return self.to_bytes();
        }
        self.truncated = true;
        let updates = std::mem::take(&mut self.updates);
        // Compact JSON: the list is its entries joined by commas, so what
        // fits is known from each entry's own length.
        let mut room =
            MAX_FILE.saturating_sub(self.len_without_notification()? + NOTIFICATION_ROOM);
        let mut fits = 0;
        for entry in &updates {
            let len = serde_json::to_vec(entry)?.len() + usize::from(fits > 0);
            if len > room {
                break;
            }
            room -= len;
            fits += 1;
        }
        self.updates = updates;
        self.updates.truncate(fits);
        self.to_bytes()
    }

    /// The encoded length with no notification field.
    fn len_without_notification(&mut self) -> Result<usize, serde_json::Error> {
        let fields = (
            self.notified_at.take(),
            self.notification_id.take(),
            self.notification_server.take(),
        );
        let len = self.to_bytes().map(|bytes| bytes.len());
        (
            self.notified_at,
            self.notification_id,
            self.notification_server,
        ) = fields;
        len
    }

    fn to_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut bytes = serde_json::to_vec(self)?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    /// The file of `folder`, or `None` for any deviation (module docs).
    pub fn read(folder: &StateFolder) -> Option<Self> {
        let bytes = read_bounded(folder.fd(), folder.uid(), NAME, MAX_FILE)?;
        let file: Self = serde_json::from_slice(&bytes).ok()?;
        let valid = file.version == VERSION
            && file.ready.in_range()
            && file.updates.len() <= MAX_UPDATES
            && file.updates.iter().all(UpdateEntry::valid)
            && file.repos.iter().all(RepoEntry::valid)
            && file.cause.as_deref().is_none_or(word_text)
            && file.notification_server.as_deref().is_none_or(server_text);
        valid.then_some(file)
    }

    /// Writes the file into `folder`, atomically (module docs).
    pub fn write(&mut self, folder: &StateFolder) -> Result<(), WriteError> {
        let bytes = self.encode()?;
        if bytes.len() > MAX_FILE {
            return Err(WriteError::TooLarge);
        }
        write_bytes(folder, &bytes, |out, bytes| out.write_all(bytes))
    }

    /// Removes the file from `folder`; no file is fine. Under the folder's
    /// `flock`, the caller's: the window never makes a missing file, so
    /// the badge stays away.
    pub fn remove(folder: &StateFolder) -> Result<(), PrivateDirError> {
        unlink_if_present(folder.fd(), NAME, &folder.path().join(NAME))
    }
}

/// Why the file was not written; the previous one is as it was.
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("the update list cannot be encoded: {0}")]
    Encode(#[from] serde_json::Error),
    #[error("the update list is larger than {MAX_FILE} bytes")]
    TooLarge,
    #[error("{0}")]
    Folder(#[from] PrivateDirError),
}

/// The bytes of file `name` of the state folder when it is a regular file
/// of ours, closed to others, of at most `max` bytes; opened without
/// following a link or waiting on a fifo.
pub(crate) fn read_bounded(dir: &OwnedFd, uid: u32, name: &str, max: usize) -> Option<Vec<u8>> {
    let fd = rustix::fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let stat = rustix::fs::fstat(&fd).ok()?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || !private(&stat, uid)
        || usize::try_from(stat.st_size).map_or(true, |size| size > max)
    {
        return None;
    }
    let mut bytes = Vec::new();
    File::from(fd)
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= max).then_some(bytes)
}

/// `bytes` as the file, through `fill` (a test makes it fail).
fn write_bytes(
    folder: &StateFolder,
    bytes: &[u8],
    fill: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
) -> Result<(), WriteError> {
    write_named(folder, NAME, bytes, fill).map_err(WriteError::Folder)
}

/// `bytes` as file `name` of the state folder, atomically (module docs),
/// through `fill`.
pub(crate) fn write_named(
    folder: &StateFolder,
    name: &str,
    bytes: &[u8],
    fill: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
) -> Result<(), PrivateDirError> {
    let temp =
        TempFile::create::<PrivateDirError>(folder.fd(), name, folder.path(), |out, path| {
            fill(out, bytes).map_err(|e| PrivateDirError::io("write", path, e))
        })?;
    temp.rename_in()?;
    rustix::fs::fsync(folder.fd()).map_err(|e| PrivateDirError::io("flush", folder.path(), e))?;
    Ok(())
}

#[cfg(test)]
mod tests;
