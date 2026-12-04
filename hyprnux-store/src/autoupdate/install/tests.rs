//! `--auto-update` end to end on fakes: a config fixture, Flatpak answered
//! by a fixture runner by each run's whole argv, NetworkManager and UPower
//! as fixed answers, and a fake notification server on a private bus.
//! Nothing real runs.

use std::ffi::OsString;
use std::sync::Arc;

use super::*;
use crate::bus::test_bus::{FakeNotifications, TestBus};
use crate::config::fixture::Fixture;
use crate::process::{ExecError, ExitKind, FixtureAnswer, FixtureExec, Program, SpawnError};

const MAPS: &str = "app/org.gnome.Maps/x86_64/stable";
const WEATHER: &str = "app/org.gnome.Weather/x86_64/stable";
const CLOCKS: &str = "app/org.gnome.Clocks/x86_64/stable";
const OLD: &str = "app/org.old.App/x86_64/stable";
const COMMIT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const INSTALL_APPS: &str = r#"{"updates":{"mode":"install-apps"}}"#;

const METADATA: &str = "\
[Application]
name=org.gnome.Maps
runtime=org.gnome.Platform/x86_64/47

[Context]
shared=network;ipc;
sockets=wayland;
";

/// A remote's refs as Flatpak 1.18.4 prints them: the ref alone, its empty
/// options trimmed off with their tab. The ended ones (`org.old.App`, the 45
/// runtime) are not printed: it leaves them out without `--all`.
const REMOTE: &str = "\
app/org.gnome.Maps/x86_64/stable
app/org.gnome.Weather/x86_64/stable
app/org.gnome.Clocks/x86_64/stable
runtime/org.gnome.Platform/x86_64/47
";

/// A list with an end-of-life text that has line breaks in it (the options
/// column prints the remote's text unescaped), as a remote could make it:
/// the text forges a line for Maps (whose own line is not printed) and for
/// the runtime, a ref, a tab and nothing after it. No ref is followed.
const FORGED: &str = "\
app/org.old.App/x86_64/stable\teol=Moved on.
app/org.gnome.Maps/x86_64/stable\t
runtime/org.gnome.Platform/x86_64/47\t
and so on
";

fn r(text: &str) -> FlatpakRef {
    text.parse().unwrap()
}

fn flathub() -> RemoteName {
    "flathub".parse().unwrap()
}

fn commit() -> Sha256Hex {
    COMMIT.parse().unwrap()
}

fn argv(run: &FlatpakArgv) -> Vec<OsString> {
    run.argv().into_iter().map(OsString::from).collect()
}

/// Flatpak's answers, by run.
struct Answers(Vec<(FlatpakArgv, i32, String)>);

impl Answers {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn with(mut self, run: FlatpakArgv, code: i32, stdout: &str) -> Self {
        self.0.push((run, code, stdout.to_string()));
        self
    }

    /// The list of updates, and the remote's refs.
    fn listing(self, apps: &[&str]) -> Self {
        self.listing_of(apps, REMOTE)
    }

    /// The list of updates, and the remote's refs as `remote` prints them.
    fn listing_of(self, apps: &[&str], remote: &str) -> Self {
        let list: String = apps.iter().map(|app| format!("{app}\tflathub\n")).collect();
        self.with(FlatpakArgv::ListUpdates, 0, &list).with(
            FlatpakArgv::ListRemote { origin: flathub() },
            0,
            remote,
        )
    }

    /// `app`'s commit, its new metadata `new` and the installed `METADATA`.
    fn app(self, app: &str, new: &str) -> Self {
        let reference = r(app);
        self.with(
            FlatpakArgv::RemoteCommit {
                origin: flathub(),
                reference: reference.clone(),
            },
            0,
            &format!("{COMMIT}\n"),
        )
        .with(
            FlatpakArgv::RemoteMetadata {
                origin: flathub(),
                reference: reference.clone(),
                commit: commit(),
            },
            0,
            new,
        )
        .with(FlatpakArgv::InstalledMetadata { reference }, 0, METADATA)
    }

    fn update(self, app: &str, code: i32) -> Self {
        self.with(
            FlatpakArgv::Update {
                reference: r(app),
                commit: commit(),
            },
            code,
            "",
        )
    }

