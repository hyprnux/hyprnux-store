//! Settings' Sources page: the fixture records the exact start, a missing
//! Settings refuses, the stand-in starts detached with the fixed argv and
//! the session's variables only. The real Settings never starts.

use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use rustix::fs::{FileType, Mode};

use super::*;
use crate::process::FixtureExec;
use crate::test_support::{write_executable, Scratch};

/// A FIFO at `path`, for a stand-in to block on or to write into.
fn fifo(path: &Path) {
    rustix::fs::mknodat(
        rustix::fs::CWD,
        path,
        FileType::Fifo,
        Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
}

/// A sandbox whose `/usr/bin/hyprnux-settings` is `script`.
fn sandbox(label: &str, script: &str) -> (Scratch, PathBuf) {
    let scratch = Scratch::new(label);
    let bin = scratch.path().join("usr/bin");
    fs::create_dir_all(&bin).unwrap();
    let program = bin.join("hyprnux-settings");
    write_executable(&program, script.as_bytes(), 0o755);
    (scratch, program)
}

#[test]
fn the_program_is_settings_and_never_a_call() {
    assert_eq!(Program::HyprnuxSettings.path(), "/usr/bin/hyprnux-settings");
    assert!(!Program::HyprnuxSettings.is_local_read());
    assert_eq!(SETTINGS_SOURCES_ARGS, ["--page", "store-sources"]);
}

#[test]
fn a_fixture_records_the_exact_program_and_argv_and_starts_nothing() {
    let fixture = FixtureExec::new().into_shared();
    let exec = Exec::Fixture(fixture.clone());
    assert!(exec.has_settings());
    assert_eq!(exec.open_settings_sources(), Ok(()));
    let started: Vec<Vec<OsString>> = vec![vec![
        "/usr/bin/hyprnux-settings".into(),
        "--page".into(),
        "store-sources".into(),
    ]];
    assert_eq!(fixture.settings_opened(), started);
    assert_eq!(fixture.runs(), 0, "no call ran");
}

#[test]
fn a_missing_settings_refuses_with_nothing_started() {
    let fixture = FixtureExec::new().without_settings().into_shared();
    let exec = Exec::Fixture(fixture.clone());
    assert!(!exec.has_settings());
    assert_eq!(
        exec.open_settings_sources(),
        Err(SettingsOpenError::Missing)
    );
    assert!(fixture.settings_opened().is_empty());

    // The stand-in runner with no stand-in: missing, nothing started.
    let empty = Scratch::new("settings-none");
    let exec = Exec::stand_in(empty.path());
    assert!(!exec.has_settings());
    assert_eq!(
        exec.open_settings_sources(),
        Err(SettingsOpenError::Missing)
    );

    // A path that is not there, past the checks: missing, guard free again.
    static GUARD: AtomicBool = AtomicBool::new(false);
    let gone = empty.path().join("usr/bin/hyprnux-settings");
    assert_eq!(
        start_and_reap(&gone, &[], &GUARD).map(drop),
        Err(SettingsOpenError::Missing)
    );
    assert!(!GUARD.load(Ordering::Acquire));
}

#[test]
fn the_refusing_runner_starts_nothing() {
    let refused = Exec::Refuse.open_settings_sources();
    assert!(
        matches!(
            refused,
            Err(SettingsOpenError::NotStarted(ExecError::Refused(_)))
        ),
        "{refused:?}"
    );
}

#[test]
fn only_the_session_variables_pass_set_not_empty_and_bounded() {
    let long = OsString::from("x".repeat(SESSION_VALUE_MAX + 1));
    let edge = OsString::from("y".repeat(SESSION_VALUE_MAX));
    let given = |name: &str| -> Option<OsString> {
        match name {
            "HOME" => Some("/home/someone".into()),
            "WAYLAND_DISPLAY" => Some("wayland-1".into()),
            "LANG" => Some("fr_FR.UTF-8".into()),
            "XDG_DATA_DIRS" => Some(long.clone()),
            "XDG_CONFIG_DIRS" => Some(edge.clone()),
            "LC_ALL" => Some(OsString::new()),
            "http_proxy" | "WAYLAND_APP_ID" | "LD_PRELOAD" => Some("no".into()),
            _ => None,
        }
    };
    let passed = session_variables(given);
    let names: Vec<&str> = passed.iter().map(|(name, _)| *name).collect();
    assert_eq!(
        names,
        ["HOME", "WAYLAND_DISPLAY", "XDG_CONFIG_DIRS", "LANG"]
    );
    assert_eq!(passed[1].1, OsString::from("wayland-1"));
    assert!(SESSION_VARIABLES.iter().all(|name| *name != "PATH"));
}

/// The stand-in writes its argv, its environment and its session into a
/// FIFO the test reads to its end: the start, detached, as the real one.
#[test]
fn the_stand_in_starts_detached_with_the_fixed_argv_and_session_variables() {
    let script = "#!/usr/bin/sh\n\
        read -r pid comm state ppid pgrp sid rest < /proc/$$/stat\n\
        {\n\
          printf 'arg=%s\\n' \"$@\"\n\
          printf 'pid=%s sid=%s\\n' \"$pid\" \"$sid\"\n\
          [ -t 0 ] && echo stdin=tty\n\
          /usr/bin/env\n\
        } > \"${0%/*}/out\"\n";
    let (scratch, program) = sandbox("settings-stand-in", script);
    fifo(&program.with_file_name("out"));

    let exec = Exec::stand_in(scratch.path());
    assert!(exec.has_settings());
    assert_eq!(exec.open_settings_sources(), Ok(()));
    // Blocks until the stand-in wrote everything and closed the FIFO.
    let said = fs::read_to_string(program.with_file_name("out")).unwrap();
    let lines: Vec<&str> = said.lines().collect();

    let args: Vec<&str> = lines
        .iter()
        .filter_map(|l| l.strip_prefix("arg="))
        .collect();
    assert_eq!(args, SETTINGS_SOURCES_ARGS, "{said}");
    let session = lines.iter().find(|l| l.starts_with("pid=")).unwrap();
    let (pid, sid) = session.split_once(' ').unwrap();
    assert_eq!(
        pid.strip_prefix("pid="),
        sid.strip_prefix("sid="),
        "own session: {said}"
    );
    assert!(!said.contains("stdin=tty"));

    let env: Vec<(&str, &str)> = lines
        .iter()
        .filter(|l| !l.starts_with("arg=") && !l.starts_with("pid="))
        .filter_map(|l| l.split_once('='))
        .collect();
    assert!(env.contains(&("PATH", "/usr/bin")), "{said}");
    assert!(
        !env.contains(&("LC_ALL", "C")) || std::env::var_os("LC_ALL").is_some_and(|v| v == "C")
    );
    // The shell's own (`PWD`, `SHLVL`, `_`, `OLDPWD`) aside, only the
    // session's variables, each as the store has it.
    let expected = session_variables(|name| std::env::var_os(name));
    for (name, value) in env {
        if matches!(name, "PATH" | "PWD" | "SHLVL" | "_" | "OLDPWD") {
            continue;
        }
        let wanted = expected.iter().find(|(given, _)| *given == name);
        assert!(
            wanted.is_some_and(|(_, given)| given.to_str() == Some(value)),
            "{name} reached Settings: {said}"
        );
    }
}

/// While the Settings the store started runs, another start starts
/// nothing; its end, waited for by its own thread, frees the next.
#[test]
fn one_settings_at_a_time_until_its_end() {
    let script = "#!/usr/bin/sh\nread -r _ < \"${0%/*}/hold\"\n";
    let (_scratch, program) = sandbox("settings-one", script);
    let hold = program.with_file_name("hold");
    fifo(&hold);

    static GUARD: AtomicBool = AtomicBool::new(false);
    let reaper = start_and_reap(&program, &[], &GUARD).unwrap();
    assert!(GUARD.load(Ordering::Acquire));
    assert_eq!(
        start_and_reap(&program, &[], &GUARD).map(drop),
        Err(SettingsOpenError::StillOpen)
    );
    // Opening for writing waits for the stand-in to read; the line ends it.
    let mut writer = fs::OpenOptions::new().write(true).open(&hold).unwrap();
    writer.write_all(b"\n").unwrap();
    drop(writer);
    reaper.join().unwrap();
    assert!(
        !GUARD.load(Ordering::Acquire),
        "its end frees the next start"
    );
}
