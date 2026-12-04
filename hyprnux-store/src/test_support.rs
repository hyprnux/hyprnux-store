//! Shared test helpers. Tests that need files create them under a scratch
//! folder owned by the checkout: `<crate>/target/test-scratch/`. Only where
//! it cannot be written (a package's `check()` on a read-only tree) the
//! system's temporary folder, in a private `test-scratch` folder of its own.

use std::fs::{self, File};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use crate::backend::pacman::dbcopy::RuntimeDbCopy;
use crate::backend::SystemRoot;
use crate::private_dir::RuntimeDir;

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A fresh, empty folder for one test, removed when dropped (permissions
/// restored first, so a read-only fixture does not leave a stuck folder).
pub struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    /// A new folder named after `label`, unique to this process and call.
    pub fn new(label: &str) -> Self {
        let dir = scratch_root().join(format!(
            "{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        if dir.exists() {
            remove_tree(&dir);
        }
        fs::create_dir_all(&dir).expect("create the scratch folder");
        Self { dir }
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        remove_tree(&self.dir);
    }
}

/// Removes a tree, making every folder writable first.
fn remove_tree(dir: &Path) {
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
    open_up(dir);
    let _ = fs::remove_dir_all(dir);
}

/// Epoch seconds with distinct, recognisable values for the fixture
/// databases.
pub const T_CORE: u64 = 1_790_000_000;
pub const T_EXTRA: u64 = 1_790_100_000;

/// Writes `bytes` to `path` and sets its modification time.
pub fn write_with_time(path: &Path, bytes: &[u8], secs: u64, nanos: u32) {
    fs::write(path, bytes).unwrap();
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::new(secs, nanos))
        .unwrap();
}

