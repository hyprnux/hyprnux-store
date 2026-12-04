//! The container's files, as the stage program touches them: every path
//! is fixed text plus checked one-component names, opened below a base
//! (`/` in a container, a sandbox in the tests), the last component never
//! through a link.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;

use rustix::fs::{FileType, Mode, OFlags};
use sha2::{Digest, Sha256};

use super::StageError;
use crate::ident::Sha256Hex;

/// One read or copy chunk.
const CHUNK: usize = 1 << 20;

/// The container's root.
#[derive(Debug, Clone)]
pub struct Tree {
    base: PathBuf,
}

impl Tree {
    pub fn new(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    /// `path` (absolute in the container) below the base.
    pub fn path(&self, path: &str) -> PathBuf {
        self.base.join(path.trim_start_matches('/'))
    }

    pub fn exists(&self, path: &str) -> bool {
        std::fs::symlink_metadata(self.path(path)).is_ok()
    }

    /// A new folder, `mode`, never one already there.
    pub fn mkdir(&self, path: &str, mode: u32) -> Result<(), StageError> {
        std::fs::DirBuilder::new()
            .mode(mode)
            .create(self.path(path))
            .map_err(|why| StageError::io(path, why))?;
        // The umask is not ours to trust.
        rustix::fs::chmod(self.path(path), Mode::from_raw_mode(mode))
            .map_err(|why| StageError::io(path, why.into()))
    }

    /// A folder, made when missing (`/etc/makepkg.conf.d` may be).
    pub fn ensure_dir(&self, path: &str, mode: u32) -> Result<(), StageError> {
        match std::fs::symlink_metadata(self.path(path)) {
            Ok(meta) if meta.file_type().is_dir() => Ok(()),
            Ok(_) => Err(StageError::Layout(path.to_string())),
            Err(_) => self.mkdir(path, mode),
        }
    }

    /// A new file with `bytes`, `mode`, never through a link or over one.
    pub fn write_new(&self, path: &str, bytes: &[u8], mode: u32) -> Result<(), StageError> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .custom_flags(libc_nofollow())
            .open(self.path(path))
            .map_err(|why| StageError::io(path, why))?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|why| StageError::io(path, why))
    }

    /// A regular file, never through a link: its descriptor and size.
    pub fn open_regular(&self, path: &str) -> Result<(OwnedFd, u64), StageError> {
        let fd = rustix::fs::open(
            self.path(path),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|why| StageError::io(path, why.into()))?;
        let stat = rustix::fs::fstat(&fd).map_err(|why| StageError::io(path, why.into()))?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(StageError::Layout(path.to_string()));
        }
        Ok((fd, stat.st_size as u64))
    }

    /// A regular file's bytes, at most `max`.
    pub fn read_capped(&self, path: &str, max: u64) -> Result<Vec<u8>, StageError> {
        let (fd, size) = self.open_regular(path)?;
        if size > max {
            return Err(StageError::Layout(path.to_string()));
        }
        let mut bytes = Vec::new();
        File::from(fd)
            .take(max + 1)
            .read_to_end(&mut bytes)
            .map_err(|why| StageError::io(path, why))?;
        if bytes.len() as u64 > max {
            return Err(StageError::Layout(path.to_string()));
        }
        Ok(bytes)
    }

    /// A regular file's sha256, never through a link.
    pub fn sha256(&self, path: &str) -> Result<Sha256Hex, StageError> {
        let (fd, _) = self.open_regular(path)?;
        let mut file = File::from(fd);
        let mut hasher = Sha256::new();
        let mut chunk = vec![0u8; CHUNK];
        loop {
            let read = file
                .read(&mut chunk)
                .map_err(|why| StageError::io(path, why))?;
            if read == 0 {
                break;
            }
            hasher.update(&chunk[..read]);
        }
        Ok(Sha256Hex::from_bytes(hasher.finalize().into()))
    }

    /// Copies the regular file `from` to the new file `to` (exactly
    /// `mode`), hashing on the way: its size and sha256.
    pub fn copy(&self, from: &str, to: &str, mode: u32) -> Result<(u64, Sha256Hex), StageError> {
        let (fd, _) = self.open_regular(from)?;
        let mut input = File::from(fd);
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .custom_flags(libc_nofollow())
            .open(self.path(to))
            .map_err(|why| StageError::io(to, why))?;
        rustix::fs::fchmod(&output, Mode::from_raw_mode(mode))
            .map_err(|why| StageError::io(to, why.into()))?;
        let mut hasher = Sha256::new();
        let mut chunk = vec![0u8; CHUNK];
        let mut size = 0u64;
        loop {
            let read = input
                .read(&mut chunk)
                .map_err(|why| StageError::io(from, why))?;
            if read == 0 {
                break;
            }
            hasher.update(&chunk[..read]);
            output
                .write_all(&chunk[..read])
                .map_err(|why| StageError::io(to, why))?;
            size += read as u64;
        }
        output.sync_all().map_err(|why| StageError::io(to, why))?;
        Ok((size, Sha256Hex::from_bytes(hasher.finalize().into())))
    }

    /// The names in a folder, never through a link, sorted.
    pub fn names(&self, dir: &str) -> Result<Vec<String>, StageError> {
        let fd = rustix::fs::open(
            self.path(dir),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|why| StageError::io(dir, why.into()))?;
        let mut names = Vec::new();
        for entry in
            rustix::fs::Dir::read_from(fd.as_fd()).map_err(|why| StageError::io(dir, why.into()))?
        {
            let entry = entry.map_err(|why| StageError::io(dir, why.into()))?;
            let name = entry.file_name().to_bytes();
            if name == b"." || name == b".." {
                continue;
            }
            let name = String::from_utf8(name.to_vec())
                .map_err(|_| StageError::Layout(format!("{dir}: a name not UTF-8")))?;
            names.push(name);
        }
        names.sort();
        Ok(names)
    }
}

