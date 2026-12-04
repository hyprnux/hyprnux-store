//! The app's entry points to the local database: `<root>/var/lib/pacman/local`
//! opened under a [`SystemRoot`], then read as `local.rs` reads an opened
//! folder. The root helper opens the folder its own way and does not
//! include this file.

use std::path::PathBuf;

use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;

use super::{DbReadError, DbReadKind, LocalIndex, MAX_LIST_ITEMS};
use crate::backend::SystemRoot;

impl LocalIndex {
    /// Reads `<root>/var/lib/pacman/local`, read-only. Every step is
    /// relative to an opened directory and refuses a link: the folder, each
    /// package folder and each `desc`. A package folder with no readable
    /// `desc` is skipped and counted, and so is one whose `%NAME%` and
    /// `%VERSION%` are not its folder's name (libalpm takes the identity from
    /// the folder). A missing local folder is an error.
    pub fn read(root: &SystemRoot) -> Result<Self, DbReadError> {
        Self::read_bounded(root, MAX_LIST_ITEMS, false)
    }

    /// [`read`](Self::read), and also each package's
    /// [`PackageDetails`](super::PackageDetails) (versioned provisions,
    /// constrained conflicts): what the keyring pre-step checks against. The
    /// records are exactly those of [`read`](Self::read); a package whose
    /// details are not usable has none ([`details`](Self::details) is
    /// `None`), which can only make a check fail closed. The list items of
    /// both readings count against one bound.
    pub fn read_with_details(root: &SystemRoot) -> Result<Self, DbReadError> {
        Self::read_bounded(root, MAX_LIST_ITEMS, true)
    }

    /// [`read`](Self::read), and also each package's
    /// [`LocalFacts`](super::LocalFacts): its summary, installed size and
    /// install reason, what the store's lists show. The records are exactly
    /// those of [`read`](Self::read); a package whose facts cannot be taken
    /// is still listed, with none. `files` is not opened.
    pub fn read_for_catalog(root: &SystemRoot) -> Result<Self, DbReadError> {
        Self::read_inner(root, MAX_LIST_ITEMS, false, true)
    }

    /// [`read`](Self::read) with the list item bound lowered, so a test can
    /// reach it.
    pub(super) fn read_bounded(
        root: &SystemRoot,
        max_items: usize,
        with_details: bool,
    ) -> Result<Self, DbReadError> {
        Self::read_inner(root, max_items, with_details, false)
    }

    /// Opens the folder without following a link, then reads it; `pub(super)`
    /// so a test can lower the bound with the facts read.
    pub(super) fn read_inner(
        root: &SystemRoot,
        max_items: usize,
        with_details: bool,
        with_facts: bool,
    ) -> Result<Self, DbReadError> {
        let dir: PathBuf = root.pacman_local_dir();
        let dir_fd = rustix::fs::open(
            &dir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|errno| {
            let kind = match errno {
                Errno::LOOP | Errno::NOTDIR => DbReadKind::NotRegularFile,
                other => DbReadKind::Io(other.into()),
            };
            DbReadError::new(dir.clone(), kind)
        })?;
        Self::read_dir(dir_fd, dir, max_items, with_details, with_facts)
    }
}
