//! pacman's local database as the helper reads it: which packages are
//! installed at which version, and the fingerprint the outcome is taken
//! with (`docs/privileged-helper.md` section 7, step 5).
//!
//! `/var/lib/pacman/local` is opened from `/` down by descriptor
//! ([`HelperRoot::open_dir`]), each folder held to root's ownership with no
//! group or other write, never through a link. Each entry is read without
//! following a link: a folder named `<name>-<version>-<release>` with its
//! `desc`, or a plain file (`ALPM_DB_VERSION`).
//!
//! **The fingerprint** ([`LocalDb::fingerprint`]) is the sha256 of the
//! folder's own [`FileStamp`] (identity, size, modification and change
//! times; an entry added, removed or renamed moves them), then, entry by
//! entry in name order, the entry's name, its stamp and its `desc`'s stamp.
//! The helper takes it with the outcome and again after `confirm`: any
//! difference means another program changed the system in between, and the
//! transaction is refused with `changed`.

use std::collections::HashMap;
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;

use rustix::fs::{AtFlags, FileType, Mode};
use rustix::io::Errno;
use sha2::{Digest, Sha256};

use super::root::{check_dir, DirRefused, HelperRoot, DIR_FLAGS};
use crate::backend::pacman::syncdb::MAX_PACKAGES;
use crate::backend::stamp::FileStamp;
use crate::ident::PackageName;

/// pacman's local database, as the system names it.
pub const LOCAL_DB: &str = "/var/lib/pacman/local";

/// What the local database holds, read once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalDb {
    versions: HashMap<PackageName, String>,
    fingerprint: [u8; 32],
}

/// Why the local database was not read. Each refuses the transaction.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LocalDbError {
    /// The folder, or one above it, cannot be trusted or opened.
    #[error(transparent)]
    Dir(#[from] DirRefused),
    /// An entry is a link, neither a folder nor a file, a folder without a
    /// `desc` or not root's, or its name is not `name-version-release`.
    #[error("{0}: not an entry of pacman's")]
    Entry(String),
    #[error("more than {MAX_PACKAGES} entries")]
    TooMany,
    #[error("error {0}")]
    Io(i32),
}

impl LocalDb {
    /// Reads the local database under `root`.
    pub fn read(root: &HelperRoot) -> Result<Self, LocalDbError> {
        let dir = root.open_dir(Path::new(LOCAL_DB))?;
        let mut hash = Sha256::new();
        hash.update(stamp_of(FileStamp::of_folder(&dir))?.to_bytes());
        let mut names = entry_names(&dir)?;
        names.sort();
        let mut versions = HashMap::new();
        for name in names {
            let entry = read_entry(&dir, &name, root.owner())?;
            hash.update(name.as_bytes());
            hash.update([0]);
            for stamp in entry.stamps {
                hash.update(stamp.to_bytes());
            }
            if let Some((package, version)) = entry.package {
                if versions.insert(package, version).is_some() {
                    return Err(LocalDbError::Entry(name));
                }
            }
        }
        Ok(Self {
            versions,
            fingerprint: hash.finalize().into(),
        })
    }

    /// The installed version of `name`, `[epoch:]pkgver-pkgrel`.
    pub fn version(&self, name: &PackageName) -> Option<&str> {
        self.versions.get(name).map(String::as_str)
    }

    /// The fingerprint: equal only when nothing in the folder changed.
    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// The packages installed at another version in `after`, or in only
    /// one of the two: what a commit changed, sorted.
    pub fn changed_in(&self, after: &LocalDb) -> Vec<PackageName> {
        let mut changed: Vec<PackageName> = self
            .versions
            .iter()
            .filter(|(name, version)| after.versions.get(*name) != Some(*version))
            .map(|(name, _)| name.clone())
            .chain(
                after
                    .versions
                    .keys()
                    .filter(|name| !self.versions.contains_key(*name))
                    .cloned(),
            )
            .collect();
        changed.sort();
        changed
    }

    #[cfg(test)]
    pub(crate) fn for_tests(packages: &[(&str, &str)]) -> Self {
        Self {
            versions: packages
                .iter()
                .map(|(name, version)| (name.parse().unwrap(), version.to_string()))
                .collect(),
            fingerprint: [0; 32],
        }
    }
}

