//! The activation folder, `~/.local/state/org.hyprnux.store/activation`,
//! held open by descriptor: every read, write and removal is relative to it.
//!
//! The service writes `state.json` and, after a clean install, the marker
//! `reload.pending`; this program writes `request.json` and `cancel.json`
//! and removes the marker. It starts nothing: the service's path unit does,
//! when `request.json` is there. Everything read here is the person's own
//! and untrusted: a file that is a link, not a regular file, not the
//! person's, writable by others or too large is never read.
//!
//! A request is written whole to a temporary name of its own (exclusive,
//! mode 0600, never through a link), then given its final name by a hard
//! link, which fails when the name is taken: nothing is replaced, so two
//! clicks are one request and the service never reads a part of a file.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;

use crate::places::{DIR_FLAGS, FILE_FLAGS};
use crate::refusal::Refusal;

/// What a page asks for: its existence is the request.
pub const REQUEST: &str = "request.json";
/// A page's cancellation of the run that is going on.
pub const CANCEL: &str = "cancel.json";
/// What the service says.
pub const STATE: &str = "state.json";
/// The service's mark of a clean install: the pages are to be read again.
pub const RELOAD: &str = "reload.pending";

/// The biggest `state.json` read.
pub const STATE_BYTES_MAX: u64 = 64 * 1024;
/// The biggest request or cancellation the service takes; ours are a
/// fraction of it.
pub const REQUEST_BYTES_MAX: u64 = 512;

/// What a read of a name found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken {
    Absent,
    Refused(Refusal),
    Bytes(Vec<u8>),
}

/// What a write of a request did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Put {
    Written,
    /// The name was taken: a request is there already, left as it is.
    AlreadyThere,
}

/// The folder, checked and held open.
#[derive(Debug)]
pub struct Folder {
    fd: OwnedFd,
    /// The user the folder and its files must belong to.
    uid: u32,
}

impl Folder {
    /// `path` (absolute, in its normal form) opened one part at a time from
    /// `/` without following a link, then checked on its descriptor: a
    /// folder of `uid`, closed to the group and others.
    pub fn open(path: &Path, uid: u32) -> Result<Self, Refusal> {
        if !path.is_absolute() {
            return Err(Refusal::NotFolder);
        }
        let mut dir = rustix::fs::open("/", DIR_FLAGS, Mode::empty()).map_err(Refusal::of_open)?;
        for component in path.components() {
            match component {
                std::path::Component::RootDir => {}
                std::path::Component::Normal(name) => {
                    dir = rustix::fs::openat(&dir, name, DIR_FLAGS, Mode::empty())
                        .map_err(Refusal::of_open)?;
                }
                _ => return Err(Refusal::NotFolder),
            }
        }
        let stat = rustix::fs::fstat(&dir).map_err(Refusal::io)?;
        if stat.st_mode & 0o022 != 0 {
            return Err(Refusal::Writable);
        }
        if stat.st_uid != uid {
            return Err(Refusal::Owner);
        }
        Ok(Self { fd: dir, uid })
    }

    /// `name` read, at most `max` bytes, and left where it is.
    pub fn read(&self, name: &str, max: u64) -> Taken {
        let fd = match rustix::fs::openat(&self.fd, name, FILE_FLAGS, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Taken::Absent,
            Err(errno) => return Taken::Refused(Refusal::of_open(errno)),
        };
        let stat = match rustix::fs::fstat(&fd) {
            Ok(stat) => stat,
            Err(errno) => return Taken::Refused(Refusal::io(errno)),
        };
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Taken::Refused(Refusal::NotRegular);
        }
        if stat.st_uid != self.uid {
            return Taken::Refused(Refusal::Owner);
        }
        if stat.st_mode & 0o022 != 0 {
            return Taken::Refused(Refusal::Writable);
        }
        if u64::try_from(stat.st_size).unwrap_or(u64::MAX) > max {
            return Taken::Refused(Refusal::TooLarge);
        }
        // The file may grow after the check: the cap holds anyway.
        let mut bytes = Vec::new();
        match File::from(fd).take(max + 1).read_to_end(&mut bytes) {
            Ok(_) if bytes.len() as u64 > max => Taken::Refused(Refusal::TooLarge),
            Ok(_) => Taken::Bytes(bytes),
            Err(why) => Taken::Refused(Refusal::of_std(&why)),
        }
    }

    /// `bytes` given the name `name`, if no file has it: written in full to
    /// a temporary name beside it, hard-linked to `name`, the temporary
    /// name removed again whatever happened.
    pub fn put(&self, name: &str, bytes: &[u8]) -> Result<Put, Refusal> {
        if bytes.len() as u64 > REQUEST_BYTES_MAX {
            return Err(Refusal::TooLarge);
        }
        let temp = format!(".{name}.new-{}", random_hex()?);
        let fd = rustix::fs::openat(
            &self.fd,
            &temp,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )
        .map_err(Refusal::io)?;
        let result: Result<Put, Refusal> = (|| {
            let mut file = File::from(fd);
            file.write_all(bytes).map_err(|why| Refusal::of_std(&why))?;
            match rustix::fs::linkat(&self.fd, &temp, &self.fd, name, AtFlags::empty()) {
                Ok(()) => Ok(Put::Written),
                Err(Errno::EXIST) => Ok(Put::AlreadyThere),
                Err(errno) => Err(Refusal::io(errno)),
            }
        })();
        let _ = rustix::fs::unlinkat(&self.fd, &temp, AtFlags::empty());
        result
    }

    /// `name` removed; `true` when it was there. Only a name is removed:
    /// a folder of that name stays, and counts as nothing.
    pub fn consume(&self, name: &str) -> bool {
        rustix::fs::unlinkat(&self.fd, name, AtFlags::empty()).is_ok()
    }
}

/// 16 hex digits from `getrandom`: a temporary name no other batch picks.
fn random_hex() -> Result<String, Refusal> {
    let mut bytes = [0u8; 8];
    let mut filled = 0;
    while filled < bytes.len() {
        match rustix::rand::getrandom(&mut bytes[filled..], rustix::rand::GetRandomFlags::empty()) {
            Ok(0) => return Err(Refusal::Io(0)),
            Ok(count) => filled += count,
            Err(Errno::INTR) => {}
            Err(errno) => return Err(Refusal::io(errno)),
        }
    }
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests;
