//! The root helper's keyring pre-step (docs/privileged-helper.md section 6,
//! keyring hash, and section 7, step 4), run by `fake-pkexec` against a
//! sandbox with `fake-pacman`: the download step stops on a missing key,
//! the helper offers to update `archlinux-keyring`, and only the consent
//! bound to that offer's hash downloads it, checks the file through the
//! run folder's `cache/` descriptor and installs it under the commit guard,
//! in the transient unit (`fake-systemd-run`, `fake-systemd-inhibit` and
//! the commit runner). Then the download step runs again.
//!
//! Debug builds only: `fake-pkexec` refuses a release helper.
#![cfg(debug_assertions)]

mod helper_support;

use rustix::process::Signal;
use serde_json::{json, Value};

use helper_support::{
    package_file, pgpsig, sha256_bytes_hex, sha256_hex, Ended, Live, Sandbox, SyncPkg,
};

const INSTALL: &str = "/usr/lib/hyprnux-store/hyprnux-store-helper-install";

/// The recorded download of `extra/tree` on an up-to-date system.
const DOWNLOAD_TREE: &str =
    include_str!("fixtures/pacman/questions/real/clean-uptodate.w-private.stdout.txt");
/// The recorded download that stopped on a key import, under `--ask 64`
/// as the helper runs it: stdout, stderr, status 1.
const KEY_STDOUT: &str =
    include_str!("fixtures/pacman/questions/real/import-key-ask64.w-private.stdout.txt");
const KEY_STDERR: &str =
    include_str!("fixtures/pacman/questions/real/import-key-ask64.w-private.stderr.txt");

const KEYRING: &str = "archlinux-keyring";
const OFFERED: &str = "20260909-1";
const INSTALLED: &str = "20250101-1";
const FILE: &str = "archlinux-keyring-20260909-1-any.pkg.tar.zst";
const KEY_ID: &str = "C06086337C50773E";
const KEY_UID: &str = "Jelle van der Waa <jelle@archlinux.org>";

/// The keyring download (`-Sw`, list layout).
const KEYRING_DOWNLOAD: &str = "resolving dependencies...\n\n\
    Packages (1) archlinux-keyring-20260909-1\n\nTotal Download Size:  1.20 MiB\n\n\
    :: Proceed with download? [Y/n] \n:: Retrieving packages...\n\
    checking keyring...\nchecking package integrity...\n";

/// What pacman 7.1 prints before its installation question for the
/// keyring file (recorded: `guarded/keyring-u.events.jsonl`).
fn install_list(version: &str) -> String {
    format!(
        "loading packages...\nresolving dependencies...\nlooking for conflicting packages...\n\n\
         Packages (1) {KEYRING}-{version}\n\nTotal Installed Size:  1.73 MiB\n\
         Net Upgrade Size:      0.00 MiB\n\n"
    )
}
const PROCEED: &str = ":: Proceed with installation? [Y/n] ";
const INSTALL_AFTER: &str = "checking keyring...\nchecking package integrity...\n\
    :: Processing package changes...\nupgrading archlinux-keyring...\n";

/// A sandbox where the first download stops on a missing key, `core` lists
/// a newer keyring whose file the keyring download fetches, the keyring
/// install asks as pacman does, and the second download and the plan of
/// `extra/tree` are clean.
fn keyring_sandbox(label: &str) -> Sandbox {
    let sandbox = Sandbox::new(label);
    let package = package_file(KEYRING, OFFERED, &["depend = pacman"]);
    let fields = format!(
        "%FILENAME%\n{FILE}\n\n%SHA256SUM%\n{}\n\n%PGPSIG%\n{}\n\n%DEPENDS%\npacman\n\n",
        sha256_bytes_hex(&package),
        pgpsig()
    );
    sandbox.write_sync_db(
        "core",
        &[
            SyncPkg::new(KEYRING, OFFERED, package.len() as u64).with_fields(&fields),
            SyncPkg::new("pacman", "7.1.0-1", 900_000),
        ],
    );
    sandbox.write_sync_db("extra", &[SyncPkg::new("tree", "2.3.2-1", 44562)]);
    sandbox.install_local(KEYRING, INSTALLED);
    sandbox.install_local("pacman", "7.1.0-1");
    sandbox.write_fake(&format!("cache/{FILE}"), &package);
    sandbox.write_stage("download.1", KEY_STDOUT, KEY_STDERR, 1);
    sandbox.write_stage("download.2", DOWNLOAD_TREE, "", 0);
    sandbox.write_stage("keyring-download", KEYRING_DOWNLOAD, "", 0);
    sandbox.write_stage("keyring-install", &install_list(OFFERED), PROCEED, 0);
    sandbox.write_fake("keyring-install.after", INSTALL_AFTER.as_bytes());
    plan_and_commit(&sandbox);
    sandbox
}

/// The plan of `extra/tree` and its commit, clean.
fn plan_and_commit(sandbox: &Sandbox) {
    sandbox.write_stage("root-plan", "extra/tree 2.3.2-1\n", "", 0);
    sandbox.write_stage(
        "commit",
        "resolving dependencies...\nlooking for conflicting packages...\n\n\
         Packages (1) tree-2.3.2-1\n\nTotal Installed Size:  0.09 MiB\n\n",
        PROCEED,
        0,
    );
    sandbox.write_fake(
        "commit.after",
        b":: Processing package changes...\ninstalling tree...\n",
    );
    sandbox.write_fake("commit.local", b"+tree 2.3.2-1\n");
}

/// The pacman runs, by their operation.
fn runs(sandbox: &Sandbox) -> Vec<&'static str> {
    sandbox
        .read_fake("pacman.log")
        .lines()
        .map(|line| {
            [
                " -Syuw ", " -Sw ", " -U ", " -Sup ", " -Su ", " -Rsp ", " -Rs ", " -Rp ", " -R ",
                " -Qkk ",
            ]
            .into_iter()
            .find(|op| format!(" {line} ").contains(op))
            .unwrap_or("?")
            .trim()
        })
        .collect()
}

fn start(sandbox: &Sandbox, mode: &str) -> Live {
    let mut live = sandbox.live(INSTALL, mode);
    live.start_request("install", &["extra/tree"], "{}");
    live
}

fn consent(live: &mut Live, offer_line: &str) {
    live.send(&format!(
        "{{\"t\":\"keyring_consent\",\"hash\":\"{}\"}}",
        sha256_hex(offer_line)
    ));
}

fn assert_ended(sandbox: &Sandbox, ended: &Ended, last: Value, exit: i32) {
    assert_eq!(ended.last(), last, "{ended:?}");
    assert_eq!(ended.code, Some(exit), "{ended:?}");
    assert_eq!(sandbox.run_entries(), Vec::<String>::new(), "{ended:?}");
}

fn refused(code: &str, detail: Value) -> Value {
    json!({"t": "refused", "code": code, "detail": detail})
}

/// Reads up to the keyring download's `:: Retrieving packages...` (the
/// second of the run), which the slow mode prints once it waits for
/// `SIGINT`.
fn wait_for_keyring_download(live: &mut Live) {
    let retrieving = |live: &Live| {
        live.seen
            .iter()
            .filter(|l| l.contains("\"text\":\":: Retrieving packages...\""))
            .count()
    };
    while retrieving(live) < 2 {
        live.wait_for("line");
    }
}

