use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::*;
use crate::backend::pacman::dbcopy::RuntimeDbCopy;
use crate::backend::SystemRoot;
use crate::net::fixture::{FixtureFailure, FixtureNet, Reply};
use crate::net::request::CallKind;
use crate::net::status::{Connectivity, NetStatus};
use crate::process::{ExitKind, FixtureAnswer, FixtureExec, GPGV_VERIFY};
use crate::test_support::keyring::sha256_hex;
use crate::test_support::{runtime_fixture, system_fixture, Scratch, T_CORE, T_EXTRA};

/// `core.db` (unsigned, `T_CORE`) and `extra.db` with its `.sig`
/// (`T_EXTRA`), as `system_fixture` writes them, both on one mirror, at the
/// editions' level: a database's signature optional.
const DUMP: &str = "[options]\nArchitecture = x86_64\nSigLevel = Required DatabaseOptional\n\
    [core]\nServer = https://mirror.example.org/core/os/x86_64\n\
    [extra]\nServer = https://mirror.example.org/extra/os/x86_64\n";

/// [`DUMP`] with `extra`'s database signature required.
const EXTRA_REQUIRED: &str =
    "[options]\nArchitecture = x86_64\nSigLevel = Required DatabaseOptional\n\
    [core]\nServer = https://mirror.example.org/core/os/x86_64\n\
    [extra]\nSigLevel = DatabaseRequired\n\
    Server = https://mirror.example.org/extra/os/x86_64\n";

/// `core` alone, its database signature optional.
const ONLY_CORE: &str = "[options]\nSigLevel = Required DatabaseOptional\n\
    [core]\nServer = https://mirror.example.org/core/os/x86_64\n";

/// `extra` alone, its database signature optional.
const ONLY_EXTRA: &str = "[options]\nSigLevel = Required DatabaseOptional\n\
    [extra]\nServer = https://mirror.example.org/extra/os/x86_64\n";

const CORE_DB: &str = "https://mirror.example.org/core/os/x86_64/core.db";
const CORE_SIG: &str = "https://mirror.example.org/core/os/x86_64/core.db.sig";
const EXTRA_DB: &str = "https://mirror.example.org/extra/os/x86_64/extra.db";
const EXTRA_SIG: &str = "https://mirror.example.org/extra/os/x86_64/extra.db.sig";
const MIRROR_ADDRESS: &str = "93.184.215.14";

const DAY: u64 = 86_400;

/// `fake-gpgv`'s keys (`tests/fixtures/fake-gpgv`), which [`good_status`]
/// names too: a signing subkey under a primary key.
const PRIMARY: &str = "0123456789ABCDEF0123456789ABCDEF01234567";
const SUBKEY: &str = "89ABCDEF0123456789ABCDEF0123456789ABCDEF";
/// A key no list of the bench names.
const STRANGER: &str = "FEDCBA9876543210FEDCBA9876543210FEDCBA98";

/// A sandboxed system and its copy, pacman's key lists under the sandbox
/// (`test-trusted` naming [`PRIMARY`], `test-revoked` empty), and a runner
/// whose gpgv says one good signature by [`SUBKEY`] and counts its runs.
/// No real gpgv, keyring or key list is read.
struct Bench {
    _scratch: Scratch,
    root: SystemRoot,
    copy: RuntimeDbCopy,
    gpgv: Arc<FixtureExec>,
    exec: Exec,
}

fn bench(label: &str) -> Bench {
    let scratch = Scratch::new(label);
    let root = system_fixture(&scratch);
    let runtime = runtime_fixture(&scratch);
    let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
    let keyrings = root.base().join("usr/share/pacman/keyrings");
    fs::create_dir_all(&keyrings).unwrap();
    fs::write(keyrings.join("test-trusted"), format!("{PRIMARY}:4:\n")).unwrap();
    fs::write(keyrings.join("test-revoked"), b"").unwrap();
    let gpgv = FixtureExec::new()
        .answering(GPGV_VERIFY, gpgv_answer(0, &good_status()))
        .into_shared();
    let exec = Exec::Fixture(Arc::clone(&gpgv));
    Bench {
        _scratch: scratch,
        root,
        copy,
        gpgv,
        exec,
    }
}

impl Bench {
    /// The key list `name` of the sandbox holds `text`.
    fn key_list(&self, name: &str, text: &str) {
        fs::write(self.key_list_path(name), text).unwrap();
    }

    fn key_list_path(&self, name: &str) -> PathBuf {
        self.root
            .base()
            .join("usr/share/pacman/keyrings")
            .join(name)
    }

    /// From now on the bench's gpgv answers `stdout` with `status`.
    fn gpgv_says(&self, status: i32, stdout: &str) {
        self.gpgv
            .set_answer(GPGV_VERIFY, gpgv_answer(status, stdout));
    }

    fn gpgv_runs(&self) -> usize {
        self.gpgv.runs()
    }

    /// `tests/fixtures/fake-gpgv` as the sandbox's gpgv, through the
    /// stand-in runner: a signature is good when it holds the sha256 of the
    /// database ([`fake_signature`]).
    fn fake_gpgv(&self) -> Exec {
        fs::create_dir_all(self.root.base().join("usr/bin")).unwrap();
        crate::test_support::place_fixture(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-gpgv"),
            self.root.base().join("usr/bin/gpgv"),
        );
        Exec::stand_in(self.root.base())
    }
}

fn gpgv_answer(status: i32, stdout: &str) -> FixtureAnswer {
    FixtureAnswer::Output {
        status: ExitKind::Code(status),
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
    }
}

/// gpgv's status lines for one good signature by [`SUBKEY`], whose primary
/// key is [`PRIMARY`].
fn good_status() -> String {
    format!(
        "[GNUPG:] NEWSIG\n\
         [GNUPG:] KEY_CONSIDERED {PRIMARY} 0\n\
         [GNUPG:] SIG_ID fakeSigId0000000000000000 2026-09-10 1757462400\n\
         [GNUPG:] GOODSIG {} Test Packager <packager@example.org>\n\
         [GNUPG:] VALIDSIG {SUBKEY} 2026-09-10 1757462400 0 4 0 22 10 00 {PRIMARY}\n",
        &SUBKEY[24..]
    )
}

/// What `fake-gpgv` takes for a good signature of `bytes`.
fn fake_signature(bytes: &[u8]) -> String {
    format!("fake signature {}\n", sha256_hex(bytes))
}

fn order(dump: &str) -> RepoOrder {
    RepoOrder::parse(dump.as_bytes()).unwrap()
}

fn date(secs: u64) -> String {
    HttpDate::from_system_time(UNIX_EPOCH + Duration::from_secs(secs))
        .unwrap()
        .to_header()
}

fn mirror() -> FixtureNet {
    FixtureNet::new().resolve("mirror.example.org", &[MIRROR_ADDRESS])
}

fn run(bench: &Bench, dump: &str, net: &Arc<FixtureNet>) -> RefreshReport {
    run_with(bench, dump, net, &bench.exec)
}

