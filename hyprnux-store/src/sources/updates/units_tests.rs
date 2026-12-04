//! The user units of the scheduled check (`data/systemd/`), read as systemd
//! reads their keys: the program is started without a shell, never as
//! root, and the service keeps its sandbox. The reader is shared with the
//! schedule's units (`autoupdate`).

use std::path::Path;

use crate::test_support::{child, Scratch};

/// The list keys a unit may set on several lines, each line adding one
/// entry: the path unit's watches. Every other key is set once.
const LIST_KEYS: [(&str, &str); 5] = [
    ("Path", "PathExists"),
    ("Path", "PathExistsGlob"),
    ("Path", "PathChanged"),
    ("Path", "PathModified"),
    ("Path", "DirectoryNotEmpty"),
];

/// `(section, key, value)` of each setting line of `data/systemd/<name>`,
/// comments and blank lines left out ([`parse`]).
pub(crate) fn settings(name: &str) -> Vec<(String, String, String)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("data/systemd")
        .join(name);
    parse(name, &std::fs::read_to_string(&path).unwrap())
}

/// `(section, key, value)` of each setting line of `text`. A key is set
/// once, as a later line could undo an earlier one; a list key
/// ([`LIST_KEYS`]) may come again, each line one more entry, but never
/// empty (an empty value resets the list).
fn parse(name: &str, text: &str) -> Vec<(String, String, String)> {
    let mut section = String::new();
    let mut out: Vec<(String, String, String)> = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.to_string();
            continue;
        }
        assert!(!line.ends_with('\\'), "{name}: no continued line: {line}");
        let (key, value) = line
            .split_once('=')
            .unwrap_or_else(|| panic!("{name}: not a setting: {line}"));
        let (key, value) = (key.trim(), value.trim());
        let list = LIST_KEYS.contains(&(section.as_str(), key));
        if list {
            assert!(!value.is_empty(), "{name}: [{section}] {key} reset");
        } else {
            assert!(
                !out.iter().any(|(s, k, _)| *s == section && k == key),
                "{name}: [{section}] {key} set twice"
            );
        }
        out.push((section.clone(), key.into(), value.into()));
    }
    out
}

pub(crate) fn value<'a>(
    all: &'a [(String, String, String)],
    section: &str,
    key: &str,
) -> Option<&'a str> {
    all.iter()
        .find(|(s, k, _)| s == section && k == key)
        .map(|(_, _, v)| v.as_str())
}

#[test]
fn the_service_starts_the_store_without_a_shell_and_never_as_root() {
    let service = settings("hyprnux-store-updates.service");
    let exec = value(&service, "Service", "ExecStart").expect("an ExecStart");
    // The program itself, by its absolute path, with literal arguments:
    // no shell, no prefix (`+`, `!` and the others change privileges or
    // failure), nothing expanded.
    assert_eq!(exec, "/usr/bin/hyprnux-store --check-updates --await-open");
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
    ] {
        assert_eq!(value(&service, "Service", key), None, "{key}");
    }
    assert_eq!(value(&service, "Service", "Type"), Some("oneshot"));
    let timeout = value(&service, "Service", "TimeoutStartSec").expect("a bounded run");
    assert!(
        !timeout.is_empty() && timeout != "infinity" && timeout != "0",
        "{timeout}"
    );
}

#[test]
fn the_service_keeps_its_sandbox() {
    let service = settings("hyprnux-store-updates.service");
    for (key, expected) in [
        ("NoNewPrivileges", "yes"),
        ("Nice", "10"),
        ("IOSchedulingClass", "idle"),
        ("ProtectSystem", "strict"),
        (
            "ReadWritePaths",
            "%t/hyprnux-store %S/hyprnux-store %C/hyprnux-store",
        ),
        ("RestrictAddressFamilies", "AF_UNIX AF_INET AF_INET6"),
        ("LockPersonality", "yes"),
        ("RestrictNamespaces", "yes"),
        ("SystemCallArchitectures", "native"),
        ("UMask", "0077"),
        ("RuntimeDirectory", "hyprnux-store"),
        ("RuntimeDirectoryMode", "0700"),
        ("StateDirectory", "hyprnux-store"),
        ("StateDirectoryMode", "0700"),
        ("CacheDirectory", "hyprnux-store"),
        ("CacheDirectoryMode", "0700"),
    ] {
        assert_eq!(value(&service, "Service", key), Some(expected), "{key}");
    }
    assert_eq!(
        value(&service, "Unit", "PartOf"),
        Some("graphical-session.target")
    );
}

