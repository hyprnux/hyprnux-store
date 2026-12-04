//! Detection on a sandbox: a pacman sandbox with the settings' fixture over
//! it, and a fixture `pacman-conf`. The settings are followed with real
//! inotify; a deadline only fails a test, it never decides one.

use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::backend::traits::Detection;
use crate::config::fixture::{Fixture, Lock};
use crate::config::watch::ConfigWatcher;
use crate::helper::Family;
use crate::ident::SourceId::{self, AppImage, Apt, Aur, Flatpak, Pacman, Snap};
use crate::process::Exec;
use crate::test_support::{conf_dump, conf_dump_exec, pacman_sandbox, PacmanSandbox, TestPkg};

/// Only a failure ends a wait this long.
const GUARD: Duration = Duration::from_secs(20);

/// Names found nowhere else, so a report that leaks one is caught.
const CORE_TOOL: &str = "zqxcoretool";
const CORE_LIB: &str = "zqxcorelib";
const EXTRA_APP: &str = "zqxextraapp";
const INSTALLED: &str = "zqxinstalled";

struct Bench {
    sandbox: PacmanSandbox,
    settings: Fixture,
}

fn bench(label: &str) -> Bench {
    let sandbox = pacman_sandbox(
        label,
        &[
            (
                "core",
                &[
                    TestPkg::sync(CORE_TOOL, "1.0-1", "zqx summary of a tool"),
                    TestPkg::sync(CORE_LIB, "2.0-1", "zqx summary of a library"),
                ],
            ),
            (
                "extra",
                &[TestPkg::sync(EXTRA_APP, "3.0-1", "zqx summary of an app")],
            ),
        ],
        &[TestPkg::local(
            INSTALLED,
            "1.0-1",
            "zqx summary of what is installed",
            Some("0"),
        )],
    );
    let settings = Fixture::over(&sandbox.root);
    Bench { sandbox, settings }
}

/// `core` for everything, `extra` for everything but installs by name.
fn conf_exec() -> Exec {
    conf_dump_exec(conf_dump(&[
        ("core", &["All"]),
        ("extra", &["Sync", "Search", "Upgrade"]),
    ]))
}

impl Bench {
    fn system(&self) -> System {
        System::sandboxed(
            self.sandbox.root.clone(),
            conf_exec(),
            self.sandbox.runtime().path().to_owned(),
            self.settings.source(),
        )
    }
}

/// Each source in registry order, with what was found of it.
fn found(sources: &Sources) -> Vec<(SourceId, String)> {
    sources
        .registry()
        .entries()
        .map(|(source, detection)| (source, format!("{detection:?}")))
        .collect()
}

fn entry(source: SourceId, detection: &str) -> (SourceId, String) {
    (source, detection.to_string())
}

#[test]
fn the_registry_follows_the_settings_order_and_marks_what_is_off() {
    let bench = bench("sources-order");
    bench.settings.write_user(
        r#"{ "sources": { "order": ["appimage", "flatpak", "pacman"],
                          "flatpak": { "enabled": false } } }"#,
    );
    let system = bench.system();
    let config = system.config.load();
    let sources = Sources::detect(&system.probe, &config, None).unwrap();
    assert_eq!(
        found(&sources),
        [
            entry(AppImage, "NotSupportedYet"),
            entry(Flatpak, "Disabled(User)"),
            entry(Pacman, "Present(pacman)"),
            // Off by default, and kept in the order: a card each.
            entry(Snap, "Disabled(User)"),
            entry(Aur, "Disabled(User)"),
            entry(Apt, "Disabled(User)"),
        ]
    );
    let pacman = sources.pacman().expect("pacman is present");
    let registered = sources.registry().detection(Pacman).unwrap();
    let Detection::Present(backend) = registered else {
        panic!("{registered:?}");
    };
    assert!(
        std::ptr::addr_eq(Arc::as_ptr(pacman), Arc::as_ptr(backend)),
        "the registry holds the same backend"
    );
}

