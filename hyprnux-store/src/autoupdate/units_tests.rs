//! The schedule's user units (`data/systemd/hyprnux-store-schedule.*`), read
//! as systemd reads their keys: the path unit watches the settings and lock
//! files only, and the service starts the store without a shell, never as
//! root, writing nothing but the timer's drop-in folder.

use super::schedule::DROPIN_DIR;
use crate::sources::updates::units_tests::{settings, value};

#[test]
fn the_path_unit_follows_the_settings_and_the_lock_files_only() {
    let path = settings("hyprnux-store-schedule.path");
    let watched: Vec<&str> = path
        .iter()
        .filter(|(section, _, _)| section == "Path")
        .filter(|(_, key, _)| key.starts_with("Path"))
        .map(|(_, key, value)| {
            assert_eq!(key, "PathChanged", "{key}={value}");
            value.as_str()
        })
        .collect();
    assert_eq!(
        watched,
        [
            "%E/hyprnux/store.json",
            "/etc/hyprnux/store-locks.json",
            "/usr/lib/hyprnux/store-locks.json",
        ]
    );
    assert_eq!(
        value(&path, "Path", "Unit"),
        Some("hyprnux-store-schedule.service")
    );
    assert_eq!(
        value(&path, "Install", "WantedBy"),
        Some("hyprnux-session.target")
    );
}

#[test]
fn the_schedule_service_writes_the_dropin_folder_alone_never_as_root() {
    let service = settings("hyprnux-store-schedule.service");
    assert_eq!(
        value(&service, "Service", "ExecStart"),
        Some("/usr/bin/hyprnux-store --apply-schedule")
    );
    assert_eq!(
        service
            .iter()
            .filter(|(_, k, _)| k.starts_with("Exec"))
            .count(),
        1
    );
    for key in [
        "User",
        "Group",
        "DynamicUser",
        "PermissionsStartOnly",
        "AmbientCapabilities",
        "ReadWritePaths",
        "StateDirectory",
        "RuntimeDirectory",
        "CacheDirectory",
    ] {
        assert_eq!(value(&service, "Service", key), None, "{key}");
    }
    let folder = format!("systemd/user/{DROPIN_DIR}");
    for (key, expected) in [
        ("Type", "oneshot"),
        ("TimeoutStartSec", "2min"),
        ("NoNewPrivileges", "yes"),
        ("UMask", "0077"),
        ("ProtectSystem", "strict"),
        ("ConfigurationDirectory", folder.as_str()),
        ("ConfigurationDirectoryMode", "0700"),
        ("RestrictAddressFamilies", "AF_UNIX"),
        ("LockPersonality", "yes"),
        ("RestrictNamespaces", "yes"),
        ("SystemCallArchitectures", "native"),
    ] {
        assert_eq!(value(&service, "Service", key), Some(expected), "{key}");
    }
    // Applied once at the start of each session too.
    assert_eq!(
        value(&service, "Install", "WantedBy"),
        Some("hyprnux-session.target")
    );
}

/// The path unit starts the schedule service on each save of the settings:
/// systemd's start limit (5 starts in 10 s by default) would stop it after
/// a burst of saves, and the path unit with it for the rest of the session.
#[test]
fn the_schedule_service_has_no_start_limit() {
    let service = settings("hyprnux-store-schedule.service");
    assert_eq!(value(&service, "Unit", "StartLimitIntervalSec"), Some("0"));
    // Once: no other start-limit key, in [Unit] or in [Service] (an old
    // spelling there would set the limit again).
    let limits: Vec<_> = service
        .iter()
        .filter(|(_, key, _)| key.starts_with("StartLimit"))
        .collect();
    assert_eq!(limits.len(), 1, "{limits:?}");
}

/// The automatic update's service: the store's `--auto-update` alone, as
/// the user, writing nothing but the user's Flatpak installation and
/// Flatpak's cache; pulled in by each scheduled check, never installed on
/// its own (no `[Install]`).
#[test]
fn the_autoupdate_service_runs_the_store_as_the_user_and_writes_flatpak_alone() {
    let service = settings("hyprnux-store-autoupdate.service");
    let exec: Vec<_> = service
        .iter()
        .filter(|(_, k, _)| k.starts_with("Exec"))
        .collect();
    assert_eq!(exec.len(), 1);
    assert_eq!(
        value(&service, "Service", "ExecStart"),
        Some("/usr/bin/hyprnux-store --auto-update")
    );
    for key in [
        "User",
        "Group",
        "DynamicUser",
        "PermissionsStartOnly",
        "AmbientCapabilities",
        "CapabilityBoundingSet",
    ] {
        assert_eq!(value(&service, "Service", key), None, "{key}");
    }
    for (key, expected) in [
        ("Type", "oneshot"),
        ("NoNewPrivileges", "yes"),
        ("ProtectSystem", "strict"),
        ("PrivateTmp", "yes"),
        ("ReadWritePaths", "-%h/.local/share/flatpak -%C/flatpak"),
        ("RestrictAddressFamilies", "AF_UNIX AF_INET AF_INET6"),
        ("LockPersonality", "yes"),
        ("SystemCallArchitectures", "native"),
    ] {
        assert_eq!(value(&service, "Service", key), Some(expected), "{key}");
    }
    assert!(service.iter().all(|(section, _, _)| section != "Install"));
    // Each scheduled check pulls it in.
    let check = settings("hyprnux-store-updates.service");
    assert_eq!(
        value(&check, "Unit", "Wants"),
        Some("hyprnux-store-autoupdate.service")
    );
    assert_eq!(value(&check, "Unit", "Before"), None);
}
