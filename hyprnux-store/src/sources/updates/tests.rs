//! The whole check on sandboxes: the settings, the network's state (a fake
//! NetworkManager that counts its reads), the recorded mirrors, the state
//! folder, the busy cases, and the notification (a fake server on a private
//! bus daemon of the test's own). Nothing reads the real system, its buses
//! or the network.

use std::path::PathBuf;
#[cfg(feature = "net")]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
#[cfg(feature = "net")]
use std::time::{Duration, SystemTime};

use super::file::UpdatesFile;
#[cfg(feature = "net")]
use super::file::NAME;
use super::*;
#[cfg(feature = "net")]
use crate::bus::nm::{connectivity_from_nm, metered_from_nm};
#[cfg(feature = "net")]
use crate::bus::test_bus::{FakeNotifications, TestBus};
#[cfg(feature = "net")]
use crate::bus::Bus;
use crate::config::fixture::Fixture;
#[cfg(feature = "net")]
use crate::net::fixture::{FixtureNet, Reply};
#[cfg(feature = "net")]
use crate::net::request::CallKind;
#[cfg(feature = "net")]
use crate::net::validators::HttpDate;
use crate::process::{Exec, ExitKind, FixtureAnswer, FixtureExec};
use crate::state_dir::StateDir;
use crate::test_support::{pacman_sandbox, PacmanSandbox, TestPkg};

/// `core`'s first server carries credentials. A database's signature is
/// optional, the editions' level.
const DUMP: &str = "[options]\nArchitecture = x86_64\nSigLevel = Required DatabaseOptional\n\
    [core]\n\
    Server = https://mirror-user:hunter2@private.example.org/core/os/x86_64\n\
    Server = https://mirror.example.org/core/os/x86_64\n\
    [extra]\n\
    Server = https://mirror.example.org/extra/os/x86_64\n";

/// A sandboxed system with one update (`zqxtool`), its settings, a runner
/// that answers `pacman-conf` and counts its runs, and a state folder.
struct Bench {
    sandbox: PacmanSandbox,
    settings: Fixture,
    exec: Arc<FixtureExec>,
}

impl Bench {
    fn new(label: &str) -> Self {
        let sandbox = pacman_sandbox(
            label,
            &[
                ("core", &[TestPkg::sync("zqxtool", "1.1-1", "zqx tool")]),
                ("extra", &[TestPkg::sync("zqxapp", "1.0-1", "zqx app")]),
            ],
            &[TestPkg::local("zqxtool", "1.0-1", "zqx tool", Some("0"))],
        );
        #[cfg(feature = "net")]
        {
            // The system's lists date from two hours ago: no date of the
            // mirrors' is ahead of the clock.
            let two_hours_ago = SystemTime::now() - Duration::from_secs(2 * 3600);
            for db in ["core.db", "extra.db"] {
                let file = std::fs::File::options()
                    .write(true)
                    .open(sandbox.root.pacman_sync_dir().join(db));
                file.unwrap().set_modified(two_hours_ago).unwrap();
            }
        }
        let settings = Fixture::over(&sandbox.root);
        let exec = FixtureExec::new()
            .answering(
                crate::backend::pacman::conf::PACMAN_CONF_DUMP,
                FixtureAnswer::Output {
                    status: ExitKind::Code(0),
                    stdout: DUMP.as_bytes().to_vec(),
                    stderr: Vec::new(),
                },
            )
            .into_shared();
        Self {
            sandbox,
            settings,
            exec,
        }
    }

    fn system(&self) -> System {
        System::sandboxed(
            self.sandbox.root.clone(),
            Exec::Fixture(Arc::clone(&self.exec)),
            self.sandbox.runtime().path().to_owned(),
            self.settings.source(),
        )
    }

    fn state_base(&self) -> PathBuf {
        self.sandbox.scratch.path().join("state")
    }

    fn state(&self) -> StateDir {
        StateDir::Sandbox(self.state_base())
    }

    #[cfg(feature = "net")]
    fn cache(&self) -> CacheDir {
        CacheDir::Sandbox(self.sandbox.scratch.path().join("cache"))
    }

    #[cfg(feature = "net")]
    fn file_path(&self) -> PathBuf {
        self.state_base().join("hyprnux-store").join(NAME)
    }

    fn file(&self) -> UpdatesFile {
        let folder = self.state().open().unwrap().unwrap();
        UpdatesFile::read(&folder).expect("a readable updates.json")
    }

    #[cfg(feature = "net")]
    /// Rewrites the file with the update first seen at 1000 and a
    /// notification at 1000, id 7.
    fn seen_long_ago(&self) {
        let folder = self.state().open().unwrap().unwrap();
        let mut file = UpdatesFile::read(&folder).unwrap();
        file.updates[0].seen_at = 1000;
        file.notified_at = Some(1000);
        file.notification_id = Some(7);
        file.write(&folder).unwrap();
    }

    /// Moves the list and the last notification back to 1000, the id and
    /// the server kept: the next check runs later than both (the file
    /// counts in seconds).
    #[cfg(feature = "net")]
    fn told_long_ago(&self) {
        let folder = self.state().open().unwrap().unwrap();
        let mut file = UpdatesFile::read(&folder).unwrap();
        for entry in &mut file.updates {
            entry.seen_at = 1000;
        }
        file.notified_at = Some(1000);
        file.write(&folder).unwrap();
    }

    #[cfg(feature = "net")]
    fn run(&self, network: &FakeNetwork) -> serde_json::Value {
        self.run_notifying(network, &notifier(Bus::Refuse))
    }

    #[cfg(feature = "net")]
    fn run_notifying(&self, network: &FakeNetwork, notifier: &Notifier) -> serde_json::Value {
        let text = run(
            &self.system(),
            &self.state(),
            &self.cache(),
            network,
            notifier,
        )
        .unwrap()
        .report;
        for leak in ["hunter2", "mirror-user", "example.org", "://", "zqx"] {
            assert!(!text.contains(leak), "{leak} in {text}");
        }
        serde_json::from_str(&text).unwrap()
    }

    #[cfg(not(feature = "net"))]
    fn run(&self) -> serde_json::Value {
        let text = run(&self.system(), &self.state()).unwrap().report;
        assert!(!text.contains("zqx"), "{text}");
        serde_json::from_str(&text).unwrap()
    }
}

/// The notification on `bus`, in English, with no wait (no `--await-open`).
#[cfg(feature = "net")]
fn notifier(bus: Bus) -> Notifier {
    Notifier {
        bus,
        i18n: || crate::i18n::I18n::builtin_for("en"),
        await_open: false,
    }
}

/// NetworkManager as a test sets it, read through a counter, with the
/// recorded mirrors as the network.
#[cfg(feature = "net")]
struct FakeNetwork {
    snapshot: NetSnapshot,
    reads: AtomicUsize,
    net: Arc<FixtureNet>,
}

#[cfg(feature = "net")]
impl FakeNetwork {
    /// NMConnectivityState and NMMetered values, the mirrors of `bench`.
    fn nm(bench: &Bench, connectivity: u32, metered: u32) -> Self {
        Self {
            snapshot: NetSnapshot {
                connectivity: connectivity_from_nm(connectivity),
                metered: metered_from_nm(metered),
                unreachable: false,
            },
            reads: AtomicUsize::new(0),
            net: Arc::new(mirrors(bench)),
        }
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    fn requests(&self) -> usize {
        self.net.calls()
    }
}

#[cfg(feature = "net")]
impl Network for FakeNetwork {
    fn read(&self) -> NetSnapshot {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.snapshot
    }