fn offers(lines: &[String]) -> usize {
    lines
        .iter()
        .filter(|line| line.starts_with("{\"t\":\"keyring_offer\""))
        .count()
}

/// `ok`: the missing key makes one offer, with the key, the two exact
/// commands, the version and the checksum. Its consent downloads the
/// keyring, checks it, writes its `.sig` (the stand-in refuses a file
/// without one), answers `y` to the installation question that lists the
/// offered version, not cancellable meanwhile, in its own unit; then the
/// download runs again and the transaction reaches its outcome and its
/// commit.
#[test]
fn ok_the_pre_step_installs_the_keyring_then_downloads_again() {
    let sandbox = keyring_sandbox("kr-ok");
    let mut live = start(&sandbox, "key-missing");
    let (accepted, _) = live.wait_for("accepted");
    let id = accepted["id"].as_str().unwrap().to_string();
    let (offer, line) = live.wait_for("keyring_offer");
    let run = format!("/run/hyprnux-store/{id}");
    assert_eq!(
        offer,
        json!({
            "t": "keyring_offer",
            "id": id,
            "key": {"id": KEY_ID, "uid": KEY_UID},
            "commands": [
                ["/usr/bin/pacman", "--dbpath", format!("{run}/db"), "--cachedir",
                 format!("{run}/cache"), "-Sw", "--noconfirm", "--ask", "64", "--",
                 "core/archlinux-keyring"],
                ["/usr/bin/pacman", "--noprogressbar", "-U", "--", format!("{run}/cache/{FILE}")],
            ],
            "package": {
                "version": OFFERED,
                "sha256": sha256_bytes_hex(&std::fs::read(sandbox.at(&format!("/fake/cache/{FILE}"))).unwrap()),
            },
        })
    );
    // Nothing ran for it before the consent.
    assert_eq!(runs(&sandbox), ["-Syuw"]);
    consent(&mut live, &line);
    let (outcome, outcome_line) = live.wait_for("outcome");
    assert_eq!(outcome["plan"][0]["name"], "tree");
    assert_eq!(runs(&sandbox), ["-Syuw", "-Sw", "-U", "-Syuw", "-Sup"]);
    assert_eq!(sandbox.read_fake("keyring-install.replies"), "y\n");
    assert_eq!(sandbox.read_fake("keyring-install.umask"), "0022\n");
    assert_eq!(
        sandbox.read_fake("systemd-run.log").lines().count(),
        1,
        "the keyring install ran in the unit"
    );

    // `cancellable` false around the install only, then true again.
    let cancellable: Vec<&String> = live
        .seen
        .iter()
        .filter(|l| l.starts_with("{\"t\":\"cancellable\""))
        .collect();
    assert_eq!(
        cancellable,
        [
            "{\"t\":\"cancellable\",\"value\":true}",
            "{\"t\":\"cancellable\",\"value\":false}",
            "{\"t\":\"cancellable\",\"value\":true}",
        ]
    );
    let at = |text: &str| live.seen.iter().position(|l| l.contains(text)).unwrap();
    assert!(at("\"value\":false") < at("upgrading archlinux-keyring"));
    assert!(at("upgrading archlinux-keyring") < at("Total Download Size:  0.04 MiB"));
    assert_eq!(offers(&live.seen), 1);

    live.send(&format!(
        "{{\"t\":\"confirm\",\"hash\":\"{}\"}}",
        sha256_hex(&outcome_line)
    ));
    let ended = live.finish();
    assert_eq!(
        ended.last(),
        json!({"t": "result", "status": "done", "changed": ["tree"], "pacnew": [],
               "hook_failures": [], "store_updated": false}),
        "{ended:?}"
    );
    assert_eq!(ended.code, Some(0), "{ended:?}");
    assert_eq!(
        runs(&sandbox),
        ["-Syuw", "-Sw", "-U", "-Syuw", "-Sup", "-Su"]
    );
    assert_eq!(sandbox.read_fake("systemd-run.log").lines().count(), 2);
    assert_eq!(sandbox.run_entries(), vec![format!("{id}.json")]);
}

/// `cancel`, `SIGTERM` or `SIGHUP` while the keyring installs: the install
/// is past its point of no return and finishes with its `y`; the
/// cancellation then stops the transaction before anything else runs.
#[test]
fn a_cancellation_waits_for_the_keyring_install() {
    type Cancel = fn(&mut Live);
    let ways: [(&str, Cancel); 3] = [
        ("message", |live| live.send("{\"t\":\"cancel\"}")),
        ("term", |live| live.signal(Signal::TERM)),
        ("hup", |live| live.signal(Signal::HUP)),
    ];
    for (label, cancel) in ways {
        let sandbox = keyring_sandbox(&format!("kr-cancel-install-{label}"));
        sandbox.gate("keyring-install.gate");
        let mut live = start(&sandbox, "cancel");
        let (_, line) = live.wait_for("keyring_offer");
        consent(&mut live, &line);
        loop {
            let (value, _) = live.wait_for("line");
            if value["text"] == "loading packages..." {
                break;
            }
        }
        cancel(&mut live);
        sandbox.open_gate("keyring-install.gate");
        let ended = live.finish();
        assert_ended(&sandbox, &ended, json!({"t": "cancelled"}), 8);
        assert_eq!(
            sandbox.read_fake("keyring-install.replies"),
            "y\n",
            "{label}"
        );
        assert!(
            ended
                .seen
                .iter()
                .any(|l| l.contains("upgrading archlinux-keyring")),
            "{label}: {ended:?}"
        );
        assert_eq!(runs(&sandbox), ["-Syuw", "-Sw", "-U"], "{label}");
    }
}

/// `keyring-fallback`: the download after the pre-step stops on a key
/// again. One attempt per transaction: no second offer, `keyring_fallback`.
#[test]
fn keyring_fallback_a_second_missing_key_falls_back() {
    let sandbox = keyring_sandbox("kr-fallback");
    sandbox.write_stage("download.2", KEY_STDOUT, KEY_STDERR, 1);
    let mut live = start(&sandbox, "keyring-fallback");
    let (_, line) = live.wait_for("keyring_offer");
    consent(&mut live, &line);
    let ended = live.finish();
    assert_ended(&sandbox, &ended, refused("keyring_fallback", json!({})), 6);
    assert_eq!(offers(&ended.seen), 1, "{ended:?}");
    assert_eq!(runs(&sandbox), ["-Syuw", "-Sw", "-U", "-Syuw"]);
}

/// `key-missing` with no newer keyring to offer (`core` does not list
/// it): `keyring_fallback` at once, nothing offered or run for it.
#[test]
fn key_missing_with_nothing_to_offer_falls_back() {
    let sandbox = keyring_sandbox("kr-none");
    sandbox.write_sync_db("core", &[SyncPkg::new("pacman", "7.1.0-1", 1)]);
    let live = start(&sandbox, "key-missing");
    let ended = live.finish();
    assert_ended(&sandbox, &ended, refused("keyring_fallback", json!({})), 6);
    assert_eq!(offers(&ended.seen), 0);
    assert_eq!(runs(&sandbox), ["-Syuw"]);
}

