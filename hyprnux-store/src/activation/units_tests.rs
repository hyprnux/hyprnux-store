//! The activation service's user units (`data/systemd/hyprnux-store-
//! activation.*`), read as systemd reads their keys: the path unit starts
//! the service when the page's request is there, and the service runs the
//! store as the user and sets none of the sandbox keys, because it starts
//! pkexec.

use std::path::Path;

use super::folder::{FOLDER, PARENT, REQUEST};
use crate::cli::{parse, Command};
use crate::sources::updates::units_tests::{settings, value};

fn text(name: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("data/systemd")
            .join(name),
    )
    .unwrap()
}

#[test]
fn the_service_runs_the_two_command_lines_the_store_parses() {
    let service = settings("hyprnux-store-activation.service");
    let start = value(&service, "Service", "ExecStart").expect("an ExecStart");
    let settle = value(&service, "Service", "ExecStopPost").expect("an ExecStopPost");
    assert_eq!(start, "/usr/bin/hyprnux-store --activation-service");
    assert_eq!(
        settle,
        "/usr/bin/hyprnux-store --activation-service --settle"
    );
    // The program by its absolute path and literal arguments, no shell and
    // no prefix: and nothing else runs.
    assert_eq!(
        service
            .iter()
            .filter(|(_, key, _)| key.starts_with("Exec"))
            .count(),
        2
    );
    for (line, settle) in [(start, false), (settle, true)] {
        let args: Vec<String> = line
            .split_whitespace()
            .skip(1)
            .map(str::to_string)
            .collect();
        assert_eq!(
            parse(&args),
            Ok(Command::ActivationService { settle }),
            "{line}"
        );
    }
}

#[test]
fn the_service_waits_as_long_as_an_install_does_and_keeps_no_core() {
    let service = settings("hyprnux-store-activation.service");
    for (key, expected) in [
        ("Type", "oneshot"),
        ("TimeoutStartSec", "infinity"),
        ("TimeoutStopSec", "30"),
        ("KillMode", "mixed"),
        ("UMask", "0077"),
        ("LimitCORE", "0"),
    ] {
        assert_eq!(value(&service, "Service", key), Some(expected), "{key}");
    }
    assert_eq!(
        value(&service, "Install", "WantedBy"),
        Some("hyprnux-session.target")
    );
    assert_eq!(
        value(&service, "Unit", "PartOf"),
        Some("graphical-session.target")
    );
    assert_eq!(
        value(&service, "Unit", "After"),
        Some("graphical-session.target")
    );
}

/// The install starts `pkexec`, a setuid program: `NoNewPrivileges` and the
/// namespace, syscall and filesystem sandboxes would each make it fail. The
/// unit says so in its own words, and sets none of them.
#[test]
fn the_service_sets_no_sandbox_because_it_starts_pkexec() {
    let service = settings("hyprnux-store-activation.service");
    for key in [
        "NoNewPrivileges",
        "ProtectSystem",
        "ProtectHome",
        "ProtectKernelTunables",
        "ProtectControlGroups",
        "PrivateTmp",
        "PrivateDevices",
        "PrivateUsers",
        "PrivateNetwork",
        "RestrictNamespaces",
        "RestrictAddressFamilies",
        "RestrictSUIDSGID",
        "RestrictRealtime",
        "SystemCallFilter",
        "SystemCallArchitectures",
        "CapabilityBoundingSet",
        "AmbientCapabilities",
        "LockPersonality",
        "MemoryDenyWriteExecute",
        "ReadOnlyPaths",
        "ReadWritePaths",
        "InaccessiblePaths",
        "User",
        "Group",
        "DynamicUser",
        "PermissionsStartOnly",
    ] {
        assert_eq!(value(&service, "Service", key), None, "{key}");
    }
    let raw = text("hyprnux-store-activation.service");
    let comment = raw
        .lines()
        .filter(|line| line.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(comment.contains("NO NoNewPrivileges"));
    assert!(comment.contains("pkexec"));
}

/// The path unit starts the service while the request is there: a service
/// that could not delete it would start again at once. The default start
/// limit (5 in 10 s) ends that loop, so it is never switched off here.
#[test]
fn the_service_keeps_systemds_start_limit() {
    let service = settings("hyprnux-store-activation.service");
    let limits: Vec<_> = service
        .iter()
        .filter(|(_, key, _)| key.starts_with("StartLimit"))
        .collect();
    assert!(limits.is_empty(), "{limits:?}");
}

#[test]
fn the_path_unit_starts_the_service_when_the_request_is_there() {
    let path = settings("hyprnux-store-activation.path");
    let watched: Vec<&str> = path
        .iter()
        .filter(|(section, key, _)| section == "Path" && key.starts_with("Path"))
        .map(|(_, key, value)| {
            assert_eq!(key, "PathExists", "{key}={value}");
            value.as_str()
        })
        .collect();
    // The folder the service opens, from the home folder, and the request in
    // it: one file, so no other write starts the service.
    assert_eq!(
        watched,
        [format!("%h/.local/state/{PARENT}/{FOLDER}/{REQUEST}")]
    );
    assert_eq!(
        value(&path, "Path", "Unit"),
        Some("hyprnux-store-activation.service")
    );
    assert_eq!(
        value(&path, "Install", "WantedBy"),
        Some("hyprnux-session.target")
    );
    assert_eq!(
        value(&path, "Unit", "PartOf"),
        Some("graphical-session.target")
    );
    // Not After=graphical-session.target: that is an ordering cycle with
    // paths.target.
    assert_eq!(value(&path, "Unit", "After"), None);
}