    fn exec(self) -> Arc<FixtureExec> {
        self.0
            .into_iter()
            .fold(FixtureExec::new(), |fixture, (run, code, stdout)| {
                fixture.answering_query(
                    argv(&run),
                    FixtureAnswer::Output {
                        status: ExitKind::Code(code),
                        stdout: stdout.into_bytes(),
                        stderr: Vec::new(),
                    },
                )
            })
            .into_shared()
    }
}

fn full() -> NetSnapshot {
    NetSnapshot {
        connectivity: Connectivity::Full,
        metered: Metered::No,
        unreachable: false,
    }
}

/// One run: `settings` as the user's file, the network and power as given.
struct Bench {
    fixture: Fixture,
    bus: TestBus,
    server: FakeNotifications,
}

impl Bench {
    fn new(label: &str, settings: &str) -> Self {
        let fixture = Fixture::new(label);
        fixture.write_user(settings);
        let bus = TestBus::start(label);
        let server = FakeNotifications::serve(&bus, 1);
        Self {
            fixture,
            bus,
            server,
        }
    }

    fn run(&self, exec: &Exec, net: NetSnapshot, power: Power) -> Report {
        run(&Seams {
            config: &self.fixture.source(),
            network: &move || net,
            power: &move || power,
            exec,
            notify: &self.bus.bus(),
            i18n: || I18n::builtin_for("en"),
        })
    }
}

#[test]
fn a_root_run_is_refused() {
    assert!(refuse_root(0).is_err());
    assert!(refuse_root(1000).is_ok());
}