/// One entry: its stamps, and the package it is when it is a folder.
struct Entry {
    stamps: Vec<FileStamp>,
    package: Option<(PackageName, String)>,
}

fn read_entry(dir: &OwnedFd, name: &str, owner: u32) -> Result<Entry, LocalDbError> {
    let refused = || LocalDbError::Entry(name.to_string());
    let stat = match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(errno) => return Err(LocalDbError::Io(errno.raw_os_error())),
    };
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::RegularFile => {
            let stamp = FileStamp::at(dir, name).map_err(|_| refused())?;
            Ok(Entry {
                stamps: vec![stamp],
                package: None,
            })
        }
        FileType::Directory => {
            let package = package_of(name).ok_or_else(refused)?;
            let entry =
                rustix::fs::openat(dir, name, DIR_FLAGS, Mode::empty()).map_err(|_| refused())?;
            check_dir(&entry, Path::new(name), owner).map_err(|_| refused())?;
            let folder = stamp_of(FileStamp::of_folder(&entry))?;
            let desc = FileStamp::at(&entry, "desc").map_err(|_| refused())?;
            Ok(Entry {
                stamps: vec![folder, desc],
                package: Some(package),
            })
        }
        _ => Err(refused()),
    }
}

/// `name-version-release` split at its last two `-`: neither a version nor
/// a release has one.
fn package_of(entry: &str) -> Option<(PackageName, String)> {
    let mut parts = entry.rsplitn(3, '-');
    let (release, version, name) = (parts.next()?, parts.next()?, parts.next()?);
    if release.is_empty() || version.is_empty() {
        return None;
    }
    Some((name.parse().ok()?, format!("{version}-{release}")))
}

fn stamp_of(stamp: std::io::Result<FileStamp>) -> Result<FileStamp, LocalDbError> {
    stamp.map_err(|error| LocalDbError::Io(error.raw_os_error().unwrap_or(0)))
}

