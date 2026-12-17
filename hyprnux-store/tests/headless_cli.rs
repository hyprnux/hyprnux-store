//! The headless modes as Settings starts them: the debug binary, by its
//! path, with no `PATH` of its own, the stand-in seam set
//! (`HYPRNUX_STORE_ELEVATE_CMD` and `HYPRNUX_STORE_ROOT` on a sandbox) and
//! a private `XDG_RUNTIME_DIR` in it. The closed list of packages is read
//! from that sandbox's activation entries, as the system's are on the real
//! one.
//!
//! The stand-in seam exists only in a debug build. A release build (the
//! recipe's `check()`) reads the closed list of the machine that builds, so
//! these tests do not run there.
//!
//! These runs end before anything is planned: a debug build plans with the
//! system's own `pacman-conf` and `pacman`, which no test runs. Whole runs,
//! cancels and signals in each phase are the runner's tests
//! (`src/headless/tests.rs`), over the same code.

#![cfg(debug_assertions)]

mod helper_support;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use helper_support::{fixture, run, Ran, Sandbox};
use serde_json::Value;

fn store() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_hyprnux-store"))
}

/// The activation entry the seats ship: its package is the one the runs
/// below name.
const ENTRY: &str = r#"{"v":1,"id":"demo","package":"hyprnux-example","unit":"hyprnux-example.service","file":"example/example.json","key":"example.enabled","version":1}"#;

/// A sandbox with a private runtime folder and a home of its own.
struct Seat {
    sandbox: Sandbox,
    runtime: PathBuf,
    home: PathBuf,
}