/// A consent whose hash is not the offer's is refused at once, compared
/// one time, and nothing runs.
#[test]
fn a_wrong_consent_hash_is_refused() {
    let sandbox = keyring_sandbox("kr-hash");
    let mut live = start(&sandbox, "key-missing");
    let (_, line) = live.wait_for("keyring_offer");
    let mut other = sha256_hex(&line);
    other.replace_range(..1, if other.starts_with('0') { "1" } else { "0" });
    live.send(&format!(
        "{{\"t\":\"keyring_consent\",\"hash\":\"{other}\"}}"
    ));
    let ended = live.finish();
    assert_ended(&sandbox, &ended, refused("hash", json!({})), 6);
    assert_eq!(runs(&sandbox), ["-Syuw"]);
}

/// A consent is single-use: the same consent again, while the keyring
/// downloads, is a message out of turn, which stops the download and
/// refuses. Nothing is installed.
#[test]
fn a_consent_is_used_once() {
    let sandbox = keyring_sandbox("kr-reuse");
    let mut live = start(&sandbox, "slow-keyring-download");
    let (_, line) = live.wait_for("keyring_offer");
    consent(&mut live, &line);
    wait_for_keyring_download(&mut live);
    consent(&mut live, &line);
    let ended = live.finish();
    assert_ended(
        &sandbox,
        &ended,
        refused("request", json!({"reason": "unexpected_message"})),
        2,
    );
    assert_eq!(runs(&sandbox), ["-Syuw", "-Sw"]);
    assert!(
        ended.seen.iter().any(|l| l.contains("interrupted")),
        "{ended:?}"
    );
}

/// The downloaded file is held to the entry's checksum through the
/// `cache/` descriptor before `-U`: another file falls back, uninstalled.
#[test]
fn the_downloaded_file_must_match_its_checksum() {
    let sandbox = keyring_sandbox("kr-sha");
    sandbox.write_fake(
        &format!("cache/{FILE}"),
        &package_file(KEYRING, "20240101-1", &["depend = pacman"]),
    );
    let mut live = start(&sandbox, "key-missing");
    let (_, line) = live.wait_for("keyring_offer");
    consent(&mut live, &line);
    let ended = live.finish();
    assert_ended(&sandbox, &ended, refused("keyring_fallback", json!({})), 6);
    assert_eq!(runs(&sandbox), ["-Syuw", "-Sw"]);
}

/// The installation question is answered `y` only when pacman's
/// `Packages (1)` is the offered version: another version gets `n` and
/// `changed`.
#[test]
fn the_install_must_list_the_offered_version() {
    let sandbox = keyring_sandbox("kr-list");
    sandbox.write_stage("keyring-install", &install_list("20260910-1"), PROCEED, 0);
    let mut live = start(&sandbox, "key-missing");
    let (_, line) = live.wait_for("keyring_offer");
    consent(&mut live, &line);
    let ended = live.finish();
    assert_ended(&sandbox, &ended, refused("changed", json!({})), 6);
    assert_eq!(sandbox.read_fake("keyring-install.replies"), "n\n");
    assert_eq!(runs(&sandbox), ["-Syuw", "-Sw", "-U"]);
}

/// The keyring install got its `y` and pacman exited 1: the helper's end
/// is what the local database shows now, read again. `local` is what the
/// stand-in does to it before exiting.
fn confirmed_then_failed(label: &str, local: &str) -> (Sandbox, Ended) {
    let sandbox = keyring_sandbox(label);
    sandbox.write_stage("keyring-install", &install_list(OFFERED), PROCEED, 1);
    if !local.is_empty() {
        sandbox.write_fake("keyring-install.local", local.as_bytes());
    }
    let mut live = start(&sandbox, "key-missing");
    let (_, line) = live.wait_for("keyring_offer");
    consent(&mut live, &line);
    let ended = live.finish();
    assert_eq!(
        sandbox.read_fake("keyring-install.replies"),
        "y\n",
        "{ended:?}"
    );
    assert_eq!(runs(&sandbox), ["-Syuw", "-Sw", "-U"], "{ended:?}");
    // Not cancellable from the install on: the terminal line follows.
    let cancellable: Vec<&String> = ended
        .seen
        .iter()
        .filter(|l| l.starts_with("{\"t\":\"cancellable\""))
        .collect();
    assert_eq!(
        cancellable,
        [
            "{\"t\":\"cancellable\",\"value\":true}",
            "{\"t\":\"cancellable\",\"value\":false}",
        ],
        "{ended:?}"
    );
    (sandbox, ended)
}

/// Installed, then pacman failed: the offered keyring is in the local
/// database (its scriptlet may have populated the keys), so the end is
/// `keyring_changed`, never the fallback.
#[test]
fn a_keyring_installed_then_failing_is_keyring_changed() {
    let (sandbox, ended) =
        confirmed_then_failed("kr-changed", &format!("-{KEYRING}\n+{KEYRING} {OFFERED}\n"));
    assert_ended(&sandbox, &ended, refused("keyring_changed", json!({})), 6);
    assert!(sandbox
        .local_entries()
        .contains(&format!("{KEYRING}-{OFFERED}")));
}

/// pacman failed after its `y` with the local database untouched: the old
/// keyring is still there, the plain fallback.
#[test]
fn a_keyring_install_failing_before_any_change_falls_back() {
    let (sandbox, ended) = confirmed_then_failed("kr-not-installed", "");
    assert_ended(&sandbox, &ended, refused("keyring_fallback", json!({})), 6);
    assert!(sandbox
        .local_entries()
        .contains(&format!("{KEYRING}-{INSTALLED}")));
}

/// pacman failed after its `y` and the local database cannot say: an entry
/// the helper refuses to read, the keyring absent (pacman stopped between
/// the old entry and the new), or at a version neither old nor offered.
/// `keyring_uncertain`, never the fallback.
#[test]
fn a_keyring_install_of_unknown_effect_is_keyring_uncertain() {
    for (label, local) in [
        ("kr-uncertain-unreadable", format!("!{KEYRING} {OFFERED}\n")),
        ("kr-uncertain-absent", format!("-{KEYRING}\n")),
        (
            "kr-uncertain-other",
            format!("-{KEYRING}\n+{KEYRING} 20270101-1\n"),
        ),
    ] {
        let (sandbox, ended) = confirmed_then_failed(label, &local);
        assert_ended(&sandbox, &ended, refused("keyring_uncertain", json!({})), 6);
    }
}

/// pacman failed after its `y` with the old keyring still there (the
/// fallback today), but `db.lck` is left behind: pacman was killed, or the
/// wait ended while it still ran, so the database may be read mid-commit.
/// `keyring_uncertain`, never the fallback.
#[test]
fn a_lock_left_behind_makes_the_keyring_install_uncertain() {
    let (sandbox, ended) = confirmed_then_failed("kr-uncertain-lock", "=lock\n");
    assert_ended(&sandbox, &ended, refused("keyring_uncertain", json!({})), 6);
    assert!(sandbox.at("/var/lib/pacman/db.lck").exists());
    assert!(sandbox
        .local_entries()
        .contains(&format!("{KEYRING}-{INSTALLED}")));
}

