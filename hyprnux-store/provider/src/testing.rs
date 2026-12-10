//! What the tests share: a tree that stands for `/` and for the person's
//! home, with the system's entries folder, the activation folder and a
//! `mountinfo` that names it, all made in a scratch folder. Nothing real is
//! read or written.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::folder::{Folder, STATE};
use crate::places::{Places, ENTRIES};

pub struct Tree {
    /// Keeps the scratch folder until the test ends.
    _scratch: tempfile::TempDir,
    /// Stands for `/`.
    pub base: PathBuf,
    /// The system's entries folder.
    pub entries: PathBuf,
    /// The activation folder.
    pub folder: PathBuf,
    pub mountinfo: PathBuf,
}

/// `path` and every folder made for it, each set to `mode`.
pub fn make_dirs(from: &Path, rest: &[&str], mode: u32) -> PathBuf {
    let mut path = from.to_path_buf();
    for part in rest {
        path.push(part);
        if !path.exists() {
            fs::create_dir(&path).unwrap();
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    }
    path
}

impl Tree {
    pub fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        // Resolved: a link on the way to the scratch folder is no part of
        // what is tested.
        let base = scratch.path().canonicalize().unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
        let entries = make_dirs(&base, &ENTRIES, 0o755);
        let home = make_dirs(&base, &["home", "user"], 0o755);
        let folder = make_dirs(
            &home,
            &[".local", "state", "org.hyprnux.store", "activation"],
            0o700,
        );
        let mountinfo = base.join("mountinfo");
        let tree = Self {
            _scratch: scratch,
            base,
            entries,
            folder,
            mountinfo,
        };
        tree.set_mountinfo(std::slice::from_ref(&tree.folder));
        tree
    }

    /// A `mountinfo` of the sandbox's usual mounts and one mount of each of
    /// `folders`.
    pub fn set_mountinfo(&self, folders: &[PathBuf]) {
        let mut text = String::from(
            "22 1 0:21 / / rw,relatime - tmpfs tmpfs rw\n\
             23 22 0:5 /usr /usr ro,nosuid,nodev,relatime - ext4 /dev/sda2 rw\n\
             24 22 0:6 / /dev rw,nosuid - tmpfs tmpfs rw\n\
             25 22 0:7 / /proc rw,nosuid,nodev,noexec,relatime - proc proc rw\n",
        );
        for folder in folders {
            text.push_str(&format!(
                "30 22 8:2 /user/.local/state/org.hyprnux.store/activation {} rw,relatime - ext4 /dev/sda2 rw\n",
                folder.display()
            ));
        }
        fs::write(&self.mountinfo, text).unwrap();
    }

    pub fn places(&self) -> Places {
        Places::sandbox(&self.base, &self.mountinfo)
    }

    /// An entry file, with the mode a package installs it with.
    pub fn entry(&self, name: &str, text: &str) -> PathBuf {
        let path = self.entries.join(name);
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        path
    }

    /// A valid entry, `<id>.json`.
    pub fn demo(&self, id: &str) -> PathBuf {
        self.entry(
            &format!("{id}.json"),
            &format!(
                "{{\"v\":1,\"id\":\"{id}\",\"package\":\"hyprnux-{id}\",\
                 \"unit\":\"hyprnux-{id}.service\",\"file\":\"{id}/{id}.json\",\
                 \"key\":\"{id}.enabled\",\"version\":1}}"
            ),
        )
    }

    /// A file of the activation folder, with the mode the service writes.
    pub fn put(&self, name: &str, text: &str) -> PathBuf {
        let path = self.folder.join(name);
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        path
    }

    pub fn state(&self, text: &str) -> PathBuf {
        self.put(STATE, text)
    }

    /// The activation folder, opened.
    pub fn open(&self) -> Folder {
        Folder::open(&self.folder, rustix::process::geteuid().as_raw()).unwrap()
    }

    pub fn read(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.folder.join(name)).ok()
    }

    /// The names in the activation folder, sorted.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.folder)
            .unwrap()
            .map(|item| item.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

/// A `state.json` as the service writes it.
pub fn state_text(run: &str, plans: &str) -> String {
    format!("{{\"v\":1,\"seq\":3,\"run\":{run},\"plans\":{{{plans}}}}}")
}

/// A run of `entry`.
pub fn run_text(entry: &str, phase: &str, busy: bool, cancellable: bool, error: &str) -> String {
    format!(
        "{{\"entry\":{entry},\"phase\":\"{phase}\",\"busy\":{busy},\"cancellable\":{cancellable},\"error\":{error}}}"
    )
}
