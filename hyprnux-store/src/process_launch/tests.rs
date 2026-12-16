//! The start of an installed app: the exact argv of each shape, what is
//! refused, what the fixture records, and what the stand-in is given. No real
//! program runs and no app opens.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::*;
use crate::process::FixtureExec;
use crate::test_support::{write_executable, Scratch};

const PREFIX: &str = "/usr/bin/systemd-run --user --collect --quiet --service-type=exec \
                      --property=ExitType=cgroup --slice=app-graphical.slice --";

fn desktop(name: &str) -> LaunchTarget {
    LaunchTarget::Desktop(name.parse().unwrap())
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

fn os(argv: &[String]) -> Vec<OsString> {
    argv.iter().map(OsString::from).collect()
}

/// The session as a test's own getter.
fn session(name: &str) -> Option<OsString> {
    match name {
        "XDG_RUNTIME_DIR" => Some("/run/user/1000".into()),
        "DBUS_SESSION_BUS_ADDRESS" => Some("unix:path=/run/user/1000/bus".into()),
        "HOME" | "WAYLAND_DISPLAY" | "LD_PRELOAD" => Some("no".into()),
        _ => None,
    }
}

/// A root holding `usr/share/applications/<name>` as a file for each name.
fn root_with(label: &str, names: &[&str]) -> Scratch {
    let scratch = Scratch::new(label);
    let apps = scratch.path().join("usr/share/applications");
    fs::create_dir_all(&apps).unwrap();
    for name in names {
        fs::write(apps.join(name), b"[Desktop Entry]\n").unwrap();
    }
    scratch
}

#[test]
fn the_argv_of_a_launcher_file_is_gio_launch_through_the_users_manager() {
    let argv = desktop("firefox.desktop").argv();
    assert_eq!(
        argv,
        words(&format!(
            "{PREFIX} /usr/bin/gio launch /usr/share/applications/firefox.desktop"
        ))
    );
    assert_eq!(desktop("firefox.desktop").program(), Program::Gio);
    assert!(!Program::Gio.is_local_read());
    assert_eq!(Program::Gio.path(), "/usr/bin/gio");
}

#[cfg(feature = "net")]
mod flatpak {
    use super::*;
    use crate::ident::{FlatpakInstallation, FlatpakRef};

    fn target(installation: FlatpakInstallation, text: &str) -> LaunchTarget {
        LaunchTarget::flatpak(installation, text.parse().unwrap()).unwrap()
    }

    #[test]
    fn the_argv_of_a_user_flatpak_app_names_its_scope_and_ref() {
        let argv = target(
            FlatpakInstallation::User,
            "app/org.example.Demo/x86_64/stable",
        )
        .argv();
        assert_eq!(
            argv,
            words(&format!(
                "{PREFIX} /usr/bin/flatpak run --user app/org.example.Demo/x86_64/stable"
            ))
        );
    }

    #[test]
    fn the_argv_of_a_system_flatpak_app_names_its_scope_and_ref() {
        let argv = target(
            FlatpakInstallation::System,
            "app/org.example.Demo/x86_64/stable",
        )
        .argv();
        assert_eq!(
            argv,
            words(&format!(
                "{PREFIX} /usr/bin/flatpak run --system app/org.example.Demo/x86_64/stable"
            ))
        );
    }

    #[test]
    fn a_runtime_never_opens() {
        let runtime: FlatpakRef = "runtime/org.example.Platform/x86_64/23.08".parse().unwrap();
        for installation in [FlatpakInstallation::User, FlatpakInstallation::System] {
            assert_eq!(
                LaunchTarget::flatpak(installation, runtime.clone()),
                Err(LaunchError::NotAnApp)
            );
        }
        let argv = words(&format!(
            "{PREFIX} /usr/bin/flatpak run --user runtime/org.example.Platform/x86_64/23.08"
        ));
        assert_eq!(check_argv(&argv), Err(LaunchError::NotAShape));
    }

    #[test]
    fn the_scope_is_part_of_the_shape() {
        let user = target(
            FlatpakInstallation::User,
            "app/org.example.Demo/x86_64/stable",
        );
        assert_eq!(check_argv(&user.argv()), Ok(user.clone()));
        let mut swapped = user.argv();
        let at = swapped.iter().position(|word| word == "--user").unwrap();
        // The systemd-run option stays; the flatpak one is swapped.
        assert_eq!(at, 1);
        let at = swapped.iter().rposition(|word| word == "--user").unwrap();
        swapped[at] = "--system".to_string();
        let read = check_argv(&swapped).unwrap();
        assert_ne!(
            read, user,
            "a system run is a system target, never the user's"
        );
        assert!(matches!(
            read,
            LaunchTarget::Flatpak {
                installation: FlatpakInstallation::System,
                ..
            }
        ));
        // Extra words and other scopes are no shape.
        for tail in ["--installation=x", "--command=sh"] {
            let mut more = user.argv();
            more.insert(more.len() - 1, tail.to_string());
            assert_eq!(check_argv(&more), Err(LaunchError::NotAShape), "{tail}");
        }
        let mut other = user.argv();
        let at = other.iter().rposition(|word| word == "--user").unwrap();
        other[at] = "--installation=extra".to_string();
        assert_eq!(check_argv(&other), Err(LaunchError::NotAShape));
    }

    #[test]
    fn a_fixture_records_a_flatpak_start() {
        let fixture = FixtureExec::new().into_shared();
        let exec = Exec::Fixture(fixture.clone());
        let demo = target(
            FlatpakInstallation::User,
            "app/org.example.Demo/x86_64/stable",
        );
        assert_eq!(exec.launch(&demo), Ok(()));
        assert_eq!(fixture.launched(), vec![os(&demo.argv())]);
    }

    #[test]
    fn a_fixture_without_flatpak_answers_missing() {
        let fixture = FixtureExec::new()
            .without_program(Program::Flatpak)
            .into_shared();
        let exec = Exec::Fixture(fixture.clone());
        let demo = target(
            FlatpakInstallation::System,
            "app/org.example.Demo/x86_64/stable",
        );
        assert_eq!(
            exec.launch(&demo),
            Err(LaunchError::Missing(Program::Flatpak))
        );
        assert!(fixture.launched().is_empty());
    }
}

#[test]
fn a_name_that_is_not_a_plain_launcher_file_never_reaches_an_argv() {
    let long = format!("{}.desktop", "a".repeat(200));
    let refused = [
        "sub/dir.desktop",
        "../evil.desktop",
        "..desktop",
        "-evil.desktop",
        ".hidden.desktop",
        "a b.desktop",
        "a;b.desktop",
        "a\nb.desktop",
        "a$b.desktop",
        "é.desktop",
        "firefox",
        "firefox.desktop.bak",
        ".desktop",
        "",
        long.as_str(),
    ];
    for name in refused {
        assert!(name.parse::<DesktopFileName>().is_err(), "{name:?}");
        let argv = words(&format!(
            "{PREFIX} /usr/bin/gio launch /usr/share/applications/{name}"
        ));
        assert_eq!(check_argv(&argv), Err(LaunchError::NotAShape), "{name:?}");
    }
    for name in [
        "firefox.desktop",
        "org.gnome.Nautilus.desktop",
        "a+b_c@d-e.desktop",
    ] {
        assert!(name.parse::<DesktopFileName>().is_ok(), "{name:?}");
    }
}

#[test]
fn a_tampered_argv_is_refused_at_the_seam() {
    let good = desktop("firefox.desktop").argv();
    assert_eq!(check_argv(&good), Ok(desktop("firefox.desktop")));

    // Each word changed, dropped or doubled.
    for at in 0..good.len() {
        let mut changed = good.clone();
        changed[at] = "x".to_string();
        assert_eq!(
            check_argv(&changed),
            Err(LaunchError::NotAShape),
            "changed {at}"
        );
        let mut dropped = good.clone();
        dropped.remove(at);
        assert_eq!(
            check_argv(&dropped),
            Err(LaunchError::NotAShape),
            "dropped {at}"
        );
        let mut doubled = good.clone();
        doubled.insert(at, good[at].clone());
        assert_eq!(
            check_argv(&doubled),
            Err(LaunchError::NotAShape),
            "doubled {at}"
        );
    }
    let mut more = good.clone();
    more.push("--help".to_string());
    assert_eq!(check_argv(&more), Err(LaunchError::NotAShape));
    assert_eq!(check_argv(&[]), Err(LaunchError::NotAShape));

    // A system unit, a shell, another folder, a relative path.
    let others = [
        "/usr/bin/systemd-run --collect --quiet -- /usr/bin/gio launch /usr/share/applications/a.desktop".to_string(),
        "/usr/bin/sh -c a".to_string(),
        format!("{PREFIX} /usr/bin/gio launch /tmp/a.desktop"),
        format!("{PREFIX} /usr/bin/gio launch usr/share/applications/a.desktop"),
        format!("{PREFIX} /usr/bin/gio launch /usr/share/applications//a.desktop"),
        format!("{PREFIX} /usr/bin/gio open /usr/share/applications/a.desktop"),
        format!("{PREFIX} gio launch /usr/share/applications/a.desktop"),
    ];
    for text in others {
        assert_eq!(
            check_argv(&words(&text)),
            Err(LaunchError::NotAShape),
            "{text}"
        );
    }
}

#[test]
fn a_fixture_records_the_exact_argv_and_starts_nothing() {
    let fixture = FixtureExec::new().into_shared();
    let exec = Exec::Fixture(fixture.clone());
    let target = desktop("firefox.desktop");
    assert_eq!(exec.launch(&target), Ok(()));
    assert_eq!(fixture.launched(), vec![os(&target.argv())]);
    assert_eq!(fixture.runs(), 0, "no call ran");
}

#[test]
fn a_fixture_without_a_program_refuses_and_records_nothing() {
    for program in [Program::SystemdRun, Program::Gio] {
        let fixture = FixtureExec::new().without_program(program).into_shared();
        let exec = Exec::Fixture(fixture.clone());
        assert_eq!(
            exec.launch(&desktop("firefox.desktop")),
            Err(LaunchError::Missing(program))
        );
        assert!(fixture.launched().is_empty());
    }
}

#[test]
fn the_refusing_runner_starts_nothing() {
    let why = Exec::Refuse.launch(&desktop("firefox.desktop"));
    assert!(matches!(
        why,
        Err(LaunchError::NotStarted(ExecError::Refused(_)))
    ));
}

#[test]
fn the_launcher_file_must_be_an_ordinary_file_at_the_time_of_the_start() {
    let scratch = root_with("launch-files", &["present.desktop"]);
    let apps = scratch.path().join("usr/share/applications");
    fs::create_dir(apps.join("folder.desktop")).unwrap();
    symlink(apps.join("present.desktop"), apps.join("link.desktop")).unwrap();
    symlink("/nonexistent", apps.join("dangling.desktop")).unwrap();

    let fixture = FixtureExec::new()
        .launching_under(scratch.path())
        .into_shared();
    let exec = Exec::Fixture(fixture.clone());
    assert_eq!(exec.launch(&desktop("present.desktop")), Ok(()));
    for name in [
        "missing.desktop",
        "folder.desktop",
        "link.desktop",
        "dangling.desktop",
    ] {
        assert_eq!(
            exec.launch(&desktop(name)),
            Err(LaunchError::NoLauncherFile),
            "{name}"
        );
    }
    assert_eq!(
        fixture.launched(),
        vec![os(&desktop("present.desktop").argv())],
        "only the ordinary file was started"
    );

    // The stand-in runner holds it to the same check under its sandbox.
    let exec = Exec::stand_in(scratch.path());
    assert_eq!(
        exec.launch_with(&desktop("link.desktop"), session),
        Err(LaunchError::NoLauncherFile)
    );
}

#[test]
fn only_the_session_variables_pass_set_not_empty_and_bounded() {
    let long = OsString::from("x".repeat(SESSION_VALUE_MAX + 1));
    let edge = OsString::from("y".repeat(SESSION_VALUE_MAX));
    let get = |runtime: Option<OsString>, bus: Option<OsString>| {
        move |name: &str| match name {
            "XDG_RUNTIME_DIR" => runtime.clone(),
            "DBUS_SESSION_BUS_ADDRESS" => bus.clone(),
            "HOME" | "LD_PRELOAD" | "WAYLAND_DISPLAY" => Some("no".into()),
            _ => None,
        }
    };
    let both = launch_variables(get(
        Some("/run/user/1000".into()),
        Some("unix:path=/run/user/1000/bus".into()),
    ))
    .unwrap();
    assert_eq!(
        both,
        vec![
            ("XDG_RUNTIME_DIR", OsString::from("/run/user/1000")),
            (
                "DBUS_SESSION_BUS_ADDRESS",
                OsString::from("unix:path=/run/user/1000/bus")
            ),
        ]
    );
    // The bus address is optional; an unusable one is left out.
    for bus in [None, Some(OsString::new()), Some(long.clone())] {
        let only = launch_variables(get(Some("/run/user/1000".into()), bus)).unwrap();
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].0, "XDG_RUNTIME_DIR");
    }
    assert_eq!(
        launch_variables(get(Some("/run/user/1000".into()), Some(edge.clone()))).unwrap()[1].1,
        edge
    );
    // No usable runtime dir, no session.
    for runtime in [
        None,
        Some(OsString::new()),
        Some("relative/dir".into()),
        Some(long),
    ] {
        assert_eq!(
            launch_variables(get(runtime, Some("unix:path=x".into()))),
            None
        );
    }
}