#[test]
fn nothing_is_detected_behind_a_source_that_is_off() {
    let bench = bench("sources-pacman-off");
    bench
        .settings
        .write_user(r#"{ "sources": { "pacman": { "enabled": false } } }"#);
    let system = bench.system();
    let sources = Sources::detect(&system.probe, &system.config.load(), None).unwrap();
    assert_eq!(found(&sources)[0], entry(Pacman, "Disabled(User)"));
    assert!(sources.pacman().is_none());
}

#[test]
fn the_administrators_order_and_switch_win_and_say_it_is_the_policy() {
    let bench = bench("sources-locked");
    bench.settings.write_user(
        r#"{ "sources": { "order": ["appimage", "pacman"],
                          "snap": { "enabled": true }, "aur": { "enabled": true } } }"#,
    );
    bench.settings.write_lock(
        Lock::Etc,
        r#"{ "sources": { "order": ["pacman", "flatpak"],
                          "snap": { "enabled": false } } }"#,
    );
    let system = bench.system();
    let config = system.config.load();
    assert!(config.locked_by("sources.order").is_some());
    let sources = Sources::detect(&system.probe, &config, None).unwrap();
    assert_eq!(
        found(&sources),
        [
            entry(Pacman, "Present(pacman)"),
            entry(Flatpak, "NotSupportedYet"),
            entry(AppImage, "NotSupportedYet"),
            entry(Snap, "Disabled(Policy)"),
            // The person turned it on and no lock says otherwise.
            entry(Aur, "NotSupportedYet"),
            entry(Apt, "Disabled(User)"),
        ]
    );
}