    fn net(&self, _: NetSnapshot) -> Net {
        Net::Fixture(Arc::clone(&self.net))
    }
}

/// `core`'s private server fails, its public one says not modified; `extra`
/// has a newer list, read in full (a list that cannot be read would fail the
/// check), and no signature beside it (a 404): four requests.
#[cfg(feature = "net")]
fn mirrors(bench: &Bench) -> FixtureNet {
    let sync = bench.sandbox.root.pacman_sync_dir();
    let since = |db: &str| {
        let modified = std::fs::metadata(sync.join(db))
            .unwrap()
            .modified()
            .unwrap();
        HttpDate::from_system_time(modified).unwrap().to_header()
    };
    let later = HttpDate::from_system_time(SystemTime::now() - Duration::from_secs(3600))
        .unwrap()
        .to_header();
    let extra = crate::test_support::sync_db_bytes(&[TestPkg::sync("zqxapp", "1.0-1", "zqx app")]);
    FixtureNet::new()
        .resolve("private.example.org", &["93.184.215.20"])
        .resolve("mirror.example.org", &["93.184.215.14"])
        .reply_when(
            CallKind::MirrorDb,
            "https://mirror-user:hunter2@private.example.org/core/os/x86_64/core.db",
            None,
            Some(&since("core.db")),
            Reply::status(503),
        )
        .reply_when(
            CallKind::MirrorDb,
            "https://mirror.example.org/core/os/x86_64/core.db",
            None,
            Some(&since("core.db")),
            Reply::status(304),
        )
        .reply_when(
            CallKind::MirrorDb,
            "https://mirror.example.org/extra/os/x86_64/extra.db",
            None,
            Some(&since("extra.db")),
            Reply::ok(&extra).header("last-modified", &later),
        )
        .reply(
            CallKind::MirrorSig,
            "https://mirror.example.org/extra/os/x86_64/extra.db.sig",
            Reply::status(404),
        )
}

#[cfg(feature = "net")]
const ALL_REQUESTS: usize = 4;

#[cfg(feature = "net")]
fn modified_ns(path: &std::path::Path) -> SystemTimeStamp {
    let meta = std::fs::metadata(path).unwrap();
    use std::os::unix::fs::MetadataExt;
    (meta.ino(), meta.mtime(), meta.mtime_nsec())
}

#[cfg(feature = "net")]
type SystemTimeStamp = (u64, i64, i64);

#[test]
fn root_is_refused_and_a_user_is_not() {
    assert!(refuse_root(0).is_err());
    assert!(refuse_root(1000).is_ok());
}

#[cfg(feature = "net")]
#[test]
fn the_check_writes_the_list_and_reports_outcomes_never_names_or_servers() {
    let bench = Bench::new("check-updates");
    let network = FakeNetwork::nm(&bench, 0, 0);
    let json = bench.run(&network);
    assert_eq!(json["state"], "ok", "{json}");
    assert_eq!(json["count"], 1);
    assert_eq!(json["state-file"], "written");
    assert_eq!(json["network"], "fixture");
    let copy = &json["pacman"];
    assert_eq!(copy["copy"], "ready", "{json}");
    let repos = copy["refresh"]["repos"].as_array().unwrap();
    assert_eq!(repos[0]["repo"], "core");
    assert_eq!(repos[0]["outcome"], "not-modified", "{json}");
    assert_eq!(repos[1]["repo"], "extra");
    assert_eq!(repos[1]["outcome"], "replaced", "{json}");
    // The refreshed `extra` offers no AppStream data: nothing to fetch, and
    // the cache is not touched.
    assert_eq!(
        copy["appstream"],
        serde_json::json!({ "outcome": "absent" })
    );
    assert!(!bench.sandbox.scratch.path().join("cache").exists());
    // `sources.aur.browse` is off: the AUR is not asked and nothing is kept.
    assert_eq!(json["aur"], serde_json::json!({ "outcome": "off" }));
    assert_eq!(network.reads(), 1);
    assert_eq!(network.requests(), ALL_REQUESTS);
    assert_eq!(bench.exec.runs(), 1);

    let file = bench.file();
    assert_eq!(file.state, CheckState::Ok);
    assert_eq!(file.updates.len(), 1);
    let entry = &file.updates[0];
    assert_eq!(
        (
            entry.source.as_str(),
            entry.name.as_str(),
            entry.from.as_str(),
            entry.to.as_str(),
            entry.repo.as_deref()
        ),
        ("pacman", "zqxtool", "1.0-1", "1.1-1", Some("core"))
    );
    assert_eq!(file.repos.len(), 2);
    assert_eq!(file.repos[1].outcome, "replaced");
    let bytes = std::fs::read(bench.file_path()).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    for leak in ["hunter2", "mirror-user", "example.org", "://"] {
        assert!(!text.contains(leak), "{leak} in {text}");
    }
}

/// With `sources.aur.browse` on, the same check fetches the AUR's archive
/// into the cache, over the same route: NetworkManager is read once.
#[cfg(feature = "net")]
#[test]
fn showing_the_aur_fetches_its_archive_once_a_day() {
    use crate::aur::fixture::{archive, entry};
    let bench = Bench::new("check-updates-aur");
    bench
        .settings
        .write_user(r#"{ "sources": { "aur": { "browse": true } } }"#);
    let body = archive(&[entry("aurpaint", "x")]);
    let network = FakeNetwork {
        net: Arc::new(
            mirrors(&bench)
                .resolve("aur.archlinux.org", &["93.184.215.30"])
                .reply(
                    CallKind::AurMeta,
                    "https://aur.archlinux.org/packages-meta-ext-v1.json.gz",
                    Reply::ok(&body),
                ),
        ),
        ..FakeNetwork::nm(&bench, 0, 0)
    };
    let json = bench.run(&network);
    assert_eq!(
        json["aur"],
        serde_json::json!({ "outcome": "replaced" }),
        "{json}"
    );
    assert_eq!(network.reads(), 1);
    assert_eq!(network.requests(), ALL_REQUESTS + 1);
    let kept = crate::aur::cache::archive_path(&bench.cache()).unwrap();
    assert_eq!(std::fs::read(kept).unwrap(), body);
    // The next check within the day asks nothing of the AUR.
    let again = bench.run(&network);
    assert_eq!(
        again["aur"],
        serde_json::json!({ "outcome": "recent" }),
        "{again}"
    );
    let aur_hops = network
        .net
        .seen()
        .iter()
        .filter(|hop| hop.url.contains("aur.archlinux.org"))
        .count();
    assert_eq!(aur_hops, 1);
}

/// `updates.mode = off` stops before NetworkManager, `pacman-conf`, the
/// network and a new state folder: an old file there is removed (the badge
/// goes), and without a folder none is made.
#[cfg(feature = "net")]
#[test]
fn a_check_the_settings_keep_off_removes_the_file_and_nothing_else() {
    let (setting, word) = ("off", "setting-off");
    let bench = Bench::new("check-updates-setting");
    let first = FakeNetwork::nm(&bench, 0, 0);
    bench.run(&first);
    let path = bench.file_path();
    assert!(path.exists());
    let runs = bench.exec.runs();
    bench
        .settings
        .write_user(&format!(r#"{{ "updates": {{ "mode": "{setting}" }} }}"#));
    let network = FakeNetwork::nm(&bench, 0, 0);
    let test_bus = TestBus::start("check-updates-setting-bus");
    let server = FakeNotifications::serve(&test_bus, 1);
    let json = bench.run_notifying(&network, &notifier(test_bus.bus()));
    assert_eq!(json, serde_json::json!({ "skipped": word }));
    assert!(server.calls().is_empty(), "{setting}");
    assert_eq!(network.reads(), 0, "{setting}");
    assert_eq!(network.requests(), 0, "{setting}");
    assert_eq!(bench.exec.runs(), runs, "{setting}");
    assert!(!path.exists(), "the old file is gone");

    let fresh = Bench::new("check-updates-setting-fresh");
    fresh
        .settings
        .write_user(&format!(r#"{{ "updates": {{ "mode": "{setting}" }} }}"#));
    let network = FakeNetwork::nm(&fresh, 0, 0);
    assert_eq!(fresh.run(&network), serde_json::json!({ "skipped": word }));
    assert!(!fresh.state_base().exists());
    assert_eq!(fresh.exec.runs(), 0);
}

#[cfg(feature = "net")]
#[test]
fn off_with_the_state_lock_held_by_another_check_keeps_the_file() {
    let bench = Bench::new("check-updates-off-locked");
    bench.run(&FakeNetwork::nm(&bench, 0, 0));
    let path = bench.file_path();
    let bytes = std::fs::read(&path).unwrap();
    bench
        .settings
        .write_user(r#"{ "updates": { "mode": "off" } }"#);
    let other = bench.state().open().unwrap().unwrap();
    let held = other.try_lock().unwrap().unwrap();
    let json = bench.run(&FakeNetwork::nm(&bench, 0, 0));
    assert_eq!(json, serde_json::json!({ "skipped": "setting-off" }));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    drop(held);
    bench.run(&FakeNetwork::nm(&bench, 0, 0));
    assert!(!path.exists(), "the next check, lock free, removes it");
}

#[cfg(feature = "net")]
#[test]
fn off_with_a_state_folder_but_no_file_is_fine() {
    let bench = Bench::new("check-updates-off-nofile");
    let folder = bench.state().open().unwrap().unwrap();
    bench
        .settings
        .write_user(r#"{ "updates": { "mode": "off" } }"#);
    // Removing a file that is not there is fine, and makes nothing.
    UpdatesFile::remove(&folder).expect("no file is not an error");
    let json = bench.run(&FakeNetwork::nm(&bench, 0, 0));
    assert_eq!(json, serde_json::json!({ "skipped": "setting-off" }));
    assert!(!bench.file_path().exists());
    let left = std::fs::read_dir(folder.path()).unwrap().count();
    assert_eq!(left, 0, "nothing is left in the folder, no temp file");
}

#[cfg(feature = "net")]
#[test]
fn off_without_a_state_folder_makes_none() {
    let bench = Bench::new("check-updates-off-nofolder");
    bench
        .settings
        .write_user(r#"{ "updates": { "mode": "off" } }"#);
    let json = bench.run(&FakeNetwork::nm(&bench, 0, 0));
    assert_eq!(json, serde_json::json!({ "skipped": "setting-off" }));
    assert!(!bench.state_base().exists());
}

#[cfg(feature = "net")]
#[test]
fn a_metered_link_skips_the_network_unless_allowed() {
    // NM_METERED_YES and GUESS_YES: no request, the list from the local copy.
    for metered in [1, 3] {
        let bench = Bench::new("check-updates-metered");
        let network = FakeNetwork::nm(&bench, 4, metered);
        let json = bench.run(&network);
        assert_eq!(json["state"], "metered", "{metered}: {json}");
        assert_eq!(json["network"], "not-used");
        assert_eq!(json["count"], 1);
        assert_eq!(network.requests(), 0, "{metered}");
        assert_eq!(network.reads(), 1);
        let file = bench.file();
        assert_eq!(file.state, CheckState::Metered);
        assert_eq!(file.updates.len(), 1);
    }
    // Unknown, NO and GUESS_NO: the network is used.
    for metered in [0, 2, 4] {
        let bench = Bench::new("check-updates-unmetered");
        let network = FakeNetwork::nm(&bench, 4, metered);
        let json = bench.run(&network);
        assert_eq!(json["state"], "ok", "{metered}: {json}");
        assert_eq!(network.requests(), ALL_REQUESTS, "{metered}");
    }
    // Allowed by the settings.
    let bench = Bench::new("check-updates-metered-allowed");
    bench
        .settings
        .write_user(r#"{ "updates": { "onMetered": true } }"#);
    let network = FakeNetwork::nm(&bench, 4, 3);
    let json = bench.run(&network);
    assert_eq!(json["state"], "ok", "{json}");
    assert_eq!(network.requests(), ALL_REQUESTS);
}

#[cfg(feature = "net")]
#[test]
fn offline_or_behind_a_portal_no_socket_and_what_was_seen_stays() {
    for (connectivity, state) in [(1, "offline"), (2, "portal")] {
        let bench = Bench::new("check-updates-offline");
        bench.run(&FakeNetwork::nm(&bench, 4, 0));
        bench.seen_long_ago();
        let network = FakeNetwork::nm(&bench, connectivity, 0);
        let json = bench.run(&network);
        assert_eq!(json["state"], state, "{json}");
        assert_eq!(json["count"], 1);
        assert_eq!(network.requests(), 0, "{state}");
        let file = bench.file();
        assert_eq!(file.state.word(), state);
        assert_eq!(file.updates[0].seen_at, 1000);
        assert_eq!(file.notified_at, Some(1000));
        assert_eq!(file.notification_id, Some(7));
    }
}

#[cfg(feature = "net")]
#[test]
fn pacman_holding_its_lock_writes_nothing() {
    let bench = Bench::new("check-updates-db-lck");
    bench.run(&FakeNetwork::nm(&bench, 0, 0));
    let path = bench.file_path();
    let bytes = std::fs::read(&path).unwrap();
    let stamp = modified_ns(&path);
    std::fs::write(bench.sandbox.root.pacman_lock(), b"").unwrap();
    let json = bench.run(&FakeNetwork::nm(&bench, 0, 0));
    assert_eq!(json["state"], "busy", "{json}");
    assert_eq!(json["state-file"], "unchanged");
    assert_eq!(json["notify"], "not-tried");
    assert_eq!(json["pacman"]["copy"], "busy");
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(modified_ns(&path), stamp);
}

#[cfg(feature = "net")]
#[test]
fn another_check_holding_the_state_lock_is_busy_and_nothing_runs() {
    let bench = Bench::new("check-updates-flock");
    let other = bench.state().open().unwrap().unwrap();
    let held = other.try_lock().unwrap().unwrap();
    let network = FakeNetwork::nm(&bench, 0, 0);
    let json = bench.run(&network);
    assert_eq!(json["state"], "busy", "{json}");
    assert_eq!(json["state-file"], "unchanged");
    assert_eq!(network.reads(), 0);
    assert_eq!(network.requests(), 0);
    assert_eq!(bench.exec.runs(), 0);
    assert!(!bench.file_path().exists());
    drop(held);
    assert_eq!(bench.run(&network)["state"], "ok");
}

#[cfg(feature = "net")]
#[test]
fn a_check_that_cannot_list_keeps_the_last_good_list() {
    let bench = Bench::new("check-updates-failed");
    bench.run(&FakeNetwork::nm(&bench, 0, 0));
    bench.seen_long_ago();
    let before = bench.file();
    bench.exec.set_answer(
        crate::backend::pacman::conf::PACMAN_CONF_DUMP,
        FixtureAnswer::Output {
            status: ExitKind::Code(1),
            stdout: Vec::new(),
            stderr: b"error".to_vec(),
        },
    );
    let json = bench.run(&FakeNetwork::nm(&bench, 0, 0));
    assert_eq!(json["state"], "failed", "{json}");
    assert_eq!(json["cause"], "order");
    assert_eq!(json["count"], 1);
    let after = bench.file();
    assert_eq!(after.state, CheckState::Failed);
    assert_eq!(after.updates, before.updates);
    assert_eq!(after.copy_as_of, before.copy_as_of);
    assert_eq!(after.notification_id, Some(7));
}

#[cfg(feature = "net")]
#[test]
fn the_refusing_state_seam_writes_nothing_and_says_so() {
    let bench = Bench::new("check-updates-refuse");
    let test_bus = TestBus::start("check-updates-refuse-bus");
    let server = FakeNotifications::serve(&test_bus, 1);
    let text = run(
        &bench.system(),
        &StateDir::Refuse,
        &bench.cache(),
        &FakeNetwork::nm(&bench, 0, 0),
        &notifier(test_bus.bus()),
    )
    .unwrap()
    .report;
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["state-file"], "refuse", "{json}");
    assert_eq!(json["state"], "ok");
    assert_eq!(json["count"], 1);
    // Nothing is sent that could not be recorded.
    assert_eq!(json["notify"], "refuse");
    assert!(server.calls().is_empty());
    assert!(!bench.state_base().exists());
}

#[cfg(feature = "net")]
#[test]
fn the_route_follows_networkmanager_and_the_setting() {
    let snapshot = |connectivity, metered| NetSnapshot {
        connectivity: connectivity_from_nm(connectivity),
        metered: metered_from_nm(metered),
        unreachable: false,
    };
    assert_eq!(route(snapshot(1, 1), true), CheckState::Offline);
    assert_eq!(route(snapshot(2, 2), false), CheckState::Portal);
    assert_eq!(route(snapshot(3, 3), false), CheckState::Metered);
    assert_eq!(route(snapshot(3, 3), true), CheckState::Ok);
    assert_eq!(route(snapshot(0, 0), false), CheckState::Ok);
}

#[cfg(not(feature = "net"))]
#[test]
fn without_the_network_the_list_is_made_from_the_system_databases() {
    let bench = Bench::new("check-updates-offline-build");
    let json = bench.run();
    assert_eq!(json["network"], "not-built");
    assert_eq!(json["notify"], "not-built");
    assert_eq!(json["state"], "ok", "{json}");
    assert_eq!(json["count"], 1);
    let copy = &json["pacman"];
    assert_eq!(copy["copy"], "ready", "{json}");
    assert_eq!(copy["refresh"], serde_json::Value::Null);
    assert_eq!(copy["appstream"], serde_json::Value::Null);
    let system_time = std::fs::metadata(bench.sandbox.root.pacman_sync_dir().join("core.db"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert_eq!(copy["asOfUnix"], system_time);
    let file = bench.file();
    assert_eq!(file.updates.len(), 1);
    assert!(file.repos.is_empty());
    assert_eq!(bench.exec.runs(), 1);
}

/// A copy that cannot be prepared (its folder open to others) is `failed`
/// with the copy's own word, and the previous list stays.
#[cfg(feature = "net")]
#[test]
fn a_copy_that_cannot_be_made_fails_with_its_word_and_keeps_the_list() {
    use std::os::unix::fs::PermissionsExt;

    let bench = Bench::new("check-updates-copy-failed");
    bench.run(&FakeNetwork::nm(&bench, 0, 0));
    let before = bench.file();
    let copy = bench.sandbox.scratch.path().join("run/hyprnux-store");
    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o755)).unwrap();
    let json = bench.run(&FakeNetwork::nm(&bench, 0, 0));
    assert_eq!(json["state"], "failed", "{json}");
    assert_eq!(json["cause"], "not-private");
    assert_eq!(json["pacman"]["why"], "not-private");
    assert_eq!(bench.file().updates, before.updates);
}

/// A failure that carries data (a status code) is written as its fixed
/// word, never as its `Debug` form, in the file and in the report.
#[cfg(feature = "net")]
#[test]
fn a_failed_repository_is_told_by_a_fixed_word_never_its_data() {
    let bench = Bench::new("check-updates-failure-word");
    let sync = bench.sandbox.root.pacman_sync_dir();
    let since = |db: &str| {
        let modified = std::fs::metadata(sync.join(db))
            .unwrap()
            .modified()
            .unwrap();
        HttpDate::from_system_time(modified).unwrap().to_header()
    };
    let mut network = FakeNetwork::nm(&bench, 0, 0);
    network.net = Arc::new(
        FixtureNet::new()
            .resolve("private.example.org", &["93.184.215.20"])
            .resolve("mirror.example.org", &["93.184.215.14"])
            .reply_when(
                CallKind::MirrorDb,
                "https://mirror-user:hunter2@private.example.org/core/os/x86_64/core.db",
                None,
                Some(&since("core.db")),
                Reply::status(503),
            )
            .reply_when(
                CallKind::MirrorDb,
                "https://mirror.example.org/core/os/x86_64/core.db",
                None,
                Some(&since("core.db")),
                Reply::status(418),
            )
            .reply_when(
                CallKind::MirrorDb,
                "https://mirror.example.org/extra/os/x86_64/extra.db",
                None,
                Some(&since("extra.db")),
                Reply::status(304),
            ),
    );
    let json = bench.run(&network);
    // A repository left behind while the network served.
    assert_eq!(json["state"], "failed", "{json}");
    assert_eq!(json["cause"], "not-refreshed");
    let repos = json["pacman"]["refresh"]["repos"].as_array().unwrap();
    assert_eq!(repos[0]["outcome"], "failed", "{json}");
    assert_eq!(repos[0]["stage"], "database");
    assert_eq!(repos[0]["cause"], "status");
    let file = bench.file();
    assert_eq!(file.repos[0].cause.as_deref(), Some("status"));
    // The repositories' part only: the dates elsewhere are numbers too.
    let written = serde_json::to_string(&file.repos).unwrap();
    let reported = serde_json::Value::Array(repos.clone()).to_string();
    for data in ["503", "418", "Status"] {
        assert!(!written.contains(data), "{data} in {written}");
        assert!(!reported.contains(data), "{data} in {reported}");
    }
}

/// The copy's date of `db` as an `If-Modified-Since` (the system's, for a
/// copy no round has refreshed yet).
#[cfg(feature = "net")]
fn since(bench: &Bench, db: &str) -> String {
    let modified = std::fs::metadata(bench.sandbox.root.pacman_sync_dir().join(db))
        .unwrap()
        .modified()
        .unwrap();
    HttpDate::from_system_time(modified).unwrap().to_header()
}

/// The mirrors with `core` not modified and `extra` answering 503: the
/// network serves, and one repository is left behind.
#[cfg(feature = "net")]
fn extra_left_behind(bench: &Bench) -> FakeNetwork {
    let mut network = FakeNetwork::nm(bench, 4, 0);
    network.net = Arc::new(
        FixtureNet::new()
            .resolve("private.example.org", &["93.184.215.20"])
            .resolve("mirror.example.org", &["93.184.215.14"])
            .reply_when(
                CallKind::MirrorDb,
                "https://mirror-user:hunter2@private.example.org/core/os/x86_64/core.db",
                None,
                Some(&since(bench, "core.db")),
                Reply::status(304),
            )
            .reply_when(
                CallKind::MirrorDb,
                "https://mirror.example.org/extra/os/x86_64/extra.db",
                None,
                Some(&since(bench, "extra.db")),
                Reply::status(503),
            ),
    );
    network
}

/// A repository the round could not refresh while the network
/// served fails the check (`not-refreshed`): the last whole list stays,
/// with its date, and nothing is told. Fails while such a check reads `ok`.
#[cfg(feature = "net")]
#[test]
fn a_repository_left_behind_while_the_network_serves_is_not_refreshed() {
    let bench = Bench::new("check-updates-left-behind");
    let test_bus = TestBus::start("check-updates-left-behind-bus");
    let notifier = notifier(test_bus.bus());
    // A first list, offline: from the system's databases, not told (no
    // server yet).
    bench.run_notifying(&offline(&bench), &notifier);
    let before = bench.file();
    assert_eq!(listed(&bench), ["zqxtool"]);

    let server = FakeNotifications::serve(&test_bus, 3);
    let network = extra_left_behind(&bench);
    let json = bench.run_notifying(&network, &notifier);
    assert_eq!(json["state"], "failed", "{json}");
    assert_eq!(json["cause"], "not-refreshed");
    assert_eq!(json["count"], 1);
    assert_eq!(json["notify"], "nothing-new");
    assert_eq!(network.requests(), 2);
    assert!(server.calls().is_empty());
    let repos = json["pacman"]["refresh"]["repos"].as_array().unwrap();
    assert_eq!(repos[0]["outcome"], "not-modified", "{json}");
    assert_eq!(repos[1]["outcome"], "failed", "{json}");
    let after = bench.file();
    assert_eq!(after.state, CheckState::Failed);
    assert_eq!(after.cause.as_deref(), Some("not-refreshed"));
    assert_eq!(after.updates, before.updates);
    assert_eq!(after.ready, before.ready);
    assert_eq!(after.copy_as_of, before.copy_as_of);
    assert_eq!(after.notified_at, None);
}

/// A first check that leaves a repository behind lists nothing
/// (`ready` 0 and 0), whatever it read.
#[cfg(feature = "net")]
#[test]
fn a_first_check_that_leaves_a_repository_behind_lists_nothing() {
    let bench = Bench::new("check-updates-left-behind-first");
    let json = bench.run(&extra_left_behind(&bench));
    assert_eq!(json["state"], "failed", "{json}");
    assert_eq!(json["cause"], "not-refreshed");
    assert_eq!(json["count"], 0);
    let file = bench.file();
    assert!(file.updates.is_empty());
    assert_eq!(file.ready, ready::Ready::default());
}

/// A captive portal the seam meets during the round (after
/// NetworkManager said the network was there) stops it before a socket
/// opens: no repository is refreshed, so the check fails `not-refreshed`
/// and the last list stays.
#[cfg(feature = "net")]
#[test]
fn a_portal_met_during_the_round_is_not_refreshed() {
    let bench = Bench::new("check-updates-portal-mid-round");
    bench.run(&offline(&bench));
    let before = bench.file();
    let status = Arc::new(NetStatus::new());
    status.set_connectivity(Connectivity::Portal);
    let mut network = FakeNetwork::nm(&bench, 4, 0);
    network.net = Arc::new(mirrors(&bench).with_status(status));
    let json = bench.run(&network);
    assert_eq!(json["state"], "failed", "{json}");
    assert_eq!(json["cause"], "not-refreshed");
    assert_eq!(json["pacman"]["refresh"]["stopped"], "captive-portal");
    assert_eq!(json["count"], 1);
    assert_eq!(network.requests(), 0);
    let after = bench.file();
    assert_eq!(after.cause.as_deref(), Some("not-refreshed"));
    assert_eq!(after.updates, before.updates);
}

/// The list is dated by its oldest database, never its newest:
/// a repository that was not refreshed shows its age. Here `extra` is
/// refreshed and `core` is not modified, so the date is `core`'s.
#[cfg(feature = "net")]
#[test]
fn the_list_is_dated_by_its_oldest_database() {
    let bench = Bench::new("check-updates-oldest");
    let core = std::fs::metadata(bench.sandbox.root.pacman_sync_dir().join("core.db"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let json = bench.run(&FakeNetwork::nm(&bench, 4, 0));
    assert_eq!(json["state"], "ok", "{json}");
    assert_eq!(json["cause"], serde_json::Value::Null);
    assert_eq!(json["pacman"]["asOfUnix"], core, "{json}");
    assert_eq!(bench.file().copy_as_of, Some(core));
}

/// The bench with a second update, `zqxlib`, both from `core`.
#[cfg(feature = "net")]
fn two_updates(bench: &Bench) {
    bench.sandbox.replace_db(
        "core",
        &[
            TestPkg::sync("zqxtool", "1.1-1", "zqx tool"),
            TestPkg::sync("zqxlib", "2.1-1", "zqx lib"),
        ],
    );
    bench
        .sandbox
        .install(&TestPkg::local("zqxlib", "2.0-1", "zqx lib", Some("0")));
}

/// Offline: the list comes from the system's databases, no request.
#[cfg(feature = "net")]
fn offline(bench: &Bench) -> FakeNetwork {
    FakeNetwork::nm(bench, 1, 0)
}

#[cfg(feature = "net")]
#[test]
fn a_first_list_is_told_once_by_its_count_never_a_name() {
    let bench = Bench::new("notify-first");
    let test_bus = TestBus::start("notify-first-bus");
    let server = FakeNotifications::serve(&test_bus, 12);
    let notifier = notifier(test_bus.bus());
    let before = unix_now();
    let json = bench.run_notifying(&offline(&bench), &notifier);
    assert_eq!(json["notify"], "sent", "{json}");
    let calls = server.calls();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!(call.app_name, "Store");
    assert_eq!(call.app_icon, "system-software-install");
    assert_eq!(call.summary, "An update is ready");
    assert_eq!(call.body, "Open the Store to install it.");
    assert_eq!(call.replaces_id, 0);
    // No `--await-open`: no action.
    assert!(call.actions.is_empty(), "{:?}", call.actions);
    assert_eq!(call.hint_names, ["desktop-entry", "urgency"]);
    assert_eq!(call.desktop_entry.as_deref(), Some("org.hyprnux.Store"));
    assert_eq!(call.urgency, Some(1));
    assert_eq!(call.expire_timeout, -1);
    for text in [&call.summary, &call.body, &call.app_name] {
        assert!(!text.contains("zqx"), "{text}");
    }
    // Recorded in the same write as the list: the id, the server, the time.
    let file = bench.file();
    assert_eq!(file.notification_id, Some(12));
    assert!(file.notified_at.is_some_and(|at| at >= before));
    let identity = file.notification_server.clone().unwrap();
    assert!(
        identity.ends_with(&format!("/{}", server.unique_name())),
        "{identity}"
    );
    assert_eq!(identity.split('/').next().unwrap().len(), 32, "{identity}");

    // The same list again: nothing new to tell.
    let json = bench.run_notifying(&offline(&bench), &notifier);
    assert_eq!(json["notify"], "nothing-new", "{json}");
    assert_eq!(server.calls().len(), 1);
    assert_eq!(bench.file().notification_id, Some(12));
}

#[cfg(feature = "net")]
#[test]
fn a_new_version_replaces_the_notification_of_the_same_server_only() {
    let bench = Bench::new("notify-replace");
    let test_bus = TestBus::start("notify-replace-bus");
    let server = FakeNotifications::serve(&test_bus, 5);
    let notifier = notifier(test_bus.bus());
    bench.run_notifying(&offline(&bench), &notifier);
    bench.told_long_ago();

    // A newer version of the same package: told again, in place.
    bench
        .sandbox
        .replace_db("core", &[TestPkg::sync("zqxtool", "1.2-1", "zqx tool")]);
    let json = bench.run_notifying(&offline(&bench), &notifier);
    assert_eq!(json["notify"], "sent", "{json}");
    let calls = server.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].replaces_id, 5);
    assert_eq!(calls[1].id, 5);

    // The shell restarted: another server, whose ids are its own.
    bench.told_long_ago();
    drop(server);
    let restarted = FakeNotifications::serve(&test_bus, 1);
    bench
        .sandbox
        .replace_db("core", &[TestPkg::sync("zqxtool", "1.3-1", "zqx tool")]);
    let json = bench.run_notifying(&offline(&bench), &notifier);
    assert_eq!(json["notify"], "sent", "{json}");
    let calls = restarted.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].replaces_id, 0);
    let file = bench.file();
    assert_eq!(file.notification_id, Some(1));
    assert!(file
        .notification_server
        .unwrap()
        .ends_with(&restarted.unique_name()));
}

#[cfg(feature = "net")]
#[test]
fn the_count_takes_its_plural_and_the_body_is_escaped() {
    let bench = Bench::new("notify-plural");
    two_updates(&bench);
    let test_bus = TestBus::start("notify-plural-bus");
    let server = FakeNotifications::serve(&test_bus, 1);
    let json = bench.run_notifying(&offline(&bench), &notifier(test_bus.bus()));
    assert_eq!(json["count"], 2, "{json}");
    let calls = server.calls();
    assert_eq!(calls[0].summary, "2 updates are ready");
    assert_eq!(calls[0].body, "Open the Store to install them.");

    let fr = notify::Content::new(&crate::i18n::I18n::builtin_for("fr"), 2);
    assert_eq!(fr.app_name, "Boutique");
    assert_eq!(fr.summary, "2 mises à jour sont prêtes");
    assert_eq!(fr.body, "Ouvrez la Boutique pour les installer.");
    let one = notify::Content::new(&crate::i18n::I18n::builtin_for("fr"), 1);
    assert_eq!(one.summary, "Une mise à jour est prête");
    assert_eq!(
        notify::escape_markup("<b>a & b</b>"),
        "&lt;b&gt;a &amp; b&lt;/b&gt;"
    );
}

#[cfg(feature = "net")]
#[test]
fn notifications_off_send_nothing_and_record_nothing() {
    let bench = Bench::new("notify-off");
    bench
        .settings
        .write_user(r#"{ "updates": { "notify": false } }"#);
    let test_bus = TestBus::start("notify-off-bus");
    let server = FakeNotifications::serve(&test_bus, 1);
    let json = bench.run_notifying(&offline(&bench), &notifier(test_bus.bus()));
    assert_eq!(json["notify"], "off", "{json}");
    assert_eq!(json["count"], 1);
    assert!(server.calls().is_empty());
    let file = bench.file();
    assert_eq!(file.notified_at, None);
    assert_eq!(file.notification_id, None);
}

#[cfg(feature = "net")]
#[test]
fn without_a_server_nothing_is_recorded_and_the_next_run_tries_again() {
    let bench = Bench::new("notify-no-server");
    let test_bus = TestBus::start("notify-no-server-bus");
    let notifier = notifier(test_bus.bus());
    let json = bench.run_notifying(&offline(&bench), &notifier);
    assert_eq!(json["notify"], "no-server", "{json}");
    assert_eq!(json["state-file"], "written");
    let file = bench.file();
    assert_eq!(file.updates.len(), 1);
    assert_eq!(file.notified_at, None);
    assert_eq!(file.notification_id, None);
    assert_eq!(file.notification_server, None);
    // No bus at all: the same.
    let gone = notifier_on("unix:abstract=hyprnux-store-test-bus-none");
    let json = bench.run_notifying(&offline(&bench), &gone);
    assert_eq!(json["notify"], "no-server", "{json}");

    let server = FakeNotifications::serve(&test_bus, 3);
    let json = bench.run_notifying(&offline(&bench), &notifier);
    assert_eq!(json["notify"], "sent", "{json}");
    assert_eq!(server.calls().len(), 1);
    assert_eq!(bench.file().notification_id, Some(3));
}

#[cfg(feature = "net")]
fn notifier_on(address: &str) -> Notifier {
    notifier(Bus::Address(address.to_string()))
}

/// The count is the entries the file keeps: one out of the rules is not
/// counted.
#[cfg(feature = "net")]
#[test]
fn the_count_is_of_the_entries_kept() {
    use crate::backend::types::{AvailableUpdate, Origin, PackageKind};
    use file::Found;

    let update = |name: &str, to: &str| AvailableUpdate {
        name: name.parse().unwrap(),
        source: SourceId::Pacman,
        from: "1-1".into(),
        to: to.into(),
        kind: PackageKind::Unknown,
        origin: Origin::Repo("core".parse().unwrap()),
    };
    let found = Found {
        state: CheckState::Ok,
        cause: None,
        copy_as_of: None,
        repos: Vec::new(),
        updates: Some(vec![update("kept", "2-1"), update("forged", "2\u{202E}1")]),
    };
    let mut next = UpdatesFile::next(None, found, 100, &ready::NoLaunchers);
    let test_bus = TestBus::start("notify-count-bus");
    let server = FakeNotifications::serve(&test_bus, 1);
    let (word, watch) =
        notify_if_due(&mut next, true, true, &notifier(test_bus.bus()), 100).unwrap();
    assert!(watch.is_none());
    assert_eq!(word, "sent");
    assert_eq!(server.calls()[0].summary, "An update is ready");
    assert_eq!(next.skipped, 1);
    assert_eq!(next.notified_at, Some(100));
}

/// A notification recorded ahead of the clock (a clock that was ahead, then
/// set right) does not silence the list until the clock catches up.
#[cfg(feature = "net")]
#[test]
fn a_notification_from_a_clock_ahead_counts_as_never_told() {
    let bench = Bench::new("notify-clock-ahead");
    let test_bus = TestBus::start("notify-clock-ahead-bus");
    let server = FakeNotifications::serve(&test_bus, 1);
    let notifier = notifier(test_bus.bus());
    bench.run_notifying(&offline(&bench), &notifier);
    assert_eq!(server.calls().len(), 1);
    let folder = bench.state().open().unwrap().unwrap();
    let mut file = UpdatesFile::read(&folder).unwrap();
    file.updates[0].seen_at = 1000;
    file.notified_at = Some(unix_now() + 365 * 24 * 3600);
    file.write(&folder).unwrap();

    let json = bench.run_notifying(&offline(&bench), &notifier);
    assert_eq!(json["notify"], "sent", "{json}");
    assert_eq!(server.calls().len(), 2);
    assert!(bench.file().notified_at.is_some_and(|at| at <= unix_now()));
}

#[cfg(feature = "net")]
#[test]
fn the_wait_comes_back_only_with_await_open_and_after_the_lock_is_let_go() {
    for await_open in [false, true] {
        let bench = Bench::new("check-updates-await");
        let test_bus = TestBus::start("check-updates-await-bus");
        let server = FakeNotifications::serve(&test_bus, 9);
        let notifier = Notifier {
            await_open,
            ..notifier(test_bus.bus())
        };
        let checked = run(
            &bench.system(),
            &bench.state(),
            &bench.cache(),
            &offline(&bench),
            &notifier,
        )
        .unwrap();
        let json: serde_json::Value = serde_json::from_str(&checked.report).unwrap();
        assert_eq!(json["notify"], "sent", "{json}");
        assert_eq!(checked.watch.is_some(), await_open);
        let actions = &server.calls()[0].actions;
        if await_open {
            assert_eq!(actions, &["default", "Open", "open", "Open"]);
        } else {
            assert!(actions.is_empty(), "{actions:?}");
        }
        // The wait is handed back with the lock already let go: another
        // check could take it while the wait runs.
        let folder = bench.state().open().unwrap().unwrap();
        assert!(folder.try_lock().unwrap().is_some());
        assert_eq!(bench.file().notification_id, Some(9));
    }
}

/// `entry` of the archive at `version`.
#[cfg(feature = "net")]
fn published(name: &str, version: &str) -> String {
    crate::aur::fixture::entry(name, "x").replace(
        r#""Version":"1.2.3-1""#,
        &format!(r#""Version":"{version}""#),
    )
}

/// A bench with both AUR settings at `browse` and `enabled`, an archive
/// kept with `zqxpaint` 1.1-1, `zqxsame` 2.0-1, `zqxedit-git` and
/// `zqxtool` (which `core` offers), and those three community apps
/// installed: `zqxpaint` at 1.0-1, `zqxsame` at 2.0-1.
#[cfg(feature = "net")]
fn community_bench(label: &str, browse: bool, enabled: bool) -> Bench {
    let bench = Bench::new(label);
    bench.settings.write_user(&format!(
        r#"{{ "sources": {{ "aur": {{ "browse": {browse}, "enabled": {enabled} }} }} }}"#
    ));
    crate::aur::fixture::keep(
        &bench.cache(),
        &crate::aur::fixture::archive(&[
            published("zqxpaint", "1.1-1"),
            published("zqxsame", "2.0-1"),
            published("zqxedit-git", "r9-1"),
            published("zqxtool", "9.0-1"),
        ]),
    );
    for (name, version) in [
        ("zqxpaint", "1.0-1"),
        ("zqxsame", "2.0-1"),
        ("zqxedit-git", "r1-1"),
    ] {
        bench
            .sandbox
            .install(&TestPkg::local(name, version, "zqx", Some("0")));
    }
    bench
}

/// With the AUR on, the check compares the installed community
/// apps with the archive it keeps, read locally: offline, nothing is
/// asked of anyone, and the list holds the newer one as an app, never the
/// development version nor a name a repository offers.
#[cfg(feature = "net")]
#[test]
fn the_check_lists_community_updates_from_the_kept_archive_with_no_network() {
    let bench = community_bench("check-community", true, true);
    let network = offline(&bench);
    let json = bench.run(&network);
    assert_eq!(
        json["community"],
        serde_json::json!({ "outcome": "listed", "count": 1, "unverifiable": 1 }),
        "{json}"
    );
    assert_eq!(json["count"], 2, "{json}");
    assert_eq!(network.requests(), 0);
    let file = bench.file();
    let entries: Vec<_> = file
        .updates
        .iter()
        .map(|entry| {
            (
                entry.source.as_str(),
                entry.name.as_str(),
                entry.from.as_str(),
                entry.to.as_str(),
                entry.repo.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        entries,
        [
            ("pacman", "zqxtool", "1.0-1", "1.1-1", Some("core")),
            ("aur", "zqxpaint", "1.0-1", "1.1-1", None),
        ]
    );
    // A community app counts as an app, launcher or not.
    assert_eq!(file.ready, ready::Ready { apps: 1, system: 1 });
}

/// The AUR turned on (`enabled`) shows it with `browse` off, so the check
/// lists the community updates; an administrator's locked-off `browse`
/// keeps the stage off, whatever `enabled` says.
#[cfg(feature = "net")]
#[test]
fn turning_the_aur_on_lists_community_updates_unless_browse_is_locked_off() {
    let bench = community_bench("check-community-enabled", false, true);
    let json = bench.run(&offline(&bench));
    assert_eq!(
        json["community"],
        serde_json::json!({ "outcome": "listed", "count": 1, "unverifiable": 1 }),
        "{json}"
    );

    let bench = community_bench("check-community-locked", false, true);
    bench.settings.write_lock(
        crate::config::fixture::Lock::Etc,
        r#"{ "sources": { "aur": { "browse": false } } }"#,
    );
    let json = bench.run(&offline(&bench));
    assert_eq!(
        json["community"],
        serde_json::json!({ "outcome": "off", "count": 0, "unverifiable": 0 }),
        "{json}"
    );
}

/// The stage says what it did in fixed words: off with the AUR not shown
/// or `enabled` off (nothing listed), no archive kept, and the installed packages that
/// cannot be told apart.
#[cfg(feature = "net")]
#[test]
fn the_report_says_the_community_outcome_in_fixed_words() {
    for (browse, enabled) in [(true, false), (false, false)] {
        let bench = community_bench("check-community-off", browse, enabled);
        let json = bench.run(&offline(&bench));
        assert_eq!(
            json["community"],
            serde_json::json!({ "outcome": "off", "count": 0, "unverifiable": 0 }),
            "{browse} {enabled}: {json}"
        );
        assert_eq!(json["count"], 1, "{json}");
        assert!(bench
            .file()
            .updates
            .iter()
            .all(|entry| entry.source == "pacman"));
    }

    let bench = community_bench("check-community-gone", true, true);
    let kept = crate::aur::cache::archive_path(&bench.cache()).unwrap();
    std::fs::remove_file(kept).unwrap();
    let json = bench.run(&offline(&bench));
    assert_eq!(json["community"]["outcome"], "no-archive", "{json}");
    assert_eq!(json["count"], 1, "{json}");

    // The index cannot tell what no repository offers: no line rather than
    // a guess.
    let bench = community_bench("check-community-unknown", true, true);
    let (report, updates) = community_stage(&bench.cache(), true, None);
    assert_eq!(
        (report.outcome, report.count, updates),
        ("unknown", 0, None)
    );
}

/// The bench with a second update, `zqxapp`, from `extra`: a list that
/// needs both repositories read.
#[cfg(feature = "net")]
fn an_update_in_extra(bench: &Bench) {
    bench
        .sandbox
        .install(&TestPkg::local("zqxapp", "0.9-1", "zqx app", Some("0")));
}

/// `extra`'s database damaged: the walk cannot read it, so the list made
/// from `core` alone is not all that waits.
#[cfg(feature = "net")]
fn extra_unreadable(bench: &Bench) {
    std::fs::write(
        bench.sandbox.root.pacman_sync_dir().join("extra.db"),
        b"not gzip",
    )
    .unwrap();
}

/// The names the file lists.
#[cfg(feature = "net")]
fn listed(bench: &Bench) -> Vec<String> {
    bench
        .file()
        .updates
        .iter()
        .map(|entry| entry.name.clone())
        .collect()
}

/// A repository left unread fails the check as the window refuses its list
/// (`updates_complete`): the last whole list and its counts stay, never the
/// part read, and nothing is told, even of a list never told yet.
#[cfg(feature = "net")]
#[test]
fn an_unread_repository_fails_and_keeps_the_last_whole_list_untold() {
    let bench = Bench::new("check-updates-unread");
    an_update_in_extra(&bench);
    let test_bus = TestBus::start("check-updates-unread-bus");
    let notifier = notifier(test_bus.bus());
    // No server yet: the whole list is written, and not told.
    let json = bench.run_notifying(&offline(&bench), &notifier);
    assert_eq!(json["state"], "offline", "{json}");
    assert_eq!(json["notify"], "no-server");
    let before = bench.file();
    assert_eq!(listed(&bench), ["zqxapp", "zqxtool"]);

    extra_unreadable(&bench);
    let server = FakeNotifications::serve(&test_bus, 4);
    let json = bench.run_notifying(&offline(&bench), &notifier);
    assert_eq!(json["state"], "failed", "{json}");
    assert_eq!(json["cause"], "incomplete");
    assert_eq!(json["count"], 2);
    assert_eq!(json["notify"], "nothing-new");
    assert!(server.calls().is_empty());
    let after = bench.file();
    assert_eq!(after.state, CheckState::Failed);
    assert_eq!(after.cause.as_deref(), Some("incomplete"));
    assert_eq!(after.updates, before.updates);
    assert_eq!(after.ready, before.ready);
    assert_eq!(after.copy_as_of, before.copy_as_of);
    assert_eq!(after.notified_at, None);
}

/// A first check that never read every repository writes no list: an empty
/// badge (`ready` 0 and 0), never the part it read.
#[cfg(feature = "net")]
#[test]
fn a_first_check_never_whole_lists_nothing() {
    let bench = Bench::new("check-updates-unread-first");
    an_update_in_extra(&bench);
    extra_unreadable(&bench);
    let test_bus = TestBus::start("check-updates-unread-first-bus");
    let server = FakeNotifications::serve(&test_bus, 1);
    let json = bench.run_notifying(&offline(&bench), &notifier(test_bus.bus()));
    assert_eq!(json["state"], "failed", "{json}");
    assert_eq!(json["cause"], "incomplete");
    assert_eq!(json["count"], 0);
    assert!(server.calls().is_empty());
    let file = bench.file();
    assert!(file.updates.is_empty());
    assert_eq!(file.ready, ready::Ready::default());
}

/// The list kept by a failed check is what still waits: a package updated
/// since (here outside the store) is no longer listed or counted.
#[cfg(feature = "net")]
#[test]
fn a_kept_list_leaves_out_what_was_updated_since() {
    let bench = Bench::new("check-updates-unread-updated");
    an_update_in_extra(&bench);
    bench.run(&offline(&bench));
    assert_eq!(listed(&bench), ["zqxapp", "zqxtool"]);
    assert_eq!(bench.file().ready.system, 2);

    // `zqxtool` updated to the version the list offered.
    let local = bench.sandbox.root.pacman_local_dir();
    std::fs::remove_dir_all(local.join("zqxtool-1.0-1")).unwrap();
    bench
        .sandbox
        .install(&TestPkg::local("zqxtool", "1.1-1", "zqx tool", Some("0")));
    extra_unreadable(&bench);
    let json = bench.run(&offline(&bench));
    assert_eq!(json["state"], "failed", "{json}");
    assert_eq!(json["count"], 1);
    assert_eq!(listed(&bench), ["zqxapp"]);
    let file = bench.file();
    assert_eq!(file.ready, ready::Ready { apps: 0, system: 1 });
}

/// A Flatpak app's update is an app and never reaches pacman's local
/// database: its id may equal a pacman package's name, and the launcher
/// lookup (which reads that database) is asked about pacman's updates only.
/// Each update is in exactly one kind, in the list's order.
#[test]
fn split_sorts_a_flatpak_update_as_an_app_and_never_asks_the_pacman_lookup() {
    use std::cell::RefCell;

    use crate::backend::types::{AvailableUpdate, Origin, PackageKind};
    use crate::ident::PackageName;
    use ready::DesktopEntryLookup;

    /// Says every launcher is there, and keeps what it was asked.
    struct Asked(RefCell<Vec<String>>);
    impl DesktopEntryLookup for Asked {
        fn provides_launcher(&self, name: &PackageName, _: &str) -> bool {
            self.0.borrow_mut().push(name.to_string());
            true
        }
    }

    let update = |name: &str, source: SourceId, kind: PackageKind| AvailableUpdate {
        name: name.parse().unwrap(),
        source,
        from: "1.0".into(),
        to: "1.1".into(),
        kind,
        origin: Origin::None,
    };
    let updates = [
        update("zqxlib", SourceId::Pacman, PackageKind::System),
        // Hand-written ids, as `flatpak remote-ls --updates` lists apps.
        update("org.zqx.Paint", SourceId::Flatpak, PackageKind::App),
        // Whatever the kind says: a Flatpak update of an id that no pacman
        // package has is an app all the same.
        update("org.zqx.Draw", SourceId::Flatpak, PackageKind::Unknown),
        update("zqxcommunity", SourceId::Aur, PackageKind::Unknown),
        update("zqxsnap", SourceId::Snap, PackageKind::Unknown),
    ];

    // A lookup that finds no launcher: the pacman update is system, the
    // Flatpak and community ones are apps, any other is system.
    let none = ready::split(&updates, &ready::NoLaunchers);
    let names = |list: &[&AvailableUpdate]| -> Vec<String> {
        list.iter().map(|update| update.name.to_string()).collect()
    };
    assert_eq!(
        names(&none.apps),
        ["org.zqx.Paint", "org.zqx.Draw", "zqxcommunity"]
    );
    assert_eq!(names(&none.system), ["zqxlib", "zqxsnap"]);
    assert_eq!(none.ready(), ready::Ready { apps: 3, system: 2 });
    assert_eq!(
        ready::ready_counts(&updates, &ready::NoLaunchers),
        none.ready()
    );

    // A lookup that finds a launcher for whatever it is asked: only the
    // pacman update is asked, so only it moves to the apps.
    let asked = Asked(RefCell::new(Vec::new()));
    let all = ready::split(&updates, &asked);
    assert_eq!(*asked.0.borrow(), ["zqxlib"]);
    assert_eq!(
        names(&all.apps),
        ["zqxlib", "org.zqx.Paint", "org.zqx.Draw", "zqxcommunity"]
    );
    assert_eq!(names(&all.system), ["zqxsnap"]);
    assert_eq!(all.apps.len() + all.system.len(), updates.len());
}

/// The recount from the two kinds already sorted (`SortedApps`) agrees
/// with the split for a Flatpak update, as it does for the others.
#[test]
fn the_recount_of_sorted_apps_agrees_for_a_flatpak_update() {
    use crate::backend::types::{AvailableUpdate, Origin, PackageKind};

    let flatpak = AvailableUpdate {
        name: "org.zqx.Paint".parse().unwrap(),
        source: SourceId::Flatpak,
        from: "1.0".into(),
        to: "1.1".into(),
        kind: PackageKind::App,
        origin: Origin::None,
    };
    let first = ready::split(std::slice::from_ref(&flatpak), &ready::NoLaunchers);
    let apps: Vec<AvailableUpdate> = first.apps.iter().map(|update| (*update).clone()).collect();
    assert_eq!(apps, std::slice::from_ref(&flatpak));
    let again = ready::split(std::slice::from_ref(&flatpak), &ready::SortedApps(&apps));
    assert_eq!(again.ready(), first.ready());
    assert_eq!(again.ready(), ready::Ready { apps: 1, system: 0 });
}

/// The system's lists before its first sync: only the mirrors'
/// can make a list. `core` comes from its private server, `extra` from the
/// public one, each with no `If-Modified-Since` and no signature (a 404, at
/// the optional level); `extra`'s signature is `extra_sig` when given.
#[cfg(feature = "net")]
fn never_synced(bench: &Bench, extra_sig: Option<&[u8]>) -> FakeNetwork {
    // Online and unmetered; its mirrors replaced below.
    let mut network = FakeNetwork::nm(bench, 4, 0);
    let sync = bench.sandbox.root.pacman_sync_dir();
    let core = std::fs::read(sync.join("core.db")).unwrap();
    let extra = std::fs::read(sync.join("extra.db")).unwrap();
    std::fs::remove_dir_all(&sync).unwrap();
    let an_hour_ago = HttpDate::from_system_time(SystemTime::now() - Duration::from_secs(3600))
        .unwrap()
        .to_header();
    let private = "https://mirror-user:hunter2@private.example.org/core/os/x86_64";
    let extra_sig = match extra_sig {
        Some(sig) => Reply::ok(sig),
        None => Reply::status(404),
    };
    network.net = Arc::new(
        FixtureNet::new()
            .resolve("private.example.org", &["93.184.215.20"])
            .resolve("mirror.example.org", &["93.184.215.14"])
            .reply(
                CallKind::MirrorDb,
                &format!("{private}/core.db"),
                Reply::ok(&core).header("last-modified", &an_hour_ago),
            )
            .reply(
                CallKind::MirrorSig,
                &format!("{private}/core.db.sig"),
                Reply::status(404),
            )
            .reply(
                CallKind::MirrorDb,
                "https://mirror.example.org/extra/os/x86_64/extra.db",
                Reply::ok(&extra).header("last-modified", &an_hour_ago),
            )
            .reply(
                CallKind::MirrorSig,
                "https://mirror.example.org/extra/os/x86_64/extra.db.sig",
                extra_sig,
            ),
    );
    network
}

/// Every file under pacman's folder of the sandbox, with its bytes.
#[cfg(feature = "net")]
fn pacman_files(bench: &Bench) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(dir: &std::path::Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push((path.clone(), std::fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(&bench.sandbox.root.pacman_db_dir(), &mut out);
    out.sort();
    out
}

/// A system that never synced: the check fetches every
/// list into the copy and writes a whole list (`ok`), pacman's folder as it
/// was. Fails while a repository the system lacks stays unread
/// (`incomplete`).
#[cfg(feature = "net")]
#[test]
fn a_system_that_never_synced_gets_a_whole_list_from_the_mirrors() {
    let bench = Bench::new("check-updates-never-synced");
    let network = never_synced(&bench, None);
    let before = pacman_files(&bench);
    let json = bench.run(&network);
    assert_eq!(json["state"], "ok", "{json}");
    assert_eq!(json["count"], 1);
    let repos = json["pacman"]["refresh"]["repos"].as_array().unwrap();
    for (at, repo) in ["core", "extra"].iter().enumerate() {
        assert_eq!(repos[at]["repo"], *repo);
        assert_eq!(repos[at]["outcome"], "fetched", "{json}");
        assert_eq!(repos[at]["signed"], false, "{json}");
    }
    assert_eq!(network.requests(), 4);
    let file = bench.file();
    assert_eq!(file.state, CheckState::Ok);
    let listed: Vec<(&str, &str, &str)> = file
        .updates
        .iter()
        .map(|entry| (entry.name.as_str(), entry.from.as_str(), entry.to.as_str()))
        .collect();
    assert_eq!(listed, [("zqxtool", "1.0-1", "1.1-1")]);
    assert_eq!(file.repos[0].outcome, "fetched");
    assert_eq!(pacman_files(&bench), before);
    assert!(!bench.sandbox.root.pacman_sync_dir().exists());
}

/// A list the system lacks whose signature cannot be checked
/// (the runner refuses gpgv: `unavailable`) is not written: the check stays
/// `incomplete`, `extra` failed at `verify`.
#[cfg(feature = "net")]
#[test]
fn a_never_synced_list_with_a_refused_signature_stays_incomplete() {
    let bench = Bench::new("check-updates-never-synced-refused");
    let network = never_synced(&bench, Some(b"extra signature"));
    let json = bench.run(&network);
    assert_eq!(json["state"], "failed", "{json}");
    assert_eq!(json["cause"], "incomplete");
    assert_eq!(json["count"], 0);
    let repos = json["pacman"]["refresh"]["repos"].as_array().unwrap();
    assert_eq!(repos[0]["outcome"], "fetched", "{json}");
    assert_eq!(repos[1]["outcome"], "failed", "{json}");
    assert_eq!(repos[1]["stage"], "verify");
    assert_eq!(repos[1]["cause"], "unavailable");
    let copy = bench
        .sandbox
        .runtime()
        .path()
        .join("hyprnux-store/pacman/sync");
    assert!(copy.join("core.db").is_file());
    assert!(!copy.join("extra.db").exists());
    assert!(bench.file().updates.is_empty());
}

/// Offline, behind a portal or on a metered link, a system
/// that never synced asks no mirror: no socket, no list fetched.
#[cfg(feature = "net")]
#[test]
fn a_never_synced_system_asks_no_mirror_offline_behind_a_portal_or_metered() {
    for (connectivity, metered) in [(1, 0), (2, 0), (4, 1)] {
        let bench = Bench::new("check-updates-never-synced-offline");
        let mut network = never_synced(&bench, None);
        network.snapshot = NetSnapshot {
            connectivity: connectivity_from_nm(connectivity),
            metered: metered_from_nm(metered),
            unreachable: false,
        };
        let json = bench.run(&network);
        assert_eq!(network.requests(), 0, "{json}");
        assert_eq!(json["state"], "failed", "{json}");
        assert_eq!(json["cause"], "incomplete");
        let copy = bench
            .sandbox
            .runtime()
            .path()
            .join("hyprnux-store/pacman/sync");
        assert_eq!(std::fs::read_dir(copy).unwrap().count(), 0, "{json}");
    }
}