/// The entries' names, `.` and `..` left out, at most [`MAX_PACKAGES`] + 1
/// (a few files beside the packages).
fn entry_names(dir: &OwnedFd) -> Result<Vec<String>, LocalDbError> {
    let io = |errno: Errno| LocalDbError::Io(errno.raw_os_error());
    let mut names = Vec::new();
    let mut entries = rustix::fs::Dir::read_from(dir.as_fd()).map_err(io)?;
    while let Some(entry) = entries.read() {
        let entry = entry.map_err(io)?;
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        if names.len() > MAX_PACKAGES {
            return Err(LocalDbError::TooMany);
        }
        let name = std::str::from_utf8(name)
            .map_err(|_| LocalDbError::Entry(String::from_utf8_lossy(name).into_owned()))?;
        names.push(name.to_string());
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::PathBuf;

    use super::*;
    use crate::test_support::Scratch;

    /// A sandbox root with `var/lib/pacman/local`, every folder 0755.
    fn sandbox(label: &str) -> (Scratch, PathBuf, HelperRoot) {
        let scratch = Scratch::new(label);
        let base = scratch.path().join("root");
        let local = base.join("var/lib/pacman/local");
        fs::create_dir_all(&local).unwrap();
        for dir in [
            "",
            "var",
            "var/lib",
            "var/lib/pacman",
            "var/lib/pacman/local",
        ] {
            fs::set_permissions(base.join(dir), fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(local.join("ALPM_DB_VERSION"), "9\n").unwrap();
        let euid = rustix::process::geteuid().as_raw();
        let root = HelperRoot::sandbox(&base, euid).unwrap();
        (scratch, local, root)
    }

    fn install(local: &Path, entry: &str) {
        let dir = local.join(entry);
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.join("desc"), format!("%NAME%\n{entry}\n")).unwrap();
    }

    fn name(text: &str) -> PackageName {
        text.parse().unwrap()
    }

    #[test]
    fn installed_versions_are_read_from_the_entry_names() {
        let (_scratch, local, root) = sandbox("local-db-versions");
        install(&local, "tree-2.2.1-1");
        install(&local, "lib32-glibc-2:2.41+r1-1");
        let db = LocalDb::read(&root).unwrap();
        assert_eq!(db.version(&name("tree")), Some("2.2.1-1"));
        assert_eq!(db.version(&name("lib32-glibc")), Some("2:2.41+r1-1"));
        assert_eq!(db.version(&name("lib32")), None);
        assert_eq!(db.version(&name("glibc")), None);
    }

    /// What a commit changed: an upgrade, a removal and an install, never
    /// what stayed at its version.
    #[test]
    fn the_changed_packages_are_the_version_differences() {
        let (_scratch, local, root) = sandbox("local-db-changed");
        install(&local, "tree-2.2.1-1");
        install(&local, "man-1.6-1");
        install(&local, "bash-5.2-1");
        let before = LocalDb::read(&root).unwrap();
        fs::remove_dir_all(local.join("tree-2.2.1-1")).unwrap();
        install(&local, "tree-2.3.2-1");
        fs::remove_dir_all(local.join("man-1.6-1")).unwrap();
        install(&local, "man-db-2.13-1");
        let after = LocalDb::read(&root).unwrap();
        assert_eq!(
            before.changed_in(&after),
            [name("man"), name("man-db"), name("tree")]
        );
        assert_eq!(after.changed_in(&after), Vec::<PackageName>::new());
    }

    /// Any change of the folder or of an entry moves the fingerprint: an
    /// entry added, one removed, a `desc` rewritten.
    #[test]
    fn the_fingerprint_moves_with_any_change() {
        let (_scratch, local, root) = sandbox("local-db-fingerprint");
        install(&local, "tree-2.2.1-1");
        let first = LocalDb::read(&root).unwrap().fingerprint();
        assert_eq!(LocalDb::read(&root).unwrap().fingerprint(), first);

        fs::write(
            local.join("tree-2.2.1-1/desc"),
            "%NAME%\ntree\n\n%REASON%\n1\n",
        )
        .unwrap();
        let rewritten = LocalDb::read(&root).unwrap().fingerprint();
        assert_ne!(rewritten, first);

        install(&local, "vlc-3.0-1");
        let added = LocalDb::read(&root).unwrap().fingerprint();
        assert_ne!(added, rewritten);

        fs::remove_dir_all(local.join("vlc-3.0-1")).unwrap();
        assert_ne!(LocalDb::read(&root).unwrap().fingerprint(), added);
    }

    /// A link, an entry without `desc`, a name that is not
    /// `name-version-release`, and a folder others may write are refused.
    #[test]
    fn an_entry_that_is_not_pacmans_is_refused() {
        let (scratch, local, root) = sandbox("local-db-refused");
        install(&local, "tree-2.2.1-1");
        let outside = scratch.path().join("outside");
        fs::create_dir(&outside).unwrap();

        symlink(&outside, local.join("vlc-3.0-1")).unwrap();
        assert!(matches!(LocalDb::read(&root), Err(LocalDbError::Entry(_))));
        fs::remove_file(local.join("vlc-3.0-1")).unwrap();

        fs::create_dir(local.join("vlc-3.0-1")).unwrap();
        fs::set_permissions(local.join("vlc-3.0-1"), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(LocalDb::read(&root), Err(LocalDbError::Entry(_))));
        fs::remove_dir(local.join("vlc-3.0-1")).unwrap();

        install(&local, "noversion");
        assert!(matches!(LocalDb::read(&root), Err(LocalDbError::Entry(_))));
        fs::remove_dir_all(local.join("noversion")).unwrap();

        install(&local, "vlc-3.0-1");
        fs::set_permissions(local.join("vlc-3.0-1"), fs::Permissions::from_mode(0o777)).unwrap();
        assert!(matches!(LocalDb::read(&root), Err(LocalDbError::Entry(_))));
        fs::set_permissions(local.join("vlc-3.0-1"), fs::Permissions::from_mode(0o755)).unwrap();

        // The folder itself, writable by others.
        fs::set_permissions(&local, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(matches!(LocalDb::read(&root), Err(LocalDbError::Dir(_))));
    }
}
