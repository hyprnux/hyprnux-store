//! The reviewed recipes, kept in the user's cache so that the build sends
//! the files read again, never a copy held since the review
//! (`docs/privileged-helper.md` 9.4, « pinning the recipe »).
//!
//! ```text
//! <cache>/hyprnux-store/aur/recipes/        0700
//!     <base>/                               0700, one per reviewed base
//!         PKGBUILD, .SRCINFO, ...           0600, the snapshot's files
//! ```
//!
//! [`keep`] writes each file beside its name (`O_EXCL | O_NOFOLLOW`, 0600),
//! flushed and renamed in, and removes the files of an earlier review the
//! new one does not have. [`read_again`] opens a file without following a
//! link and takes it only as a regular file of the user's that others
//! cannot write, within the recipe file cap. What it reads counts only
//! when its sha256 is the reviewed one: the caller compares.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::PathBuf;

use rustix::fs::{AtFlags, FileType, Mode, OFlags};

use super::cache::FOLDER;
use super::snapshot::SnapshotFile;
use crate::cache_dir::CacheFolder;
use crate::helper::aur::protocol::RECIPE_FILE_MAX_BYTES;
use crate::ident::{AurBase, RecipeFileName};
use crate::private_dir::{ensure_private_dir, open_private_dir, PrivateDirError, TempFile};

/// The folder of the reviewed recipes, under `aur/`.
pub const RECIPES: &str = "recipes";

/// Keeps `files` as the reviewed recipe of `base`.
pub fn keep(
    cache: &CacheFolder,
    base: &AurBase,
    files: &[SnapshotFile],
) -> Result<(), PrivateDirError> {
    let aur_path = cache.path().join(FOLDER);
    let aur = ensure_private_dir(cache.fd(), FOLDER, cache.uid(), &aur_path)?;
    let recipes_path = aur_path.join(RECIPES);
    let recipes = ensure_private_dir(&aur, RECIPES, cache.uid(), &recipes_path)?;
    let path = recipes_path.join(base.as_str());
    let folder = ensure_private_dir(&recipes, base.as_str(), cache.uid(), &path)?;
    for file in files {
        TempFile::create(&folder, file.name.as_str(), &path, |out, at| {
            out.write_all(&file.bytes)
                .map_err(|why| PrivateDirError::io("write", at, why))
        })?
        .rename_in()?;
    }
    remove_others(&folder, files, &path)
}

/// Removes every file of `folder` that is not one of `files`.
fn remove_others(
    folder: &OwnedFd,
    files: &[SnapshotFile],
    path: &std::path::Path,
) -> Result<(), PrivateDirError> {
    let entries =
        rustix::fs::Dir::read_from(folder).map_err(|why| PrivateDirError::io("list", path, why))?;
    let mut stale = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|why| PrivateDirError::io("list", path, why))?;
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        let kept = files
            .iter()
            .any(|file| file.name.as_str().as_bytes() == name);
        if !kept {
            stale.push(entry.file_name().to_owned());
        }
    }
    for name in stale {
        match rustix::fs::unlinkat(folder, name.as_c_str(), AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => {}
            Err(why) => return Err(PrivateDirError::io("remove", path, why)),
        }
    }
    Ok(())
}

/// The file `name` of `base`'s reviewed recipe, read again; `None` when it
/// is missing or refused (see the module docs).
pub fn read_again(cache: &CacheFolder, base: &AurBase, name: &RecipeFileName) -> Option<Vec<u8>> {
    let uid = cache.uid();
    let aur = open_private_dir(cache.fd(), FOLDER, uid).ok()?;
    let recipes = open_private_dir(&aur, RECIPES, uid).ok()?;
    let folder = open_private_dir(&recipes, base.as_str(), uid).ok()?;
    let fd = rustix::fs::openat(
        &folder,
        name.as_str(),
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let stat = rustix::fs::fstat(&fd).ok()?;
    let regular = FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile;
    if !regular
        || stat.st_uid != uid
        || stat.st_mode & 0o022 != 0
        || stat.st_size as u64 > RECIPE_FILE_MAX_BYTES
    {
        return None;
    }
    let mut bytes = Vec::new();
    File::from(fd)
        .take(RECIPE_FILE_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= RECIPE_FILE_MAX_BYTES).then_some(bytes)
}

/// Where `base`'s reviewed recipe is, with nothing opened (for tests and
/// messages).
// The tests' alone so far.
#[cfg_attr(not(test), allow(dead_code))]
pub fn folder_path(cache: &CacheFolder, base: &AurBase) -> PathBuf {
    cache.path().join(FOLDER).join(RECIPES).join(base.as_str())
}