/// [`run`] with gpgv run by `exec`.
fn run_with(bench: &Bench, dump: &str, net: &Arc<FixtureNet>, exec: &Exec) -> RefreshReport {
    let trust = bench.root.trust();
    assert!(trust.is_some(), "the sandbox is a trusted root");
    refresh(
        &bench.copy,
        &order(dump),
        &Net::Fixture(Arc::clone(net)),
        exec,
        trust.as_ref(),
        &CancelToken::new(),
    )
}

fn outcomes(report: &RefreshReport) -> Vec<(&str, RepoOutcome)> {
    report
        .repos
        .iter()
        .map(|repo| (repo.repo.as_str(), repo.outcome.clone()))
        .collect()
}

/// Every entry of a folder: name, bytes, modification time in ns, mode.
fn listing(dir: &Path) -> Vec<String> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    entries
        .iter()
        .map(|path| {
            let meta = fs::symlink_metadata(path).unwrap();
            let bytes = if meta.is_file() {
                fs::read(path).unwrap()
            } else {
                Vec::new()
            };
            format!(
                "{} {bytes:?} {}.{:09} {:o}",
                path.file_name().unwrap().to_string_lossy(),
                meta.mtime(),
                meta.mtime_nsec(),
                meta.mode()
            )
        })
        .collect()
}

fn read(bench: &Bench, name: &str) -> Vec<u8> {
    fs::read(bench.copy.sync_dir().join(name)).unwrap()
}

fn mtime(bench: &Bench, name: &str) -> (i64, i64) {
    let meta = fs::metadata(bench.copy.sync_dir().join(name)).unwrap();
    (meta.mtime(), meta.mtime_nsec())
}

/// No temporary file is left beside the copy.
fn assert_no_temp(bench: &Bench) {
    for entry in fs::read_dir(bench.copy.sync_dir()).unwrap() {
        let name = entry.unwrap().file_name();
        assert!(
            !name.to_string_lossy().contains(".tmp-"),
            "{name:?} left in the copy"
        );
    }
}

/// What a refused database leaves: the copy's folder and the system's as
/// they were (names, bytes, dates, modes).
struct Disk {
    copy: Vec<String>,
    system: Vec<String>,
}

fn disk(bench: &Bench) -> Disk {
    Disk {
        copy: listing(bench.copy.sync_dir()),
        system: listing(&bench.root.pacman_sync_dir()),
    }
}

/// "Disk OK": both folders exactly as `before`, no temporary file.
fn assert_disk_as(bench: &Bench, before: &Disk, label: &str) {
    assert_eq!(listing(bench.copy.sync_dir()), before.copy, "{label}");
    assert_eq!(
        listing(&bench.root.pacman_sync_dir()),
        before.system,
        "{label}"
    );
    assert_no_temp(bench);
}

/// Both databases newer on the mirror; `core` has no signature there (a
/// 404, as for Arch's databases).
fn both_newer() -> FixtureNet {
    mirror()
        .reply(CallKind::MirrorSig, CORE_SIG, Reply::status(404))
        .reply_when(
            CallKind::MirrorDb,
            CORE_DB,
            None,
            Some(&date(T_CORE)),
            Reply::ok(b"core v2").header("last-modified", &date(T_CORE + DAY)),
        )
        .reply_when(
            CallKind::MirrorDb,
            EXTRA_DB,
            None,
            Some(&date(T_EXTRA)),
            Reply::ok(b"extra v2").header("last-modified", &date(T_EXTRA + DAY)),
        )
}

#[test]
fn a_200_writes_the_pair_with_the_mirrors_dates() {
    let bench = bench("refresh-200");
    let net = Arc::new(both_newer().reply(
        CallKind::MirrorSig,
        EXTRA_SIG,
        Reply::ok(b"extra sig v2").header("last-modified", &date(T_EXTRA + DAY)),
    ));
    let report = run(&bench, DUMP, &net);
    assert_eq!(report.stopped, None);
    assert_eq!(
        outcomes(&report),
        [
            ("core", RepoOutcome::Replaced { signed: false }),
            ("extra", RepoOutcome::Replaced { signed: true }),
        ]
    );
    assert_eq!(read(&bench, "core.db"), b"core v2");
    assert_eq!(read(&bench, "extra.db"), b"extra v2");
    assert_eq!(read(&bench, "extra.db.sig"), b"extra sig v2");
    assert_eq!(mtime(&bench, "core.db"), ((T_CORE + DAY) as i64, 0));
    assert_eq!(mtime(&bench, "extra.db"), ((T_EXTRA + DAY) as i64, 0));
    assert_eq!(mtime(&bench, "extra.db.sig"), ((T_EXTRA + DAY) as i64, 0));
    for name in ["core.db", "extra.db", "extra.db.sig"] {
        let mode = fs::metadata(bench.copy.sync_dir().join(name))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "{name} is private");
    }
    assert_no_temp(&bench);
    // Each database and its signature (core's a 404); gpgv once, for the
    // one signature there is.
    assert_eq!(net.calls(), 4);
    assert_eq!(bench.gpgv_runs(), 1);
}

#[test]
fn a_304_leaves_everything_unchanged_mtimes_included() {
    let bench = bench("refresh-304");
    let before = listing(bench.copy.sync_dir());
    let net = Arc::new(
        mirror()
            .reply_when(
                CallKind::MirrorDb,
                CORE_DB,
                None,
                Some(&date(T_CORE)),
                Reply::status(304),
            )
            .reply_when(
                CallKind::MirrorDb,
                EXTRA_DB,
                None,
                Some(&date(T_EXTRA)),
                Reply::status(304),
            ),
    );
    let report = run(&bench, DUMP, &net);
    assert_eq!(
        outcomes(&report),
        [
            ("core", RepoOutcome::NotModified),
            ("extra", RepoOutcome::NotModified),
        ]
    );
    assert_eq!(listing(bench.copy.sync_dir()), before);
    // A 304 for a database fetches no signature, and gpgv never runs.
    assert_eq!(net.calls(), 2);
    assert_eq!(bench.gpgv_runs(), 0);
}

#[test]
fn a_mirror_behind_the_copy_is_ignored() {
    let bench = bench("refresh-behind");
    let before = listing(bench.copy.sync_dir());
    let net = Arc::new(
        mirror()
            .reply_when(
                CallKind::MirrorDb,
                CORE_DB,
                None,
                Some(&date(T_CORE)),
                Reply::ok(b"core, older").header("last-modified", &date(T_CORE - DAY)),
            )
            .reply_when(
                CallKind::MirrorDb,
                EXTRA_DB,
                None,
                Some(&date(T_EXTRA)),
                Reply::ok(b"extra, older").header("last-modified", &date(T_EXTRA - 1)),
            ),
    );
    let report = run(&bench, DUMP, &net);
    assert_eq!(
        outcomes(&report),
        [
            ("core", RepoOutcome::MirrorBehind),
            ("extra", RepoOutcome::MirrorBehind),
        ]
    );
    assert_eq!(listing(bench.copy.sync_dir()), before);
    // An older database is not worth its signature, nor a gpgv run.
    assert_eq!(net.calls(), 2);
    assert_eq!(bench.gpgv_runs(), 0);
}