/// The stand-in `systemd-run` writes its argv and its environment into a
/// file the test reads, and exits with `code`.
fn stand_in_root(label: &str, name: &str, body: &str) -> (Scratch, std::path::PathBuf) {
    let scratch = root_with(label, &[name]);
    let bin = scratch.path().join("usr/bin");
    fs::create_dir_all(&bin).unwrap();
    write_executable(&bin.join("systemd-run"), body.as_bytes(), 0o755);
    let out = bin.join("out");
    (scratch, out)
}

const RECORDER: &str = "#!/usr/bin/sh\n\
    {\n\
      printf 'arg=%s\\n' \"$@\"\n\
      [ -t 0 ] && echo stdin=tty\n\
      /usr/bin/env\n\
    } > \"${0%/*}/out\"\n";

#[test]
fn the_stand_in_is_given_the_fixed_options_and_only_the_session_variables() {
    let (scratch, out) = stand_in_root("launch-stand-in", "firefox.desktop", RECORDER);
    let exec = Exec::stand_in(scratch.path());
    let target = desktop("firefox.desktop");
    assert_eq!(exec.launch_with(&target, session), Ok(()));

    let said = fs::read_to_string(&out).unwrap();
    let lines: Vec<&str> = said.lines().collect();
    let args: Vec<&str> = lines
        .iter()
        .filter_map(|l| l.strip_prefix("arg="))
        .collect();
    // The argv without its own first part, part for part.
    let wanted = target.argv();
    assert_eq!(
        args,
        wanted[1..].iter().map(String::as_str).collect::<Vec<_>>()
    );
    assert!(!said.contains("stdin=tty"), "{said}");

    let env: Vec<(&str, &str)> = lines
        .iter()
        .filter(|l| !l.starts_with("arg="))
        .filter_map(|l| l.split_once('='))
        .collect();
    assert!(env.contains(&("PATH", "/usr/bin")), "{said}");
    assert!(
        env.contains(&("XDG_RUNTIME_DIR", "/run/user/1000")),
        "{said}"
    );
    assert!(
        env.contains(&("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus")),
        "{said}"
    );
    // The shell's own aside, nothing else of the store's environment.
    for (name, _) in &env {
        assert!(
            matches!(
                *name,
                "PATH"
                    | "LC_ALL"
                    | "XDG_RUNTIME_DIR"
                    | "DBUS_SESSION_BUS_ADDRESS"
                    | "PWD"
                    | "SHLVL"
                    | "_"
                    | "OLDPWD"
            ),
            "{name} reached systemd-run: {said}"
        );
    }
}

