//! What the root helper's integration tests share: a sandbox standing in
//! for `/` with the program stand-ins, its databases, and the two places
//! they start a process ([`run`], and [`Live`] for a conversation, both
//! through [`fixture_command`]). The only programs started are the
//! fixtures of `tests/fixtures/` (`fake-pkexec`, which runs the helper
//! built from this crate, `fake-pacman`, `fake-pacman-conf`,
//! `fake-systemd-run`, `fake-systemctl`, `fake-systemd-inhibit`, which
//! runs the commit runner built from this crate, and the keyring repair's
//! `fake-pacman-key`, `fake-gpg` and `fake-hyprnux-keyring-check`), that runner itself, and
//! `/usr/bin/env` in front of a fixture; never a real pacman, pkexec,
//! systemd-run, systemctl or systemd-inhibit.

// Each test file uses its own part.
#![allow(dead_code)]

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::Duration;

use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::Value;
use sha2::{Digest, Sha256};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// How a test waits on a child process it started: never without a
/// deadline (the unit tests' `test_support::child`).
pub mod child {
    include!("../../src/test_support/child.rs");
}

/// The scratch root and the placing of fixture stand-ins in it, as the
/// crate's own tests use them (`<crate>/target/test-scratch/`, else, on a
/// read-only tree, a private folder of the system's temporary folder).
mod scratch_fs {
    include!("../../src/test_support/tests/scratch_fs.rs");
}
pub use scratch_fs::place_fixture;
use scratch_fs::scratch_root;

/// The crate's test fixture `name`.
pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// The folder of the helper binaries cargo built for this test run.
pub fn helper_dir() -> PathBuf {
    Path::new(env!("CARGO_BIN_EXE_hyprnux-store-helper-install"))
        .parent()
        .expect("the helper has a folder")
        .to_owned()
}

/// A sandbox for one test, removed when dropped: `root/` stands in for `/`
/// with the stand-ins at `usr/bin/{pacman,pacman-conf,systemd-run,
/// systemd-inhibit,pacman-key,gpg}` and
/// `usr/share/libalpm/scripts/hyprnux-keyring-check`, the shipped protected list, `run/`, an empty local
/// database at `var/lib/pacman/local`, an empty `var/lib/pacman/sync`, and
/// the scenario folder `root/fake/`.
pub struct Sandbox {
    dir: PathBuf,
}

/// The keyring repair's stand-ins and where they stand, below the sandbox.
pub const KEYRING_STAND_INS: [(&str, &str); 3] = [
    ("fake-pacman-key", "usr/bin/pacman-key"),
    ("fake-gpg", "usr/bin/gpg"),
    (
        "fake-hyprnux-keyring-check",
        "usr/share/libalpm/scripts/hyprnux-keyring-check",
    ),
];