/// A repository whose database signature is required: a 404 is a missing
/// signature, a cut one a failed fetch; either way the old pair stays.
#[test]
fn a_signature_that_does_not_come_keeps_the_old_pair_and_fails_the_repo() {
    for (label, sig, missing) in [
        ("refresh-sig-404", Reply::status(404), true),
        (
            "refresh-sig-cut",
            Reply::status(200)
                .header("content-length", "40")
                .body(b"half a signature")
                .then(FixtureFailure::Io),
            false,
        ),
    ] {
        let bench = bench(label);
        let before = listing(bench.copy.sync_dir());
        let net = Arc::new(both_newer().reply(CallKind::MirrorSig, EXTRA_SIG, sig));
        let report = run(&bench, EXTRA_REQUIRED, &net);
        let extra = &report.repos[1];
        assert_eq!(extra.repo.as_str(), "extra");
        let RepoOutcome::Failed(failure) = &extra.outcome else {
            panic!("{label}: {report:?}");
        };
        if missing {
            assert_eq!(
                *failure,
                RepoFailure::Verify(DbSigFault::Missing),
                "{label}"
            );
        } else {
            assert!(
                matches!(failure, RepoFailure::Signature(_)),
                "{label}: {report:?}"
            );
        }
        assert_eq!(bench.gpgv_runs(), 0, "{label}");
        // The unsigned repository is refreshed, the failed pair is as it was.
        assert_eq!(
            report.repos[0].outcome,
            RepoOutcome::Replaced { signed: false }
        );
        let after = listing(bench.copy.sync_dir());
        let extra_entries = |list: &[String]| -> Vec<String> {
            list.iter()
                .filter(|line| line.starts_with("extra."))
                .cloned()
                .collect()
        };
        assert_eq!(extra_entries(&after), extra_entries(&before), "{label}");
        assert_eq!(read(&bench, "extra.db"), b"extra database bytes");
        assert_eq!(read(&bench, "extra.db.sig"), b"extra signature");
        assert_no_temp(&bench);
        assert_eq!(report.stopped, None);
    }
}

/// A repository whose database signature is required, or
/// whose level the reader could not take (read as required), gets its
/// signature asked even though the system kept none; a 404 is `missing`:
/// nothing is written and gpgv never runs. Fails while the need for a
/// signature comes from the system's files (`core` has no `.sig` there).
#[test]
fn a_required_signature_the_mirror_lacks_is_missing_and_nothing_is_written() {
    for (label, level) in [
        ("refresh-missing-required", "SigLevel = DatabaseRequired\n"),
        ("refresh-missing-unknown", "SigLevel = Sometimes\n"),
    ] {
        let bench = bench(label);
        let before = disk(&bench);
        let dump = format!(
            "[options]\nSigLevel = Required DatabaseOptional\n\
             [core]\n{level}Server = https://mirror.example.org/core/os/x86_64\n"
        );
        let net = Arc::new(both_newer());
        let report = run(&bench, &dump, &net);
        assert_eq!(
            outcomes(&report),
            [(
                "core",
                RepoOutcome::Failed(RepoFailure::Verify(DbSigFault::Missing))
            )],
            "{label}"
        );
        assert_eq!(report.stopped, None);
        let kinds: Vec<CallKind> = net.seen().iter().map(|hop| hop.kind).collect();
        assert_eq!(kinds, [CallKind::MirrorDb, CallKind::MirrorSig], "{label}");
        assert_eq!(bench.gpgv_runs(), 0, "{label}");
        assert_disk_as(&bench, &before, label);
    }
}

/// `DatabaseNever`: no signature is asked and gpgv never
/// runs; the database is written alone and the copy's old signature goes
/// with the old database. Fails while the system's `.sig` decides.
#[test]
fn a_database_level_never_asks_no_signature_and_runs_no_gpgv() {
    let bench = bench("refresh-never");
    let dump = "[options]\nSigLevel = Required DatabaseOptional\n\
        [extra]\nSigLevel = DatabaseNever\n\
        Server = https://mirror.example.org/extra/os/x86_64\n";
    let net = Arc::new(both_newer());
    let report = run(&bench, dump, &net);
    assert_eq!(
        outcomes(&report),
        [("extra", RepoOutcome::Replaced { signed: false })]
    );
    let kinds: Vec<CallKind> = net.seen().iter().map(|hop| hop.kind).collect();
    assert_eq!(kinds, [CallKind::MirrorDb]);
    assert_eq!(bench.gpgv_runs(), 0);
    assert_eq!(read(&bench, "extra.db"), b"extra v2");
    assert!(!bench.copy.sync_dir().join("extra.db.sig").exists());
    assert_no_temp(&bench);
}

#[test]
fn the_next_server_is_tried_after_a_failure_and_the_last_failure_is_kept() {
    let bench = bench("refresh-next");
    let dump = "[options]\nSigLevel = Required DatabaseOptional\n\
        [core]\n\
        Server = https://dead.example.org/core/os/x86_64\n\
        Server = file:///srv/mirror/core/os/x86_64\n\
        Server = https://mirror.example.org/core/os/x86_64\n\
        [extra]\n\
        Server = https://dead.example.org/extra/os/x86_64\n\
        Server = https://busy.example.org/extra/os/x86_64\n";
    let net = Arc::new(
        both_newer()
            .resolve("dead.example.org", &["93.184.215.20"])
            .resolve("busy.example.org", &["93.184.215.21"])
            .reply_when(
                CallKind::MirrorDb,
                "https://dead.example.org/core/os/x86_64/core.db",
                None,
                Some(&date(T_CORE)),
                Reply::status(502),
            )
            .reply_when(
                CallKind::MirrorDb,
                "https://dead.example.org/extra/os/x86_64/extra.db",
                None,
                Some(&date(T_EXTRA)),
                Reply::status(502),
            )
            .reply_when(
                CallKind::MirrorDb,
                "https://busy.example.org/extra/os/x86_64/extra.db",
                None,
                Some(&date(T_EXTRA)),
                Reply::status(503),
            ),
    );
    let report = run(&bench, dump, &net);
    assert_eq!(
        outcomes(&report),
        [
            ("core", RepoOutcome::Replaced { signed: false }),
            (
                "extra",
                RepoOutcome::Failed(RepoFailure::Database(FetchError::Status(503)))
            ),
        ]
    );
    assert_eq!(read(&bench, "core.db"), b"core v2");
    assert_eq!(read(&bench, "extra.db"), b"extra database bytes");
    let urls: Vec<String> = net.seen().into_iter().map(|hop| hop.url).collect();
    assert_eq!(
        urls,
        [
            "https://dead.example.org/core/os/x86_64/core.db",
            CORE_DB,
            // The signature from the server that served the database.
            CORE_SIG,
            "https://dead.example.org/extra/os/x86_64/extra.db",
            "https://busy.example.org/extra/os/x86_64/extra.db",
        ]
    );
}