#[test]
fn without_a_session_nothing_starts() {
    let (scratch, out) = stand_in_root("launch-no-session", "firefox.desktop", RECORDER);
    let exec = Exec::stand_in(scratch.path());
    let none = |_: &str| -> Option<OsString> { None };
    assert_eq!(
        exec.launch_with(&desktop("firefox.desktop"), none),
        Err(LaunchError::NoSession)
    );
    assert!(!Path::new(&out).exists(), "systemd-run was never started");
}

#[test]
fn a_failure_is_a_typed_error_with_a_bounded_one_line_detail() {
    let script = "#!/usr/bin/sh\n\
        printf 'Failed to connect to bus\\001: No such file\\n second line\\n' >&2\n\
        exit 1\n";
    let (scratch, _out) = stand_in_root("launch-failure", "firefox.desktop", script);
    let exec = Exec::stand_in(scratch.path());
    match exec.launch_with(&desktop("firefox.desktop"), session) {
        Err(LaunchError::Failed { status, detail }) => {
            assert_eq!(status, ExitKind::Code(1));
            assert_eq!(detail, "Failed to connect to bus: No such file");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_missing_systemd_run_is_an_error_never_a_fallback() {
    let scratch = root_with("launch-no-manager", &["firefox.desktop"]);
    let exec = Exec::stand_in(scratch.path());
    assert!(matches!(
        exec.launch_with(&desktop("firefox.desktop"), session),
        Err(LaunchError::NotStarted(ExecError::Refused(_)))
    ));
}

#[test]
fn the_detail_keeps_one_line_without_control_characters_and_is_bounded() {
    assert_eq!(detail(b""), "");
    assert_eq!(detail(b"\n\n  \nfirst\nsecond\n"), "first");
    assert_eq!(detail(b"a\x1b[31mb\x07c"), "a[31mbc");
    let long = "z".repeat(DETAIL_MAX * 3);
    assert_eq!(detail(long.as_bytes()).chars().count(), DETAIL_MAX);
}