impl Sandbox {
    pub fn new(label: &str) -> Self {
        let dir = scratch_root().join(format!(
            "helper-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        if dir.exists() {
            remove_tree(&dir);
        }
        let sandbox = Self { dir };
        let base = sandbox.base();
        for folder in [
            "usr/bin",
            "usr/lib/hyprnux-store",
            "fake",
            "run",
            "var/lib/pacman/local",
            "var/lib/pacman/sync",
        ] {
            fs::create_dir_all(base.join(folder)).unwrap();
        }
        for part in [
            "",
            "usr",
            "usr/bin",
            "usr/lib",
            "usr/lib/hyprnux-store",
            "run",
            "var",
            "var/lib",
            "var/lib/pacman",
            "var/lib/pacman/local",
            "var/lib/pacman/sync",
        ] {
            fs::set_permissions(base.join(part), fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(base.join("var/lib/pacman/local/ALPM_DB_VERSION"), "9\n").unwrap();
        // Hard links, so no test holds a stand-in open for writing (a
        // copy's descriptor, inherited by another test's fork for an
        // instant, fails its start with ETXTBSY).
        place_fixture(fixture("fake-pacman"), base.join("usr/bin/pacman"));
        for (fake, program) in [
            ("fake-pacman-conf", "pacman-conf"),
            ("fake-systemd-run", "systemd-run"),
            ("fake-systemctl", "systemctl"),
            ("fake-systemd-inhibit", "systemd-inhibit"),
        ] {
            place_fixture(fixture(fake), base.join("usr/bin").join(program));
        }
        // The keyring repair's three root programs.
        fs::create_dir_all(base.join("usr/share/libalpm/scripts")).unwrap();
        for (fake, path) in KEYRING_STAND_INS {
            place_fixture(fixture(fake), base.join(path));
        }
        let list = base.join("usr/lib/hyprnux-store/protected-packages.json");
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("data/helper/protected-packages.json"),
            &list,
        )
        .unwrap();
        fs::set_permissions(&list, fs::Permissions::from_mode(0o644)).unwrap();
        sandbox
    }

    /// The folder standing in for `/`.
    pub fn base(&self) -> PathBuf {
        self.dir.join("root")
    }

    /// `root/<path>`, for a path as it is on the system.
    pub fn at(&self, path: &str) -> PathBuf {
        self.base().join(path.trim_start_matches('/'))
    }

    /// Writes `fake/<name>`, the scenario the stand-ins read.
    pub fn write_fake(&self, name: &str, data: &[u8]) {
        let path = self.base().join("fake").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    pub fn read_fake(&self, name: &str) -> String {
        fs::read_to_string(self.base().join("fake").join(name)).unwrap_or_default()
    }

    /// Adds `var/lib/pacman/local/<name>-<version>/desc`, as an installed
    /// package.
    pub fn install_local(&self, name: &str, version: &str) {
        let dir = self.at(&format!("/var/lib/pacman/local/{name}-{version}"));
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            dir.join("desc"),
            format!("%NAME%\n{name}\n\n%VERSION%\n{version}\n\n"),
        )
        .unwrap();
    }

    /// Writes `fake/sync/<repo>.db`, which the download stage copies into
    /// the helper's `db/sync/`: each package with its version, a `%CSIZE%`
    /// and its groups.
    pub fn write_sync_db(&self, repo: &str, packages: &[SyncPkg<'_>]) {
        self.write_fake(&format!("sync/{repo}.db"), &sync_db(packages));
    }

    /// Writes the transcript of `stage`'s every run: `fake/<stage>.stdout`,
    /// `.stderr` and `.status`.
    pub fn write_stage(&self, stage: &str, stdout: &str, stderr: &str, status: i32) {
        self.write_fake(&format!("{stage}.stdout"), stdout.as_bytes());
        self.write_fake(&format!("{stage}.stderr"), stderr.as_bytes());
        self.write_fake(&format!("{stage}.status"), format!("{status}\n").as_bytes());
    }

    /// The names in `run/hyprnux-store/`: the run folders left.
    pub fn run_entries(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.at("/run/hyprnux-store")) else {
            return Vec::new();
        };
        entries
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    /// `fake-pkexec` with the given mode and entry point, its stdin and
    /// stdout kept open for a conversation.
    pub fn live(&self, entry: &str, mode: &str) -> Live {
        self.live_with(entry, mode, &[])
    }

    /// [`live`](Self::live) with more of `fake-pkexec`'s inputs
    /// (`FAKE_PKEXEC_UMASK`).
    pub fn live_with(&self, entry: &str, mode: &str, more: &[(&str, &OsStr)]) -> Live {
        let base = self.base();
        let helpers = helper_dir();
        let mut env = vec![
            ("HYPRNUX_STORE_ROOT", base.as_os_str()),
            ("FAKE_PKEXEC_HELPERS", helpers.as_os_str()),
            ("FAKE_PKEXEC_MODE", OsStr::new(mode)),
        ];
        env.extend_from_slice(more);
        Live::start(&fixture("fake-pkexec"), entry, &env)
    }

    /// Makes `fake/<name>` a FIFO: the stage that opens it waits until the
    /// test writes a line to it ([`open_gate`](Self::open_gate)).
    pub fn gate(&self, name: &str) {
        let path = self.base().join("fake").join(name);
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &path,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
    }

    /// Lets the stage waiting on `fake/<name>` go on (waits for it to be
    /// there first).
    pub fn open_gate(&self, name: &str) {
        fs::write(self.base().join("fake").join(name), "go\n").unwrap();
    }

    /// Waits, by inotify on `run/hyprnux-store/`, for the result file
    /// `<id>.json`, and gives it parsed.
    pub fn wait_for_result(&self, id: &str) -> Value {
        let text = wait_for_file(&self.at("/run/hyprnux-store"), &format!("{id}.json"));
        serde_json::from_str(&text).unwrap()
    }

    /// Waits, by inotify on `fake/`, for `fake/<name>` (which the
    /// stand-ins make by a rename), and gives its text.
    pub fn wait_for_fake(&self, name: &str) -> String {
        wait_for_file(&self.base().join("fake"), name)
    }

    /// The commit runner built here, run directly as `<runner> <args>` in
    /// this sandbox (not through the unit).
    pub fn runner(&self, args: &[&str]) -> Ran {
        let base = self.base();
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        run(
            Path::new(env!("CARGO_BIN_EXE_hyprnux-store-commit")),
            &args,
            &[("HYPRNUX_STORE_ROOT", base.as_os_str())],
            b"",
        )
    }

    /// The local database's installed packages, `name-version`, sorted.
    pub fn local_entries(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.at("/var/lib/pacman/local"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != "ALPM_DB_VERSION")
            .collect();
        names.sort();
        names
    }

    /// What `fake-pkexec` needs, the given mode and the given entry point.
    pub fn pkexec(&self, entry: &str, mode: &str, stdin: &[u8]) -> Ran {
        let base = self.base();
        let helpers = helper_dir();
        run(
            &fixture("fake-pkexec"),
            &[OsStr::new(entry)],
            &[
                ("HYPRNUX_STORE_ROOT", base.as_os_str()),
                ("FAKE_PKEXEC_HELPERS", helpers.as_os_str()),
                ("FAKE_PKEXEC_MODE", OsStr::new(mode)),
            ],
            stdin,
        )
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        remove_tree(&self.dir);
    }
}

/// Waits, by inotify on `folder`, for `folder/<name>` to be made or
/// renamed there, and gives its text.
fn wait_for_file(folder: &Path, name: &str) -> String {
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
    let path = folder.join(name);
    let watch = inotify::init(CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(&watch, folder, WatchFlags::MOVED_TO | WatchFlags::CREATE).unwrap();
    let mut buffer = [0u8; 4096];
    loop {
        if let Ok(text) = fs::read_to_string(&path) {
            return text;
        }
        let mut fds = [rustix::event::PollFd::new(
            &watch,
            rustix::event::PollFlags::IN,
        )];
        let timeout = rustix::event::Timespec {
            tv_sec: LINE_WAIT.as_secs() as i64,
            tv_nsec: 0,
        };
        let ready = rustix::event::poll(&mut fds, Some(&timeout)).unwrap();
        assert!(ready > 0, "no file {}", path.display());
        let _ = rustix::io::read(&watch, &mut buffer);
    }
}

/// Removes a tree, making every folder writable and searchable first.
pub fn remove_tree(dir: &Path) {
    fn open_up(dir: &Path) {
        let Ok(meta) = fs::symlink_metadata(dir) else {
            return;
        };
        if !meta.is_dir() {
            return;
        }
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o755));
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                open_up(&entry.path());
            }
        }
    }
    open_up(dir);
    let _ = fs::remove_dir_all(dir);
}