#[test]
fn servers_tried_are_bounded() {
    let bench = bench("refresh-bound");
    let mut dump = String::from("[options]\n[core]\n");
    let mut net = mirror();
    for n in 0..MAX_SERVERS_TRIED + 2 {
        let host = format!("m{n}.example.org");
        dump.push_str(&format!("Server = https://{host}/core\n"));
        net = net.resolve(&host, &[MIRROR_ADDRESS]).reply_when(
            CallKind::MirrorDb,
            &format!("https://{host}/core/core.db"),
            None,
            Some(&date(T_CORE)),
            Reply::status(500),
        );
    }
    let net = Arc::new(net);
    let report = run(&bench, &dump, &net);
    assert!(matches!(
        report.repos[0].outcome,
        RepoOutcome::Failed(RepoFailure::Database(_))
    ));
    assert_eq!(net.calls(), MAX_SERVERS_TRIED);
}

#[test]
fn offline_or_a_captive_portal_makes_no_call_and_stops_the_round() {
    for (connectivity, why) in [
        (Connectivity::None, FetchError::Offline),
        (Connectivity::Portal, FetchError::CaptivePortal),
    ] {
        let bench = bench("refresh-offline");
        let before = listing(bench.copy.sync_dir());
        let status = Arc::new(NetStatus::new());
        status.set_connectivity(connectivity);
        let net = Arc::new(both_newer().with_status(status));
        let report = run(&bench, DUMP, &net);
        assert_eq!(report.stopped, Some(why));
        assert_eq!(
            outcomes(&report),
            [
                ("core", RepoOutcome::Skipped),
                ("extra", RepoOutcome::Skipped)
            ]
        );
        assert_eq!(net.calls(), 0);
        assert_eq!(listing(bench.copy.sync_dir()), before);
    }
}

#[test]
fn unreachable_is_display_only_and_never_stops_the_next_round() {
    let bench = bench("refresh-unreachable");
    let only_core = "[options]\n[core]\nServer = https://mirror.example.org/core/os/x86_64\n";
    let status = Arc::new(NetStatus::new());
    // A first round whose server goes silent mid-body.
    let silent = Arc::new(
        mirror().with_status(Arc::clone(&status)).reply_when(
            CallKind::MirrorDb,
            CORE_DB,
            None,
            Some(&date(T_CORE)),
            Reply::status(200)
                .header("content-length", "40")
                .body(b"core, cut")
                .then(FixtureFailure::Stall),
        ),
    );
    let first = run(&bench, only_core, &silent);
    assert_eq!(
        outcomes(&first),
        [(
            "core",
            RepoOutcome::Failed(RepoFailure::Database(FetchError::Stalled))
        )]
    );
    assert!(status.snapshot().unreachable);
    // The next round still asks.
    let back = Arc::new(mirror().with_status(Arc::clone(&status)).reply_when(
        CallKind::MirrorDb,
        CORE_DB,
        None,
        Some(&date(T_CORE)),
        Reply::status(304),
    ));
    let second = run(&bench, only_core, &back);
    assert_eq!(outcomes(&second), [("core", RepoOutcome::NotModified)]);
    assert_eq!(back.calls(), 1);
    assert!(!status.snapshot().unreachable);
}

#[test]
fn the_system_database_folder_is_never_written() {
    let bench = bench("refresh-system");
    let system = bench.root.pacman_sync_dir();
    let before = listing(&system);
    // Read-only for its owner too: any write there would fail the round.
    fs::set_permissions(&system, fs::Permissions::from_mode(0o555)).unwrap();
    let net = Arc::new(both_newer().reply(
        CallKind::MirrorSig,
        EXTRA_SIG,
        Reply::ok(b"extra sig v2").header("last-modified", &date(T_EXTRA + DAY)),
    ));
    let report = run(&bench, DUMP, &net);
    fs::set_permissions(&system, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        outcomes(&report),
        [
            ("core", RepoOutcome::Replaced { signed: false }),
            ("extra", RepoOutcome::Replaced { signed: true }),
        ]
    );
    assert_eq!(listing(&system), before);
    assert!(!bench.copy.sync_dir().starts_with(&system));
}

#[test]
fn credentials_never_appear_in_the_report() {
    let bench = bench("refresh-credentials");
    let dump = "[options]\n\
        [core]\n\
        Server = https://mirror-user:hunter2@private.example.org/core/os/x86_64\n\
        [extra]\n\
        Server = https://mirror-user:hunter2@private.example.org/extra/os/x86_64\n";
    let net = Arc::new(
        FixtureNet::new()
            .resolve("private.example.org", &[MIRROR_ADDRESS])
            .reply_when(
                CallKind::MirrorDb,
                "https://mirror-user:hunter2@private.example.org/core/os/x86_64/core.db",
                None,
                Some(&date(T_CORE)),
                Reply::status(401),
            )
            .reply_when(
                CallKind::MirrorDb,
                "https://mirror-user:hunter2@private.example.org/extra/os/x86_64/extra.db",
                None,
                Some(&date(T_EXTRA)),
                Reply::ok(b"extra v2").header("last-modified", &date(T_EXTRA + DAY)),
            )
            .fail(
                CallKind::MirrorSig,
                "https://mirror-user:hunter2@private.example.org/extra/os/x86_64/extra.db.sig",
                FixtureFailure::Connect,
            ),
    );
    let order = order(dump);
    let trust = bench.root.trust();
    let report = refresh(
        &bench.copy,
        &order,
        &Net::Fixture(Arc::clone(&net)),
        &bench.exec,
        trust.as_ref(),
        &CancelToken::new(),
    );
    // The credentials were sent where the administrator put them...
    assert_eq!(net.calls(), 3);
    assert!(matches!(
        report.repos[1].outcome,
        RepoOutcome::Failed(RepoFailure::Signature(_))
    ));
    // ...and appear in nothing the refresh hands on.
    let repo: RepoName = "core".parse().unwrap();
    let texts = [
        format!("{report:?}"),
        format!("{:?}", order.servers(&repo)),
        format!("{order:?}"),
    ];
    for text in texts {
        for leak in ["hunter2", "mirror-user", "example.org", "://"] {
            assert!(!text.contains(leak), "{leak} in {text}");
        }
    }
}

