//! A sandbox for the config tests: a home folder with `store.json`, and lock
//! files under the sandbox's own `/etc` and `/usr/lib`, trusted for whoever
//! runs the test (never the real system).

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::ConfigSource;
use crate::backend::SystemRoot;
use crate::test_support::Scratch;

/// Which lock file.
#[derive(Debug, Clone, Copy)]
pub enum Lock {
    Etc,
    UsrLib,
}

pub struct Fixture {
    /// `None` over a sandbox another fixture owns.
    _scratch: Option<Scratch>,
    root: SystemRoot,
    user_file: PathBuf,
}

impl Fixture {
    pub fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let base = scratch.path().join("system");
        make_dirs(scratch.path(), &base);
        let root = SystemRoot::sandbox(&base).unwrap();
        let user_file = base.join("home/me/.config/hyprnux/store.json");
        Self {
            _scratch: Some(scratch),
            root,
            user_file,
        }
    }

    /// The same, over the sandbox `root` another fixture made (the pacman
    /// sandbox of a detection test): its folders are set root-style (0755)
    /// for the lock files' trust.
    pub fn over(root: &SystemRoot) -> Self {
        let base = root.base();
        fs::set_permissions(base, fs::Permissions::from_mode(0o755)).unwrap();
        for dir in ["etc", "usr", "usr/lib"] {
            let dir = base.join(dir);
            if dir.is_dir() {
                fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        Self {
            _scratch: None,
            root: root.clone(),
            user_file: base.join("home/me/.config/hyprnux/store.json"),
        }
    }

    pub fn source(&self) -> ConfigSource {
        let owner = fs::metadata(self.root.base()).unwrap().uid();
        ConfigSource::sandboxed(&self.root, self.user_file.clone(), owner)
    }

    pub fn root(&self) -> &SystemRoot {
        &self.root
    }

    pub fn lock_path(&self, which: Lock) -> PathBuf {
        let [etc, lib] = self.root.store_lock_files();
        match which {
            Lock::Etc => etc,
            Lock::UsrLib => lib,
        }
    }

    pub fn user_path(&self) -> &Path {
        &self.user_file
    }

    /// Writes `store.json` (atomically, like Settings does).
    pub fn write_user(&self, json: &str) {
        put(self.root.base(), &self.user_file, json, 0o644);
    }

    /// Writes a lock file, root-style: mode 0644, folders 0755.
    pub fn write_lock(&self, which: Lock, json: &str) {
        put(self.root.base(), &self.lock_path(which), json, 0o644);
    }

    pub fn remove_lock(&self, which: Lock) {
        fs::remove_file(self.lock_path(which)).unwrap();
    }
}

/// Creates the missing folders from below `base` down to `dir`, mode 0755
/// whatever the umask.
fn make_dirs(base: &Path, dir: &Path) {
    let mut here = base.to_owned();
    for part in dir.strip_prefix(base).unwrap().components() {
        here.push(part);
        if fs::symlink_metadata(&here).is_err() {
            fs::create_dir(&here).unwrap();
            fs::set_permissions(&here, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

/// `text` as `path` (atomically, by rename), folders made as needed.
fn put(base: &Path, path: &Path, text: &str, mode: u32) {
    make_dirs(base, path.parent().unwrap());
    let staged = path.with_extension("staged");
    fs::write(&staged, text).unwrap();
    fs::set_permissions(&staged, fs::Permissions::from_mode(mode)).unwrap();
    fs::rename(&staged, path).unwrap();
}