impl Seat {
    /// A seat whose system ships the activation entry `demo`, which names
    /// `hyprnux-example`.
    fn new(label: &str) -> Self {
        let seat = Self::without_entry(label);
        let mut folder = seat.sandbox.base();
        for piece in ["usr", "share", "hyprnux", "store", "activation.d"] {
            folder.push(piece);
            fs::create_dir_all(&folder).unwrap();
            fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let file = folder.join("demo.json");
        fs::write(&file, ENTRY).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        seat
    }

    /// A seat whose system ships no activation entry at all.
    fn without_entry(label: &str) -> Self {
        let sandbox = Sandbox::new(label);
        let runtime = sandbox.at("run/user-test");
        fs::create_dir_all(&runtime).unwrap();
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
        let home = sandbox.at("home/someone");
        fs::create_dir_all(&home).unwrap();
        Self {
            sandbox,
            runtime,
            home,
        }
    }

    fn run(&self, args: &[&str], stdin: &[u8]) -> Ran {
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        let pkexec = fixture("fake-pkexec");
        let base = self.sandbox.base();
        let config = self.home.join(".config");
        let state = self.home.join(".local/state");
        let cache = self.home.join(".cache");
        run(
            store(),
            &args,
            &[
                ("XDG_RUNTIME_DIR", self.runtime.as_os_str()),
                ("HOME", self.home.as_os_str()),
                ("XDG_CONFIG_HOME", config.as_os_str()),
                ("XDG_STATE_HOME", state.as_os_str()),
                ("XDG_CACHE_HOME", cache.as_os_str()),
                ("HYPRNUX_STORE_ELEVATE_CMD", pkexec.as_os_str()),
                ("HYPRNUX_STORE_ROOT", base.as_os_str()),
            ],
            stdin,
        )
    }

    /// Holds the root lane as another Store transaction would.
    fn hold_the_root_lane(&self) -> fs::File {
        let folder = self.runtime.join("hyprnux-store");
        fs::create_dir_all(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(folder.join("root-lane.lock"))
            .unwrap();
        rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();
        file
    }
}

/// The stream's lines, each checked: one JSON object, under 4 KiB.
fn lines(ran: &Ran) -> Vec<Value> {
    assert!(ran.stdout.ends_with('\n') || ran.stdout.is_empty());
    ran.stdout
        .lines()
        .map(|line| {
            assert!(line.len() < 4096, "{line}");
            serde_json::from_str(line).unwrap_or_else(|_| panic!("{line}"))
        })
        .collect()
}

fn types(lines: &[Value]) -> Vec<&str> {
    lines
        .iter()
        .map(|line| line["t"].as_str().unwrap())
        .collect()
}

#[test]
fn a_refused_command_line_prints_nothing_and_exits_2() {
    let seat = Seat::new("headless-cli-usage");
    for line in [
        &["--install-headless", "hyprnux-example"][..],
        &["--install-headless", "hyprnux-example", "--json"],
        &["--plan", "hyprnux-example", "--json-lines"],
        &[
            "--plan",
            "hyprnux-example",
            "--json",
            "--install-headless",
            "hyprnux-example",
        ],
        &[
            "--install-headless",
            "hyprnux-example",
            "--json-lines",
            "--help",
        ],
        &[
            "--install-headless",
            "extra/hyprnux-example",
            "--json-lines",
        ],
        &["--install-headless", "-rf", "--json-lines"],
        &["--plan", "a b", "--json"],
    ] {
        let ran = seat.run(line, b"");
        assert_eq!(ran.code, Some(2), "{line:?}: {ran:?}");
        assert_eq!(ran.stdout, "", "{line:?}");
    }
}

#[test]
fn a_name_off_the_list_is_request_not_allowed() {
    let seat = Seat::new("headless-cli-off-list");
    let ran = seat.run(&["--install-headless", "vlc", "--json-lines"], b"");
    let lines = lines(&ran);
    assert_eq!(types(&lines), ["hello", "refused"], "{ran:?}");
    assert_eq!(lines[0]["protocol"], "headless.1");
    assert_eq!(lines[1]["code"], "request");
    assert_eq!(lines[1]["detail"]["reason"], "not_allowed");
    assert_eq!(ran.code, Some(2));
    // Nothing was read or made: not even the runtime folder.
    assert!(!seat.runtime.join("hyprnux-store").exists());

    let ran = seat.run(&["--plan", "vlc", "--json"], b"");
    assert_eq!(
        ran.stdout,
        "{\"version\":1,\"state\":\"refused\",\"cause\":\"request\",\"reason\":\"not_allowed\"}\n"
    );
    assert_eq!(ran.code, Some(2));
}

#[test]
fn a_package_without_an_entry_is_request_not_allowed() {
    let seat = Seat::without_entry("headless-cli-no-entry");
    let ran = seat.run(
        &["--install-headless", "hyprnux-example", "--json-lines"],
        b"",
    );
    let lines = lines(&ran);
    assert_eq!(types(&lines), ["hello", "refused"], "{ran:?}");
    assert_eq!(lines[1]["code"], "request");
    assert_eq!(lines[1]["detail"]["reason"], "not_allowed");
    assert_eq!(ran.code, Some(2));
    assert!(!seat.runtime.join("hyprnux-store").exists());

    let ran = seat.run(&["--plan", "hyprnux-example", "--json"], b"");
    assert_eq!(
        ran.stdout,
        "{\"version\":1,\"state\":\"refused\",\"cause\":\"request\",\"reason\":\"not_allowed\"}\n"
    );
    assert_eq!(ran.code, Some(2));
}

#[test]
fn a_held_root_lane_is_busy_before_any_prompt() {
    let seat = Seat::new("headless-cli-busy");
    let held = seat.hold_the_root_lane();
    // stdin left open would be the same: busy comes before it is read.
    let ran = seat.run(
        &["--install-headless", "hyprnux-example", "--json-lines"],
        b"",
    );
    let lines = lines(&ran);
    assert_eq!(types(&lines), ["hello", "refused"], "{ran:?}");
    assert_eq!(lines[1]["code"], "busy");
    assert_eq!(lines[1]["detail"], serde_json::json!({}));
    assert_eq!(ran.code, Some(6));
    // fake-pkexec never ran.
    assert!(!seat.sandbox.base().join("fake/mode").exists());
    drop(held);
}

#[test]
fn a_runtime_folder_that_is_a_link_is_refused_before_any_prompt() {
    let seat = Seat::new("headless-cli-link");
    let elsewhere = seat.sandbox.at("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(&elsewhere, seat.runtime.join("hyprnux-store")).unwrap();
    let ran = seat.run(
        &["--install-headless", "hyprnux-example", "--json-lines"],
        b"",
    );
    let lines = lines(&ran);
    assert_eq!(types(&lines), ["hello", "refused"], "{ran:?}");
    assert_eq!(lines[1]["code"], "internal");
    assert_eq!(ran.code, Some(1));
    assert!(!elsewhere.join("root-lane.lock").exists());
}