/// A repository without `Sync` is passed over. One the copy lacks is
/// fetched when the copy was prepared for the order, never
/// written into a copy that was not; a server the store cannot fetch is
/// still no server.
#[test]
fn a_repository_without_sync_usage_is_passed_over_and_one_without_a_copy_is_fetched() {
    let bench = bench("refresh-usage");
    let dump = "[options]\nSigLevel = Required DatabaseOptional\n\
        [core]\nUsage = Search\nUsage = Install\n\
        Server = https://mirror.example.org/core/os/x86_64\n\
        [extra]\nServer = https://mirror.example.org/extra/os/x86_64\n\
        [multilib]\nServer = https://mirror.example.org/multilib/os/x86_64\n\
        [offline]\nServer = file:///srv/offline\n";
    let net = Arc::new(mirror().reply_when(
        CallKind::MirrorDb,
        EXTRA_DB,
        None,
        Some(&date(T_EXTRA)),
        Reply::status(304),
    ));
    // The bench's copy was prepared with no order: nothing is fetched.
    let report = run(&bench, dump, &net);
    let not_fetchable = RepoOutcome::Failed(RepoFailure::Copy("not-fetchable"));
    assert_eq!(
        outcomes(&report),
        [
            ("core", RepoOutcome::NotSynced),
            ("extra", RepoOutcome::NotModified),
            ("multilib", not_fetchable.clone()),
            ("offline", not_fetchable),
        ]
    );
    assert_eq!(net.calls(), 1);
    assert!(!bench.copy.sync_dir().join("multilib.db").exists());

    let net = Arc::new(
        mirror()
            .reply_when(
                CallKind::MirrorDb,
                EXTRA_DB,
                None,
                Some(&date(T_EXTRA)),
                Reply::status(304),
            )
            .reply(
                CallKind::MirrorDb,
                MULTILIB_DB,
                Reply::ok(b"multilib").header("last-modified", &date(T_EXTRA)),
            )
            .reply(CallKind::MirrorSig, MULTILIB_SIG, Reply::status(404)),
    );
    let copy = copy_for(&bench, dump);
    let report = run_on(&bench, &copy, dump, &net);
    assert_eq!(
        outcomes(&report),
        [
            ("core", RepoOutcome::NotSynced),
            ("extra", RepoOutcome::NotModified),
            ("multilib", RepoOutcome::Fetched { signed: false }),
            ("offline", RepoOutcome::NoServer),
        ]
    );
    assert_eq!(net.calls(), 3);
}

#[test]
fn a_server_the_store_cannot_fetch_is_no_server() {
    let bench = bench("refresh-no-server");
    let dump = "[options]\n[core]\nServer = file:///srv/mirror/core\nServer = https://mirror.example.org/core?token=1\n";
    let net = Arc::new(mirror());
    let report = run(&bench, dump, &net);
    assert_eq!(outcomes(&report), [("core", RepoOutcome::NoServer)]);
    assert_eq!(net.calls(), 0);
}

/// The recorded case: a first round that brings both databases and the
/// signature (`core`'s a 404), a second one where the mirror says nothing
/// changed. The signature is checked by `fake-gpgv`.
#[test]
fn two_rounds_from_the_recorded_case_replace_then_keep() {
    let bench = bench("refresh-two-rounds");
    let gpgv = bench.fake_gpgv();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/net/mirror-refresh");
    let net = Arc::new(FixtureNet::load(&dir).unwrap());
    let first = run_with(&bench, DUMP, &net, &gpgv);
    assert_eq!(
        outcomes(&first),
        [
            ("core", RepoOutcome::Replaced { signed: false }),
            ("extra", RepoOutcome::Replaced { signed: true }),
        ]
    );
    let core = fs::read(dir.join("core.db")).unwrap();
    let extra = fs::read(dir.join("extra.db")).unwrap();
    let sig = fs::read(dir.join("extra-db-sig.body")).unwrap();
    assert_eq!(read(&bench, "core.db"), core);
    assert_eq!(read(&bench, "extra.db"), extra);
    assert_eq!(read(&bench, "extra.db.sig"), sig);
    let after_first = listing(bench.copy.sync_dir());
    let second = run_with(&bench, DUMP, &net, &gpgv);
    assert_eq!(
        outcomes(&second),
        [
            ("core", RepoOutcome::NotModified),
            ("extra", RepoOutcome::NotModified),
        ]
    );
    assert_eq!(listing(bench.copy.sync_dir()), after_first);
    // Two databases and two signatures, then two 304s.
    assert_eq!(net.calls(), 6);
}

/// A mirror whose clock runs ahead, by an hour or by years, cannot freeze
/// the copy: the copy is dated now, and the next round asks with that date
/// and takes a real newer database.
#[test]
fn a_last_modified_ahead_of_the_clock_does_not_freeze_the_copy() {
    for ahead in [
        Duration::from_secs(3600),
        Duration::from_secs(10 * 365 * DAY),
    ] {
        dated_ahead_then_updated(ahead);
    }
}

fn dated_ahead_then_updated(ahead: Duration) {
    let bench = bench("refresh-future");
    let only_core = ONLY_CORE;
    let far = SystemTime::now() + ahead;
    let unsigned = || mirror().reply(CallKind::MirrorSig, CORE_SIG, Reply::status(404));
    let first = Arc::new(unsigned().reply_when(
        CallKind::MirrorDb,
        CORE_DB,
        None,
        Some(&date(T_CORE)),
        Reply::ok(b"core, dated ahead").header(
            "last-modified",
            &HttpDate::from_system_time(far).unwrap().to_header(),
        ),
    ));
    let before = SystemTime::now();
    let report = run(&bench, only_core, &first);
    assert_eq!(
        outcomes(&report),
        [("core", RepoOutcome::Replaced { signed: false })]
    );
    let dated = fs::metadata(bench.copy.sync_dir().join("core.db"))
        .unwrap()
        .modified()
        .unwrap();
    assert!(dated + Duration::from_secs(1) >= before, "{dated:?}");
    assert!(dated <= SystemTime::now(), "{dated:?}");
    // The next round sends the copy's date, not the far one, and a real
    // update an hour later replaces it.
    let since = HttpDate::from_system_time(dated).unwrap().to_header();
    let later = HttpDate::from_system_time(dated + Duration::from_secs(3600))
        .unwrap()
        .to_header();
    let second = Arc::new(unsigned().reply_when(
        CallKind::MirrorDb,
        CORE_DB,
        None,
        Some(&since),
        Reply::ok(b"core v3").header("last-modified", &later),
    ));
    let report = run(&bench, only_core, &second);
    assert_eq!(
        outcomes(&report),
        [("core", RepoOutcome::Replaced { signed: false })]
    );
    assert_eq!(read(&bench, "core.db"), b"core v3");
}

/// A copy folder opened to others after `prepare` is not written.
#[test]
fn a_copy_folder_no_longer_private_is_not_written() {
    let bench = bench("refresh-not-private");
    let before = listing(bench.copy.sync_dir());
    fs::set_permissions(bench.copy.sync_dir(), fs::Permissions::from_mode(0o755)).unwrap();
    let net = Arc::new(both_newer());
    let report = run(&bench, ONLY_CORE, &net);
    fs::set_permissions(bench.copy.sync_dir(), fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        outcomes(&report),
        [(
            "core",
            RepoOutcome::Failed(RepoFailure::Copy("not-private"))
        )]
    );
    assert_eq!(listing(bench.copy.sync_dir()), before);
}

// ---------------------------------------------------------------------------
// A new database is taken only once its signature is checked, by
// its repository's `SigLevel`. Each refusal leaves both folders as they were.

/// `extra` newer on the mirror, with `sig` as its signature.
fn signed_extra(sig: &[u8]) -> Arc<FixtureNet> {
    Arc::new(signed_extra_mirror(sig))
}