#[test]
fn the_timer_runs_at_the_default_schedule_in_a_hyprnux_session() {
    let timer = settings("hyprnux-store-updates.timer");
    // The settings' default schedule: with it, no drop-in is written.
    let default = crate::autoupdate::schedule::Schedule::DEFAULT;
    for (key, expected) in [
        ("OnCalendar", default.on_calendar().as_str()),
        ("Persistent", "true"),
        (
            "RandomizedDelaySec",
            crate::autoupdate::schedule::RANDOMIZED_DELAY,
        ),
    ] {
        assert_eq!(value(&timer, "Timer", key), Some(expected), "{key}");
    }
    // The service of the same name, nothing else.
    assert_eq!(value(&timer, "Timer", "Unit"), None);
    assert_eq!(
        value(&timer, "Install", "WantedBy"),
        Some("hyprnux-session.target")
    );
}

/// The user units of the scheduled check.
const UNITS: [&str; 5] = [
    "hyprnux-store-updates.timer",
    "hyprnux-store-schedule.path",
    "hyprnux-store-updates.service",
    "hyprnux-store-schedule.service",
    "hyprnux-store-autoupdate.service",
];

/// Targets that systemd starts after `basic.target`, which itself waits for
/// `timers.target` and `paths.target`.
const AFTER_BASIC: [&str; 6] = [
    "graphical-session.target",
    "graphical-session-pre.target",
    "hyprnux-session.target",
    "default.target",
    "xdg-desktop-autostart.target",
    "multi-user.target",
];

/// A timer or path unit with the default dependencies is ordered before
/// `timers.target` or `paths.target`, so it must not be ordered after a
/// target that comes after `basic.target`: that closes an ordering cycle and
/// systemd drops the job of `timers.target` or `paths.target`. A service
/// has `After=basic.target`, so it may be.
#[test]
fn a_timer_and_a_path_unit_are_not_ordered_after_the_session() {
    for name in ["hyprnux-store-updates.timer", "hyprnux-store-schedule.path"] {
        let unit = settings(name);
        assert_ne!(value(&unit, "Unit", "DefaultDependencies"), Some("no"));
        for target in value(&unit, "Unit", "After")
            .unwrap_or_default()
            .split_whitespace()
        {
            assert!(
                !AFTER_BASIC.contains(&target),
                "{name}: After={target} closes an ordering cycle with basic.target"
            );
        }
        // Stopped with the session, started through its wants.
        assert_eq!(
            value(&unit, "Unit", "PartOf"),
            Some("graphical-session.target"),
            "{name}"
        );
    }
}

/// The ordering systemd works out for the shipped units, without starting
/// any of them: `systemd-analyze --user verify` of copies in a scratch
/// folder, with a minimal session target. Its report, or `None` when
/// systemd-analyze or the user's runtime folder is absent.
fn verify_report(scratch: &Scratch, changed: &[(&str, &str)]) -> Option<String> {
    use std::process::Stdio;
    const ANALYZE: &str = "/usr/bin/systemd-analyze";
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    if !Path::new(ANALYZE).is_file() || !Path::new(&runtime).is_dir() {
        return None;
    }
    let dir = scratch.path();
    std::fs::write(
        dir.join("hyprnux-session.target"),
        "[Unit]\nDescription=Test session\nBindsTo=graphical-session.target\n\
         Wants=graphical-session-pre.target\nAfter=graphical-session-pre.target\n",
    )
    .unwrap();
    for name in UNITS {
        let mut text = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("data/systemd")
                .join(name),
        )
        .unwrap();
        for (unit, line) in changed {
            if *unit == name {
                text = text.replacen("[Unit]\n", &format!("[Unit]\n{line}\n"), 1);
            }
        }
        std::fs::write(dir.join(name), text).unwrap();
    }
    #[allow(clippy::disallowed_methods)] // a read-only check, run directly
    let child = std::process::Command::new(ANALYZE)
        .args(["--user", "verify", "hyprnux-session.target"])
        .args(UNITS)
        .current_dir(dir)
        // Neither the person's own units nor their drop-ins.
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let output = child::output_within(child, child::WAIT, "systemd-analyze --user verify");
    Some(format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ))
}