/// How a program ended, and what it printed.
#[derive(Debug)]
pub struct Ran {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// The command that starts `program` as the store starts its children:
/// through `/usr/bin/env`, which gives `SIGINT`, `SIGQUIT`, `SIGHUP` and
/// `SIGTERM` back their default action and replaces itself with it. A test
/// binary started with them ignored (a background job of a non-interactive
/// shell, `nohup`) would hand them down ignored, which `fake-pacman` and
/// `fake-pkexec` refuse.
#[allow(clippy::disallowed_methods)] // the tests' one place a process starts
fn fixture_command(program: &Path) -> Command {
    let mut command = Command::new("/usr/bin/env");
    command
        .arg("--default-signal=INT,QUIT,HUP,TERM")
        .arg("--")
        .arg(program);
    command
}

/// Runs `program` (a fixture, or a stand-in in a sandbox) with `args`, only
/// `PATH=/usr/bin`, `LC_ALL=C` and `env` in its environment, the signals
/// as the store leaves them ([`fixture_command`]), and `stdin` written then
/// closed.
pub fn run(program: &Path, args: &[&OsStr], env: &[(&str, &OsStr)], stdin: &[u8]) -> Ran {
    let mut child = fixture_command(program)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .envs(env.iter().map(|(name, value)| (*name, *value)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the fixture");
    let mut input = child.stdin.take().unwrap();
    // The program may end before it reads everything.
    let _ = input.write_all(stdin);
    drop(input);
    let output = child::output_within(child, LINE_WAIT, &program.display().to_string());
    Ran {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// A package of a sync database the tests write.
#[derive(Debug, Clone, Copy)]
pub struct SyncPkg<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub csize: u64,
    pub groups: &'a [&'a str],
    /// More `desc` fields, written as they are after the others.
    pub more: &'a str,
}

impl<'a> SyncPkg<'a> {
    pub fn new(name: &'a str, version: &'a str, csize: u64) -> Self {
        Self {
            name,
            version,
            csize,
            groups: &[],
            more: "",
        }
    }

    pub fn in_groups(mut self, groups: &'a [&'a str]) -> Self {
        self.groups = groups;
        self
    }

    pub fn with_fields(mut self, more: &'a str) -> Self {
        self.more = more;
        self
    }
}

/// A package file as makepkg lays it out (its dot files first, `.PKGINFO`
/// among them, then the payload), as one zstd frame: what the keyring
/// pre-step reads `.PKGINFO` from. `relations` are `.PKGINFO` lines such
/// as `depend = pacman`.
pub fn package_file(name: &str, version: &str, relations: &[&str]) -> Vec<u8> {
    let mut pkginfo = format!(
        "# Generated by makepkg 7.1.0\npkgname = {name}\npkgbase = {name}\n\
         pkgver = {version}\npkgdesc = A test package\narch = any\n"
    );
    for line in relations {
        pkginfo.push_str(line);
        pkginfo.push('\n');
    }
    let mut builder = tar::Builder::new(Vec::new());
    let mut add = |path: &str, kind: tar::EntryType, data: &[u8]| {
        let mut header = tar::Header::new_ustar();
        header.set_path(path).unwrap();
        header.set_entry_type(kind);
        header.set_size(data.len() as u64);
        header.set_mode(if kind.is_dir() { 0o755 } else { 0o644 });
        header.set_cksum();
        builder.append(&header, data).unwrap();
    };
    add(".BUILDINFO", tar::EntryType::Regular, b"format = 2\n");
    add(".MTREE", tar::EntryType::Regular, b"\x1f\x8b not read");
    add(".PKGINFO", tar::EntryType::Regular, pkginfo.as_bytes());
    add("usr/", tar::EntryType::Directory, b"");
    add("usr/share/test", tar::EntryType::Regular, &[0x99; 3000]);
    let tar = builder.into_inner().unwrap();
    ruzstd::encoding::compress_to_vec(tar.as_slice(), ruzstd::encoding::CompressionLevel::Fastest)
}

/// A signature-shaped `%PGPSIG%`: base64 of bytes that start like an
/// OpenPGP packet. pacman is a stand-in here, so nothing verifies it.
pub fn pgpsig() -> String {
    use base64::Engine as _;
    let mut bytes = vec![0x88, 0x75, 0x04, 0x00];
    bytes.extend(1..=60u8);
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// The sha256 of `bytes`, in lowercase hex.
pub fn sha256_bytes_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A gzip tar sync database: a `<name>-<version>/` folder and its `desc`
/// per package, as libalpm writes them.
pub fn sync_db(packages: &[SyncPkg<'_>]) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    for package in packages {
        let dir = format!("{}-{}/", package.name, package.version);
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_size(0);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, &dir, std::io::empty())
            .unwrap();
        let mut desc = format!(
            "%NAME%\n{}\n\n%VERSION%\n{}\n\n%DESC%\nA test package\n\n%CSIZE%\n{}\n\n",
            package.name, package.version, package.csize
        );
        if !package.groups.is_empty() {
            desc.push_str(&format!("%GROUPS%\n{}\n\n", package.groups.join("\n")));
        }
        desc.push_str(package.more);
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(desc.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, format!("{dir}desc"), desc.as_bytes())
            .unwrap();
    }
    let tar = tar.into_inner().unwrap();
    let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
    gzip.write_all(&tar).unwrap();
    gzip.finish().unwrap()
}

/// The sha256 of `line`, in lowercase hex: what `confirm` and
/// `keyring_consent` carry.
pub fn sha256_hex(line: &str) -> String {
    sha256_bytes_hex(line.as_bytes())
}

/// How long a test waits for the helper's next line before it fails: a
/// bound on a broken test, never part of what is tested.
const LINE_WAIT: Duration = Duration::from_secs(120);

/// A running `fake-pkexec` the test talks to line by line, as the app
/// does. Its pid is the helper's once the helper said `hello`
/// (`fake-pkexec` and `env` replace themselves with it). It runs in a
/// process group of its own, and what is still running of it, its
/// stand-ins and the commit unit's group (the helper starts that one in a
/// group of its own) is killed when this is dropped before the helper was
/// waited for: a test that fails or times out leaves no process behind.
pub struct Live {
    child: Child,
    /// The helper was waited for ([`end`](Self::end)): its pid is free, and
    /// a commit it started may still be finishing, as a test expects.
    waited: bool,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    /// stderr's lines as they come, for [`wait_for_stderr`](Self::wait_for_stderr).
    stderr_lines: Receiver<String>,
    stderr: Option<JoinHandle<String>>,
    /// Every line read so far, in order.
    pub seen: Vec<String>,
}

impl Live {
    /// Started as [`fixture_command`] starts it.
    fn start(program: &Path, arg: &str, env: &[(&str, &OsStr)]) -> Self {
        let mut child = fixture_command(program)
            .arg(arg)
            .env_clear()
            .env("PATH", "/usr/bin")
            .env("LC_ALL", "C")
            .envs(env.iter().map(|(name, value)| (*name, *value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .expect("start the fixture");
        let stdout = child.stdout.take().unwrap();
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        let stderr = child.stderr.take().unwrap();
        let (send_err, stderr_lines) = mpsc::channel();
        let stderr = std::thread::spawn(move || {
            let mut text = String::new();
            let mut reader = BufReader::new(stderr);
            let mut line = Vec::new();
            while matches!(reader.read_until(b'\n', &mut line), Ok(n) if n > 0) {
                let part = String::from_utf8_lossy(&line).into_owned();
                text.push_str(&part);
                // Nobody may be listening: the whole text is kept anyway.
                let _ = send_err.send(part);
                line.clear();
            }
            text
        });
        Self {
            stdin: child.stdin.take(),
            child,
            waited: false,
            lines,
            stderr_lines,
            stderr: Some(stderr),
            seen: Vec::new(),
        }
    }

    /// The helper's pid.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// The next line, as text; `None` once the helper closed its stdout.
    pub fn next_line(&mut self) -> Option<String> {
        match self.lines.recv_timeout(LINE_WAIT) {
            Ok(line) => {
                self.seen.push(line.clone());
                Some(line)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => None,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                panic!("no line from the helper; seen: {:?}", self.seen)
            }
        }
    }

    /// Waits for a line of the helper's stderr that holds `text`: `false`
    /// when its stderr ended without one.
    pub fn wait_for_stderr(&mut self, text: &str) -> bool {
        loop {
            match self.stderr_lines.recv_timeout(LINE_WAIT) {
                Ok(line) if line.contains(text) => return true,
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return false,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    panic!("no stderr line {text:?}; seen: {:?}", self.seen)
                }
            }
        }
    }

    /// The lines the helper wrote and the test did not read yet, without
    /// waiting for more.
    pub fn lines_so_far(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        while let Ok(line) = self.lines.try_recv() {
            self.seen.push(line.clone());
            lines.push(line);
        }
        lines
    }

    /// Reads lines up to the first of type `t`, and gives it with its text.
    pub fn wait_for(&mut self, t: &str) -> (Value, String) {
        loop {
            let Some(line) = self.next_line() else {
                panic!("the helper ended before {t:?}; seen: {:?}", self.seen)
            };
            let value: Value = serde_json::from_str(&line)
                .unwrap_or_else(|why| panic!("not JSON ({why}): {line:?}"));
            if value["t"] == t {
                return (value, line);
            }
        }
    }

    /// Writes `line` and its newline.
    pub fn send(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
    }

    /// [`send`](Self::send) for a line the helper is meant to refuse before
    /// it has read all of it (past its line bound it reads no more, answers
    /// and exits): the helper may close its end while the rest is still
    /// being written, and that broken pipe is no failure here. Any other
    /// write error still is, and what the helper answered is checked by the
    /// caller, from [`finish`](Self::finish), as for every refusal.
    pub fn send_expecting_refusal(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        let written = stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush());
        if let Err(why) = written {
            assert_eq!(
                why.kind(),
                std::io::ErrorKind::BrokenPipe,
                "writing the line: {why}"
            );
        }
    }

    /// Writes `bytes` as they are: no newline added.
    pub fn send_bytes(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        stdin.write_all(bytes).unwrap();
        stdin.flush().unwrap();
    }

    /// The app's `hello` and `request`.
    pub fn start_request(&mut self, verb: &str, targets: &[&str], assumed: &str) {
        self.send("{\"t\":\"hello\",\"protocol\":2}");
        let targets: Vec<String> = targets.iter().map(|t| format!("{t:?}")).collect();
        self.send(&format!(
            "{{\"t\":\"request\",\"verb\":\"{verb}\",\"scope\":\"system\",\"targets\":[{}],\"assumed\":{assumed}}}",
            targets.join(",")
        ));
    }

    /// Closes the helper's stdin: end of file.
    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }

    /// Sends `signal` to the helper.
    pub fn signal(&self, signal: rustix::process::Signal) {
        let pid = rustix::process::Pid::from_raw(self.pid() as i32).unwrap();
        rustix::process::kill_process(pid, signal).unwrap();
    }

    /// Reads to the end of the helper's output with stdin still open (an
    /// end of file would cancel), then closes stdin, waits for the exit, and
    /// gives the exit code, the lines not read yet, and stderr.
    pub fn finish(mut self) -> Ended {
        let mut rest = Vec::new();
        while let Some(line) = self.next_line() {
            rest.push(line);
        }
        self.end(rest)
    }

    /// [`finish`](Self::finish), where the helper must have closed its
    /// output within `bound` from now: past it the test fails at once,
    /// saying so, instead of waiting out the per-line bound.
    pub fn finish_within(mut self, bound: Duration) -> Ended {
        let deadline = std::time::Instant::now() + bound;
        let mut rest = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    self.seen.push(line.clone());
                    rest.push(line);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    panic!(
                        "the helper did not end within {bound:?}; seen: {:?}",
                        self.seen
                    )
                }
            }
        }
        self.end(rest)
    }

    fn end(mut self, rest: Vec<String>) -> Ended {
        self.stdin = None;
        let status = child::wait_within(&mut self.child, LINE_WAIT, "the helper's end");
        self.waited = true;
        let stderr = self.stderr.take().unwrap().join().unwrap();
        Ended {
            code: status.code(),
            rest,
            stderr,
            seen: std::mem::take(&mut self.seen),
        }
    }

    /// What is running of this helper's family: its own process group and
    /// every process below it, with their groups (a group the family leads
    /// counts whole). Not the zombies: they are dead, only not reaped.
    pub fn family(&self) -> Vec<Member> {
        family_of(self.pid() as i32, &mut BTreeSet::new())
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        if self.waited {
            return;
        }
        // The pid is still this child's: not reaped yet.
        kill_family(self.pid() as i32);
        let _ = self.child.wait();
    }
}