fn signed_extra_mirror(sig: &[u8]) -> FixtureNet {
    mirror()
        .reply_when(
            CallKind::MirrorDb,
            EXTRA_DB,
            None,
            Some(&date(T_EXTRA)),
            Reply::ok(b"extra v2").header("last-modified", &date(T_EXTRA + DAY)),
        )
        .reply(
            CallKind::MirrorSig,
            EXTRA_SIG,
            Reply::ok(sig).header("last-modified", &date(T_EXTRA + DAY)),
        )
}

/// `extra`'s new database and signature, checked by `exec`, are refused for
/// `fault`: disk OK, the round goes on.
fn refused(bench: &Bench, net: &Arc<FixtureNet>, exec: &Exec, fault: DbSigFault, label: &str) {
    let before = disk(bench);
    let report = run_with(bench, ONLY_EXTRA, net, exec);
    assert_eq!(
        outcomes(&report),
        [("extra", RepoOutcome::Failed(RepoFailure::Verify(fault)))],
        "{label}"
    );
    assert_eq!(report.stopped, None, "{label}");
    assert_disk_as(bench, &before, label);
    assert_eq!(read(bench, "extra.db"), b"extra database bytes", "{label}");
    assert_eq!(read(bench, "extra.db.sig"), b"extra signature", "{label}");
}

/// A bad signature, as gpgv says it (exit 1, `BADSIG`) and as
/// `fake-gpgv` finds it (a signature over other bytes), is refused (`bad`).
/// Fails while no signature is checked.
#[test]
fn a_bad_signature_is_refused_and_nothing_is_written() {
    let counted = bench("refresh-bad");
    counted.gpgv_says(
        1,
        &format!(
            "[GNUPG:] NEWSIG\n\
             [GNUPG:] KEY_CONSIDERED {PRIMARY} 0\n\
             [GNUPG:] BADSIG {} Test Packager <packager@example.org>\n",
            &SUBKEY[24..]
        ),
    );
    let net = signed_extra(b"extra sig v2");
    refused(&counted, &net, &counted.exec, DbSigFault::Bad, "badsig");
    assert_eq!(counted.gpgv_runs(), 1);

    let faked = bench("refresh-bad-fake");
    let gpgv = faked.fake_gpgv();
    let net = signed_extra(fake_signature(b"other bytes").as_bytes());
    refused(&faked, &net, &gpgv, DbSigFault::Bad, "fake-gpgv");
}

/// A good signature by a primary key in no `*-trusted` list
/// (a key root added without signing it) is refused (`untrusted`).
#[test]
fn a_good_signature_by_a_key_no_list_trusts_is_untrusted() {
    let bench = bench("refresh-untrusted");
    bench.key_list("test-trusted", &format!("{STRANGER}:4:\n"));
    refused(
        &bench,
        &signed_extra(b"extra sig v2"),
        &bench.exec,
        DbSigFault::Untrusted,
        "untrusted",
    );
    assert_eq!(bench.gpgv_runs(), 1);
}

/// A good signature by a trusted primary key that a
/// `*-revoked` list names, or whose signing subkey it names, is refused
/// (`revoked`), whatever the case of the list.
#[test]
fn a_good_signature_by_a_revoked_key_is_refused() {
    for (label, revoked) in [
        ("refresh-revoked-primary", PRIMARY.to_ascii_lowercase()),
        ("refresh-revoked-subkey", SUBKEY.to_string()),
    ] {
        let bench = bench(label);
        bench.key_list("test-revoked", &format!("{revoked}\n"));
        refused(
            &bench,
            &signed_extra(b"extra sig v2"),
            &bench.exec,
            DbSigFault::Revoked,
            label,
        );
    }
}

/// An expired or revoked key as gpgv reports it
/// (`EXPKEYSIG`, `REVKEYSIG` in place of `GOODSIG`) is never a good
/// signature, even with exit 0.
#[test]
fn an_expired_or_revoked_key_status_is_refused() {
    for word in ["EXPKEYSIG", "REVKEYSIG"] {
        let bench = bench(&format!("refresh-{}", word.to_ascii_lowercase()));
        bench.gpgv_says(0, &good_status().replace("GOODSIG", word));
        refused(
            &bench,
            &signed_extra(b"extra sig v2"),
            &bench.exec,
            DbSigFault::Bad,
            word,
        );
    }
}

/// An optional database signature: a 404 writes the new
/// database alone and the copy's old signature goes; any other failure of
/// the signature (a 503) is refused, the old pair kept. Fails while a 404
/// fails the repository the system kept a signature for.
#[test]
fn an_optional_signature_may_be_absent_but_not_fail() {
    let absent = bench("refresh-optional-404");
    let net = Arc::new(
        mirror()
            .reply_when(
                CallKind::MirrorDb,
                EXTRA_DB,
                None,
                Some(&date(T_EXTRA)),
                Reply::ok(b"extra v2").header("last-modified", &date(T_EXTRA + DAY)),
            )
            .reply(CallKind::MirrorSig, EXTRA_SIG, Reply::status(404)),
    );
    let report = run(&absent, ONLY_EXTRA, &net);
    assert_eq!(
        outcomes(&report),
        [("extra", RepoOutcome::Replaced { signed: false })]
    );
    assert_eq!(read(&absent, "extra.db"), b"extra v2");
    assert!(!absent.copy.sync_dir().join("extra.db.sig").exists());
    assert_eq!(absent.gpgv_runs(), 0);
    assert_no_temp(&absent);

    let failing = bench("refresh-optional-503");
    let before = disk(&failing);
    let net = Arc::new(
        mirror()
            .reply_when(
                CallKind::MirrorDb,
                EXTRA_DB,
                None,
                Some(&date(T_EXTRA)),
                Reply::ok(b"extra v2").header("last-modified", &date(T_EXTRA + DAY)),
            )
            .reply(CallKind::MirrorSig, EXTRA_SIG, Reply::status(503)),
    );
    let report = run(&failing, ONLY_EXTRA, &net);
    assert_eq!(
        outcomes(&report),
        [(
            "extra",
            RepoOutcome::Failed(RepoFailure::Signature(FetchError::Status(503)))
        )]
    );
    assert_eq!(failing.gpgv_runs(), 0);
    assert_disk_as(&failing, &before, "503");
}

/// What a case does to the bench's key lists.
type Spoil = dyn Fn(&Bench);

