//! The timer drop-in's folder, `$XDG_CONFIG_HOME/systemd/user/
//! hyprnux-store-updates.timer.d/`, behind a seam like `StateDir`:
//! [`UserUnitDir::real`] panics in a test and gives [`UserUnitDir::Refuse`]
//! in a debug build (`seam.rs`, no flag overrides it); a test hands a
//! sandbox standing for `$XDG_CONFIG_HOME`. A refusing seam opens, reads
//! and writes nothing, and never falls back to the real folder.
//!
//! The folder is made and checked by the shared `private_dir` rules (0700,
//! the user's, opened without following a link; its base `systemd/user`
//! the user's and closed to writes by others). The drop-in
//! ([`Schedule::dropin`]) is written beside its name, flushed and renamed
//! into place, 0600; when the schedule is the packaged one it is removed,
//! and the packaged timer applies. A drop-in that already says the same
//! is left alone, so systemd is only reloaded for a real change.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use rustix::fs::{FileType, Mode, OFlags};
use rustix::io::Errno;

use super::schedule::{Schedule, DROPIN_DIR, DROPIN_NAME};
use crate::i18n::language::user_config_home;
use crate::private_dir::{
    open_user_folder, unlink_if_present, PrivateDirError, TempFile, UserFolderError,
};
use crate::seam::{real_decision, RealDecision};

/// The most of an existing drop-in that is read to compare it: ours is
/// under 200 bytes.
const DROPIN_READ_MAX: u64 = 4096;
/// The mode the drop-in is written with.
const DROPIN_MODE: u32 = 0o600;

/// Where the timer's drop-in goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserUnitDir {
    /// Under `$XDG_CONFIG_HOME` (else `~/.config`), from
    /// [`UserUnitDir::real`] only, in a release build.
    Real,
    /// A folder standing for `$XDG_CONFIG_HOME`, for tests.
    #[cfg(test)]
    Sandbox(PathBuf),
    /// Nothing is opened, read or written.
    Refuse,
}

/// Why the drop-in could not be put in place.
#[derive(Debug, thiserror::Error)]
pub enum UnitDirError {
    #[error("no config folder: XDG_CONFIG_HOME and HOME are not usable")]
    Unset,
    #[error(transparent)]
    Folder(#[from] UserFolderError),
    #[error(transparent)]
    File(#[from] PrivateDirError),
}

impl UnitDirError {
    /// A fixed word for the report.
    pub fn word(&self) -> &'static str {
        match self {
            Self::Unset => "unset",
            Self::Folder(UserFolderError::UntrustedBase { .. }) => "untrusted-base",
            // The folder step finds a folder open to others or a link at
            // its name; the file step never does, but says the same.
            Self::Folder(UserFolderError::Private(PrivateDirError::NotPrivate { .. }))
            | Self::File(PrivateDirError::NotPrivate { .. }) => "not-private",
            Self::Folder(_) => "folder",
            Self::File(_) => "io",
        }
    }
}

/// What [`UserUnitDir::apply`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    Written,
    Removed,
    /// The drop-in already said this (or there is none and none is
    /// needed): nothing was written.
    Unchanged,
    /// The refusing seam: nothing was opened.
    Refuse,
}

impl Applied {
    pub fn word(self) -> &'static str {
        match self {
            Self::Written => "written",
            Self::Removed => "removed",
            Self::Unchanged => "unchanged",
            Self::Refuse => "refuse",
        }
    }

    /// Whether systemd must read its units again.
    pub fn changed(self) -> bool {
        matches!(self, Self::Written | Self::Removed)
    }
}

impl UserUnitDir {
    /// The real folder, in a release build. Panics in a test; a debug build
    /// gets [`UserUnitDir::Refuse`] (no override exists).
    pub fn real() -> Self {
        match real_decision(cfg!(test), cfg!(debug_assertions)) {
            RealDecision::Panic => {
                panic!("UserUnitDir::real() in a test: use UserUnitDir::Refuse or a sandbox")
            }
            RealDecision::Refuse => Self::Refuse,
            RealDecision::Real => Self::Real,
        }
    }

    /// `systemd/user` under the config base; `None` for the refusing seam.
    fn units_base(&self) -> Result<Option<PathBuf>, UnitDirError> {
        let config = match self {
            Self::Real => user_config_home().ok_or(UnitDirError::Unset)?,
            #[cfg(test)]
            Self::Sandbox(base) => base.clone(),
            Self::Refuse => return Ok(None),
        };
        if !hyprnux_appearance::xdg::is_usable(&config) {
            return Err(UnitDirError::Unset);
        }
        Ok(Some(config.join("systemd/user")))
    }

    /// Puts `schedule`'s drop-in in place, or removes it when the schedule
    /// is the packaged one.
    pub fn apply(&self, schedule: &Schedule) -> Result<Applied, UnitDirError> {
        let Some(base) = self.units_base()? else {
            return Ok(Applied::Refuse);
        };
        let uid = rustix::process::geteuid().as_raw();
        let (folder, fd) = open_user_folder(&base, DROPIN_DIR, uid)?;
        let path = folder.join(DROPIN_NAME);
        let existing = read_existing(&fd, &path)?;
        if schedule.is_default() {
            if existing.is_none() {
                return Ok(Applied::Unchanged);
            }
            unlink_if_present(&fd, DROPIN_NAME, &path)?;
            return Ok(Applied::Removed);
        }
        let text = schedule.dropin();
        if existing.as_deref() == Some(text.as_bytes()) {
            return Ok(Applied::Unchanged);
        }
        let file = TempFile::create(&fd, DROPIN_NAME, &folder, |out: &mut File, path| {
            out.write_all(text.as_bytes())
                .map_err(|e| PrivateDirError::io("write", path, e))
        })?;
        file.rename_in()?;
        Ok(Applied::Written)
    }
}

/// The drop-in's bytes when it is ours as written: a regular file of the
/// user's, 0600, small. Anything else (missing, a link, another mode, too
/// large) is `None`: it is replaced, a rename never follows a link.
fn read_existing(dir: &OwnedFd, path: &Path) -> Result<Option<Vec<u8>>, PrivateDirError> {
    let fd = match rustix::fs::openat(
        dir,
        DROPIN_NAME,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT | Errno::LOOP) => return Ok(None),
        Err(errno) => return Err(PrivateDirError::io("open", path, errno)),
    };
    let stat = rustix::fs::fstat(&fd).map_err(|e| PrivateDirError::io("inspect", path, e))?;
    let ours = FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
        && stat.st_uid == rustix::process::geteuid().as_raw()
        && stat.st_mode & 0o777 == DROPIN_MODE
        && (stat.st_size as u64) <= DROPIN_READ_MAX;
    if !ours {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    File::from(fd)
        .take(DROPIN_READ_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|e: io::Error| PrivateDirError::io("read", path, e))?;
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests;
