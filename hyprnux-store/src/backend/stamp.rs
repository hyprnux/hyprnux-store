//! What a file is on disk, as `fstat` names it: the one stamp the sync
//! index cache keys on and a plan's [`DbFingerprint`](super::transaction::DbFingerprint)
//! hashes.
//!
//! A [`FileStamp`] is the file's identity (device and inode), its size, and
//! its modification and change times in nanoseconds. The change time is the
//! kernel's own: `dbcopy` gives the copy the system file's modification time
//! (the mirror's `Last-Modified`), but nothing can set the change time back.
//! So a file replaced by rename changes its inode, and one rewritten in place
//! changes its change time, even with the same size and modification time.
//! The kernel may stamp the change time at a coarse tick: a rewrite within
//! the tick of a stamp is seen at the next change.
//!
//! A stamp is only taken on a file opened without following a link, and it
//! must be a regular file ([`FileStamp::of`]) or a folder
//! ([`FileStamp::of_folder`], for the root helper's fingerprint of pacman's
//! local database).

use std::io;
use std::os::fd::AsFd;
use std::path::Path;

use rustix::fs::{fstat, open, openat, FileType, Mode, OFlags, Stat};

/// The flags a stamped file is opened with. Only stat'ed: `NONBLOCK` and
/// `NOCTTY` keep a pipe or a device from waiting, and the type is checked
/// after.
const STAMP_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);

/// A file or folder as `fstat` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Identity {
    device: u64,
    inode: u64,
}

impl Identity {
    /// The identity of an open file or folder.
    pub fn of(fd: &impl AsFd) -> io::Result<Self> {
        Ok(Self::from_stat(&fstat(fd)?))
    }

    fn from_stat(stat: &Stat) -> Self {
        Self {
            device: stat.st_dev,
            inode: stat.st_ino,
        }
    }
}

/// What a regular file was when it was stamped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileStamp {
    id: Identity,
    size: i128,
    /// Seconds and nanoseconds, in one number.
    modified_ns: i128,
    /// The same, for the last change of the file or its metadata.
    changed_ns: i128,
}

impl FileStamp {
    /// The stamp of `name` in the open folder `dir`.
    pub fn at(dir: &impl AsFd, name: &str) -> io::Result<Self> {
        Self::of(&openat(dir, name, STAMP_FLAGS, Mode::empty())?)
    }

    /// The stamp of the file at `path`; its last component is not followed
    /// if it is a link.
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::of(&open(path, STAMP_FLAGS, Mode::empty())?)
    }

    /// The stamp of an open file; anything but a regular file is refused.
    pub fn of(fd: &impl AsFd) -> io::Result<Self> {
        Self::of_kind(fd, FileType::RegularFile, "not a regular file")
    }

    /// The stamp of an open folder; anything but a folder is refused. Its
    /// change time moves when an entry is added, removed or renamed.
    pub fn of_folder(fd: &impl AsFd) -> io::Result<Self> {
        Self::of_kind(fd, FileType::Directory, "not a folder")
    }

    fn of_kind(fd: &impl AsFd, kind: FileType, refused: &'static str) -> io::Result<Self> {
        let stat = fstat(fd)?;
        if FileType::from_raw_mode(stat.st_mode) != kind {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, refused));
        }
        Ok(Self {
            id: Identity::from_stat(&stat),
            size: i128::from(stat.st_size),
            modified_ns: i128::from(stat.st_mtime) * 1_000_000_000 + i128::from(stat.st_mtime_nsec),
            changed_ns: i128::from(stat.st_ctime) * 1_000_000_000 + i128::from(stat.st_ctime_nsec),
        })
    }

    /// The stamp as bytes, every field at a fixed width, for a hash.
    pub fn to_bytes(self) -> [u8; 64] {
        let mut bytes = [0u8; 64];
        bytes[..8].copy_from_slice(&self.id.device.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.id.inode.to_le_bytes());
        bytes[16..32].copy_from_slice(&self.size.to_le_bytes());
        bytes[32..48].copy_from_slice(&self.modified_ns.to_le_bytes());
        bytes[48..].copy_from_slice(&self.changed_ns.to_le_bytes());
        bytes
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::test_support::Scratch;

    #[test]
    fn a_stamp_is_taken_on_a_regular_file_only_and_never_through_a_link() {
        let scratch = Scratch::new("stamp-kinds");
        let file = scratch.path().join("core.db");
        fs::write(&file, b"database").unwrap();
        let stamp = FileStamp::open(&file).unwrap();
        assert_eq!(stamp.size, 8);
        assert_eq!(FileStamp::open(&file).unwrap(), stamp);

        let link = scratch.path().join("link.db");
        symlink(&file, &link).unwrap();
        assert!(FileStamp::open(&link).is_err());
        assert!(FileStamp::open(scratch.path()).is_err());
        assert!(FileStamp::open(&scratch.path().join("missing.db")).is_err());

        let dir = fs::File::open(scratch.path()).unwrap();
        assert_eq!(FileStamp::at(&dir, "core.db").unwrap(), stamp);
        assert!(FileStamp::at(&dir, "link.db").is_err());
        assert_ne!(Identity::of(&dir).unwrap(), stamp.id);
    }

    #[test]
    fn a_folder_stamp_is_taken_on_a_folder_only() {
        let scratch = Scratch::new("stamp-folder");
        let dir = fs::File::open(scratch.path()).unwrap();
        let stamp = FileStamp::of_folder(&dir).unwrap();
        assert_eq!(stamp.id, Identity::of(&dir).unwrap());
        assert!(FileStamp::of(&dir).is_err());
        let file = scratch.path().join("desc");
        fs::write(&file, b"x").unwrap();
        assert!(FileStamp::of_folder(&fs::File::open(&file).unwrap()).is_err());
        // An entry added moves the folder's stamp.
        assert_ne!(FileStamp::of_folder(&dir).unwrap(), stamp);
    }

    #[test]
    fn every_field_reaches_the_bytes() {
        let base = FileStamp {
            id: Identity {
                device: 1,
                inode: 2,
            },
            size: 3,
            modified_ns: 4,
            changed_ns: 5,
        };
        let changed = [
            FileStamp {
                id: Identity {
                    device: 9,
                    inode: 2,
                },
                ..base
            },
            FileStamp {
                id: Identity {
                    device: 1,
                    inode: 9,
                },
                ..base
            },
            FileStamp { size: 9, ..base },
            FileStamp {
                modified_ns: 9,
                ..base
            },
            FileStamp {
                changed_ns: 9,
                ..base
            },
        ];
        for other in changed {
            assert_ne!(other.to_bytes(), base.to_bytes(), "{other:?}");
        }
    }
}