/// A process of a [`Live`]'s family, from `/proc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Member {
    pub pid: i32,
    pub pgid: i32,
}

/// What still runs (zombies are not running) among `family`'s pids and in
/// its process groups.
pub fn running_in(family: &[Member]) -> Vec<Member> {
    processes()
        .into_iter()
        .filter(|(pid, _, pgid)| {
            family
                .iter()
                .any(|member| member.pid == *pid || member.pgid == *pgid)
        })
        .map(|(pid, _, pgid)| Member { pid, pgid })
        .collect()
}

/// Every non-zombie process: `(pid, ppid, pgid)`, from `/proc/<pid>/stat`
/// (whose name field may hold anything, spaces and parentheses included:
/// the fields that matter come after its last `)`).
fn processes() -> Vec<(i32, i32, i32)> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some((_, rest)) = stat.rsplit_once(')') else {
            continue;
        };
        let mut fields = rest.split_whitespace();
        let (Some(state), Some(ppid), Some(pgid)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if let (false, Ok(ppid), Ok(pgid)) = (state == "Z", ppid.parse(), pgid.parse()) {
            found.push((pid, ppid, pgid));
        }
    }
    found
}

/// What runs of `root`'s family: `root`, what descends from a member by
/// parent, and what is in a process group a member leads. `groups` gets
/// the groups led (and keeps those of earlier calls, which is what finds
/// the members whose parent died).
fn family_of(root: i32, groups: &mut BTreeSet<i32>) -> Vec<Member> {
    let table = processes();
    let mut pids = BTreeSet::from([root]);
    groups.insert(root);
    loop {
        let before = (pids.len(), groups.len());
        for &(pid, ppid, pgid) in &table {
            if pids.contains(&ppid) || groups.contains(&pgid) {
                pids.insert(pid);
            }
            if pids.contains(&pid) && pgid == pid {
                groups.insert(pid);
            }
        }
        if before == (pids.len(), groups.len()) {
            break;
        }
    }
    table
        .into_iter()
        .filter(|(pid, _, _)| pids.contains(pid))
        .map(|(pid, _, pgid)| Member { pid, pgid })
        .collect()
}