/// `O_NOFOLLOW` for `OpenOptions`.
fn libc_nofollow() -> i32 {
    OFlags::NOFOLLOW.bits() as i32
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::test_support::Scratch;

    #[test]
    fn files_are_new_regular_and_never_through_a_link() {
        let scratch = Scratch::new("stage-tree");
        let tree = Tree::new(scratch.path());
        tree.mkdir("/dir", 0o750).unwrap();
        assert!(tree.mkdir("/dir", 0o750).is_err());
        tree.write_new("/dir/a", b"abc", 0o640).unwrap();
        assert!(tree.write_new("/dir/a", b"x", 0o640).is_err());
        assert_eq!(tree.read_capped("/dir/a", 3).unwrap(), b"abc");
        assert!(tree.read_capped("/dir/a", 2).is_err());
        let (size, sum) = tree.copy("/dir/a", "/dir/b", 0o666).unwrap();
        assert_eq!(size, 3);
        let mode = fs::metadata(scratch.path().join("dir/b"))
            .unwrap()
            .permissions();
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&mode) & 0o7777,
            0o666
        );
        assert_eq!(sum, tree.sha256("/dir/b").unwrap());
        assert_eq!(
            sum.to_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        fs::write(scratch.path().join("target"), b"secret").unwrap();
        std::os::unix::fs::symlink("/target", scratch.path().join("dir/link")).unwrap();
        std::os::unix::fs::symlink(scratch.path().join("target"), scratch.path().join("abs"))
            .unwrap();
        for read in ["/dir/link", "/abs"] {
            assert!(tree.read_capped(read, 100).is_err(), "{read}");
            assert!(tree.sha256(read).is_err(), "{read}");
        }
        assert!(tree.write_new("/abs", b"x", 0o600).is_err());
        assert_eq!(fs::read(scratch.path().join("target")).unwrap(), b"secret");
        assert!(tree.read_capped("/dir", 100).is_err());
        assert_eq!(tree.names("/dir").unwrap(), ["a", "b", "link"]);
    }
}
