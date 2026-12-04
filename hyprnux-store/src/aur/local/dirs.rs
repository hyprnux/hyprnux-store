//! The user's cache folders of a local build, under
//! `<cache>/hyprnux-store/aur/`:
//!
//! ```text
//! build/<base>/           0700, the recipe's files, then makepkg's work
//! pkg/<run>/<node>/       0700, where makepkg writes one node's packages
//! ```
//!
//! Each folder a build uses is made fresh: whatever an earlier build left
//! (a Go module cache is read-only) is removed first. Everything is made
//! under the descriptor of the `aur/` folder, opened without following a
//! link and checked to be the user's and closed to others
//! ([`ensure_private_dir`]); the paths handed to `makepkg` are those
//! folders' own.

use std::fs;
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::input::LocalFile;
use super::LocalError;
use crate::aur::cache::FOLDER as AUR;
use crate::cache_dir::CacheDir;
use crate::ident::AurBase;
use crate::private_dir::{ensure_private_dir, PrivateDirError, TempFile};

const BUILD: &str = "build";
const PKG: &str = "pkg";

/// The cache's `aur/` folder, held open, and the account's home.
#[derive(Debug)]
pub struct BuildDirs {
    aur: OwnedFd,
    aur_path: PathBuf,
    uid: u32,
    home: PathBuf,
}

/// A folder made fresh: where it is, and the descriptor that made it.
#[derive(Debug)]
pub struct Fresh {
    pub path: PathBuf,
    pub fd: OwnedFd,
}

impl BuildDirs {
    /// The folders of `cache`, for the account whose home is `home`.
    /// Blocking: a job thread only.
    pub fn open(cache: &CacheDir, home: &Path) -> Result<Self, LocalError> {
        let folder = cache.open()?.ok_or(LocalError::NoCache)?;
        let aur_path = folder.path().join(AUR);
        let aur = ensure_private_dir(folder.fd(), AUR, folder.uid(), &aur_path)?;
        Ok(Self {
            aur,
            aur_path,
            uid: folder.uid(),
            home: home.to_owned(),
        })
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    /// `build/<base>/`, empty, then `files` written in it (0600, never
    /// following a link).
    pub fn build_folder(&self, base: &AurBase, files: &[LocalFile]) -> Result<Fresh, LocalError> {
        let (parent, parent_path) = self.under_aur(BUILD)?;
        let fresh = fresh_child(&parent, &parent_path, base.as_str(), self.uid)?;
        for file in files {
            TempFile::create(&fresh.fd, file.name.as_str(), &fresh.path, |out, at| {
                out.write_all(&file.bytes)
                    .map_err(|why| PrivateDirError::io("write", at, why))
            })?
            .rename_in()?;
        }
        Ok(fresh)
    }

    /// `pkg/<run>/<node>/`, empty: where one node's packages are written.
    pub fn pkg_folder(&self, run: &str, node: usize) -> Result<Fresh, LocalError> {
        let (parent, parent_path) = self.under_aur(PKG)?;
        let run_path = parent_path.join(run);
        let run_fd = ensure_private_dir(&parent, run, self.uid, &run_path)?;
        fresh_child(&run_fd, &run_path, &node.to_string(), self.uid)
    }

    /// Removes `build/<base>/`, when a build is over with it. Best effort.
    pub fn remove_build(&self, base: &AurBase) {
        remove_tree(&self.aur_path.join(BUILD).join(base.as_str()));
    }

    /// Removes `pkg/<run>/`, when the run is over. Best effort.
    pub fn remove_run(&self, run: &str) {
        remove_tree(&self.aur_path.join(PKG).join(run));
    }

    fn under_aur(&self, name: &str) -> Result<(OwnedFd, PathBuf), LocalError> {
        let path = self.aur_path.join(name);
        let fd = ensure_private_dir(&self.aur, name, self.uid, &path)?;
        Ok((fd, path))
    }
}

/// `name` inside `parent`, removed if it is there and made again, private.
fn fresh_child(
    parent: &OwnedFd,
    parent_path: &Path,
    name: &str,
    uid: u32,
) -> Result<Fresh, LocalError> {
    let path = parent_path.join(name);
    remove_tree(&path);
    let fd = ensure_private_dir(parent, name, uid, &path)?;
    Ok(Fresh { path, fd })
}

/// Removes `path`: a folder with all it holds (each made writable first,
/// as a read-only module cache would stop its removal), or the file or link
/// itself. A link is removed, never followed.
fn remove_tree(path: &Path) {
    fn open_up(dir: &Path) {
        let Ok(meta) = fs::symlink_metadata(dir) else {
            return;
        };
        if !meta.is_dir() {
            return;
        }
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                open_up(&entry.path());
            }
        }
    }
    let result: io::Result<()> = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => {
            open_up(path);
            fs::remove_dir_all(path)
        }
        Ok(_) => fs::remove_file(path),
        Err(_) => Ok(()),
    };
    if let Err(why) = result {
        eprintln!("hyprnux-store: could not remove {}: {why}", path.display());
    }
}

#[cfg(test)]
mod tests;