/// systemd itself finds no ordering cycle among the shipped units and the
/// session target, and the check does see one when a timer is ordered after
/// the session. Skipped where `systemd-analyze` or the user's runtime folder
/// is absent.
#[test]
fn systemd_finds_no_ordering_cycle_in_the_units() {
    let scratch = Scratch::new("units-verify");
    let Some(report) = verify_report(&scratch, &[]) else {
        eprintln!("skipped: no systemd-analyze or no user runtime folder");
        return;
    };
    assert!(!report.contains("ordering cycle"), "{report}");
    let scratch = Scratch::new("units-verify-control");
    let control = verify_report(
        &scratch,
        &[(
            "hyprnux-store-updates.timer",
            "After=graphical-session.target",
        )],
    )
    .unwrap();
    assert!(control.contains("ordering cycle"), "{control}");
}

/// A systemd time span (`9h`, `1h 30min`, `32400`) in seconds; a unit this
/// reader does not know fails the test.
#[cfg(feature = "net")]
fn span_seconds(span: &str) -> u64 {
    let mut total = 0;
    let mut rest = span.trim();
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let number: u64 = rest[..digits]
            .parse()
            .unwrap_or_else(|_| panic!("a number in {span:?}"));
        rest = rest[digits..].trim_start();
        let unit_len = rest
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        let per = match &rest[..unit_len] {
            "" | "s" | "sec" | "second" | "seconds" => 1,
            "m" | "min" | "minute" | "minutes" => 60,
            "h" | "hr" | "hour" | "hours" => 3600,
            "d" | "day" | "days" => 86_400,
            unit => panic!("unit {unit:?} in {span:?}"),
        };
        total += number * per;
        rest = rest[unit_len..].trim_start();
    }
    total
}

#[cfg(feature = "net")]
#[test]
fn the_run_outlasts_the_wait_for_the_notifications_open() {
    use super::action::ACTION_WAIT_MAX;
    let service = settings("hyprnux-store-updates.service");
    // The run waits for « Open »: the timeout covers that wait.
    let exec = value(&service, "Service", "ExecStart").expect("an ExecStart");
    assert!(exec.split(' ').any(|arg| arg == "--await-open"), "{exec}");
    let timeout = value(&service, "Service", "TimeoutStartSec").expect("a bounded run");
    assert_ne!(timeout, "infinity");
    // The check's downloads fit in an hour, then the wait.
    assert!(
        span_seconds(timeout) >= ACTION_WAIT_MAX.as_secs() + 3600,
        "{timeout}"
    );
    assert_eq!(span_seconds("1h 30min"), 5400);
    assert_eq!(span_seconds("32400"), 32_400);
}

/// The reader: a path unit's watches may repeat, in order; any other key
/// set twice, or a watch reset by an empty value, is refused.
#[test]
fn the_reader_takes_repeated_watches_and_no_other_repeated_key() {
    let path = parse(
        "test.path",
        "[Path]\nPathChanged=/a\nPathModified=/b\nPathChanged=/c\nUnit=x.service\n",
    );
    let watches: Vec<_> = path
        .iter()
        .map(|(_, k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(
        watches,
        [
            ("PathChanged", "/a"),
            ("PathModified", "/b"),
            ("PathChanged", "/c"),
            ("Unit", "x.service"),
        ]
    );
    for (text, why) in [
        (
            "[Path]\nUnit=a.service\nUnit=b.service\n",
            "[Path] Unit set twice",
        ),
        (
            "[Unit]\nDescription=a\nDescription=b\n",
            "[Unit] Description set twice",
        ),
        // A watch key is a list in [Path] only.
        (
            "[Service]\nPathChanged=/a\nPathChanged=/b\n",
            "[Service] PathChanged set twice",
        ),
        (
            "[Path]\nPathChanged=/a\nPathChanged=\n",
            "[Path] PathChanged reset",
        ),
    ] {
        let refused = std::panic::catch_unwind(|| parse("test.unit", text)).expect_err(text);
        let message = refused
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_default();
        assert!(message.ends_with(why), "{text}: {message}");
    }
}
