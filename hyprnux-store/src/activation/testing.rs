//! What the activation tests share: entries made from fields, and the
//! sandbox a service is run in. Nothing real is read or written.

use std::path::PathBuf;

use serde_json::json;

use super::entries::{Entry, EntryId};
use super::folder::ActivationDir;
use crate::test_support::Scratch;

/// An entry made as the files of the system's folder are read.
pub fn entry(id: &str, package: &str, unit: &str, file: &str, key: &str, version: u32) -> Entry {
    let text = json!({
        "v": 1,
        "id": id,
        "package": package,
        "unit": unit,
        "file": file,
        "key": key,
        "version": version
    })
    .to_string();
    Entry::parse(text.as_bytes(), id).expect("a valid entry")
}

/// An entry whose key is two levels down in a folder.
pub fn demo() -> Entry {
    entry(
        "demo",
        "hyprnux-demo",
        "hyprnux-demo.service",
        "demo/demo.json",
        "demo.enabled",
        1,
    )
}

/// An entry at version 2 with a deeper key, in a file at the top.
pub fn other() -> Entry {
    entry(
        "other",
        "hyprnux-other",
        "hyprnux-other.service",
        "other.json",
        "features.other.on",
        2,
    )
}

pub fn id(text: &str) -> EntryId {
    text.parse().expect("a valid id")
}

/// A scratch folder with the pieces of a user's home a service meets.
pub struct Home {
    pub scratch: Scratch,
}

impl Home {
    pub fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        std::fs::create_dir_all(scratch.path().join("state")).unwrap();
        std::fs::create_dir_all(scratch.path().join("config")).unwrap();
        Self { scratch }
    }

    /// Stands for `~/.local/state`.
    pub fn dir(&self) -> ActivationDir {
        ActivationDir::Sandbox(self.scratch.path().join("state"))
    }

    /// Stands for `~/.config`.
    pub fn config(&self) -> PathBuf {
        self.scratch.path().join("config")
    }

    /// The service's folder, made.
    pub fn folder(&self) -> super::folder::Folder {
        self.dir().open().unwrap().unwrap()
    }

    pub fn read_state(&self) -> serde_json::Value {
        let path = self
            .scratch
            .path()
            .join("state/org.hyprnux.store/activation/state.json");
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }
}

/// Waits until `name` is gone from `dir`, or fails the test after 20 s:
/// the watch is armed before each look, so no removal is missed, and
/// nothing polls.
pub fn wait_gone(dir: &std::path::Path, name: &str) {
    use hyprnux_appearance::file_watch::TargetsWatch;
    use rustix::event::{poll, PollFd, PollFlags, Timespec};
    use std::time::{Duration, Instant};

    let mut watch = TargetsWatch::with_folders(Vec::new(), vec![dir.to_path_buf()]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while std::fs::symlink_metadata(dir.join(name)).is_ok() {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "{name} is still in {}", dir.display());
        let within = Timespec {
            tv_sec: left.as_secs() as _,
            tv_nsec: left.subsec_nanos() as _,
        };
        let _ = poll(&mut [PollFd::new(&watch, PollFlags::IN)], Some(&within));
        let _ = watch.drain();
    }
}
