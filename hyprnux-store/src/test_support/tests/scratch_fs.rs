// Where tests keep their files, and how a fixture stand-in gets there (the
// module's doc is on its declaration: this file is also `include!`d, by
// `tests/helper_support`; its name is under a `tests/` folder because it
// starts `cp`, which the scan for `Command` allows test code).

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock, PoisonError};

use super::child;

/// The scratch root, read once per process; the last component is always
/// `test-scratch` (`fake-pkexec` refuses a sandbox elsewhere).
pub fn scratch_root() -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let place = manifest.join("target/test-scratch");
        let root = if writable(&place) {
            place
        } else {
            private_root_in(&std::env::temp_dir(), rustix::process::geteuid().as_raw())
        };
        // Absolute and `..`-free: the tests build sandbox roots from it.
        fs::canonicalize(root).expect("canonicalize the scratch root")
    })
    .clone()
}

/// Whether a folder can be made in `place` (made too, if missing): present
/// is not enough on a read-only tree.
pub fn writable(place: &Path) -> bool {
    let probe = place.join(format!(".probe-{}", std::process::id()));
    let _ = fs::remove_dir(&probe);
    let made = fs::create_dir_all(place).is_ok() && fs::create_dir(&probe).is_ok();
    let _ = fs::remove_dir(&probe);
    made
}

/// `test-scratch` in a folder of `temp` for `uid` alone, mode 0700: the
/// system's temporary folder is shared and world-writable, so an existing
/// folder not that user's own and private is refused.
pub fn private_root_in(temp: &Path, uid: u32) -> PathBuf {
    let dir = temp.join(format!("hyprnux-store-tests-{uid}"));
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => panic!("create {}: {error}", dir.display()),
    }
    let meta = fs::symlink_metadata(&dir).expect("read the private test folder");
    assert!(
        meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0,
        "{} is not a private folder of uid {uid}",
        dir.display()
    );
    let root = dir.join("test-scratch");
    fs::create_dir_all(&root).expect("create the scratch root");
    root
}

/// Places the fixture stand-in `fixture` at `dest` by a hard link, so no
/// test holds it open for writing: a copy's descriptor, inherited by
/// another test's fork for an instant, fails its start with `ETXTBSY`.
/// Where the scratch space is on another filesystem than the tree (the
/// system's temporary folder, in a package's `check()`), it links a copy
/// made once by [`link_from_copy`]'s `cp`.
pub fn place_fixture(fixture: impl AsRef<Path>, dest: impl AsRef<Path>) {
    let (fixture, dest) = (fixture.as_ref(), dest.as_ref());
    match fs::hard_link(fixture, dest) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::CrossesDevices => link_from_copy(fixture, dest),
        Err(error) => panic!("link {} to {}: {error}", fixture.display(), dest.display()),
    }
}

/// Links `dest` to this process's copy of `fixture` on the scratch
/// filesystem. A child `cp` makes the copy, once per fixture and finished
/// before any link: this process never holds it open for writing.
pub fn link_from_copy(fixture: &Path, dest: &Path) {
    static COPIES: Mutex<BTreeMap<PathBuf, PathBuf>> = Mutex::new(BTreeMap::new());
    let mut copies = COPIES.lock().unwrap_or_else(PoisonError::into_inner);
    if copies.is_empty() {
        sweep_dead_copies(&scratch_root());
    }
    let index = copies.len();
    let copy = copies.entry(fixture.to_owned()).or_insert_with(|| {
        let name = fixture.file_name().expect("a fixture has a name");
        let folder = scratch_root().join(format!("fixtures-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("create the fixture copies folder");
        let copy = folder.join(format!("{index}-{}", name.to_string_lossy()));
        #[allow(clippy::disallowed_methods)] // a fixed test program, run directly
        let mut command = Command::new("/usr/bin/cp");
        let copying = command
            .args(["--preserve=mode,timestamps", "--"])
            .arg(fixture)
            .arg(&copy)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start cp");
        let what = format!("copying {}", fixture.display());
        let output = child::output_within(copying, child::WAIT, &what);
        assert!(output.status.success(), "{what}: {output:?}");
        copy
    });
    fs::hard_link(&*copy, dest)
        .unwrap_or_else(|error| panic!("link {} to {}: {error}", copy.display(), dest.display()));
}

/// Removes the copies folders of test processes that have ended: nothing
/// else removes a process's own, which it still links from until it ends.
fn sweep_dead_copies(root: &Path) {
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let pid = name
            .to_str()
            .and_then(|name| name.strip_prefix("fixtures-"));
        if let Some(pid) = pid.filter(|pid| pid.parse::<u32>().is_ok()) {
            if !Path::new("/proc").join(pid).exists() {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}