/// Kills (`SIGKILL`) everything that runs of `root`'s family, again until
/// nothing does: a fork between the scan and the kill is found by the next
/// one, by its group when its parent is dead already. Only ever the
/// family: each pid by itself, and a group only when a member leads it,
/// never pid 0 or 1 nor this test's own group.
fn kill_family(root: i32) {
    let own = rustix::process::getpgrp().as_raw_nonzero().get();
    let mut groups = BTreeSet::new();
    for _ in 0..200 {
        let family = family_of(root, &mut groups);
        if family.is_empty() {
            return;
        }
        for &group in groups.iter().filter(|&&group| group > 1 && group != own) {
            let _ = rustix::process::kill_process_group(
                rustix::process::Pid::from_raw(group).unwrap(),
                rustix::process::Signal::KILL,
            );
        }
        for member in family.iter().filter(|member| member.pid > 1) {
            let _ = rustix::process::kill_process(
                rustix::process::Pid::from_raw(member.pid).unwrap(),
                rustix::process::Signal::KILL,
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// How a [`Live`] run ended.
#[derive(Debug)]
pub struct Ended {
    pub code: Option<i32>,
    /// The lines not read before the end.
    pub rest: Vec<String>,
    pub stderr: String,
    /// Every line of the run.
    pub seen: Vec<String>,
}

impl Ended {
    /// The last line, parsed.
    pub fn last(&self) -> Value {
        let line = self.seen.last().expect("the helper said something");
        serde_json::from_str(line).unwrap()
    }
}