/// Rewrites `path` in place with `bytes` and the time `secs.nanos`, again
/// until its change time has moved (the kernel may stamp it at a coarse
/// tick): a rewrite that only the change time tells.
pub fn rewrite_in_place(path: &Path, bytes: &[u8], secs: u64, nanos: u32) {
    let changed = |meta: &fs::Metadata| (meta.ctime(), meta.ctime_nsec());
    let before = changed(&fs::metadata(path).unwrap());
    for _ in 0..1000 {
        write_with_time(path, bytes, secs, nanos);
        if changed(&fs::metadata(path).unwrap()) != before {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("the change time of {} never moved", path.display());
}

/// Writes `bytes` to `path` with `mode`, for a program a test then starts.
///
/// A short `sh` writes it, never this process: a descriptor open for
/// writing here, close-on-exec or not, is copied into whatever child
/// another test thread forks meanwhile and stays there until that child's
/// `exec`, and starting the program then fails with `ETXTBSY`. Only the
/// writer ever holds the file open for writing, and it has ended when this
/// returns.
pub fn write_executable(path: &Path, bytes: &[u8], mode: u32) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    #[allow(clippy::disallowed_methods)] // a fixed test program, run directly
    let mut command = Command::new("/usr/bin/sh");
    let mut writer = command
        .args(["-c", "cat > \"$1\" && chmod -- \"$2\" \"$1\"", "sh"])
        .arg(path)
        .arg(format!("{mode:o}"))
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let wrote = writer.stdin.take().unwrap().write_all(bytes);
    let what = format!("writing {}", path.display());
    let output = child::output_within(writer, child::WAIT, &what);
    assert!(
        wrote.is_ok() && output.status.success(),
        "{what}: {wrote:?}, {output:?}"
    );
}

/// Whether the process whose pid a test child wrote down has ended: no such
/// process, or its pidfd readable within two seconds (a `SIGKILL` sent to it
/// lands in that time; an exited process left unreaped counts as ended).
/// One that still runs is killed, so a failing test leaves nothing behind.
pub fn has_ended(pid_file: &Path) -> bool {
    use rustix::event::{poll, PollFd, PollFlags, Timespec};
    use rustix::io::Errno;
    use rustix::process::{pidfd_open, pidfd_send_signal, Pid, PidfdFlags, Signal};

    let text = fs::read_to_string(pid_file).expect("the child wrote the pid down");
    let pid: i32 = text.trim().parse().expect("a pid");
    let pidfd = match pidfd_open(
        Pid::from_raw(pid).expect("a positive pid"),
        PidfdFlags::empty(),
    ) {
        Ok(pidfd) => pidfd,
        Err(Errno::SRCH) => return true,
        Err(errno) => panic!("pidfd_open({pid}): {errno}"),
    };
    let within = Timespec {
        tv_sec: 2,
        tv_nsec: 0,
    };
    let ended = poll(&mut [PollFd::new(&pidfd, PollFlags::IN)], Some(&within)).unwrap() == 1;
    if !ended {
        let _ = pidfd_send_signal(&pidfd, Signal::KILL);
    }
    ended
}

/// A sandboxed system: sync databases with distinct times, a `local`.
pub fn system_fixture(scratch: &Scratch) -> SystemRoot {
    let base = scratch.path().join("system");
    let sync = base.join("var/lib/pacman/sync");
    fs::create_dir_all(&sync).unwrap();
    fs::create_dir_all(base.join("var/lib/pacman/local/vlc-3.0-1")).unwrap();
    write_with_time(
        &sync.join("core.db"),
        b"core database bytes",
        T_CORE,
        123_456_789,
    );
    write_with_time(&sync.join("extra.db"), b"extra database bytes", T_EXTRA, 7);
    write_with_time(&sync.join("extra.db.sig"), b"extra signature", T_EXTRA, 7);
    fs::write(sync.join("README.txt"), b"not a database").unwrap();
    SystemRoot::sandbox(base).unwrap()
}

/// A 0700 runtime folder in the scratch space.
pub fn runtime_fixture(scratch: &Scratch) -> RuntimeDir {
    let dir = scratch.path().join("run");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    RuntimeDir::from_value(Some(dir.as_os_str()), rustix::process::geteuid().as_raw()).unwrap()
}

/// A scratch space with a system, a runtime folder and the prepared copy.
pub fn fixture_copy(label: &str) -> (Scratch, RuntimeDbCopy) {
    let scratch = Scratch::new(label);
    let root = system_fixture(&scratch);
    let runtime = runtime_fixture(&scratch);
    let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
    (scratch, copy)
}

/// The sandboxed system of `tests/fixtures/pacman/syncdb/root/`: sync
/// databases rebuilt from real entries of a machine (see its
/// `PROVENANCE.md`) and two real local entries. Read-only: tests that
/// change a system copy it or build their own.
pub fn syncdb_root() -> SystemRoot {
    SystemRoot::sandbox(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pacman/syncdb/root"),
    )
    .unwrap()
}

/// The sandboxed system of `tests/fixtures/catalog/root/`: AppStream data,
/// sync databases and synthesized installed packages that describe the
/// same few apps (see its `PROVENANCE.md`). Read-only.
pub fn catalog_root() -> SystemRoot {
    SystemRoot::sandbox(fixtures_dir().join("catalog/root")).unwrap()
}

/// The pacman rows of [`catalog_root`], its repositories in the order
/// core, extra, multilib.
pub fn catalog_rows() -> Vec<crate::backend::pacman::index::PackageRow> {
    use crate::backend::pacman::conf::read_repo_order;
    use crate::backend::pacman::index::{IndexParts, PacmanIndex, RepoIndexCache};
    use crate::backend::transaction::{DbFingerprint, FingerprintInput};

    let root = catalog_root();
    let scratch = Scratch::new("catalog-rows");
    let copy = RuntimeDbCopy::prepare(&runtime_fixture(&scratch), &root).unwrap();
    let parts = IndexParts::read(
        &root,
        &copy,
        read_repo_order(&conf_dump_all(&["core", "extra", "multilib"])),
        DbFingerprint::of(&[FingerprintInput::Contents(Vec::new())]),
        &mut RepoIndexCache::new(),
    )
    .unwrap();
    PacmanIndex::build(parts).unwrap().rows().collect()
}

/// A tree of the user's AppStream cache under the cache base `base`, as the
/// update check leaves it: `hyprnux-store/appstream/current/` with a
/// manifest of `version`, the `extra` catalog of [`catalog_root`] and VLC's
/// 64 px icon of `tests/fixtures/swcatalog`; folders 0700, files 0600.
/// Returns the path of `current/`.
#[cfg(feature = "net")]
pub fn appstream_cache_tree(base: &Path, version: &str) -> PathBuf {
    use crate::backend::pacman::appstream_fetch::Manifest;

    let current = base.join("hyprnux-store/appstream/current");
    let size = current.join("icons/archlinux-arch-extra/64x64");
    fs::create_dir_all(&size).unwrap();
    fs::create_dir_all(current.join("xml")).unwrap();
    fs::copy(
        catalog_root().swcatalog_xml_dir().join("extra.xml.gz"),
        current.join("xml/extra.xml.gz"),
    )
    .unwrap();
    fs::copy(
        fixtures_dir().join("swcatalog/icons/archlinux-arch-extra/64x64/vlc_vlc.jxl"),
        size.join("vlc_vlc.jxl"),
    )
    .unwrap();
    let manifest = Manifest {
        version: version.to_string(),
        filename: format!("archlinux-appstream-data-{version}-any.pkg.tar.zst"),
        sha256: "0".repeat(64),
        repo: "extra".to_string(),
        fingerprint: "0123456789ABCDEF0123456789ABCDEF01234567".to_string(),
        extracted_at: 0,
        files: 2,
        bytes: 0,
    };
    fs::write(
        current.join("manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    for folder in [
        base.join("hyprnux-store"),
        base.join("hyprnux-store/appstream"),
        current.clone(),
        current.join("xml"),
        current.join("icons"),
        current.join("icons/archlinux-arch-extra"),
        size.clone(),
    ] {
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    }
    for file in [
        current.join("manifest.json"),
        current.join("xml/extra.xml.gz"),
        size.join("vlc_vlc.jxl"),
    ] {
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    current
}

/// Writes `text` as `dir`'s `editorial.json` the way libalpm does: to an
/// `alpmtmp.*` name beside it, then renamed over it. `dir` and the file get
/// the modes the trust walk wants (0755, 0644), whatever the umask.
pub fn write_editorial(dir: &Path, text: &[u8]) {
    fs::create_dir_all(dir).unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    let beside = dir.join("alpmtmp.Qx3f9A");
    fs::write(&beside, text).unwrap();
    fs::set_permissions(&beside, fs::Permissions::from_mode(0o644)).unwrap();
    fs::rename(&beside, dir.join("editorial.json")).unwrap();
}

/// A `--qa-editorial-dir` folder holding `text` as its file.
pub fn editorial_qa_dir(label: &str, text: &[u8]) -> Scratch {
    let scratch = Scratch::new(label);
    write_editorial(scratch.path(), text);
    scratch
}

/// `root`'s editorial folder made (every folder from the base 0755) with
/// `text` as its file.
pub fn editorial_in_root(root: &SystemRoot, text: &[u8]) {
    let file = root.editorial_file();
    let dir = file.parent().unwrap();
    fs::create_dir_all(dir).unwrap();
    for folder in dir
        .ancestors()
        .take_while(|folder| folder.starts_with(root.base()))
    {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
    }
    write_editorial(dir, text);
}

/// `tests/fixtures/`.
pub fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// How a test waits on a child process it started: never without a
/// deadline. Past it, the child is killed through its pidfd (never by a pid
/// another process may have taken since), reaped, and the test fails,
/// naming what it waited for and what the child said.
pub mod child;
mod fixtures;
pub mod keyring;
/// The scratch root and the placing of fixture stand-ins in it (shared with
/// `tests/helper_support`).
#[path = "test_support/tests/scratch_fs.rs"]
mod scratch_fs;
mod scratch_fs_tests;
pub use scratch_fs::{place_fixture, scratch_root};

use crate::process::{Exec, ExitKind, FixtureAnswer, FixtureExec};

/// A dump as `pacman-conf` prints it, synthesized: invented `[options]`
/// (signatures required for packages and optional for databases, the
/// editions' level), then each repository in this order with one `Usage`
/// line per value (none given: no `Usage` line, pacman's default) and a
/// server under `example.org`. Never a copy of a real configuration.
pub fn conf_dump(repos: &[(&str, &[&str])]) -> String {
    let mut dump = String::from(
        "[options]\nRootDir = /\nDBPath = /var/lib/pacman/\nHoldPkg = pacman\nArchitecture = x86_64\nCheckSpace\nSigLevel = Required DatabaseOptional\n",
    );
    for (repo, usages) in repos {
        dump.push_str(&format!("[{repo}]\n"));
        for usage in *usages {
            dump.push_str(&format!("Usage = {usage}\n"));
        }
        dump.push_str(&format!(
            "Server = https://mirror.example.org/{repo}/os/x86_64\n"
        ));
    }
    dump
}

/// A runner that answers the `pacman-conf` dump with `stdout` and exit
/// status 0; any other call is refused.
pub fn conf_dump_exec(stdout: impl Into<Vec<u8>>) -> Exec {
    FixtureExec::new()
        .answering(
            crate::backend::pacman::conf::PACMAN_CONF_DUMP,
            FixtureAnswer::Output {
                status: ExitKind::Code(0),
                stdout: stdout.into(),
                stderr: Vec::new(),
            },
        )
        .into_exec()
}

/// A runner that answers the `pacman-conf` dump with these repositories, in
/// this order, each `Usage = All` (as pacman-conf prints a repository with
/// no `Usage` line); any other call is refused.
pub fn conf_dump_all(repos: &[&str]) -> Exec {
    let each: Vec<(&str, &[&str])> = repos.iter().map(|repo| (*repo, &["All"][..])).collect();
    conf_dump_exec(conf_dump(&each))
}

/// A package of a hand-made database: public, invented data only.
#[derive(Debug, Clone)]
pub struct TestPkg {
    pub name: String,
    pub version: String,
    /// The whole `desc`.
    pub desc: String,
}

impl TestPkg {
    /// A sync entry with the catalog sections: `%DESC%`, `%CSIZE%` (1000 plus
    /// the length of the name) and `%ISIZE%` (ten times that).
    pub fn sync(name: &str, version: &str, summary: &str) -> Self {
        let csize = 1000 + name.len();
        Self {
            name: name.to_string(),
            version: version.to_string(),
            desc: format!(
                "%NAME%\n{name}\n\n%VERSION%\n{version}\n\n%DESC%\n{summary}\n\n%CSIZE%\n{csize}\n\n%ISIZE%\n{}\n\n",
                csize * 10
            ),
        }
    }

    /// An installed entry: `%DESC%`, `%SIZE%` (the same ten times) and the
    /// `%REASON%` given verbatim (`None` leaves the section out, as pacman
    /// does for an explicit install).
    pub fn local(name: &str, version: &str, summary: &str, reason: Option<&str>) -> Self {
        let size = (1000 + name.len()) * 10;
        let mut desc = format!(
            "%NAME%\n{name}\n\n%VERSION%\n{version}\n\n%DESC%\n{summary}\n\n%SIZE%\n{size}\n\n"
        );
        if let Some(reason) = reason {
            desc.push_str(&format!("%REASON%\n{reason}\n\n"));
        }
        Self {
            name: name.to_string(),
            version: version.to_string(),
            desc,
        }
    }

    /// The same with a `%GROUPS%` section added (the lines as given: a test
    /// may hand it one that is not a valid group).
    pub fn with_groups(mut self, groups: &[&str]) -> Self {
        self.desc
            .push_str(&format!("%GROUPS%\n{}\n\n", groups.join("\n")));
        self
    }

    /// The same with a `%LICENSE%` section added (the lines as given).
    pub fn with_licenses(mut self, licenses: &[&str]) -> Self {
        self.desc
            .push_str(&format!("%LICENSE%\n{}\n\n", licenses.join("\n")));
        self
    }

    /// The same with the text of the `desc` replaced.
    pub fn with_desc(mut self, desc: &str) -> Self {
        self.desc = desc.to_string();
        self
    }
}

/// The bytes of a sync database holding `packages`.
pub fn sync_db_bytes(packages: &[TestPkg]) -> Vec<u8> {
    let mut tar = db::Tar::new();
    for package in packages {
        tar = tar.package(&package.name, &package.version, &package.desc);
    }
    db::gzip(&tar.finish())
}

/// A sandboxed system built in memory: a `pacman` binary, `pacman.conf`,
/// sync databases and installed packages, with a runtime folder beside it.
pub struct PacmanSandbox {
    pub scratch: Scratch,
    pub root: SystemRoot,
}

/// A sandbox with the databases `repos` (name and packages, written in
/// this order) and the `installed` packages.
pub fn pacman_sandbox(
    label: &str,
    repos: &[(&str, &[TestPkg])],
    installed: &[TestPkg],
) -> PacmanSandbox {
    let scratch = Scratch::new(label);
    let base = scratch.path().join("system");
    fs::create_dir_all(base.join("usr/bin")).unwrap();
    fs::create_dir_all(base.join("etc/pacman.d")).unwrap();
    fs::create_dir_all(base.join("var/lib/pacman/sync")).unwrap();
    fs::create_dir_all(base.join("var/lib/pacman/local")).unwrap();
    fs::write(base.join("usr/bin/pacman"), b"").unwrap();
    fs::write(base.join("etc/pacman.conf"), b"[options]\n").unwrap();
    fs::write(base.join("var/lib/pacman/local/ALPM_DB_VERSION"), b"9\n").unwrap();
    let root = SystemRoot::sandbox(base).unwrap();
    let sandbox = PacmanSandbox { scratch, root };
    for (repo, packages) in repos {
        sandbox.replace_db(repo, packages);
    }
    for package in installed {
        sandbox.install(package);
    }
    sandbox
}

impl PacmanSandbox {
    /// A handle on the sandbox's runtime folder (0700).
    pub fn runtime(&self) -> RuntimeDir {
        runtime_fixture(&self.scratch)
    }

    /// Writes `<repo>.db` as a new file renamed into place, as pacman does.
    pub fn replace_db(&self, repo: &str, packages: &[TestPkg]) {
        let sync = self.root.pacman_sync_dir();
        let beside = sync.join(format!(".{repo}.db.new"));
        fs::write(&beside, sync_db_bytes(packages)).unwrap();
        fs::rename(&beside, sync.join(format!("{repo}.db"))).unwrap();
    }

    /// Adds `local/<name>-<version>/desc`.
    pub fn install(&self, package: &TestPkg) {
        let dir = self
            .root
            .pacman_local_dir()
            .join(format!("{}-{}", package.name, package.version));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("desc"), &package.desc).unwrap();
    }

    /// Replaces `etc/pacman.conf`'s text, by rename.
    pub fn write_conf(&self, text: &str) {
        let path = self.root.pacman_conf();
        let beside = path.with_extension("new");
        fs::write(&beside, text).unwrap();
        fs::rename(beside, path).unwrap();
    }
}

/// Databases built in memory, for the tests of the database readers.
pub mod db {
    use std::io::Write;

    use flate2::write::GzEncoder;
    use flate2::Compression;
    use tar::{EntryType, Header};

    /// The text of a `desc` as libalpm writes it, with the sections the
    /// early check reads (and a `%DESC%` between them, which it skips).
    pub fn desc(
        name: &str,
        version: &str,
        provides: &[&str],
        conflicts: &[&str],
        replaces: &[&str],
    ) -> String {
        let mut text =
            format!("%NAME%\n{name}\n\n%VERSION%\n{version}\n\n%DESC%\nA test package\n\n");
        for (header, items) in [
            ("CONFLICTS", conflicts),
            ("PROVIDES", provides),
            ("REPLACES", replaces),
        ] {
            if !items.is_empty() {
                text.push_str(&format!("%{header}%\n{}\n\n", items.join("\n")));
            }
        }
        text
    }

    /// A tar built entry by entry. Names are written raw, so a hostile one
    /// (`../x/desc`) can be made, which the `tar` builder itself refuses.
    #[derive(Default)]
    pub struct Tar {
        out: Vec<u8>,
    }

    impl Tar {
        pub fn new() -> Self {
            Self::default()
        }

        /// A `<name>-<version>/` folder and its `desc`.
        pub fn package(self, name: &str, version: &str, desc: &str) -> Self {
            let dir = format!("{name}-{version}/");
            self.entry(dir.as_bytes(), EntryType::Directory, b"").entry(
                format!("{dir}desc").as_bytes(),
                EntryType::Regular,
                desc.as_bytes(),
            )
        }

        /// One entry with exactly this name and type.
        pub fn entry(mut self, name: &[u8], kind: EntryType, data: &[u8]) -> Self {
            let mut header = Header::new_ustar();
            header.as_old_mut().name[..name.len()].copy_from_slice(name);
            header.set_entry_type(kind);
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            self.out.extend_from_slice(header.as_bytes());
            self.out.extend_from_slice(data);
            let padding = (512 - data.len() % 512) % 512;
            self.out.resize(self.out.len() + padding, 0);
            self
        }

        /// The tar with its end blocks.
        pub fn finish(mut self) -> Vec<u8> {
            self.out.resize(self.out.len() + 1024, 0);
            self.out
        }
    }

    /// `bytes` as one gzip member.
    pub fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }
}