/// A trusted list that cannot be trusted or read (a link, a
/// group-writable file, over the bound, a line that is no key, no list, a
/// list that trusts nothing) makes the check impossible: `unavailable`,
/// never a database taken. Fails while no list is read.
#[test]
fn a_trusted_list_that_cannot_be_read_makes_the_check_unavailable() {
    let cases: [(&str, &Spoil); 7] = [
        ("refresh-trusted-link", &|bench: &Bench| {
            let real = bench.key_list_path("elsewhere");
            fs::write(&real, format!("{PRIMARY}:4:\n")).unwrap();
            fs::remove_file(bench.key_list_path("test-trusted")).unwrap();
            std::os::unix::fs::symlink(&real, bench.key_list_path("test-trusted")).unwrap();
        }),
        ("refresh-trusted-writable", &|bench: &Bench| {
            fs::set_permissions(
                bench.key_list_path("test-trusted"),
                fs::Permissions::from_mode(0o664),
            )
            .unwrap();
        }),
        ("refresh-trusted-large", &|bench: &Bench| {
            let line = format!("{PRIMARY}:4:\n");
            let lines =
                (crate::backend::pacman::sigcheck::MAX_LIST_BYTES as usize) / line.len() + 1;
            bench.key_list("test-trusted", &line.repeat(lines));
        }),
        ("refresh-trusted-no-level", &|bench: &Bench| {
            bench.key_list("test-trusted", &format!("{PRIMARY}\n"));
        }),
        ("refresh-trusted-not-a-key", &|bench: &Bench| {
            bench.key_list("test-trusted", &format!("{PRIMARY}:4:\nhello:4:\n"));
        }),
        ("refresh-trusted-absent", &|bench: &Bench| {
            fs::remove_file(bench.key_list_path("test-trusted")).unwrap();
        }),
        ("refresh-trusted-nothing", &|bench: &Bench| {
            bench.key_list("test-trusted", "# no key here\n\n");
        }),
    ];
    for (label, spoil) in cases {
        let bench = bench(label);
        spoil(&bench);
        refused(
            &bench,
            &signed_extra(b"extra sig v2"),
            &bench.exec,
            DbSigFault::Unavailable,
            label,
        );
    }
}

/// Blank and `#` lines of a trusted list are passed over,
/// as `pacman-key --populate` does.
#[test]
fn a_trusted_list_may_hold_comments_and_blank_lines() {
    let bench = bench("refresh-trusted-comments");
    bench.key_list(
        "test-trusted",
        &format!("# The test keys\n\n{STRANGER}:3:\n#{PRIMARY}:4:\n{PRIMARY}:4:\n"),
    );
    let report = run(&bench, ONLY_EXTRA, &signed_extra(b"extra sig v2"));
    assert_eq!(
        outcomes(&report),
        [("extra", RepoOutcome::Replaced { signed: true })]
    );
    assert_eq!(bench.gpgv_runs(), 1);
}

/// With no trusted root (a sandbox run as uid 0) nothing can be
/// trusted: `unavailable`, and gpgv is not even run.
#[test]
fn no_trusted_root_takes_no_signed_database() {
    let bench = bench("refresh-no-root");
    let before = disk(&bench);
    let report = refresh(
        &bench.copy,
        &order(ONLY_EXTRA),
        &Net::Fixture(signed_extra(b"extra sig v2")),
        &bench.exec,
        None,
        &CancelToken::new(),
    );
    assert_eq!(
        outcomes(&report),
        [(
            "extra",
            RepoOutcome::Failed(RepoFailure::Verify(DbSigFault::Unavailable))
        )]
    );
    assert_eq!(bench.gpgv_runs(), 0);
    assert_disk_as(&bench, &before, "no root");
}

/// Both databases signed by a trusted key: each pair
/// is written with the mirror's dates, gpgv runs once per new database, and
/// a next round of 304s runs it no more. Fails while `core`'s signature is
/// never asked (the system kept none).
#[test]
fn good_signatures_write_each_pair_with_one_gpgv_run_per_database() {
    let bench = bench("refresh-good");
    let net = Arc::new(
        mirror()
            .reply_when(
                CallKind::MirrorDb,
                CORE_DB,
                None,
                Some(&date(T_CORE)),
                Reply::ok(b"core v2").header("last-modified", &date(T_CORE + DAY)),
            )
            .reply(
                CallKind::MirrorSig,
                CORE_SIG,
                Reply::ok(b"core sig v2").header("last-modified", &date(T_CORE + DAY)),
            )
            .reply_when(
                CallKind::MirrorDb,
                EXTRA_DB,
                None,
                Some(&date(T_EXTRA)),
                Reply::ok(b"extra v2").header("last-modified", &date(T_EXTRA + DAY)),
            )
            .reply(
                CallKind::MirrorSig,
                EXTRA_SIG,
                Reply::ok(b"extra sig v2").header("last-modified", &date(T_EXTRA + DAY)),
            )
            .reply_when(
                CallKind::MirrorDb,
                CORE_DB,
                None,
                Some(&date(T_CORE + DAY)),
                Reply::status(304),
            )
            .reply_when(
                CallKind::MirrorDb,
                EXTRA_DB,
                None,
                Some(&date(T_EXTRA + DAY)),
                Reply::status(304),
            ),
    );
    let report = run(&bench, DUMP, &net);
    assert_eq!(
        outcomes(&report),
        [
            ("core", RepoOutcome::Replaced { signed: true }),
            ("extra", RepoOutcome::Replaced { signed: true }),
        ]
    );
    assert_eq!(read(&bench, "core.db"), b"core v2");
    assert_eq!(read(&bench, "core.db.sig"), b"core sig v2");
    assert_eq!(read(&bench, "extra.db.sig"), b"extra sig v2");
    assert_eq!(mtime(&bench, "core.db.sig"), ((T_CORE + DAY) as i64, 0));
    assert_eq!(mtime(&bench, "extra.db"), ((T_EXTRA + DAY) as i64, 0));
    assert_eq!(bench.gpgv_runs(), 2);
    let again = run(&bench, DUMP, &net);
    assert_eq!(
        outcomes(&again),
        [
            ("core", RepoOutcome::NotModified),
            ("extra", RepoOutcome::NotModified),
        ]
    );
    assert_eq!(bench.gpgv_runs(), 2);
    assert_no_temp(&bench);
}

/// A bad signature ends the repository's round: the next
/// server is not asked for another database. Fails while the signature is
/// taken unchecked.
#[test]
fn a_bad_signature_does_not_try_the_next_server() {
    let bench = bench("refresh-bad-next");
    bench.gpgv_says(1, "[GNUPG:] NEWSIG\n[GNUPG:] BADSIG 0123456789ABCDEF x\n");
    let before = disk(&bench);
    let dump = "[options]\nSigLevel = Required DatabaseOptional\n\
        [extra]\n\
        Server = https://mirror.example.org/extra/os/x86_64\n\
        Server = https://other.example.org/extra/os/x86_64\n";
    let net = Arc::new(
        signed_extra_mirror(b"extra sig v2")
            .resolve("other.example.org", &["93.184.215.21"])
            .reply_when(
                CallKind::MirrorDb,
                "https://other.example.org/extra/os/x86_64/extra.db",
                None,
                Some(&date(T_EXTRA)),
                Reply::ok(b"extra v2 elsewhere").header("last-modified", &date(T_EXTRA + DAY)),
            ),
    );
    let report = run(&bench, dump, &net);
    assert_eq!(
        outcomes(&report),
        [(
            "extra",
            RepoOutcome::Failed(RepoFailure::Verify(DbSigFault::Bad))
        )]
    );
    let urls: Vec<String> = net.seen().into_iter().map(|hop| hop.url).collect();
    assert_eq!(urls, [EXTRA_DB, EXTRA_SIG]);
    assert_eq!(bench.gpgv_runs(), 1);
    assert_disk_as(&bench, &before, "bad, next");
}