#[test]
fn a_rebuild_keeps_the_running_pacman_backend_and_detects_what_changed() {
    let bench = bench("sources-rebuild");
    let system = bench.system();
    let first = Sources::detect(&system.probe, &system.config.load(), None).unwrap();
    let pacman = Arc::clone(first.pacman().unwrap());

    bench
        .settings
        .write_user(r#"{ "sources": { "flatpak": { "enabled": false } } }"#);
    let second = Sources::detect(&system.probe, &system.config.load(), Some(&first)).unwrap();
    assert_eq!(found(&second)[1], entry(Flatpak, "Disabled(User)"));
    assert!(Arc::ptr_eq(second.pacman().unwrap(), &pacman), "kept");

    // Off, then on again: a new backend, detected afresh.
    bench
        .settings
        .write_user(r#"{ "sources": { "pacman": { "enabled": false } } }"#);
    let off = Sources::detect(&system.probe, &system.config.load(), Some(&second)).unwrap();
    assert!(off.pacman().is_none());
    bench.settings.write_user("{}");
    let on = Sources::detect(&system.probe, &system.config.load(), Some(&off)).unwrap();
    assert!(
        !Arc::ptr_eq(on.pacman().unwrap(), &pacman),
        "detected again"
    );
}

#[test]
fn the_follower_detects_again_when_the_settings_change() {
    let bench = bench("sources-follow");
    let (sender, updates) = mpsc::channel();
    let thread = follow(bench.system(), move |update| sender.send(update).is_ok()).unwrap();

    let first = updates.recv_timeout(GUARD).expect("the first detection");
    assert!(first.config_followed);
    let first = first.sources.unwrap();
    assert_eq!(found(&first)[1], entry(Flatpak, "NotSupportedYet"));

    bench
        .settings
        .write_user(r#"{ "sources": { "flatpak": { "enabled": false } } }"#);
    let second = updates
        .recv_timeout(GUARD)
        .expect("a detection after the change");
    assert!(!second.config.config.sources.flatpak.enabled);
    let second = second.sources.unwrap();
    assert_eq!(found(&second)[1], entry(Flatpak, "Disabled(User)"));
    assert!(Arc::ptr_eq(
        second.pacman().unwrap(),
        first.pacman().unwrap()
    ));

    // No one listens any more: the next change ends the thread.
    drop(updates);
    bench.settings.write_user("{}");
    let (joined, ended) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = thread.join();
        let _ = joined.send(());
    });
    ended.recv_timeout(GUARD).expect("the follower ends");
}

#[test]
fn the_last_update_says_the_settings_are_no_longer_followed() {
    let bench = bench("sources-follow-stop");
    let system = bench.system();
    let watcher = ConfigWatcher::spawn(system.config.clone()).unwrap();
    let cell = watcher.cell();
    let (sender, updates) = mpsc::channel();
    std::thread::spawn(move || {
        follow::follow_cell(&system.probe, &cell, &move |update| {
            sender.send(update).is_ok()
        });
    });
    let first = updates.recv_timeout(GUARD).expect("the first detection");
    assert!(first.config_followed);

    // The watch ends: the cell closes and wakes the follower.
    watcher.stop_and_join();
    let last = updates.recv_timeout(GUARD).expect("one last update");
    assert!(!last.config_followed);
    assert!(
        Arc::ptr_eq(&last.config, &first.config),
        "the same settings"
    );
    assert!(
        Arc::ptr_eq(
            last.sources.unwrap().pacman().unwrap(),
            first.sources.unwrap().pacman().unwrap()
        ),
        "not detected again"
    );
    assert_eq!(
        updates.recv_timeout(GUARD).unwrap_err(),
        mpsc::RecvTimeoutError::Disconnected,
        "and nothing after it"
    );
}

#[test]
#[should_panic(expected = "tests build a System::sandboxed")]
fn the_real_system_is_out_of_reach_of_tests() {
    let _ = System::real();
}

/// The report with the fingerprints' values taken out (they hash the
/// files' times), after checking their form.
fn report_of(system: &System) -> (String, serde_json::Value) {
    let text = check::check(system).unwrap();
    let mut json: serde_json::Value = serde_json::from_str(&text).unwrap();
    if let Some(fingerprint) = json.pointer_mut("/pacman/fingerprint") {
        for key in ["index", "filesNow"] {
            let hex = fingerprint[key].as_str().unwrap();
            assert!(
                hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
                "{hex}"
            );
            fingerprint[key] = serde_json::Value::Null;
        }
    }
    (text, json)
}

#[test]
fn the_check_reports_counts_and_kinds_and_no_package_name() {
    let bench = bench("sources-check");
    bench
        .settings
        .write_user(r#"{ "sources": { "order": ["flatpak", "pacman"] } }"#);
    let (text, json) = report_of(&bench.system());
    let unlocked = serde_json::json!({
        "sources.order": null,
        "sources.pacman.enabled": null,
        "sources.flatpak.enabled": null,
        "sources.appimage.enabled": null,
        "sources.snap.enabled": null,
        "sources.aur.enabled": null,
        "sources.apt.enabled": null,
    });
    assert_eq!(
        json,
        serde_json::json!({
            "config": {
                "order": ["flatpak", "pacman", "appimage", "snap", "aur", "apt"],
                "locks": { "state": "free" },
                "lockedBy": unlocked,
                "userFileProblem": null,
                "badValues": [],
            },
            "sources": [
                { "id": "flatpak", "state": "not-supported-yet" },
                { "id": "pacman", "state": "present" },
                { "id": "appimage", "state": "not-supported-yet" },
                { "id": "snap", "state": "disabled", "by": "user" },
                { "id": "aur", "state": "disabled", "by": "user" },
                { "id": "apt", "state": "disabled", "by": "user" },
            ],
            "pacman": {
                "index": "ready",
                "repoOrder": {
                    "state": "known",
                    "repos": [
                        {
                            "name": "core",
                            "usage": ["Sync", "Search", "Install", "Upgrade"],
                            "servesInstalls": true,
                            "servesUpgrades": true,
                        },
                        {
                            "name": "extra",
                            "usage": ["Sync", "Search", "Upgrade"],
                            "servesInstalls": true,
                            "servesUpgrades": true,
                        },
                    ],
                    "warnings": false,
                },
                "fingerprint": { "index": null, "filesNow": null, "current": true },
                "counts": {
                    "syncEntries": [
                        { "repo": "core", "entries": 2 },
                        { "repo": "extra", "entries": 1 },
                    ],
                    "localEntries": 1,
                    "names": 4,
                },
                "unread": [],
                "partial": [],
                "skipped": { "entries": 0, "items": 0 },
                "stale": null,
                "lock": null,
            },
            // Flatpak is only looked for by a runner that may start it.
            "flatpak": null,
            "aur": "not-installed",
            "aurMissing": ["/usr/lib/hyprnux-store/hyprnux-store-helper-install-aur"],
        })
    );
    for leak in [
        CORE_TOOL,
        CORE_LIB,
        EXTRA_APP,
        INSTALLED,
        "zqx",
        "mirror.example.org",
    ] {
        assert!(!text.contains(leak), "{leak} is in the report:\n{text}");
    }
}

#[test]
fn the_check_says_which_lock_fixes_a_source_and_reports_an_absent_pacman() {
    let bench = bench("sources-check-absent");
    std::fs::remove_file(bench.sandbox.root.pacman_program()).unwrap();
    bench.settings.write_lock(
        Lock::Etc,
        r#"{ "sources": { "order": ["pacman"], "apt": { "enabled": false } } }"#,
    );
    let (_, json) = report_of(&bench.system());
    let etc = bench.settings.lock_path(Lock::Etc).display().to_string();
    assert_eq!(
        json["config"]["locks"],
        serde_json::json!({
            "state": "applied",
            "file": etc,
            "keys": ["sources.apt.enabled", "sources.order"],
        })
    );
    assert_eq!(json["config"]["lockedBy"]["sources.order"], etc.as_str());
    assert_eq!(
        json["config"]["lockedBy"]["sources.apt.enabled"],
        etc.as_str()
    );
    assert_eq!(
        json["config"]["lockedBy"]["sources.snap.enabled"],
        serde_json::Value::Null
    );
    assert_eq!(
        json["sources"][0],
        serde_json::json!({ "id": "pacman", "state": "absent", "howToAdd": "not-on-this-system" })
    );
    assert_eq!(
        json["sources"][5],
        serde_json::json!({ "id": "apt", "state": "disabled", "by": "policy" })
    );
    assert_eq!(json["pacman"], serde_json::Value::Null);
}

/// The AUR entry points under the sandbox standing in for `/`, as the
/// packages install them: `families`' only.
fn install_aur_entries(bench: &Bench, families: &[Family]) {
    use std::os::unix::fs::PermissionsExt;
    let base = bench.sandbox.root.base();
    let entries = base.join("usr/lib/hyprnux-store");
    std::fs::create_dir_all(&entries).unwrap();
    for part in ["usr", "usr/lib", "usr/lib/hyprnux-store"] {
        std::fs::set_permissions(base.join(part), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    for family in Family::AUR {
        let entry = entries.join(family.program());
        if families.contains(&family) {
            std::fs::write(&entry, "").unwrap();
            std::fs::set_permissions(&entry, std::fs::Permissions::from_mode(0o755)).unwrap();
        } else if entry.exists() {
            std::fs::remove_file(&entry).unwrap();
        }
    }
}

/// The `aur` line is the window's AUR gate reading the same root
/// ([`crate::elevation::install_aur_missing_in`]), and only that line and
/// `aurMissing` change with it: the rest of the report, and the check's
/// success (its exit), stay the same.
#[test]
fn the_check_says_whether_the_aur_install_is_there_as_the_gate_reads_it() {
    let bench = bench("sources-check-aur");
    let system = bench.system();
    let root = system.probe.root.trust().unwrap();
    let (_, before) = report_of(&system);
    let install = "/usr/lib/hyprnux-store/hyprnux-store-helper-install-aur";
    for (families, line, missing) in [
        (&[][..], "not-installed", vec![install]),
        (&[Family::Build][..], "not-installed", vec![install]),
        (&[Family::InstallAur][..], "installed", vec![]),
        (
            &[Family::Build, Family::InstallAur][..],
            "installed",
            vec![],
        ),
    ] {
        install_aur_entries(&bench, families);
        let (text, json) = report_of(&system);
        assert!(
            text.contains(&format!("\n  \"aur\": \"{line}\",\n")),
            "{families:?}:\n{text}"
        );
        assert_eq!(json["aur"], line, "{families:?}");
        assert_eq!(
            json["aurMissing"],
            serde_json::json!(missing),
            "{families:?}"
        );
        let gate: Vec<_> = crate::elevation::install_aur_missing_in(&root)
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        assert_eq!(gate, missing, "{families:?}");
        let mut rest = json.clone();
        let mut same = before.clone();
        for report in [&mut rest, &mut same] {
            let object = report.as_object_mut().unwrap();
            object.remove("aur");
            object.remove("aurMissing");
        }
        assert_eq!(rest, same, "{families:?}");
    }
}

/// The `aur` line reads the root helper's `install-aur` entry point alone,
/// as the release ships it: there without `build` (the optional AUR
/// building's), the AUR install is there; gone, it is not, and the line
/// names it.
#[test]
fn the_check_says_the_aur_install_is_there_with_install_aur_alone() {
    let bench = bench("sources-check-install-aur");
    let system = bench.system();
    let install = "/usr/lib/hyprnux-store/hyprnux-store-helper-install-aur";
    for (families, line, missing) in [
        (&[Family::InstallAur][..], "installed", vec![]),
        (&[][..], "not-installed", vec![install]),
    ] {
        install_aur_entries(&bench, families);
        let (_, json) = report_of(&system);
        assert_eq!(json["aur"], line, "{families:?}");
        assert_eq!(
            json["aurMissing"],
            serde_json::json!(missing),
            "{families:?}"
        );
    }
}

/// `--check-sources` is answered in `main` before the window is built (no
/// iced, no wgpu), and its exit reads only whether a report was written,
/// never what the report says.
#[test]
fn the_check_leaves_before_any_window_and_its_exit_ignores_the_report() {
    let main = include_str!("../main.rs");
    let arm = main.find(concat!("Ok(cli::Command::", "CheckSources) =>"));
    let window = main.find(concat!("iced::", "daemon("));
    assert!(arm.is_some() && window.is_some(), "{arm:?} {window:?}");
    assert!(arm < window, "{arm:?} {window:?}");
    let body = &main[arm.unwrap()..];
    let body = &body[..1 + body[1..].find("Ok(cli::Command::").unwrap()];
    let exits: Vec<_> = body.match_indices("std::process::exit(").collect();
    assert_eq!(exits.len(), 2, "{body}");
    assert!(
        body.contains(concat!(
            "Ok(report) => {\n",
            "                print!(\"{report}\");\n",
            "                std::process::exit(0);"
        )),
        "{body}"
    );
    for word in ["iced", "wgpu", "StoreApp", "aur", "Aur"] {
        assert!(!body.contains(word), "{word} in:\n{body}");
    }
}

/// Flatpak's detection: the runner of Flatpak is a fixture of
/// the test's own, never a real `flatpak`, and what it printed below was
/// written by hand in the form `flatpak remotes --user --json` prints (to be
/// replaced by outputs recorded on the bench).
#[cfg(feature = "net")]
mod flatpak {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::backend::flatpak::FlathubState;
    use crate::backend::traits::HowToAdd;
    use crate::flatpak_argv::FlatpakArgv;
    use crate::process::{
        Call, CallClass, ExecError, ExecKind, ExitKind, FixtureAnswer, FixtureExec, Limits, Program,
    };
    use crate::seam::RealDecision;

    /// The person's remotes: Flathub, added from the store's file.
    const FLATHUB: &str = r#"[{"name":"flathub","title":"Flathub","url":"https://dl.flathub.org/repo/","options":"user"}]"#;
    /// Flathub, and a remote of the person's own, turned off.
    const FLATHUB_AND_ANOTHER: &str = concat!(
        r#"[{"name":"flathub","title":"Flathub","url":"https://dl.flathub.org/repo/","options":"user"},"#,
        r#"{"name":"zqxremote","title":"zqx title","url":"https://zqx.example.org/repo/","options":"user,disabled"}]"#
    );

    /// The argv of the one read the detection makes, as a fixture keys it.
    fn remotes_argv() -> Vec<OsString> {
        FlatpakArgv::Remotes
            .argv()
            .into_iter()
            .map(OsString::from)
            .collect()
    }

    fn printed(text: &str) -> FixtureAnswer {
        FixtureAnswer::Output {
            status: ExitKind::Code(0),
            stdout: text.as_bytes().to_vec(),
            stderr: Vec::new(),
        }
    }

    /// A runner whose `flatpak remotes` prints `answer`; any other run is
    /// refused, and counted.
    fn runner(answer: FixtureAnswer) -> Arc<FixtureExec> {
        FixtureExec::new()
            .answering_query(remotes_argv(), answer)
            .into_shared()
    }

    /// A runner of a system with no `flatpak` program: a fixture says so
    /// by an answer of `Missing` for it.
    fn runner_without_flatpak() -> Arc<FixtureExec> {
        const FLATPAK: Call = Call {
            program: Program::Flatpak,
            args: &[],
            class: CallClass::LocalRead,
            limits: Limits {
                timeout: Duration::from_secs(1),
                stdout_max: 1,
                stderr_max: 1,
            },
        };
        FixtureExec::new()
            .answering(
                FLATPAK,
                FixtureAnswer::Error(ExecError::Missing(Program::Flatpak)),
            )
            .into_shared()
    }

    impl Bench {
        /// The system whose Flatpak runs go through `runner`, the person's
        /// installation under the sandbox.
        fn with_flatpak(&self, runner: &Arc<FixtureExec>) -> System {
            self.system().with_flatpak(
                Exec::Fixture(Arc::clone(runner)),
                Some(self.sandbox.root.base().join("home/.local/share/flatpak")),
            )
        }
    }

    fn detect(system: &System, previous: Option<&Sources>) -> Sources {
        Sources::detect(&system.probe, &system.config.load(), previous).unwrap()
    }

    fn flatpak_found(sources: &Sources) -> String {
        format!("{:?}", sources.registry().detection(Flatpak).unwrap())
    }

    /// A source that is off is never looked for: no run of any kind, not
    /// even a read, and no backend.
    fn assert_nothing_ran(runner: &FixtureExec, sources: &Sources) {
        assert_eq!(runner.runs(), 0, "a run was started");
        assert!(runner.queries().is_empty(), "{:?}", runner.queries());
        assert!(sources.flatpak().is_none());
    }

    #[test]
    fn a_policy_that_turns_flatpak_off_wins_and_nothing_of_flatpak_runs() {
        let bench = bench("sources-flatpak-policy");
        // The person turned it on: the lock still says off.
        bench
            .settings
            .write_user(r#"{ "sources": { "flatpak": { "enabled": true } } }"#);
        bench.settings.write_lock(
            Lock::Etc,
            r#"{ "sources": { "flatpak": { "enabled": false } } }"#,
        );
        let runner = runner(printed(FLATHUB));
        let system = bench.with_flatpak(&runner);
        assert!(system
            .config
            .load()
            .locked_by("sources.flatpak.enabled")
            .is_some());
        let sources = detect(&system, None);
        assert_eq!(flatpak_found(&sources), "Disabled(Policy)");
        assert_nothing_ran(&runner, &sources);
    }

    #[test]
    fn a_person_who_turns_flatpak_off_gets_no_run_either() {
        let bench = bench("sources-flatpak-user-off");
        bench
            .settings
            .write_user(r#"{ "sources": { "flatpak": { "enabled": false } } }"#);
        let runner = runner(printed(FLATHUB));
        let system = bench.with_flatpak(&runner);
        let sources = detect(&system, None);
        assert_eq!(flatpak_found(&sources), "Disabled(User)");
        assert_nothing_ran(&runner, &sources);
        // The rest is detected as ever.
        assert!(sources.pacman().is_some());
    }

    /// The case of every system that keeps Flatpak as an optional
    /// dependency: no program is no source, and no error.
    #[test]
    fn a_missing_flatpak_program_is_an_absent_source_and_nothing_runs() {
        let bench = bench("sources-flatpak-absent");
        let runner = runner_without_flatpak();
        let system = bench.with_flatpak(&runner);
        let sources = detect(&system, None);
        match sources.registry().detection(Flatpak).unwrap() {
            Detection::Absent(info) => {
                assert_eq!(
                    info.how_to_add,
                    HowToAdd::InstallPackage("flatpak".parse().unwrap())
                );
                assert_eq!(info.link, None);
            }
            other => panic!("{other:?}"),
        }
        assert_nothing_ran(&runner, &sources);
        assert_eq!(
            format!("{:?}", sources.registry().detection(Pacman).unwrap()),
            "Present(pacman)"
        );

        // The check says so in fixed words, and has no Flatpak to report.
        let (_, json) = report_of(&system);
        assert_eq!(
            json["sources"][1],
            serde_json::json!({
                "id": "flatpak",
                "state": "absent",
                "howToAdd": "install-package",
            })
        );
        assert_eq!(json["flatpak"], serde_json::Value::Null);
    }

    /// A runner that starts nothing (every debug build's) leaves Flatpak
    /// unsupported, whatever the person's folders: nothing is read.
    #[test]
    fn a_refusing_runner_leaves_flatpak_not_supported_yet() {
        let bench = bench("sources-flatpak-refuse");
        let system = bench
            .system()
            .with_flatpak(Exec::Refuse, Some(bench.sandbox.root.base().join("home")));
        let sources = detect(&system, None);
        assert_eq!(flatpak_found(&sources), "NotSupportedYet");
        assert!(sources.flatpak().is_none());
    }

    #[test]
    fn flathub_in_the_persons_installation_is_found_by_one_read_as_the_user() {
        let bench = bench("sources-flatpak-present");
        let runner = runner(printed(FLATHUB));
        let system = bench.with_flatpak(&runner);
        let sources = detect(&system, None);
        assert_eq!(flatpak_found(&sources), "Present(flatpak)");

        let flatpak = sources.flatpak().expect("flatpak is present");
        assert_eq!(
            flatpak.flathub(),
            &FlathubState::User {
                name: "flathub".parse().unwrap(),
                also_system: false,
            }
        );
        let Detection::Present(registered) = sources.registry().detection(Flatpak).unwrap() else {
            panic!("not present");
        };
        assert!(
            std::ptr::addr_eq(Arc::as_ptr(flatpak), Arc::as_ptr(registered)),
            "the registry holds the same backend"
        );

        // Detection reads and changes nothing: the person's remotes, once,
        // as the user (never `--system`), and no other run.
        let asked = runner.queries();
        assert_eq!(asked, [remotes_argv()]);
        assert!(asked[0].iter().any(|word| word == "--user"));
        assert!(asked[0].iter().all(|word| word != "--system"));
        assert_eq!(runner.runs(), 1);
    }

    #[test]
    fn remotes_that_cannot_be_read_make_a_broken_source_never_a_present_one() {
        for (label, answer) in [
            ("garbage", printed("this is not json")),
            (
                "exit",
                FixtureAnswer::Output {
                    status: ExitKind::Code(1),
                    stdout: Vec::new(),
                    stderr: b"error: something".to_vec(),
                },
            ),
            (
                "timeout",
                FixtureAnswer::Error(ExecError::TimedOut(Program::Flatpak)),
            ),
        ] {
            let bench = bench(&format!("sources-flatpak-broken-{label}"));
            let system = bench.with_flatpak(&runner(answer));
            let sources = detect(&system, None);
            assert!(
                matches!(
                    sources.registry().detection(Flatpak).unwrap(),
                    Detection::Broken(_)
                ),
                "{label}: {}",
                flatpak_found(&sources)
            );
            assert!(sources.flatpak().is_none(), "{label}");
            // One source broken does not stop the others.
            assert!(sources.pacman().is_some(), "{label}");
        }
    }

    #[test]
    fn a_rebuild_keeps_the_running_flatpak_backend_and_detects_it_again_when_it_comes_back() {
        let bench = bench("sources-flatpak-rebuild");
        let runner = runner(printed(FLATHUB));
        let system = bench.with_flatpak(&runner);
        let first = detect(&system, None);
        let flatpak = Arc::clone(first.flatpak().unwrap());
        assert_eq!(runner.queries().len(), 1);

        // Another source's switch changes what the registry is built for:
        // Flatpak stays on, and is not read again.
        bench
            .settings
            .write_user(r#"{ "sources": { "aur": { "enabled": true } } }"#);
        let second = detect(&system, Some(&first));
        assert_eq!(
            format!("{:?}", second.registry().detection(SourceId::Aur).unwrap()),
            "NotSupportedYet"
        );
        assert!(Arc::ptr_eq(second.flatpak().unwrap(), &flatpak), "kept");
        assert_eq!(runner.queries().len(), 1, "read again");

        // Off: no backend and no run. On again: detected afresh.
        bench
            .settings
            .write_user(r#"{ "sources": { "flatpak": { "enabled": false } } }"#);
        let off = detect(&system, Some(&second));
        assert_eq!(flatpak_found(&off), "Disabled(User)");
        assert!(off.flatpak().is_none());
        assert_eq!(runner.queries().len(), 1);
        bench.settings.write_user("{}");
        let on = detect(&system, Some(&off));
        assert!(
            !Arc::ptr_eq(on.flatpak().unwrap(), &flatpak),
            "detected again"
        );
        assert_eq!(runner.queries().len(), 2);
    }

    /// The check says where Flathub is and counts what was read, in fixed
    /// words and numbers: no remote's name or title, no address. A remote
    /// named `flathub` that is not Flathub (another address, or its
    /// signature checks off) is `foreign`, never `user`.
    #[test]
    fn the_check_says_where_flathub_is_and_names_no_remote() {
        const ELSEWHERE: &str = r#"[{"name":"flathub","title":"-","url":"https://zqx.example.org/repo/","options":"user"}]"#;
        const UNSIGNED: &str = r#"[{"name":"flathub","title":"Flathub","url":"https://dl.flathub.org/repo/","options":"user,no-gpg-verify"}]"#;
        const OFF: &str = r#"[{"name":"flathub","title":"Flathub","url":"https://dl.flathub.org/repo/","options":"user,disabled"}]"#;
        const OTHER_ONLY: &str = r#"[{"name":"zqxremote","title":"zqx title","url":"https://zqx.example.org/repo/","options":"user"}]"#;
        for (label, remotes, word, user_remotes, disabled) in [
            ("flathub", FLATHUB, "user", 1, 0),
            ("flathub and another", FLATHUB_AND_ANOTHER, "user", 2, 1),
            ("elsewhere", ELSEWHERE, "foreign", 1, 0),
            ("unsigned", UNSIGNED, "foreign", 1, 0),
            ("off", OFF, "user-disabled", 1, 1),
            ("another only", OTHER_ONLY, "nowhere", 1, 0),
        ] {
            let bench = bench("sources-flatpak-check");
            let system = bench.with_flatpak(&runner(printed(remotes)));
            let (text, json) = report_of(&system);
            assert_eq!(
                json["sources"][1],
                serde_json::json!({ "id": "flatpak", "state": "present" }),
                "{label}"
            );
            assert_eq!(
                json["flatpak"],
                serde_json::json!({
                    "flathub": word,
                    "flathubInSystem": false,
                    "userRemotes": user_remotes,
                    "userRemotesDisabled": disabled,
                    "systemRemotes": 0,
                    "systemApps": 0,
                    "systemSkipped": [],
                }),
                "{label}"
            );
            for leak in ["zqx", "example.org", "dl.flathub.org", "Flathub"] {
                assert!(!text.contains(leak), "{label}: {leak} is in:\n{text}");
            }
        }
    }

    /// The real system's runner for Flatpak is the seam's: refusing in a
    /// debug build (so a development run never touches the person's
    /// installation), and the person's folders are Flatpak's own rule.
    #[test]
    fn the_real_systems_flatpak_follows_the_seam_and_the_persons_folders() {
        let home = Path::new("/home/zqx");
        let at = |home: Option<&Path>, data: Option<&str>| {
            let (exec, user) =
                crate::sources::real_flatpak(RealDecision::Refuse, home, data.map(PathBuf::from));
            assert_eq!(exec.kind(), ExecKind::Refuse);
            user.map(|user| user.path().to_path_buf())
        };
        assert_eq!(
            at(Some(home), None),
            Some(PathBuf::from("/home/zqx/.local/share/flatpak"))
        );
        assert_eq!(
            at(Some(home), Some("/data")),
            Some(PathBuf::from("/data/flatpak"))
        );
        // A relative `XDG_DATA_HOME` is not one (the XDG rule).
        assert_eq!(
            at(Some(home), Some("data")),
            Some(PathBuf::from("/home/zqx/.local/share/flatpak"))
        );
        assert_eq!(at(None, None), None);
    }

    /// The folder the store reads is the one Flatpak uses: a `HOME` or an
    /// `XDG_DATA_HOME` the run is not given (more than 4096 bytes, a NUL) does
    /// not pick the folder the store reads either, as the run falls back to
    /// the other variable. Nothing runs (`Refuse`).
    #[test]
    fn the_folder_the_store_reads_is_the_one_a_flatpak_run_is_given() {
        // An absolute path of exactly `len` bytes.
        fn absolute(len: usize) -> PathBuf {
            PathBuf::from(format!("/{}", "a".repeat(len - 1)))
        }
        let at = |home: &Path, data: Option<PathBuf>| {
            let (exec, user) = crate::sources::real_flatpak(RealDecision::Refuse, Some(home), data);
            assert_eq!(exec.kind(), ExecKind::Refuse);
            user.map(|user| user.path().to_path_buf())
        };
        let home = Path::new("/home/zqx");
        let fallback = Some(PathBuf::from("/home/zqx/.local/share/flatpak"));

        // 5000 bytes: the run gets `HOME` alone, so Flatpak uses
        // `$HOME/.local/share/flatpak`, and the store reads that one.
        assert_eq!(at(home, Some(absolute(5000))), fallback);
        assert_eq!(at(home, Some(absolute(4097))), fallback);
        // The bound itself is kept.
        let edge = absolute(4096);
        assert_eq!(at(home, Some(edge.clone())), Some(edge.join("flatpak")));
        // A NUL is never given either.
        assert_eq!(at(home, Some(PathBuf::from("/data\0x"))), fallback);

        // A `HOME` the run is not given leaves `XDG_DATA_HOME` alone.
        let long_home = absolute(5000);
        assert_eq!(
            at(&long_home, Some(PathBuf::from("/data"))),
            Some(PathBuf::from("/data/flatpak"))
        );
        // And with no other variable there is no folder to read.
        assert_eq!(at(&long_home, None), None);
        assert_eq!(at(Path::new("/home/z\0qx"), None), None);
    }

    #[test]
    #[should_panic(expected = "tests use a fixture Exec")]
    fn a_test_build_has_no_flatpak_runner_of_the_real_system() {
        let _ = crate::sources::real_flatpak(RealDecision::Panic, None, None);
    }

    /// A release build's decision reaches the real runner, which a test
    /// cannot make: the panic is `Exec::real`'s, so the arm is the real one.
    #[test]
    #[should_panic(expected = "real process runner")]
    fn the_real_decision_asks_for_the_real_runner() {
        let _ = crate::sources::real_flatpak(RealDecision::Real, None, None);
    }
}