/// `cancel`, end of file, `SIGTERM` or `SIGHUP` while the offer waits:
/// `cancelled`, exit 8, nothing run for the keyring.
#[test]
fn cancel_while_the_offer_waits() {
    type Cancel = fn(&mut Live);
    let ways: [(&str, Cancel); 4] = [
        ("message", |live| live.send("{\"t\":\"cancel\"}")),
        ("eof", |live| live.close_stdin()),
        ("term", |live| live.signal(Signal::TERM)),
        ("hup", |live| live.signal(Signal::HUP)),
    ];
    for (label, cancel) in ways {
        let sandbox = keyring_sandbox(&format!("kr-cancel-offer-{label}"));
        let mut live = start(&sandbox, "cancel");
        live.wait_for("keyring_offer");
        cancel(&mut live);
        let ended = live.finish();
        assert_ended(&sandbox, &ended, json!({"t": "cancelled"}), 8);
        assert_eq!(runs(&sandbox), ["-Syuw"], "{label}");
    }
}

/// The keyring download is cancellable like any download: interrupted,
/// `cancelled`, nothing installed.
#[test]
fn cancel_during_the_keyring_download() {
    let sandbox = keyring_sandbox("kr-cancel-download");
    let mut live = start(&sandbox, "slow-keyring-download");
    let (_, line) = live.wait_for("keyring_offer");
    consent(&mut live, &line);
    wait_for_keyring_download(&mut live);
    live.send("{\"t\":\"cancel\"}");
    let ended = live.finish();
    assert_ended(&sandbox, &ended, json!({"t": "cancelled"}), 8);
    assert_eq!(runs(&sandbox), ["-Syuw", "-Sw"]);
}

/// The keyring's line is held to the protected list before anything is
/// offered: here `core` is outside the keyring's group, so updating it
/// from there is refused, `protected`.
#[test]
fn the_keyring_line_is_held_to_the_protected_list() {
    let sandbox = keyring_sandbox("kr-protected");
    let list = sandbox.at("/usr/lib/hyprnux-store/protected-packages.json");
    let text = std::fs::read_to_string(&list).unwrap().replace(
        "\"ARCH\": [\"core\", \"extra\", \"core-testing\", \"extra-testing\"]",
        "\"ARCH\": [\"extra\"]",
    );
    assert!(text.contains("\"ARCH\": [\"extra\"]"));
    std::fs::write(&list, text).unwrap();
    let live = start(&sandbox, "protected");
    let ended = live.finish();
    assert_ended(
        &sandbox,
        &ended,
        refused(
            "protected",
            json!({"name": "archlinux-keyring", "route": "other_repository"}),
        ),
        5,
    );
    assert_eq!(offers(&ended.seen), 0);
    assert_eq!(runs(&sandbox), ["-Syuw"]);
}

/// The keyring install's `systemd-run` client killed by a `SIGTERM` the
/// helper ignores, while the runner holds `<id>/` (pacman held at its
/// question): the helper waits for the runner to let go, `<id>/` there
/// meanwhile, then reads the end it wrote in `<id>/keyring.json`
/// (installed, not settled as if the unit were cut), makes its run lock
/// shared again, and the transaction goes on to its commit in a new unit.
#[test]
fn a_dead_client_is_not_the_end_of_the_keyring_install() {
    let sandbox = keyring_sandbox("kr-client-dies");
    sandbox.write_fake("client-dies", b"");
    sandbox.gate("keyring-install.gate");
    let mut live = start(&sandbox, "key-missing");
    let (accepted, _) = live.wait_for("accepted");
    let id = accepted["id"].as_str().unwrap().to_string();
    let (_, line) = live.wait_for("keyring_offer");
    consent(&mut live, &line);
    loop {
        let (value, _) = live.wait_for("line");
        if value["text"] == "loading packages..." {
            break;
        }
    }
    let pid: i32 = sandbox
        .wait_for_fake("systemd-run.pid")
        .trim()
        .parse()
        .unwrap();
    assert!(
        live.family().iter().any(|member| member.pid == pid),
        "{pid} is not of the helper's family"
    );
    rustix::process::kill_process(rustix::process::Pid::from_raw(pid).unwrap(), Signal::TERM)
        .unwrap();
    let waited = live.wait_for_stderr("returned while the unit's runner still holds");
    let folder_there = sandbox.at(&format!("/run/hyprnux-store/{id}")).is_dir();
    let early = live.lines_so_far();
    sandbox.open_gate("keyring-install.gate");
    assert!(
        waited,
        "the helper did not wait for the runner: it sent {early:?}, <id>/ there: {folder_there}"
    );
    assert!(folder_there, "<id>/ removed while the runner held it");
    let (outcome, outcome_line) = live.wait_for("outcome");
    assert_eq!(outcome["plan"][0]["name"], "tree");
    assert_eq!(sandbox.read_fake("keyring-install.replies"), "y\n");
    live.send(&format!(
        "{{\"t\":\"confirm\",\"hash\":\"{}\"}}",
        sha256_hex(&outcome_line)
    ));
    let ended = live.finish();
    assert_eq!(
        ended.last(),
        json!({"t": "result", "status": "done", "changed": ["tree"], "pacnew": [],
               "hook_failures": [], "store_updated": false}),
        "{ended:?}"
    );
    assert_eq!(ended.code, Some(0), "{ended:?}");
    assert!(!ended.stderr.contains("left no end"), "{ended:?}");
    assert_eq!(
        runs(&sandbox),
        ["-Syuw", "-Sw", "-U", "-Syuw", "-Sup", "-Su"]
    );
    assert_eq!(sandbox.run_entries(), vec![format!("{id}.json")]);
}

// ---------------------------------------------------------------------------
// The keyring repair (docs/privileged-helper.md section 7, step 4b): the
// download stops on a missing key while `archlinux-keyring` is already
// current. `fake-pacman-key`, `fake-gpg` and the check's stand-in take the
// store's exact argvs only and log every run first.

const HYPRNUX_KEYRING: &str = "hyprnux-keyring";
const HYPRNUX_VERSION: &str = "20260101-1";
const ARCH_TRUSTED: [&str; 2] = [
    "4AA4767BBC9C4B1D18AE28B77F2D434B9741E8AC",
    "D8AFDDA07A5B6EDFA7D8CCDAD6D055F927843F1C",
];
const ARCH_REVOKED: &str = "5357F3B111688D88C1F1AAAD7356C2B4A0F7E3C1";
const HYPRNUX_TRUSTED: &str = "BF3FA18AE63F226028A83A2E3DA59F85B9821E2C";
/// The populate the store runs: Arch's keys and Hyprnux's.
const POPULATE: &str = "--populate archlinux hyprnux \n";