// ---------------------------------------------------------------------------
// A repository the system never synced is fetched into the copy,
// under the same signature rule, and nothing outside the copy is written.

const MULTILIB_DB: &str = "https://mirror.example.org/multilib/os/x86_64/multilib.db";
const MULTILIB_SIG: &str = "https://mirror.example.org/multilib/os/x86_64/multilib.db.sig";

/// The bench's repositories and `multilib`, which the system has no
/// database for, its signature required.
const WITH_MULTILIB: &str =
    "[options]\nArchitecture = x86_64\nSigLevel = Required DatabaseOptional\n\
    [core]\nServer = https://mirror.example.org/core/os/x86_64\n\
    [extra]\nServer = https://mirror.example.org/extra/os/x86_64\n\
    [multilib]\nSigLevel = DatabaseRequired\n\
    Server = https://mirror.example.org/multilib/os/x86_64\n";

/// The copy as the update check prepares it, for `dump`'s order.
fn copy_for(bench: &Bench, dump: &str) -> RuntimeDbCopy {
    let runtime = runtime_fixture(&bench._scratch);
    RuntimeDbCopy::prepare_for_refresh(&runtime, &bench.root, Some(&order(dump))).unwrap()
}

/// [`run`] on `copy`.
fn run_on(bench: &Bench, copy: &RuntimeDbCopy, dump: &str, net: &Arc<FixtureNet>) -> RefreshReport {
    let trust = bench.root.trust();
    assert!(trust.is_some(), "the sandbox is a trusted root");
    refresh(
        copy,
        &order(dump),
        &Net::Fixture(Arc::clone(net)),
        &bench.exec,
        trust.as_ref(),
        &CancelToken::new(),
    )
}

/// `core` and `extra` not modified; `multilib`'s database and signature,
/// asked with no `If-Modified-Since` (a conditional request finds no
/// fixture), then, at the next round, as of the date it was given.
fn multilib_mirror() -> Arc<FixtureNet> {
    Arc::new(
        mirror()
            .reply_when(
                CallKind::MirrorDb,
                CORE_DB,
                None,
                Some(&date(T_CORE)),
                Reply::status(304),
            )
            .reply_when(
                CallKind::MirrorDb,
                EXTRA_DB,
                None,
                Some(&date(T_EXTRA)),
                Reply::status(304),
            )
            .reply(
                CallKind::MirrorDb,
                MULTILIB_DB,
                Reply::ok(b"multilib v1").header("last-modified", &date(T_EXTRA + DAY)),
            )
            .reply(
                CallKind::MirrorSig,
                MULTILIB_SIG,
                Reply::ok(b"multilib sig v1").header("last-modified", &date(T_EXTRA + DAY)),
            )
            .reply_when(
                CallKind::MirrorDb,
                MULTILIB_DB,
                None,
                Some(&date(T_EXTRA + DAY)),
                Reply::status(304),
            ),
    )
}

/// The repository the copy lacks is fetched, its
/// signature checked (one gpgv run), written with the mirror's dates, taken
/// into `repos()` once adopted, kept by the next preparation and then asked
/// conditionally. The system's folder is not touched. Fails while such a
/// repository is passed over (`not-copied`).
#[test]
fn a_database_the_system_never_synced_is_fetched_checked_and_kept() {
    let bench = bench("refresh-fetch");
    let system_before = listing(&bench.root.pacman_sync_dir());
    let mut copy = copy_for(&bench, WITH_MULTILIB);
    let net = multilib_mirror();
    let report = run_on(&bench, &copy, WITH_MULTILIB, &net);
    assert_eq!(
        outcomes(&report),
        [
            ("core", RepoOutcome::NotModified),
            ("extra", RepoOutcome::NotModified),
            ("multilib", RepoOutcome::Fetched { signed: true }),
        ]
    );
    assert!(!report.left_behind());
    assert_eq!(bench.gpgv_runs(), 1);
    assert_eq!(read(&bench, "multilib.db"), b"multilib v1");
    assert_eq!(read(&bench, "multilib.db.sig"), b"multilib sig v1");
    assert_eq!(mtime(&bench, "multilib.db"), ((T_EXTRA + DAY) as i64, 0));
    let names = |copy: &RuntimeDbCopy| -> Vec<String> {
        copy.repos().iter().map(|repo| repo.to_string()).collect()
    };
    assert_eq!(names(&copy), ["core", "extra"]);
    copy.adopt(report.fetched());
    assert_eq!(names(&copy), ["core", "extra", "multilib"]);

    let copy = copy_for(&bench, WITH_MULTILIB);
    assert_eq!(names(&copy), ["core", "extra", "multilib"]);
    let again = run_on(&bench, &copy, WITH_MULTILIB, &net);
    assert_eq!(
        outcomes(&again),
        [
            ("core", RepoOutcome::NotModified),
            ("extra", RepoOutcome::NotModified),
            ("multilib", RepoOutcome::NotModified),
        ]
    );
    assert_eq!(again.fetched().count(), 0);
    assert_eq!(bench.gpgv_runs(), 1);
    assert_eq!(listing(&bench.root.pacman_sync_dir()), system_before);
    assert_no_temp(&bench);
}

/// A repository the copy lacks whose signature is refused
/// (bad, or missing at a required level) is not written: the copy still
/// lacks it and no other server is asked.
#[test]
fn a_database_the_system_never_synced_with_a_refused_signature_is_not_written() {
    for (gpgv_bad, sig_reply, fault) in [
        (true, Reply::ok(b"multilib sig v1"), DbSigFault::Bad),
        (false, Reply::status(404), DbSigFault::Missing),
    ] {
        let bench = bench("refresh-fetch-refused");
        if gpgv_bad {
            bench.gpgv_says(1, "[GNUPG:] NEWSIG\n[GNUPG:] BADSIG 0123456789ABCDEF x\n");
        }
        let mut copy = copy_for(&bench, WITH_MULTILIB);
        let before = disk(&bench);
        let net = Arc::new(
            mirror()
                .reply_when(
                    CallKind::MirrorDb,
                    CORE_DB,
                    None,
                    Some(&date(T_CORE)),
                    Reply::status(304),
                )
                .reply_when(
                    CallKind::MirrorDb,
                    EXTRA_DB,
                    None,
                    Some(&date(T_EXTRA)),
                    Reply::status(304),
                )
                .reply(
                    CallKind::MirrorDb,
                    MULTILIB_DB,
                    Reply::ok(b"multilib v1").header("last-modified", &date(T_EXTRA + DAY)),
                )
                .reply(CallKind::MirrorSig, MULTILIB_SIG, sig_reply),
        );
        let report = run_on(&bench, &copy, WITH_MULTILIB, &net);
        assert_eq!(
            outcomes(&report)[2],
            ("multilib", RepoOutcome::Failed(RepoFailure::Verify(fault))),
            "{fault:?}"
        );
        assert!(report.left_behind());
        assert_eq!(net.calls(), 4, "{fault:?}");
        assert_disk_as(&bench, &before, "refused, never synced");
        copy.adopt(report.fetched());
        assert_eq!(copy.repos().len(), 2, "{fault:?}");
    }
}