#[test]
fn another_mode_or_flatpak_off_reads_nothing_and_runs_nothing() {
    for (settings, state) in [
        ("{}", "not-asked"),
        (r#"{"updates":{"mode":"notify"}}"#, "not-asked"),
        (r#"{"updates":{"mode":"off"}}"#, "not-asked"),
        // A reserved or bad value is the default: never more than notify.
        (r#"{"updates":{"mode":"install-all"}}"#, "not-asked"),
        (
            r#"{"updates":{"mode":"install-apps"},"sources":{"flatpak":{"enabled":false}}}"#,
            "flatpak-off",
        ),
    ] {
        let fixture = Fixture::new("auto-not-asked");
        fixture.write_user(settings);
        let exec = FixtureExec::new().into_shared();
        let report = run(&Seams {
            config: &fixture.source(),
            network: &|| -> NetSnapshot { panic!("the network is not read") },
            power: &|| -> Power { panic!("the power is not read") },
            exec: &Exec::Fixture(exec.clone()),
            notify: &Bus::Refuse,
            i18n: || -> I18n { panic!("nothing is told") },
        });
        assert_eq!(report, Report::stopped(state), "{settings}");
        assert!(exec.queries().is_empty());
    }
}

#[test]
fn no_full_unmetered_network_runs_nothing() {
    let net = |connectivity, metered| NetSnapshot {
        connectivity,
        metered,
        unreachable: false,
    };
    for (snapshot, on_metered, state) in [
        (net(Connectivity::None, Metered::No), false, "offline"),
        (net(Connectivity::Portal, Metered::No), false, "portal"),
        (net(Connectivity::Limited, Metered::No), false, "limited"),
        (
            net(Connectivity::Unknown, Metered::No),
            false,
            "network-unknown",
        ),
        (net(Connectivity::Full, Metered::Yes), false, "metered"),
        // Unknown is a « no », whatever the setting.
        (net(Connectivity::Full, Metered::Unknown), true, "metered"),
    ] {
        let settings =
            format!(r#"{{"updates":{{"mode":"install-apps","onMetered":{on_metered}}}}}"#);
        let bench = Bench::new(&format!("auto-network-{state}-{on_metered}"), &settings);
        let exec = FixtureExec::new().into_shared();
        let report = bench.run(&Exec::Fixture(exec.clone()), snapshot, Power::Mains);
        assert_eq!(report, Report::stopped(state), "{snapshot:?}");
        assert!(exec.queries().is_empty());
        assert!(bench.server.calls().is_empty());
    }
    // Metered with `updates.onMetered` on goes ahead.
    let bench = Bench::new(
        "auto-metered-on",
        r#"{"updates":{"mode":"install-apps","onMetered":true}}"#,
    );
    let exec = Answers::new().listing(&[]).exec();
    let report = bench.run(
        &Exec::Fixture(exec),
        net(Connectivity::Full, Metered::Yes),
        Power::Mains,
    );
    assert_eq!(report.state, "done");
}

#[test]
fn each_app_is_vetted_and_only_the_vetted_ones_update_pinned() {
    let bench = Bench::new("auto-vetted", INSTALL_APPS);
    let more = METADATA.replace("sockets=wayland;", "sockets=wayland;x11;");
    let exec = Answers::new()
        .listing(&[MAPS, WEATHER, OLD, CLOCKS])
        .app(MAPS, METADATA)
        .app(WEATHER, &more)
        .app(CLOCKS, METADATA)
        .update(MAPS, 0)
        .update(CLOCKS, 1)
        .exec();
    let report = bench.run(&Exec::Fixture(exec.clone()), full(), Power::Mains);
    assert_eq!(report.state, "done");
    assert_eq!(report.power, "mains");
    assert_eq!(report.updated, [r(MAPS)]);
    assert_eq!(report.failed, [r(CLOCKS)]);
    assert_eq!(
        report.waiting,
        [
            Waiting {
                reference: r(WEATHER),
                why: "permissions"
            },
            // Ended: the remote does not list it.
            Waiting {
                reference: r(OLD),
                why: "not-listed"
            },
        ]
    );
    assert!(report.failed());
    // Updates ran for the vetted apps only, each pinned to the commit its
    // permissions were read from, under the inhibitor.
    let updates: Vec<Vec<OsString>> = exec
        .queries()
        .into_iter()
        .filter(|q| q[0] == "/usr/bin/systemd-inhibit")
        .collect();
    assert_eq!(
        updates,
        [
            argv(&FlatpakArgv::Update {
                reference: r(MAPS),
                commit: commit()
            }),
            argv(&FlatpakArgv::Update {
                reference: r(CLOCKS),
                commit: commit()
            }),
        ]
    );
    // The remote's list was read once for the four apps.
    let lists = exec
        .queries()
        .iter()
        .filter(|q| q.iter().any(|a| a == "--columns=ref,options"))
        .count();
    assert_eq!(lists, 1);
    // One notification: counts only, never a name.
    let calls = bench.server.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].summary, "An app was updated");
    assert_eq!(
        calls[0].body,
        "An app could not be updated\n2 app updates wait for you in the Store"
    );
    assert!(calls[0].actions.is_empty());
    assert_eq!(report.notification, "sent");
    let json = report.render();
    assert!(json.contains("\"why\": \"permissions\""), "{json}");
}

#[test]
fn a_runtime_at_its_end_or_unknown_to_the_remote_waits() {
    let bench = Bench::new("auto-runtime", INSTALL_APPS);
    // The 45 runtime ended: the remote does not list it.
    let eol = METADATA.replace("x86_64/47", "x86_64/45");
    let elsewhere = METADATA.replace("org.gnome.Platform", "org.kde.Platform");
    let none = METADATA.replace("runtime=org.gnome.Platform/x86_64/47\n", "");
    let exec = Answers::new()
        .listing(&[MAPS, WEATHER, CLOCKS])
        .app(MAPS, &eol)
        .app(WEATHER, &elsewhere)
        .app(CLOCKS, &none)
        .exec();
    let report = bench.run(&Exec::Fixture(exec.clone()), full(), Power::Mains);
    let whys: Vec<&str> = report.waiting.iter().map(|w| w.why).collect();
    assert_eq!(
        whys,
        [
            "runtime-not-listed",
            "runtime-not-listed",
            "runtime-unknown"
        ]
    );
    assert!(report.updated.is_empty() && report.failed.is_empty());
    assert!(!exec
        .queries()
        .iter()
        .any(|q| q[0] == "/usr/bin/systemd-inhibit"));
    assert_eq!(
        bench.server.calls()[0].summary,
        "3 app updates wait for you in the Store"
    );
}

/// A ref forged in an end-of-life text (a tab and only blanks
/// after it) is no ref the remote follows. Maps, whose own line the remote
/// does not print, waits and nothing is updated; the app whose text it is
/// says it ended. Fails if the forged line makes Maps or its runtime followed.
#[test]
fn a_ref_forged_in_an_end_of_life_text_is_not_followed_and_nothing_updates() {
    let bench = Bench::new("auto-forged", INSTALL_APPS);
    let exec = Answers::new()
        .listing_of(&[OLD, MAPS], FORGED)
        .app(MAPS, METADATA)
        .update(MAPS, 0)
        .exec();
    let report = bench.run(&Exec::Fixture(exec.clone()), full(), Power::Mains);
    assert_eq!(report.state, "done");
    assert!(report.updated.is_empty() && report.failed.is_empty());
    assert_eq!(
        report.waiting,
        [
            Waiting {
                reference: r(OLD),
                why: "end-of-life"
            },
            Waiting {
                reference: r(MAPS),
                why: "not-listed"
            },
        ]
    );
    assert!(!exec
        .queries()
        .iter()
        .any(|q| q[0] == "/usr/bin/systemd-inhibit"));
}

#[test]
fn an_answer_not_read_as_expected_makes_the_app_wait() {
    let bench = Bench::new("auto-unread", INSTALL_APPS);
    let exec = Answers::new()
        .listing(&[MAPS, WEATHER, CLOCKS])
        // Maps: the commit is not one.
        .with(
            FlatpakArgv::RemoteCommit {
                origin: flathub(),
                reference: r(MAPS),
            },
            0,
            "Commit: 0123\n",
        )
        // Weather: the new metadata's run failed.
        .with(
            FlatpakArgv::RemoteCommit {
                origin: flathub(),
                reference: r(WEATHER),
            },
            0,
            &format!("{COMMIT}\n"),
        )
        .with(
            FlatpakArgv::RemoteMetadata {
                origin: flathub(),
                reference: r(WEATHER),
                commit: commit(),
            },
            1,
            "",
        )
        // Clocks: no answer at all (refused by the fixture).
        .exec();
    let report = bench.run(&Exec::Fixture(exec), full(), Power::Mains);
    let whys: Vec<&str> = report.waiting.iter().map(|w| w.why).collect();
    assert_eq!(whys, ["commit-unread", "metadata-unread", "commit-unread"]);
    assert!(report.updated.is_empty());
}

#[test]
fn an_unread_remote_or_list_runs_no_update() {
    let bench = Bench::new("auto-remote", INSTALL_APPS);
    let exec = Answers::new()
        .with(FlatpakArgv::ListUpdates, 0, &format!("{MAPS}\tflathub\n"))
        .with(FlatpakArgv::ListRemote { origin: flathub() }, 1, "")
        .exec();
    let report = bench.run(&Exec::Fixture(exec), full(), Power::Mains);
    assert_eq!(report.waiting[0].why, "remote-unread");

    for (code, stdout) in [(1, String::new()), (0, format!("{MAPS}\n"))] {
        let exec = Answers::new()
            .with(FlatpakArgv::ListUpdates, code, &stdout)
            .exec();
        let report = bench.run(&Exec::Fixture(exec), full(), Power::Mains);
        assert_eq!(report.state, "list-failed");
        assert!(report.failed());
    }
    // The refusing runner (a debug build) reads nothing and installs nothing.
    let report = bench.run(&Exec::Refuse, full(), Power::Mains);
    assert_eq!(report.state, "list-failed");
}

/// No Flatpak on the machine is nothing to do, not a failure: the timer's
/// unit must not go « failed » on every run. Any other way the list is not
/// read stays `list-failed`.
#[test]
fn without_flatpak_the_run_stops_quietly() {
    let bench = Bench::new("auto-no-flatpak", INSTALL_APPS);
    let exec_with = |error: ExecError| {
        FixtureExec::new()
            .answering_query(argv(&FlatpakArgv::ListUpdates), FixtureAnswer::Error(error))
            .into_shared()
    };
    let exec = exec_with(ExecError::Missing(Program::Flatpak));
    let report = bench.run(&Exec::Fixture(exec.clone()), full(), Power::Mains);
    assert_eq!(report, Report::stopped("flatpak-missing"));
    assert!(!report.failed());
    assert_eq!(exec.queries(), [argv(&FlatpakArgv::ListUpdates)]);
    assert!(bench.server.calls().is_empty());

    for error in [
        ExecError::Spawn(SpawnError::os(libc::EACCES)),
        ExecError::TimedOut(Program::Flatpak),
        ExecError::Io(std::io::ErrorKind::BrokenPipe),
        ExecError::Missing(Program::SystemdInhibit),
    ] {
        let report = bench.run(
            &Exec::Fixture(exec_with(error.clone())),
            full(),
            Power::Mains,
        );
        assert_eq!(report.state, "list-failed", "{error}");
        assert!(report.failed(), "{error}");
    }
}

#[test]
fn on_the_battery_or_an_unknown_power_nothing_installs() {
    for (power, why) in [
        (Power::Battery, "battery"),
        (Power::Unknown, "power-unknown"),
    ] {
        let bench = Bench::new(&format!("auto-{why}"), INSTALL_APPS);
        let exec = Answers::new().listing(&[MAPS, CLOCKS]).exec();
        let report = bench.run(&Exec::Fixture(exec.clone()), full(), power);
        assert_eq!(report.power, power.word());
        assert!(report.updated.is_empty());
        assert_eq!(report.waiting.len(), 2);
        assert!(report.waiting.iter().all(|w| w.why == why));
        // Only the list was read.
        assert_eq!(exec.queries(), [argv(&FlatpakArgv::ListUpdates)]);
        assert_eq!(
            bench.server.calls()[0].summary,
            "2 app updates wait for you in the Store"
        );
    }
}

#[test]
fn nothing_to_update_or_notify_off_tells_nothing() {
    let bench = Bench::new("auto-quiet", INSTALL_APPS);
    let report = bench.run(
        &Exec::Fixture(Answers::new().listing(&[]).exec()),
        full(),
        Power::Mains,
    );
    assert_eq!(report, Report::stopped("done"));

    let bench = Bench::new(
        "auto-notify-off",
        r#"{"updates":{"mode":"install-apps","notify":false}}"#,
    );
    let exec = Answers::new()
        .listing(&[MAPS])
        .app(MAPS, METADATA)
        .update(MAPS, 0)
        .exec();
    let report = bench.run(&Exec::Fixture(exec), full(), Power::Mains);
    assert_eq!(report.updated, [r(MAPS)]);
    assert_eq!(report.notification, "off");
    assert!(bench.server.calls().is_empty());
}

/// The automatic updates never run in the system
/// installation, whatever the store's default for installs: every run they
/// make, updates included, is the person's (`--user`), none names
/// `--system` or another installation, and none of their forms has a run
/// for everyone at all. Fails if any run of theirs becomes a system one.
#[test]
fn the_automatic_updates_never_run_for_everyone() {
    let bench = Bench::new("auto-never-system", INSTALL_APPS);
    let exec = Answers::new()
        .listing(&[MAPS, CLOCKS])
        .app(MAPS, METADATA)
        .app(CLOCKS, METADATA)
        .update(MAPS, 0)
        .update(CLOCKS, 0)
        .exec();
    let report = bench.run(&Exec::Fixture(Arc::clone(&exec)), full(), Power::Mains);
    assert_eq!(report.updated, [r(MAPS), r(CLOCKS)]);
    let queries = exec.queries();
    assert!(!queries.is_empty());
    for query in &queries {
        assert!(query.iter().any(|word| word == "--user"), "{query:?}");
        for word in query {
            let word = word.to_string_lossy();
            assert!(
                word != "--system" && !word.starts_with("--installation"),
                "{query:?}"
            );
        }
    }
    // Their list of updates and the AppStream refresh have no run for
    // everyone: one cannot be built.
    for run in [
        FlatpakArgv::ListUpdates,
        FlatpakArgv::UpdateAppstream { origin: flathub() },
    ] {
        assert_eq!(
            run.in_scope(crate::ident::FlatpakInstallation::System),
            None
        );
    }
    // The reviewed update for everyone has one: the
    // automatic updates' own way to run refuses it before anything starts.
    for run in [
        FlatpakArgv::Update {
            reference: r(MAPS),
            commit: commit(),
        },
        FlatpakArgv::InstalledMetadata { reference: r(MAPS) },
        FlatpakArgv::ListRemote { origin: flathub() },
    ] {
        let system = run
            .clone()
            .in_scope(crate::ident::FlatpakInstallation::System)
            .expect("a run for everyone");
        let answers = FixtureExec::new()
            .answering_query(
                system.argv().into_iter().map(Into::into).collect(),
                crate::process::FixtureAnswer::Output {
                    status: crate::process::ExitKind::Code(0),
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                },
            )
            .into_shared();
        let exec = Exec::Fixture(Arc::clone(&answers));
        assert_eq!(super::stdout_of(&exec, &system), None, "{system:?}");
        assert!(answers.queries().is_empty(), "{system:?}");
        // The control: the same run of the person's is started.
        let _ = super::stdout_of(&exec, &run);
        assert_eq!(answers.queries().len(), 1, "{run:?}");
    }
}