/// Writes `path` (as on the system) with `mode`, its folder made first.
fn write_mode(sandbox: &Sandbox, path: &str, data: &[u8], mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let file = sandbox.at(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, data).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn chmod(sandbox: &Sandbox, path: &str, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(sandbox.at(path), std::fs::Permissions::from_mode(mode)).unwrap();
}

fn arch_trusted() -> String {
    ARCH_TRUSTED
        .iter()
        .map(|fpr| format!("{fpr}:4:\n"))
        .collect()
}

/// A sandbox where the first download stops on a missing key, `core`
/// lists `archlinux-keyring` at the installed version (nothing newer to
/// offer), both key packages are installed with their files, pacman's
/// keyring is set up, and the second download and the plan of
/// `extra/tree` are clean.
fn repair_sandbox(label: &str) -> Sandbox {
    let sandbox = Sandbox::new(label);
    let package = package_file(KEYRING, INSTALLED, &["depend = pacman"]);
    let fields = format!(
        "%FILENAME%\n{KEYRING}-{INSTALLED}-any.pkg.tar.zst\n\n%SHA256SUM%\n{}\n\n\
         %PGPSIG%\n{}\n\n%DEPENDS%\npacman\n\n",
        sha256_bytes_hex(&package),
        pgpsig()
    );
    sandbox.write_sync_db(
        "core",
        &[
            SyncPkg::new(KEYRING, INSTALLED, package.len() as u64).with_fields(&fields),
            SyncPkg::new("pacman", "7.1.0-1", 900_000),
        ],
    );
    sandbox.write_sync_db("extra", &[SyncPkg::new("tree", "2.3.2-1", 44562)]);
    sandbox.install_local(KEYRING, INSTALLED);
    sandbox.install_local(HYPRNUX_KEYRING, HYPRNUX_VERSION);
    sandbox.install_local("pacman", "7.1.0-1");
    sandbox.write_stage("download.1", KEY_STDOUT, KEY_STDERR, 1);
    sandbox.write_stage("download.2", DOWNLOAD_TREE, "", 0);
    sandbox.write_stage("integrity", "", "", 0);
    plan_and_commit(&sandbox);
    // pacman's keyring, set up: a public keyring and the local master key.
    write_mode(
        &sandbox,
        "/etc/pacman.d/gnupg/pubring.kbx",
        b"stand-in",
        0o644,
    );
    write_mode(
        &sandbox,
        "/etc/pacman.d/gnupg/private-keys-v1.d/0123.key",
        b"stand-in",
        0o600,
    );
    chmod(&sandbox, "/etc/pacman.d/gnupg/private-keys-v1.d", 0o700);
    // The key packages' files.
    let keyrings = "/usr/share/pacman/keyrings";
    write_mode(
        &sandbox,
        &format!("{keyrings}/archlinux.gpg"),
        b"arch keys",
        0o644,
    );
    write_mode(
        &sandbox,
        &format!("{keyrings}/archlinux-trusted"),
        arch_trusted().as_bytes(),
        0o644,
    );
    write_mode(
        &sandbox,
        &format!("{keyrings}/archlinux-revoked"),
        format!("{ARCH_REVOKED}\n").as_bytes(),
        0o644,
    );
    write_mode(
        &sandbox,
        &format!("{keyrings}/hyprnux.gpg"),
        b"hyprnux keys",
        0o644,
    );
    write_mode(
        &sandbox,
        &format!("{keyrings}/hyprnux-trusted"),
        format!("# Hyprnux\n{HYPRNUX_TRUSTED}:3:\n").as_bytes(),
        0o644,
    );
    write_mode(&sandbox, &format!("{keyrings}/hyprnux-revoked"), b"", 0o644);
    for folder in [
        "/etc",
        "/etc/pacman.d",
        "/etc/pacman.d/gnupg",
        "/usr/share",
        "/usr/share/pacman",
        keyrings,
    ] {
        chmod(&sandbox, folder, 0o755);
    }
    sandbox
}

fn file_sha(sandbox: &Sandbox, path: &str) -> String {
    sha256_bytes_hex(&std::fs::read(sandbox.at(path)).unwrap())
}

/// The offer `repair_sandbox` makes for transaction `id`, `key` its key.
fn expected_repair_offer(sandbox: &Sandbox, id: &str, key: Value) -> Value {
    let keyrings = "/usr/share/pacman/keyrings";
    let files = |name: &str| {
        json!({
            "gpg": file_sha(sandbox, &format!("{keyrings}/{name}.gpg")),
            "trusted": file_sha(sandbox, &format!("{keyrings}/{name}-trusted")),
            "revoked": file_sha(sandbox, &format!("{keyrings}/{name}-revoked")),
        })
    };
    json!({
        "t": "keyring_repair_offer",
        "id": id,
        "key": key,
        "keyrings": [
            {"name": "archlinux", "package": KEYRING, "version": INSTALLED,
             "files": files("archlinux"), "trusted": ARCH_TRUSTED},
            {"name": "hyprnux", "package": HYPRNUX_KEYRING, "version": HYPRNUX_VERSION,
             "files": files("hyprnux"), "trusted": [HYPRNUX_TRUSTED]},
        ],
        "commands": [["/usr/bin/pacman-key", "--populate", "archlinux", "hyprnux"]],
    })
}

fn repair_offers(lines: &[String]) -> usize {
    lines
        .iter()
        .filter(|line| line.starts_with("{\"t\":\"keyring_repair_offer\""))
        .count()
}

fn cancellables(lines: &[String]) -> Vec<&str> {
    lines
        .iter()
        .filter(|l| l.starts_with("{\"t\":\"cancellable\""))
        .map(String::as_str)
        .collect()
}

const TRUE: &str = "{\"t\":\"cancellable\",\"value\":true}";
const FALSE: &str = "{\"t\":\"cancellable\",\"value\":false}";

/// The `gpg` runs' throwaway folders, in order, the id left out.
fn gpg_homes(sandbox: &Sandbox, id: &str) -> Vec<String> {
    sandbox
        .read_fake("gpg.log")
        .lines()
        .map(|line| {
            let fields: Vec<&str> = line.split(' ').collect();
            assert_eq!(fields[0], "--homedir", "{line}");
            format!(
                "{} {}",
                fields[1].replace(id, "<id>"),
                fields[8].trim_start_matches("/usr/share/pacman/keyrings/")
            )
        })
        .collect()
}

const CHECKS: &str = "/etc/pacman.d/gnupg /usr/share/pacman/keyrings archlinux \n\
                      /etc/pacman.d/gnupg /usr/share/pacman/keyrings hyprnux \n";

/// The repair, to its consent: the offer, then the consent with its hash.
fn repair_to_consent(sandbox: &Sandbox, mode: &str) -> (Live, String) {
    let mut live = start(sandbox, mode);
    let (accepted, _) = live.wait_for("accepted");
    let id = accepted["id"].as_str().unwrap().to_string();
    let (_, line) = live.wait_for("keyring_repair_offer");
    consent(&mut live, &line);
    (live, id)
}

/// `keyring-repair-ok`: the missing key while `archlinux-keyring` is
/// current makes one repair offer (no keyring offer): the key, both key
/// packages with their versions, their files' checksums and trusted
/// primary keys, and the one populate. Before the consent only the reads
/// ran (`-Qkk`, `gpg --show-keys` in the helper's throwaway folder); after
/// it, in the unit, not cancellable, the runner checks everything again
/// (its own folder), runs the populate under `db.lck`, then the check of
/// each key package, lets go of the lock, and the download runs again to
/// the outcome and the commit. Fails if the repair never runs, runs before
/// the consent, or runs anything else.
#[test]
fn repair_ok_reloads_the_keys_then_downloads_again() {
    let sandbox = repair_sandbox("krr-ok");
    let mut live = start(&sandbox, "keyring-repair-ok");
    let (accepted, _) = live.wait_for("accepted");
    let id = accepted["id"].as_str().unwrap().to_string();
    let (offer, line) = live.wait_for("keyring_repair_offer");
    assert_eq!(
        offer,
        expected_repair_offer(&sandbox, &id, json!({"id": KEY_ID, "uid": KEY_UID}))
    );
    // Before the consent: reads only.
    assert_eq!(runs(&sandbox), ["-Syuw", "-Qkk"]);
    assert_eq!(sandbox.read_fake("pacman-key.log"), "");
    assert_eq!(sandbox.read_fake("keyring-check.log"), "");
    assert_eq!(
        gpg_homes(&sandbox, &id),
        [
            "/run/hyprnux-store/<id>/gpg-helper archlinux.gpg",
            "/run/hyprnux-store/<id>/gpg-helper hyprnux.gpg",
        ]
    );
    assert!(!sandbox.at("/var/lib/pacman/db.lck").exists());

    consent(&mut live, &line);
    let (outcome, outcome_line) = live.wait_for("outcome");
    assert_eq!(outcome["plan"][0]["name"], "tree");
    assert_eq!(runs(&sandbox), ["-Syuw", "-Qkk", "-Qkk", "-Syuw", "-Sup"]);
    assert_eq!(sandbox.read_fake("pacman-key.log"), POPULATE);
    assert!(sandbox.at("/fake/populate.done").exists());
    assert_eq!(sandbox.read_fake("keyring-check.log"), CHECKS);
    assert_eq!(
        gpg_homes(&sandbox, &id),
        [
            "/run/hyprnux-store/<id>/gpg-helper archlinux.gpg",
            "/run/hyprnux-store/<id>/gpg-helper hyprnux.gpg",
            "/run/hyprnux-store/<id>/gpg-runner archlinux.gpg",
            "/run/hyprnux-store/<id>/gpg-runner hyprnux.gpg",
        ]
    );
    assert_eq!(
        sandbox.read_fake("systemd-run.log").lines().count(),
        1,
        "the repair ran in the unit"
    );
    assert!(!sandbox.at("/var/lib/pacman/db.lck").exists());
    assert_eq!(cancellables(&live.seen), [TRUE, FALSE, TRUE]);
    let at = |text: &str| live.seen.iter().position(|l| l.contains(text)).unwrap();
    assert!(at("keyring_repair_offer") < at(FALSE));
    assert!(at(FALSE) < at("Total Download Size:  0.04 MiB"));
    assert_eq!((offers(&live.seen), repair_offers(&live.seen)), (0, 1));

    live.send(&format!(
        "{{\"t\":\"confirm\",\"hash\":\"{}\"}}",
        sha256_hex(&outcome_line)
    ));
    let ended = live.finish();
    assert_eq!(
        ended.last(),
        json!({"t": "result", "status": "done", "changed": ["tree"], "pacnew": [],
               "hook_failures": [], "store_updated": false}),
        "{ended:?}"
    );
    assert_eq!(ended.code, Some(0), "{ended:?}");
    assert_eq!(sandbox.read_fake("pacman-key.log"), POPULATE);
    assert_eq!(sandbox.run_entries(), vec![format!("{id}.json")]);
}

/// The longest run of hexadecimal digits in `text`.
fn hex_run(text: &str) -> usize {
    text.split(|c: char| !c.is_ascii_hexdigit())
        .map(str::len)
        .max()
        .unwrap_or(0)
}

/// A hostile key: its id the end of a trusted fingerprint, its uid
/// options and a fingerprint. Nothing of it, and no key id or fingerprint
/// at all, reaches any root argv: the populate is the constant, `gpg` and
/// the check name only fixed paths (and the run's own folder), `-Qkk` the
/// two package names. Fails if any argv is built from the key or the files.
#[test]
fn no_key_id_or_fingerprint_reaches_an_argv() {
    let hostile_id = &HYPRNUX_TRUSTED[24..];
    let hostile_uid = format!("--recv-keys {HYPRNUX_TRUSTED} --init --lsign-key");
    let sandbox = repair_sandbox("krr-hostile");
    sandbox.write_stage(
        "download.1",
        &KEY_STDOUT.replace(
            &format!("{KEY_ID}, \"{KEY_UID}\""),
            &format!("{hostile_id}, \"{hostile_uid}\""),
        ),
        KEY_STDERR,
        1,
    );
    let mut live = start(&sandbox, "keyring-repair-ok");
    let (accepted, _) = live.wait_for("accepted");
    let id = accepted["id"].as_str().unwrap().to_string();
    let (offer, line) = live.wait_for("keyring_repair_offer");
    assert_eq!(offer["key"], json!({"id": hostile_id, "uid": hostile_uid}));
    assert_eq!(
        offer["commands"],
        json!([["/usr/bin/pacman-key", "--populate", "archlinux", "hyprnux"]])
    );
    consent(&mut live, &line);
    live.wait_for("outcome");
    assert_eq!(sandbox.read_fake("pacman-key.log"), POPULATE);
    let mut argvs: Vec<String> = Vec::new();
    for log in ["pacman-key.log", "gpg.log", "keyring-check.log"] {
        argvs.extend(sandbox.read_fake(log).lines().map(str::to_string));
    }
    argvs.extend(
        sandbox
            .read_fake("pacman.log")
            .lines()
            .filter(|line| line.contains("-Qkk"))
            .map(str::to_string),
    );
    assert_eq!(argvs.len(), 1 + 4 + 2 + 2, "{argvs:?}");
    for argv in argvs {
        let argv = argv.replace(&id, "<id>");
        for word in argv.split(' ') {
            assert!(hex_run(word) < 16, "{argv}");
            assert!(
                ![
                    "--recv-keys",
                    "--init",
                    "--lsign-key",
                    "--import",
                    "--keyserver"
                ]
                .contains(&word),
                "{argv}"
            );
        }
        assert!(!argv.contains(hostile_id), "{argv}");
    }
}

/// `keyring-repair-tampered`: `pacman -Qkk` finds a key package's file
/// changed (exit 1). Nothing is offered or run for the keys:
/// `keyring_files`, exit 6.
#[test]
fn a_changed_key_package_file_blocks_before_the_offer() {
    let sandbox = repair_sandbox("krr-tampered");
    let ended = start(&sandbox, "keyring-repair-tampered").finish();
    assert_ended(&sandbox, &ended, refused("keyring_files", json!({})), 6);
    assert_eq!((offers(&ended.seen), repair_offers(&ended.seen)), (0, 0));
    assert_eq!(runs(&sandbox), ["-Syuw", "-Qkk"]);
    assert_eq!(sandbox.read_fake("gpg.log"), "");
    assert_eq!(sandbox.read_fake("pacman-key.log"), "");
}

/// A key file the store cannot trust blocks before the offer,
/// `keyring_files`, nothing run for the keys: a trusted line that is not
/// `<40 upper hex>:<the package's trust>:`, a list with no key or too many
/// lines, a revoked line that is no fingerprint, a key both trusted and
/// revoked, and a file that is a link, writable by others or not a file.
#[test]
fn a_key_file_off_its_shape_blocks_before_the_offer() {
    type Spoil = fn(&Sandbox);
    fn trusted(sandbox: &Sandbox, text: &str) {
        write_mode(
            sandbox,
            "/usr/share/pacman/keyrings/hyprnux-trusted",
            text.as_bytes(),
            0o644,
        )
    }
    let ways: [(&str, Spoil); 12] = [
        ("lower", |s| {
            trusted(s, &format!("{}:3:\n", HYPRNUX_TRUSTED.to_lowercase()))
        }),
        ("trust", |s| trusted(s, &format!("{HYPRNUX_TRUSTED}:4:\n"))),
        ("field", |s| trusted(s, &format!("{HYPRNUX_TRUSTED}:3:x\n"))),
        ("short", |s| {
            trusted(s, &format!("{}:3:\n", &HYPRNUX_TRUSTED[1..]))
        }),
        ("empty", |s| trusted(s, "# no key\n\n")),
        ("long", |s| {
            let lines: String = (0..65).map(|n| format!("{:040X}:3:\n", n + 1)).collect();
            trusted(s, &lines)
        }),
        ("twice", |s| {
            trusted(s, &format!("{HYPRNUX_TRUSTED}:3:\n{HYPRNUX_TRUSTED}:3:\n"))
        }),
        ("revoked", |s| {
            write_mode(
                s,
                "/usr/share/pacman/keyrings/archlinux-revoked",
                b"not a fingerprint\n",
                0o644,
            )
        }),
        ("both", |s| {
            write_mode(
                s,
                "/usr/share/pacman/keyrings/archlinux-revoked",
                format!("{}\n", ARCH_TRUSTED[1]).as_bytes(),
                0o644,
            )
        }),
        ("link", |s| {
            let file = s.at("/usr/share/pacman/keyrings/hyprnux-trusted");
            let elsewhere = s.at("/usr/share/pacman/hyprnux-trusted.real");
            std::fs::rename(&file, &elsewhere).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
        }),
        ("writable", |s| {
            chmod(s, "/usr/share/pacman/keyrings/archlinux-trusted", 0o664)
        }),
        ("folder", |s| {
            let file = s.at("/usr/share/pacman/keyrings/hyprnux.gpg");
            std::fs::remove_file(&file).unwrap();
            std::fs::create_dir(&file).unwrap();
        }),
    ];
    for (label, spoil) in ways {
        let sandbox = repair_sandbox(&format!("krr-file-{label}"));
        spoil(&sandbox);
        let ended = start(&sandbox, "keyring-repair-ok").finish();
        assert_ended(&sandbox, &ended, refused("keyring_files", json!({})), 6);
        assert_eq!(repair_offers(&ended.seen), 0, "{label}");
        assert_eq!(sandbox.read_fake("pacman-key.log"), "", "{label}");
        assert_eq!(sandbox.read_fake("keyring-check.log"), "", "{label}");
        assert_eq!(runs(&sandbox), ["-Syuw", "-Qkk"], "{label}");
    }
}

/// `keyring-repair-subkey`: a trusted fingerprint is a subkey in the
/// shipped key file (the populate would sign it as a primary key's
/// trust). Refused, `keyring_files`, before the offer: `pacman-key`
/// never runs.
#[test]
fn a_trusted_subkey_is_refused_before_the_offer() {
    let sandbox = repair_sandbox("krr-subkey");
    let ended = start(&sandbox, "keyring-repair-subkey").finish();
    assert_ended(&sandbox, &ended, refused("keyring_files", json!({})), 6);
    assert_eq!(repair_offers(&ended.seen), 0);
    assert_eq!(sandbox.read_fake("pacman-key.log"), "");
    assert_eq!(sandbox.read_fake("gpg.log").lines().count(), 1);
    // A key the shipped file does not hold at all: the same.
    let sandbox = repair_sandbox("krr-absent");
    sandbox.write_fake("show-hyprnux.txt", b"");
    let ended = start(&sandbox, "keyring-repair-ok").finish();
    assert_ended(&sandbox, &ended, refused("keyring_files", json!({})), 6);
    assert_eq!(sandbox.read_fake("pacman-key.log"), "");
}

/// pacman's keyring not set up (no public keyring, or no local master
/// key), or `hyprnux-keyring` not installed: no repair, the plain
/// fallback, and nothing run: `pacman-key --init` is never the store's.
#[test]
fn no_keyring_to_repair_falls_back_and_never_inits() {
    type Spoil = fn(&Sandbox);
    let ways: [(&str, Spoil); 4] = [
        ("no-pubring", |s| {
            std::fs::remove_file(s.at("/etc/pacman.d/gnupg/pubring.kbx")).unwrap()
        }),
        ("empty-pubring", |s| {
            write_mode(s, "/etc/pacman.d/gnupg/pubring.kbx", b"", 0o644)
        }),
        ("no-master-key", |s| {
            std::fs::remove_file(s.at("/etc/pacman.d/gnupg/private-keys-v1.d/0123.key")).unwrap()
        }),
        ("no-hyprnux-keyring", |s| {
            helper_support::remove_tree(&s.at(&format!(
                "/var/lib/pacman/local/{HYPRNUX_KEYRING}-{HYPRNUX_VERSION}"
            )))
        }),
    ];
    for (label, spoil) in ways {
        let sandbox = repair_sandbox(&format!("krr-none-{label}"));
        spoil(&sandbox);
        let ended = start(&sandbox, "keyring-repair-ok").finish();
        assert_ended(&sandbox, &ended, refused("keyring_fallback", json!({})), 6);
        assert_eq!(repair_offers(&ended.seen), 0, "{label}");
        assert_eq!(runs(&sandbox), ["-Syuw"], "{label}");
        assert_eq!(sandbox.read_fake("pacman-key.log"), "", "{label}");
        assert_eq!(sandbox.read_fake("gpg.log"), "", "{label}");
    }
}

/// The check after the populate still finds a problem (a finding on
/// stdout with exit 0, or an exit that is not 0): the repair failed,
/// `keyring_uncertain`, no second try and no download again. `db.lck` is
/// let go.
#[test]
fn a_failing_check_after_the_populate_is_keyring_uncertain() {
    for (label, mode, status) in [
        ("finding", "keyring-repair-still-broken", None),
        ("exit", "keyring-repair-ok", Some("1\n")),
    ] {
        let sandbox = repair_sandbox(&format!("krr-check-{label}"));
        if let Some(status) = status {
            sandbox.write_fake("check-archlinux.status", status.as_bytes());
        }
        let (live, _) = repair_to_consent(&sandbox, mode);
        let ended = live.finish();
        assert_ended(&sandbox, &ended, refused("keyring_uncertain", json!({})), 6);
        assert_eq!(sandbox.read_fake("pacman-key.log"), POPULATE, "{label}");
        assert_eq!(
            sandbox.read_fake("keyring-check.log"),
            "/etc/pacman.d/gnupg /usr/share/pacman/keyrings archlinux \n",
            "{label}"
        );
        assert_eq!(runs(&sandbox), ["-Syuw", "-Qkk", "-Qkk"], "{label}");
        assert_eq!(cancellables(&ended.seen), [TRUE, FALSE], "{label}");
        assert!(!sandbox.at("/var/lib/pacman/db.lck").exists(), "{label}");
    }
}

/// The populate exits 1, or stays silent past the runner's watchdog (here
/// 300 ms for its 120 s): the keys may have changed, `keyring_uncertain`,
/// never the fallback, and no check after it.
#[test]
fn a_populate_that_fails_or_hangs_is_keyring_uncertain() {
    let sandbox = repair_sandbox("krr-populate-fails");
    let (live, _) = repair_to_consent(&sandbox, "keyring-repair-populate-fails");
    let ended = live.finish();
    assert_ended(&sandbox, &ended, refused("keyring_uncertain", json!({})), 6);
    assert_eq!(sandbox.read_fake("pacman-key.log"), POPULATE);
    assert_eq!(sandbox.read_fake("keyring-check.log"), "");
    assert!(!sandbox.at("/var/lib/pacman/db.lck").exists());

    let sandbox = repair_sandbox("krr-populate-hangs");
    sandbox.write_fake("watchdog-ms", b"300\n");
    let (live, _) = repair_to_consent(&sandbox, "keyring-repair-slow");
    let consented = std::time::Instant::now();
    let ended = live.finish_within(std::time::Duration::from_secs(30));
    assert!(consented.elapsed() >= std::time::Duration::from_millis(300));
    assert_ended(&sandbox, &ended, refused("keyring_uncertain", json!({})), 6);
    assert_eq!(sandbox.read_fake("pacman-key.log"), POPULATE);
    assert!(!sandbox.at("/fake/populate.done").exists());
    assert_eq!(sandbox.read_fake("keyring-check.log"), "");
}

/// What the runner reads is not what was offered (a key file changed
/// between the offer and the consent): its offer, sealed again, differs
/// from the line consented to, `changed`, and nothing is run for the keys.
#[test]
fn files_changed_after_the_offer_are_changed() {
    type Spoil = fn(&Sandbox);
    let ways: [(&str, Spoil); 2] = [
        ("trusted", |s| {
            write_mode(
                s,
                "/usr/share/pacman/keyrings/hyprnux-trusted",
                format!("{HYPRNUX_TRUSTED}:3:\n{}:3:\n", ARCH_TRUSTED[0]).as_bytes(),
                0o644,
            )
        }),
        ("gpg", |s| {
            write_mode(
                s,
                "/usr/share/pacman/keyrings/archlinux.gpg",
                b"other",
                0o644,
            )
        }),
    ];
    for (label, spoil) in ways {
        let sandbox = repair_sandbox(&format!("krr-changed-{label}"));
        let mut live = start(&sandbox, "keyring-repair-ok");
        let (_, line) = live.wait_for("keyring_repair_offer");
        spoil(&sandbox);
        consent(&mut live, &line);
        let ended = live.finish();
        assert_ended(&sandbox, &ended, refused("changed", json!({})), 6);
        assert_eq!(sandbox.read_fake("pacman-key.log"), "", "{label}");
        assert_eq!(sandbox.read_fake("keyring-check.log"), "", "{label}");
        assert_eq!(runs(&sandbox), ["-Syuw", "-Qkk", "-Qkk"], "{label}");
        assert!(!sandbox.at("/var/lib/pacman/db.lck").exists(), "{label}");
    }
}

/// `keyring-repair-locked`: pacman's `db.lck` is there when the runner
/// starts (another pacman runs). The exclusive create fails: `locked`,
/// nothing read again or run, and the other's lock is left as it was.
#[test]
fn a_held_pacman_lock_is_locked() {
    let sandbox = repair_sandbox("krr-locked");
    let (live, _) = repair_to_consent(&sandbox, "keyring-repair-locked");
    let ended = live.finish();
    assert_ended(&sandbox, &ended, refused("locked", json!({})), 6);
    assert_eq!(sandbox.read_fake("pacman-key.log"), "");
    assert_eq!(runs(&sandbox), ["-Syuw", "-Qkk"]);
    assert!(sandbox.at("/var/lib/pacman/db.lck").exists());
}

/// After the repair the download stops on a key again: one attempt per
/// transaction, the plain fallback, one repair offer and one populate.
#[test]
fn a_second_missing_key_after_the_repair_falls_back() {
    let sandbox = repair_sandbox("krr-again");
    sandbox.write_stage("download.2", KEY_STDOUT, KEY_STDERR, 1);
    let (live, _) = repair_to_consent(&sandbox, "keyring-repair-ok");
    let ended = live.finish();
    assert_ended(&sandbox, &ended, refused("keyring_fallback", json!({})), 6);
    assert_eq!((offers(&ended.seen), repair_offers(&ended.seen)), (0, 1));
    assert_eq!(sandbox.read_fake("pacman-key.log"), POPULATE);
    assert_eq!(runs(&sandbox), ["-Syuw", "-Qkk", "-Qkk", "-Syuw"]);
}

/// The consent is bound to the offer's hash, compared once: another hash
/// is refused, `hash`, nothing run for the keys. A cancel, or the end of
/// stdin, while the offer waits: `cancelled`, exit 8, nothing run. The
/// consent is single-use: the same line again after the repair is a
/// message out of turn, refused.
#[test]
fn the_repair_consent_is_bound_once_to_its_offer() {
    let sandbox = repair_sandbox("krr-hash");
    let mut live = start(&sandbox, "keyring-repair-ok");
    let (_, line) = live.wait_for("keyring_repair_offer");
    let mut other = sha256_hex(&line);
    other.replace_range(..1, if other.starts_with('0') { "1" } else { "0" });
    live.send(&format!(
        "{{\"t\":\"keyring_consent\",\"hash\":\"{other}\"}}"
    ));
    let ended = live.finish();
    assert_ended(&sandbox, &ended, refused("hash", json!({})), 6);
    assert_eq!(sandbox.read_fake("pacman-key.log"), "");
    assert_eq!(sandbox.read_fake("systemd-run.log"), "");

    type Cancel = fn(&mut Live);
    let ways: [(&str, Cancel); 3] = [
        ("message", |live| live.send("{\"t\":\"cancel\"}")),
        ("eof", |live| live.close_stdin()),
        ("term", |live| live.signal(Signal::TERM)),
    ];
    for (label, cancel) in ways {
        let sandbox = repair_sandbox(&format!("krr-cancel-{label}"));
        let mut live = start(&sandbox, "keyring-repair-ok");
        live.wait_for("keyring_repair_offer");
        cancel(&mut live);
        let ended = live.finish();
        assert_ended(&sandbox, &ended, json!({"t": "cancelled"}), 8);
        assert_eq!(sandbox.read_fake("pacman-key.log"), "", "{label}");
        assert_eq!(runs(&sandbox), ["-Syuw", "-Qkk"], "{label}");
    }

    let sandbox = repair_sandbox("krr-reuse");
    let mut live = start(&sandbox, "keyring-repair-ok");
    let (_, line) = live.wait_for("keyring_repair_offer");
    consent(&mut live, &line);
    consent(&mut live, &line);
    let ended = live.finish();
    assert_ended(
        &sandbox,
        &ended,
        refused("request", json!({"reason": "unexpected_message"})),
        2,
    );
    assert_eq!(sandbox.read_fake("pacman-key.log"), POPULATE);
    assert_eq!(repair_offers(&ended.seen), 1);
}

/// An app of protocol 1 (before `keyring_repair_offer`) is refused at its
/// `hello`, before anything runs: the open app asks for a restart.
#[test]
fn a_protocol_1_app_is_refused_at_hello() {
    let sandbox = repair_sandbox("krr-hello-1");
    let mut live = sandbox.live(INSTALL, "keyring-repair-ok");
    live.send("{\"t\":\"hello\",\"protocol\":1}");
    let ended = live.finish();
    assert_eq!(
        ended.last(),
        refused("protocol", json!({"helper_protocol": 2, "app_protocol": 1})),
        "{ended:?}"
    );
    assert_eq!(ended.code, Some(3), "{ended:?}");
    assert_eq!(sandbox.read_fake("pacman.log"), "");
}
