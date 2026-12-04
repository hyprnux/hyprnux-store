//! The root helper's transaction (docs/privileged-helper.md section 7), run
//! by `fake-pkexec` against a sandbox with `fake-pacman`: the download step,
//! the helper's own databases, the root plan, the outcome and its hash,
//! cancellation, the checks made again after `confirm`, and the commit run
//! by the commit runner in the transient unit (`fake-systemd-run` and
//! `fake-systemd-inhibit`): its lock, databases, guard, watchdog and
//! result.
//!
//! Debug builds only: `fake-pkexec` refuses a release helper.
#![cfg(debug_assertions)]

mod helper_support;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use rustix::process::Signal;
use serde_json::{json, Value};

use helper_support::{sha256_hex, Ended, Live, Member, Sandbox, SyncPkg};

const INSTALL: &str = "/usr/lib/hyprnux-store/hyprnux-store-helper-install";
const REMOVE: &str = "/usr/lib/hyprnux-store/hyprnux-store-helper-remove";
const UPDATE: &str = "/usr/lib/hyprnux-store/hyprnux-store-helper-update";

/// The recorded download of `extra/tree` on an up-to-date system (pacman
/// 7.1, table layout).
const DOWNLOAD_TREE: &str =
    include_str!("fixtures/pacman/questions/real/clean-uptodate.w-private.stdout.txt");
/// The recorded download that stopped on a key import.
const DOWNLOAD_KEY: &str =
    include_str!("fixtures/pacman/questions/real/import-key.w-private.stdout.txt");

/// A download in the list layout, listing `packages` (`name-version`).
fn download_listing(packages: &[&str], before: &str) -> String {
    format!(
        ":: Synchronizing package databases...\n core downloading...\n extra downloading...\n\
         :: Starting full system upgrade...\n{before}resolving dependencies...\n\
         looking for conflicting packages...\n\nPackages ({}) {}\n\n\
         Total Download Size:   0.10 MiB\n\n:: Proceed with download? [Y/n] \n\
         :: Retrieving packages...\nchecking keyring...\nchecking package integrity...\n",
        packages.len(),
        packages.join("  ")
    )
}

/// The installation question and the removal question, as pacman 7.1
/// writes them on stderr.
const PROCEED: &str = ":: Proceed with installation? [Y/n] ";
const PROCEED_REMOVE: &str = ":: Do you want to remove these packages? [Y/n] ";

/// A commit's stdout up to its question, listing `packages`
/// (`name-version`), in the list layout.
fn commit_listing(packages: &[&str]) -> String {
    format!(
        ":: Starting full system upgrade...\nresolving dependencies...\n\
         looking for conflicting packages...\n\nPackages ({}) {}\n\n\
         Total Installed Size:  0.09 MiB\n\n",
        packages.len(),
        packages.join("  ")
    )
}

/// What the recorded commit of `extra/tree` printed after its yes.
const COMMIT_TREE_AFTER: &str = "checking keyring...\nchecking package integrity...\n\
     loading package files...\nchecking for file conflicts...\n\
     checking available disk space...\n:: Processing package changes...\ninstalling tree...\n\
     :: Running post-transaction hooks...\n(1/1) Arming ConditionNeedsUpdate...\n";

/// The commit of `extra/tree` as pacman runs it: the list, the question,
/// then, on `y`, the install of `tree` 2.3.2-1 into the local database.
fn commit_tree(sandbox: &Sandbox) {
    sandbox.write_stage("commit", &commit_listing(&["tree-2.3.2-1"]), PROCEED, 0);
    sandbox.write_fake("commit.after", COMMIT_TREE_AFTER.as_bytes());
    sandbox.write_fake("commit.local", b"+tree 2.3.2-1\n");
}

/// A sandbox where `extra` holds `tree` 2.3.2-1 and `vlc`, and the download,
/// the plan and the commit of `extra/tree` are recorded.
fn tree_sandbox(label: &str) -> Sandbox {
    let sandbox = Sandbox::new(label);
    sandbox.write_sync_db(
        "extra",
        &[
            SyncPkg::new("tree", "2.3.2-1", 44562),
            SyncPkg::new("vlc", "3.0.21-1", 9000),
        ],
    );
    sandbox.write_stage("download", DOWNLOAD_TREE, "", 0);
    sandbox.write_stage("root-plan", "extra/tree 2.3.2-1\n", "", 0);
    commit_tree(&sandbox);
    sandbox
}

fn types(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .map(|line| {
            let value: Value = serde_json::from_str(line).unwrap();
            value["t"].as_str().unwrap().to_string()
        })
        .collect()
}

/// The helper refused with `code`, `detail` and exit `exit`, removed its
/// run folder, and committed nothing.
fn assert_refused(sandbox: &Sandbox, ended: &Ended, code: &str, detail: Value, exit: i32) {
    assert_eq!(
        ended.last(),
        json!({"t": "refused", "code": code, "detail": detail}),
        "{ended:?}"
    );
    assert_eq!(ended.code, Some(exit), "{ended:?}");
    assert_eq!(sandbox.run_entries(), Vec::<String>::new(), "{ended:?}");
    assert_no_commit(sandbox);
}

fn assert_cancelled(sandbox: &Sandbox, ended: &Ended) {
    assert_eq!(ended.last(), json!({"t": "cancelled"}), "{ended:?}");
    assert_eq!(ended.code, Some(8), "{ended:?}");
    assert_eq!(sandbox.run_entries(), Vec::<String>::new(), "{ended:?}");
    assert_no_commit(sandbox);
}

/// No run of pacman but a download or a plan.
fn assert_no_commit(sandbox: &Sandbox) {
    for line in sandbox.read_fake("pacman.log").lines() {
        assert!(
            line.contains("-Syuw")
                || line.contains("-Sup")
                || line.contains("-Rsp")
                || line.contains(" -Rp "),
            "{line}"
        );
    }
}

/// The helper answered `result` with `result` and exit `exit`, and the
/// run folder is gone, its result file left: `<id>.json` holds the same.
fn assert_result(sandbox: &Sandbox, ended: &Ended, id: &str, result: Value, exit: i32) {
    let mut expected = json!({"t": "result"});
    expected
        .as_object_mut()
        .unwrap()
        .extend(result.as_object().unwrap().clone());
    assert_eq!(ended.last(), expected, "{ended:?}");
    assert_eq!(ended.code, Some(exit), "{ended:?}");
    assert_eq!(
        sandbox.run_entries(),
        vec![format!("{id}.json")],
        "{ended:?}"
    );
    assert_eq!(sandbox.wait_for_result(id), expected);
}

/// The commit runner refused before pacman ran: the helper answered what
/// its result file says, nothing was committed and no database installed.
fn assert_runner_refused(sandbox: &Sandbox, ended: &Ended, id: &str, refused: Value, exit: i32) {
    assert_eq!(ended.last(), refused, "{ended:?}");
    assert_eq!(ended.code, Some(exit), "{ended:?}");
    assert_eq!(
        sandbox.run_entries(),
        vec![format!("{id}.json")],
        "{ended:?}"
    );
    assert_eq!(sandbox.wait_for_result(id), refused);
    assert_no_commit(sandbox);
    assert_eq!(system_sync_dbs(sandbox), Vec::<String>::new());
}

/// The names in the system's `var/lib/pacman/sync/`.
fn system_sync_dbs(sandbox: &Sandbox) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(sandbox.at("/var/lib/pacman/sync"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn done(changed: &[&str]) -> Value {
    json!({"status": "done", "changed": changed, "pacnew": [], "hook_failures": [],
           "store_updated": false})
}

/// Up to the outcome of `install extra/tree`: its id and line.
fn install_tree(live: &mut Live) -> (String, String) {
    live.start_request("install", &["extra/tree"], "{}");
    let (accepted, _) = live.wait_for("accepted");
    let (_, line) = live.wait_for("outcome");
    (accepted["id"].as_str().unwrap().to_string(), line)
}

fn confirm(live: &mut Live, outcome_line: &str) {
    live.send(&format!(
        "{{\"t\":\"confirm\",\"hash\":\"{}\"}}",
        sha256_hex(outcome_line)
    ));
}

/// `ok`: the download, the helper's databases, the root plan and the
/// outcome, hashed as sent; `confirm` with that hash passes every check
/// again, and the commit runs in the unit: the download's databases
/// installed (only the listed repositories'), the guard's one `y`, the
/// output relayed with its phases, and `result` as the result file says.
/// The run folder is the helper's own, locked while it lives, and removed
/// at the end; the result file stays.
#[test]
fn ok_an_install_reaches_its_confirmed_outcome() {
    let sandbox = tree_sandbox("tx-ok");
    // A database of a repository pacman.conf does not list: downloaded
    // into the run, never installed.
    sandbox.write_sync_db("other", &[SyncPkg::new("vlc", "3.0.21-1", 9000)]);
    let mut live = sandbox.live(INSTALL, "ok");
    live.start_request(
        "install",
        &["extra/tree"],
        "{\"sources.pacman.enabled\":true}",
    );
    let (accepted, _) = live.wait_for("accepted");
    let id = accepted["id"].as_str().unwrap().to_string();
    let (outcome, line) = live.wait_for("outcome");

    // The run folder exists while the helper waits, under its lock.
    assert_eq!(sandbox.run_entries(), vec![id.clone()]);
    let folder = std::fs::File::open(sandbox.at(&format!("/run/hyprnux-store/{id}"))).unwrap();
    assert_eq!(
        rustix::fs::flock(
            &folder,
            rustix::fs::FlockOperation::NonBlockingLockExclusive
        ),
        Err(rustix::io::Errno::WOULDBLOCK),
        "the helper holds its run lock"
    );
    assert!(sandbox
        .at(&format!("/run/hyprnux-store/{id}/db/sync/extra.db"))
        .is_file());

    assert_eq!(
        outcome,
        json!({
            "t": "outcome",
            "id": id,
            "verb": "install",
            "targets": ["extra/tree"],
            "plan": [{"repo": "extra", "name": "tree", "version": "2.3.2-1", "action": "install",
                      "third_party": null}],
            "replacements": [],
            "removals": [],
            "download_bytes": 44562,
            "commit_argv": [["/usr/bin/pacman", "--noprogressbar", "-Su", "--needed", "--", "extra/tree"]],
        })
    );
    let seen = types(&live.seen);
    assert_eq!(&seen[..3], ["hello", "accepted", "cancellable"]);
    for phase in ["syncing", "downloading", "checking"] {
        assert!(
            live.seen
                .iter()
                .any(|l| l == &format!("{{\"t\":\"phase\",\"phase\":\"{phase}\"}}")),
            "{phase}: {:?}",
            live.seen
        );
    }
    assert!(live.seen.contains(
        &"{\"t\":\"line\",\"stream\":\"stdout\",\"text\":\"Total Download Size:  0.04 MiB\"}"
            .to_string()
    ));

    let run_db =
        fs::read(sandbox.at(&format!("/run/hyprnux-store/{id}/db/sync/extra.db"))).unwrap();

    confirm(&mut live, &line);
    let ended = live.finish();
    assert_result(&sandbox, &ended, &id, done(&["tree"]), 0);
    let log = sandbox.read_fake("pacman.log");
    let runs: Vec<&str> = log.lines().collect();
    assert_eq!(runs.len(), 3, "{log}");
    assert!(runs[0].contains("-Syuw"), "{log}");
    assert!(runs[1].contains("-Sup"), "{log}");
    assert_eq!(
        runs[2], "--noprogressbar -Su --needed -- extra/tree ",
        "the outcome's commit_argv, with the system's databases and cache"
    );
    assert_eq!(sandbox.read_fake("commit.replies"), "y\n");
    assert_eq!(sandbox.local_entries(), ["tree-2.3.2-1"]);
    assert_eq!(
        sandbox.read_fake("systemd-run.log").lines().count(),
        1,
        "one unit"
    );

    // The download's databases, for the listed repositories only, are the
    // system's now: root's, 0644, the same bytes.
    assert_eq!(system_sync_dbs(&sandbox), ["extra.db"]);
    let installed = sandbox.at("/var/lib/pacman/sync/extra.db");
    assert_eq!(fs::read(&installed).unwrap(), run_db);
    let meta = fs::symlink_metadata(&installed).unwrap();
    assert!(meta.is_file());
    assert_eq!(meta.permissions().mode() & 0o7777, 0o644);

    // After confirm: not cancellable, committing, the commit's lines
    // relayed, finishing at its hooks; systemd-run's own words are not
    // the run's.
    let after: Vec<&String> = ended
        .seen
        .iter()
        .skip_while(|l| !l.contains("\"value\":false"))
        .collect();
    let expected = [
        "{\"t\":\"cancellable\",\"value\":false}",
        "{\"t\":\"phase\",\"phase\":\"committing\"}",
        "{\"t\":\"line\",\"stream\":\"stdout\",\"text\":\"installing tree...\"}",
        "{\"t\":\"phase\",\"phase\":\"finishing\"}",
        "{\"t\":\"line\",\"stream\":\"stdout\",\"text\":\"(1/1) Arming ConditionNeedsUpdate...\"}",
    ];
    let mut at = 0;
    for line in &after {
        if at < expected.len() && line.as_str() == expected[at] {
            at += 1;
        }
    }
    assert_eq!(at, expected.len(), "{after:#?}");
    assert!(
        !ended
            .seen
            .iter()
            .any(|l| l.contains("Running as unit") || l.contains("Finished with result")),
        "{:#?}",
        ended.seen
    );
}

/// A wrong hash is refused at once: `confirm` is compared one time.
#[test]
fn a_wrong_hash_is_refused() {
    let sandbox = tree_sandbox("tx-hash");
    let mut live = sandbox.live(INSTALL, "ok");
    live.start_request("install", &["extra/tree"], "{}");
    let (_, line) = live.wait_for("outcome");
    let mut other = sha256_hex(&line);
    other.replace_range(..1, if other.starts_with('0') { "1" } else { "0" });
    live.send(&format!("{{\"t\":\"confirm\",\"hash\":\"{other}\"}}"));
    let ended = live.finish();
    assert_refused(&sandbox, &ended, "hash", json!({}), 6);
}

/// `cancel`, end of file, `SIGTERM` or `SIGHUP` while the outcome waits:
/// `cancelled`, exit 8, the run folder removed.
#[test]
fn cancel_while_the_outcome_waits() {
    type Cancel = fn(&mut Live);
    let ways: [(&str, Cancel); 4] = [
        ("message", |live| live.send("{\"t\":\"cancel\"}")),
        ("eof", |live| live.close_stdin()),
        ("term", |live| live.signal(Signal::TERM)),
        ("hup", |live| live.signal(Signal::HUP)),
    ];
    for (label, cancel) in ways {
        let sandbox = tree_sandbox(&format!("tx-cancel-outcome-{label}"));
        let mut live = sandbox.live(INSTALL, "cancel");
        live.start_request("install", &["extra/tree"], "{}");
        live.wait_for("outcome");
        cancel(&mut live);
        let ended = live.finish();
        assert_cancelled(&sandbox, &ended);
    }
}

/// `slow`: the download waits until it is interrupted. `cancel`, end of
/// file, `SIGTERM`, `SIGHUP` or `SIGINT` sends `SIGINT` to pacman, which
/// says it was interrupted; the helper answers `cancelled` once it exited.
#[test]
fn slow_a_download_is_interrupted_by_each_cancellation() {
    type Cancel = fn(&mut Live);
    let ways: [(&str, Cancel); 5] = [
        ("message", |live| live.send("{\"t\":\"cancel\"}")),
        ("eof", |live| live.close_stdin()),
        ("term", |live| live.signal(Signal::TERM)),
        ("hup", |live| live.signal(Signal::HUP)),
        ("int", |live| live.signal(Signal::INT)),
    ];
    for (label, cancel) in ways {
        let sandbox = tree_sandbox(&format!("tx-slow-{label}"));
        let mut live = sandbox.live(INSTALL, "slow");
        live.start_request("install", &["extra/tree"], "{}");
        live.wait_for("accepted");
        let (phase, _) = live.wait_for("phase");
        assert_eq!(phase["phase"], "syncing");
        let (phase, _) = live.wait_for("phase");
        assert_eq!(phase["phase"], "downloading", "{label}");
        assert_eq!(sandbox.run_entries().len(), 1, "{label}");
        cancel(&mut live);
        let ended = live.finish();
        assert_cancelled(&sandbox, &ended);
        assert!(
            ended.seen.contains(
                &"{\"t\":\"line\",\"stream\":\"stderr\",\"text\":\"interrupted\"}".to_string()
            ),
            "{label}: pacman got SIGINT: {ended:?}"
        );
        assert!(!types(&ended.seen).contains(&"outcome".to_string()));
    }
}

/// `plan-changed`: the root plan resolves more than the download listed.
#[test]
fn plan_changed_the_hashed_plan_must_be_the_downloads() {
    let sandbox = tree_sandbox("tx-plan-changed");
    sandbox.write_stage(
        "root-plan",
        "extra/tree 2.3.2-1\nextra/vlc 3.0.21-1\n",
        "",
        0,
    );
    let mut live = sandbox.live(INSTALL, "plan-changed");
    live.start_request("install", &["extra/tree"], "{}");
    let ended = live.finish();
    assert_refused(&sandbox, &ended, "changed", json!({}), 6);
}

/// `version-mismatch`: the root plan's version is not the one the helper's
/// database lists.
#[test]
fn version_mismatch_a_plan_line_must_match_the_helpers_database() {
    let sandbox = tree_sandbox("tx-version");
    sandbox.write_stage("root-plan", "extra/tree 2.3.3-1\n", "", 0);
    let mut live = sandbox.live(INSTALL, "version-mismatch");
    live.start_request("install", &["extra/tree"], "{}");
    let ended = live.finish();
    assert_refused(&sandbox, &ended, "changed", json!({}), 6);
}

/// `replacement`: the download replaces `man` with `core/man-db`. The
/// outcome shows the replacement and removes `man` at its installed
/// version, and confirms.
#[test]
fn replacement_is_shown_with_the_removal_it_makes() {
    let sandbox = Sandbox::new("tx-replacement");
    sandbox.write_sync_db("core", &[SyncPkg::new("man-db", "2.13.1-2", 1150)]);
    sandbox.write_sync_db("extra", &[SyncPkg::new("tree", "2.3.2-1", 40)]);
    sandbox.install_local("man", "1.0-1");
    sandbox.write_stage(
        "download",
        &download_listing(
            &["man-1.0-1 [removal]", "man-db-2.13.1-2", "tree-2.3.2-1"],
            ":: Replace man with core/man-db? [Y/n] \n",
        ),
        "",
        0,
    );
    sandbox.write_stage(
        "root-plan",
        "core/man-db 2.13.1-2\nextra/tree 2.3.2-1\n",
        "",
        0,
    );
    sandbox.write_stage(
        "commit",
        &commit_listing(&["man-1.0-1 [removal]", "man-db-2.13.1-2", "tree-2.3.2-1"]),
        PROCEED,
        0,
    );
    sandbox.write_fake(
        "commit.after",
        b":: Processing package changes...\nremoving man...\ninstalling man-db...\n\
          installing tree...\n",
    );
    sandbox.write_fake("commit.local", b"-man\n+man-db 2.13.1-2\n+tree 2.3.2-1\n");
    let mut live = sandbox.live(INSTALL, "replacement");
    live.start_request("install", &["tree"], "{}");
    let (outcome, line) = live.wait_for("outcome");
    let id = outcome["id"].as_str().unwrap().to_string();
    assert_eq!(
        outcome["replacements"],
        json!([{"old": "man", "new": "core/man-db"}])
    );
    assert_eq!(
        outcome["removals"],
        json!([{"name": "man", "version": "1.0-1"}])
    );
    assert_eq!(outcome["download_bytes"], 1190);
    assert_eq!(outcome["targets"], json!(["tree"]));
    confirm(&mut live, &line);
    let ended = live.finish();
    assert_result(&sandbox, &ended, &id, done(&["man", "man-db", "tree"]), 0);
    assert_eq!(sandbox.local_entries(), ["man-db-2.13.1-2", "tree-2.3.2-1"]);

    // A replacement whose new package is not in the plan.
    let sandbox = Sandbox::new("tx-replacement-outside");
    sandbox.write_sync_db("extra", &[SyncPkg::new("tree", "2.3.2-1", 40)]);
    sandbox.install_local("man", "1.0-1");
    sandbox.write_stage(
        "download",
        &download_listing(
            &["man-1.0-1 [removal]", "tree-2.3.2-1"],
            ":: Replace man with core/man-db? [Y/n] \n",
        ),
        "",
        0,
    );
    sandbox.write_stage("root-plan", "extra/tree 2.3.2-1\n", "", 0);
    let mut live = sandbox.live(INSTALL, "replacement");
    live.start_request("install", &["tree"], "{}");
    let ended = live.finish();
    assert_refused(&sandbox, &ended, "changed", json!({}), 6);
}

/// `protected`: a protected package the request names from another
/// repository is refused before anything runs; one the resolved plan takes
/// from another repository is refused before the outcome.
#[test]
fn protected_packages_are_refused_on_the_request_and_on_the_plan() {
    let other = |sandbox: &Sandbox| {
        sandbox.write_fake("repo-list", b"core\nextra\nother\n");
        sandbox.write_fake(
            "pacman-conf.dump",
            b"[options]\n[core]\n[extra]\n[other]\nServer = https://mirror.invalid/other\n",
        );
        sandbox.write_sync_db("other", &[SyncPkg::new("sudo", "1.9.17-1", 900)]);
    };

    let sandbox = tree_sandbox("tx-protected-request");
    other(&sandbox);
    let mut live = sandbox.live(INSTALL, "protected");
    live.start_request("install", &["other/sudo"], "{}");
    let ended = live.finish();
    assert_eq!(
        ended.last(),
        json!({"t": "refused", "code": "protected",
               "detail": {"name": "sudo", "route": "other_repository"}})
    );
    assert_eq!(ended.code, Some(5));
    assert_eq!(sandbox.read_fake("pacman.log"), "", "nothing ran");
    assert_eq!(sandbox.run_entries(), Vec::<String>::new());

    let sandbox = tree_sandbox("tx-protected-plan");
    other(&sandbox);
    sandbox.write_stage(
        "download",
        &download_listing(&["sudo-1.9.17-1", "tree-2.3.2-1"], ""),
        "",
        0,
    );
    sandbox.write_stage(
        "root-plan",
        "extra/tree 2.3.2-1\nother/sudo 1.9.17-1\n",
        "",
        0,
    );
    let mut live = sandbox.live(INSTALL, "protected");
    live.start_request("install", &["tree"], "{}");
    let ended = live.finish();
    assert_refused(
        &sandbox,
        &ended,
        "protected",
        json!({"name": "sudo", "route": "other_repository"}),
        5,
    );
}

/// `key-missing`: the download stopped on a key import, and the helper's
/// databases have no keyring to offer (no `core.db` here):
/// `keyring_fallback`, with nothing run after the download
/// (`helper_keyring.rs` has the pre-step itself).
#[test]
fn key_missing_without_a_keyring_to_offer_falls_back() {
    let sandbox = tree_sandbox("tx-key");
    sandbox.write_stage("download", DOWNLOAD_KEY, "", 0);
    let mut live = sandbox.live(INSTALL, "key-missing");
    live.start_request("install", &["extra/tree"], "{}");
    let ended = live.finish();
    assert_refused(&sandbox, &ended, "keyring_fallback", json!({}), 6);
    assert_eq!(sandbox.read_fake("pacman.log").lines().count(), 1);
}

/// A group is refused as a group, by its index, before the transcript is
/// read and before any plan.
#[test]
fn group_a_target_must_be_a_package() {
    let sandbox = tree_sandbox("tx-group");
    sandbox.write_sync_db(
        "extra",
        &[
            SyncPkg::new("tree", "2.3.2-1", 1),
            SyncPkg::new("dolphin", "25.04-1", 1).in_groups(&["kde-applications"]),
        ],
    );
    let mut live = sandbox.live(INSTALL, "ok");
    live.start_request("install", &["tree", "kde-applications"], "{}");
    let ended = live.finish();
    assert_refused(
        &sandbox,
        &ended,
        "request",
        json!({"reason": "group", "target": 1, "name": "kde-applications"}),
        2,
    );
    assert_eq!(sandbox.read_fake("pacman.log").lines().count(), 1);
}

/// A target no database of the helper's lists is unknown.
#[test]
fn unknown_target_is_refused() {
    let sandbox = tree_sandbox("tx-unknown");
    let mut live = sandbox.live(INSTALL, "ok");
    live.start_request("install", &["nosuchapp"], "{}");
    let ended = live.finish();
    assert_refused(
        &sandbox,
        &ended,
        "request",
        json!({"reason": "unknown_target", "target": 0, "name": "nosuchapp"}),
        2,
    );
}

/// A repository whose `Usage` lacks `Install` serves no install.
#[test]
fn a_repository_without_install_usage_is_refused() {
    let sandbox = tree_sandbox("tx-usage");
    sandbox.write_fake(
        "pacman-conf.dump",
        b"[options]\n[core]\n[extra]\nUsage = Sync\nUsage = Search\n",
    );
    let mut live = sandbox.live(INSTALL, "ok");
    live.start_request("install", &["extra/tree"], "{}");
    let ended = live.finish();
    assert_refused(
        &sandbox,
        &ended,
        "request",
        json!({"reason": "not_for_install", "target": 0, "name": "tree", "repo": "extra"}),
        2,
    );
}

/// A line of the root plan that reads like a prompt: never answered, the
/// plan is refused as a question.
#[test]
fn a_question_during_the_plan_is_refused() {
    let sandbox = tree_sandbox("tx-plan-question");
    sandbox.write_stage(
        "root-plan",
        "extra/tree 2.3.2-1\n:: Proceed with installation? [Y/n] ",
        "",
        0,
    );
    let mut live = sandbox.live(INSTALL, "ok");
    live.start_request("install", &["extra/tree"], "{}");
    let ended = live.finish();
    assert_refused(&sandbox, &ended, "question", json!({}), 6);
}

/// The local database changed between the outcome and `confirm`.
#[test]
fn the_local_database_changed_before_confirm() {
    let sandbox = tree_sandbox("tx-local-changed");
    let mut live = sandbox.live(INSTALL, "local-db-changed");
    live.start_request("install", &["extra/tree"], "{}");
    let (_, line) = live.wait_for("outcome");
    sandbox.install_local("vlc", "3.0.21-1");
    confirm(&mut live, &line);
    let ended = live.finish();
    assert_refused(&sandbox, &ended, "changed", json!({}), 6);
}

/// `remove`: the removal plan, each package at its installed version, then
/// the protected list read again after `confirm`.
#[test]
fn remove_reaches_its_outcome_and_rechecks_the_protected_list() {
    let sandbox = Sandbox::new("tx-remove");
    sandbox.install_local("tree", "2.3.2-1");
    sandbox.install_local("libtree", "1.0-1");
    sandbox.write_stage("remove-plan", "tree\nlibtree\n", "", 0);
    sandbox.write_stage(
        "remove-commit",
        "checking dependencies...\n\nPackages (2) libtree-1.0-1  tree-2.3.2-1\n\n\
         Total Removed Size:  0.10 MiB\n\n",
        PROCEED_REMOVE,
        0,
    );
    sandbox.write_fake(
        "remove-commit.after",
        b":: Processing package changes...\nremoving tree...\nremoving libtree...\n",
    );
    sandbox.write_fake("remove-commit.local", b"-tree\n-libtree\n");
    let mut live = sandbox.live(REMOVE, "ok");
    live.start_request("remove", &["tree"], "{}");
    let (outcome, line) = live.wait_for("outcome");
    let id = outcome["id"].as_str().unwrap().to_string();
    assert_eq!(outcome["plan"], json!([]));
    assert_eq!(
        outcome["removals"],
        json!([{"name": "tree", "version": "2.3.2-1"}, {"name": "libtree", "version": "1.0-1"}])
    );
    assert_eq!(
        outcome["commit_argv"],
        json!([["/usr/bin/pacman", "--noprogressbar", "-Rs", "--", "tree"]])
    );
    confirm(&mut live, &line);
    let ended = live.finish();
    assert_result(&sandbox, &ended, &id, done(&["libtree", "tree"]), 0);
    assert_eq!(sandbox.read_fake("remove-commit.replies"), "y\n");
    assert_eq!(sandbox.local_entries(), Vec::<String>::new());
    assert_eq!(
        system_sync_dbs(&sandbox),
        Vec::<String>::new(),
        "a removal syncs nothing"
    );

    // The protected list changes between the outcome and `confirm`.
    let sandbox = Sandbox::new("tx-remove-protected-later");
    sandbox.install_local("tree", "2.3.2-1");
    sandbox.write_stage("remove-plan", "tree\n", "", 0);
    let mut live = sandbox.live(REMOVE, "protected");
    live.start_request("remove", &["tree"], "{}");
    let (_, line) = live.wait_for("outcome");
    let list = sandbox.at("/usr/lib/hyprnux-store/protected-packages.json");
    let text = std::fs::read_to_string(&list).unwrap();
    std::fs::write(
        &list,
        text.replacen("\"hyprland\"", "\"hyprland\", \"tree\"", 1),
    )
    .unwrap();
    confirm(&mut live, &line);
    let ended = live.finish();
    assert_refused(
        &sandbox,
        &ended,
        "protected",
        json!({"name": "tree", "route": "direct"}),
        5,
    );

    // A protected package removed with the target.
    let sandbox = Sandbox::new("tx-remove-protected-dep");
    sandbox.install_local("tree", "2.3.2-1");
    sandbox.install_local("sudo", "1.9.17-1");
    sandbox.write_stage("remove-plan", "tree\nsudo\n", "", 0);
    let mut live = sandbox.live(REMOVE, "protected");
    live.start_request("remove", &["tree"], "{}");
    let ended = live.finish();
    assert_refused(
        &sandbox,
        &ended,
        "protected",
        json!({"name": "sudo", "route": "dependency"}),
        5,
    );
}

/// `remove` with `"remove_mode":"targets_only"` (the version switch):
/// the plan is `-Rp`, the sealed commit `-R`, and what only the targets
/// needed stays installed.
#[test]
fn a_targets_only_removal_runs_without_s() {
    let sandbox = Sandbox::new("tx-remove-targets");
    sandbox.install_local("tree", "2.3.2-1");
    sandbox.install_local("libtree", "1.0-1");
    sandbox.write_stage("remove-targets-plan", "tree\n", "", 0);
    sandbox.write_stage(
        "remove-targets-commit",
        "checking dependencies...\n\nPackages (1) tree-2.3.2-1\n\n\
         Total Removed Size:  0.10 MiB\n\n",
        PROCEED_REMOVE,
        0,
    );
    sandbox.write_fake("remove-targets-commit.local", b"-tree\n");
    let mut live = sandbox.live(REMOVE, "ok");
    live.send("{\"t\":\"hello\",\"protocol\":2}");
    live.send(
        "{\"t\":\"request\",\"verb\":\"remove\",\"scope\":\"system\",\"targets\":[\"tree\"],\
         \"assumed\":{},\"remove_mode\":\"targets_only\"}",
    );
    let (outcome, line) = live.wait_for("outcome");
    let id = outcome["id"].as_str().unwrap().to_string();
    let mut keys: Vec<&str> = outcome
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "commit_argv",
            "download_bytes",
            "id",
            "plan",
            "removals",
            "replacements",
            "t",
            "targets",
            "verb"
        ],
        "no mode echoed: the commit says it"
    );
    assert_eq!(
        outcome["removals"],
        json!([{"name": "tree", "version": "2.3.2-1"}])
    );
    assert_eq!(
        outcome["commit_argv"],
        json!([["/usr/bin/pacman", "--noprogressbar", "-R", "--", "tree"]])
    );
    confirm(&mut live, &line);
    let ended = live.finish();
    assert_result(&sandbox, &ended, &id, done(&["tree"]), 0);
    assert_eq!(sandbox.read_fake("remove-targets-commit.replies"), "y\n");
    assert_eq!(sandbox.local_entries(), vec!["libtree-1.0-1".to_string()]);
    let log = sandbox.read_fake("pacman.log");
    assert!(
        log.lines()
            .all(|line| !line.contains("-Rs") && !line.contains("-Rsp")),
        "{log}"
    );
}

/// A target another installed package still needs: pacman's `-Rp` fails
/// as it does (the error on stderr, what breaks on stdout, exit 1), and
/// the helper refuses by name: `request`, reason `needed`, exit 2, nothing
/// committed. The same for an ordinary removal's `-Rsp`.
#[test]
fn a_target_another_package_needs_is_refused_by_name() {
    for (stage, mode) in [
        ("remove-targets-plan", ",\"remove_mode\":\"targets_only\""),
        ("remove-plan", ""),
    ] {
        let sandbox = Sandbox::new(&format!("tx-remove-needed-{stage}"));
        sandbox.install_local("libtree", "1.0-1");
        sandbox.install_local("tree", "2.3.2-1");
        sandbox.write_stage(
            stage,
            ":: removing libtree breaks dependency 'libtree>=1' required by tree\n",
            "error: failed to prepare transaction (could not satisfy dependencies)\n",
            1,
        );
        let mut live = sandbox.live(REMOVE, "ok");
        live.send("{\"t\":\"hello\",\"protocol\":2}");
        live.send(&format!(
            "{{\"t\":\"request\",\"verb\":\"remove\",\"scope\":\"system\",\
             \"targets\":[\"libtree\"],\"assumed\":{{}}{mode}}}"
        ));
        let ended = live.finish();
        assert_refused(
            &sandbox,
            &ended,
            "request",
            json!({"reason": "needed", "name": "libtree"}),
            2,
        );
        assert_eq!(
            sandbox.local_entries(),
            vec!["libtree-1.0-1".to_string(), "tree-2.3.2-1".to_string()],
            "{stage}"
        );
    }
}

/// `sysupgrade` with nothing to do: an empty plan, confirmed.
#[test]
fn a_system_update_with_nothing_to_do() {
    let sandbox = Sandbox::new("tx-sysupgrade");
    sandbox.write_stage(
        "download",
        ":: Synchronizing package databases...\n core downloading...\n extra downloading...\n\
         :: Starting full system upgrade...\n there is nothing to do\n",
        "",
        0,
    );
    sandbox.write_stage("root-plan", "", "", 0);
    sandbox.write_stage(
        "commit",
        ":: Starting full system upgrade...\n there is nothing to do\n",
        "",
        0,
    );
    let mut live = sandbox.live(UPDATE, "ok");
    live.start_request("sysupgrade", &[], "{}");
    let (outcome, line) = live.wait_for("outcome");
    assert_eq!(outcome["plan"], json!([]));
    assert_eq!(outcome["targets"], json!([]));
    let id = outcome["id"].as_str().unwrap().to_string();
    confirm(&mut live, &line);
    let ended = live.finish();
    assert_result(&sandbox, &ended, &id, done(&[]), 0);
    assert_eq!(sandbox.read_fake("commit.replies"), "", "nothing asked");
    assert!(sandbox
        .read_fake("pacman.log")
        .lines()
        .nth(2)
        .unwrap()
        .starts_with("--noprogressbar -Su --needed "));
}

/// Waits for the phase `phase`.
fn wait_for_phase(live: &mut Live, phase: &str) {
    loop {
        let (value, _) = live.wait_for("phase");
        if value["phase"] == phase {
            return;
        }
    }
}

/// Waits for a relayed line reading `text`.
fn wait_for_line(live: &mut Live, text: &str) {
    loop {
        let (value, _) = live.wait_for("line");
        if value["text"] == text {
            return;
        }
    }
}

fn refused(code: &str, detail: Value) -> Value {
    json!({"t": "refused", "code": code, "detail": detail})
}

/// Another pacman holds `db.lck` at the commit: `locked`, nothing run and
/// no database installed; the lock is not the runner's to remove.
#[test]
fn locked_another_pacman_holds_the_lock() {
    let sandbox = tree_sandbox("tx-locked");
    let mut live = sandbox.live(INSTALL, "ok");
    let (id, line) = install_tree(&mut live);
    fs::write(sandbox.at("/var/lib/pacman/db.lck"), "").unwrap();
    confirm(&mut live, &line);
    let ended = live.finish();
    assert_runner_refused(&sandbox, &ended, &id, refused("locked", json!({})), 6);
    assert!(sandbox.at("/var/lib/pacman/db.lck").is_file());
    assert_eq!(sandbox.local_entries(), Vec::<String>::new());
}

/// `local-db-changed`: the local database changes after the helper's last
/// check, before the runner takes the lock: the runner reads it again
/// under the lock and refuses `changed`.
#[test]
fn local_db_changed_under_the_lock() {
    let sandbox = tree_sandbox("tx-local-under-lock");
    sandbox.gate("unit.gate");
    let mut live = sandbox.live(INSTALL, "local-db-changed");
    let (id, line) = install_tree(&mut live);
    confirm(&mut live, &line);
    wait_for_phase(&mut live, "committing");
    sandbox.install_local("vlc", "3.0.21-1");
    sandbox.open_gate("unit.gate");
    let ended = live.finish();
    assert_runner_refused(&sandbox, &ended, &id, refused("changed", json!({})), 6);
    assert!(
        !sandbox.at("/var/lib/pacman/db.lck").exists(),
        "the runner's lock is gone"
    );
}

/// A test that fails or times out leaves no process behind: with the
/// commit held at its question, the family is the helper, the unit's
/// `fake-systemd-run` (in a process group of its own, as the helper starts
/// it), the runner and `fake-pacman`; the harness's own bound on the
/// helper's output fails the test, and nothing of that family survives.
#[test]
fn a_timed_out_helper_leaves_no_process_behind() {
    let sandbox = tree_sandbox("tx-timeout-no-leftover");
    sandbox.gate("commit.gate");
    let mut live = sandbox.live(INSTALL, "ok");
    let (_, line) = install_tree(&mut live);
    confirm(&mut live, &line);
    wait_for_line(&mut live, "Total Installed Size:  0.09 MiB");
    let family = live.family();
    let groups: std::collections::BTreeSet<i32> = family.iter().map(|m| m.pgid).collect();
    assert!(
        family.len() >= 4,
        "helper, unit, runner, pacman: {family:?}"
    );
    assert!(
        groups.len() >= 2,
        "the unit has a group of its own: {family:?}"
    );
    let timed_out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        live.finish_within(Duration::from_millis(300))
    }));
    assert!(
        timed_out.is_err(),
        "the held commit ends the helper's output"
    );
    // Only the dead remain (zombies, until init reaps them): nothing runs
    // in the family's pids or groups.
    let left: Vec<Member> = helper_support::running_in(&family);
    assert!(left.is_empty(), "left behind: {left:?}");
}

/// The guard says no to a question the download could not see and pacman
/// stops on it with nothing changed: that question is the refusal, not
/// `changed` (which would send the app to re-plan into the same question):
/// `question`, or `protected` for a conflict that removes a protected
/// package. Each scenario is the commit's transcript up to its question.
#[test]
fn a_question_at_the_commit_is_that_question() {
    let start = ":: Starting full system upgrade...\nresolving dependencies...\n";
    let conflicts = format!("{start}looking for conflicting packages...\n");
    let providers = format!(
        "{start}:: There are 3 providers available for bemenu-renderer:\n:: Repository extra\n   \
         1) bemenu-ncurses  2) bemenu-wayland  3) bemenu-x11\n"
    );
    let cases = [
        (
            "question-conflict",
            conflicts.clone(),
            ":: tree-2.3.2-1 and vlc-3.0.21-1 are in conflict. Remove vlc? [y/N] ",
            refused("question", json!({})),
            6,
        ),
        (
            "question-providers",
            providers,
            "\nEnter a number (default=1): ",
            refused("question", json!({})),
            6,
        ),
        (
            "question-protected",
            conflicts,
            ":: tree-2.3.2-1 and linux-6.12.1-1 are in conflict. Remove linux? [y/N] ",
            refused("protected", json!({"name": "linux", "route": "conflict"})),
            5,
        ),
    ];
    for (mode, stdout, stderr, expected, exit) in cases {
        let sandbox = tree_sandbox(&format!("tx-question-{mode}"));
        sandbox.write_stage("commit", &stdout, stderr, 0);
        let mut live = sandbox.live(INSTALL, mode);
        let (id, line) = install_tree(&mut live);
        confirm(&mut live, &line);
        let ended = live.finish();
        assert_eq!(ended.last(), expected, "{mode}: {ended:?}");
        assert_eq!(ended.code, Some(exit), "{mode}");
        assert_eq!(sandbox.wait_for_result(&id), expected, "{mode}");
        assert_eq!(sandbox.read_fake("commit.replies"), "n\n", "{mode}");
        assert_eq!(sandbox.local_entries(), Vec::<String>::new(), "{mode}");
    }
}

/// The guard says no and pacman exits without a change: `changed`. Each
/// scenario is the commit's transcript up to its question.
#[test]
fn the_guard_refuses_what_was_not_confirmed() {
    let cases: [(&str, String, &str); 4] = [
        (
            "commit-list-differs",
            commit_listing(&["tree-2.3.2-1", "vlc-3.0.21-1"]),
            PROCEED,
        ),
        (
            "commit-markers-missing",
            ":: Starting full system upgrade...\nresolving dependencies...\n\n\
             Total Installed Size:  0.09 MiB\n\n"
                .to_string(),
            PROCEED,
        ),
        (
            "prompt-unexpected",
            commit_listing(&["tree-2.3.2-1"]),
            ":: tree and vlc are in conflict. Remove vlc? [y/N] ",
        ),
        (
            "replace-not-in-plan",
            commit_listing(&["tree-2.3.2-1"]),
            ":: Replace man with core/man-db? [Y/n] ",
        ),
    ];
    for (mode, stdout, stderr) in cases {
        let sandbox = tree_sandbox(&format!("tx-{mode}"));
        sandbox.write_stage("commit", &stdout, stderr, 0);
        let mut live = sandbox.live(INSTALL, mode);
        let (id, line) = install_tree(&mut live);
        confirm(&mut live, &line);
        let ended = live.finish();
        assert_eq!(
            ended.last(),
            refused("changed", json!({})),
            "{mode}: {ended:?}"
        );
        assert_eq!(ended.code, Some(6), "{mode}");
        assert_eq!(
            sandbox.wait_for_result(&id),
            refused("changed", json!({})),
            "{mode}"
        );
        assert_eq!(sandbox.read_fake("commit.replies"), "n\n", "{mode}");
        assert_eq!(sandbox.local_entries(), Vec::<String>::new(), "{mode}");
    }
}

/// `hook-failure`: the second of two hooks fails, and a `.pacnew` is left:
/// `done_with_problems`, exit 7.
#[test]
fn hook_failure_is_done_with_problems() {
    let sandbox = tree_sandbox("tx-hook");
    sandbox.write_fake(
        "commit.after",
        b":: Processing package changes...\ninstalling tree...\n\
          stderr: warning: /etc/tree.conf installed as /etc/tree.conf.pacnew\n\
          :: Running post-transaction hooks...\n(1/2) Arming ConditionNeedsUpdate...\n\
          (2/2) Updating the MIME type database...\n\
          stderr: error: command failed to execute correctly\n",
    );
    let mut live = sandbox.live(INSTALL, "hook-failure");
    let (id, line) = install_tree(&mut live);
    confirm(&mut live, &line);
    let ended = live.finish();
    assert_result(
        &sandbox,
        &ended,
        &id,
        json!({"status": "done_with_problems", "changed": ["tree"],
               "pacnew": ["/etc/tree.conf.pacnew"], "hook_failures": [2],
               "store_updated": false}),
        7,
    );
}

/// An unfinished line on stderr that is no prompt, and no byte more: the
/// watchdog closes pacman's stdin unanswered, which answers no: `changed`.
/// The run ends no sooner than the watchdog's delay and soon after it: a
/// watchdog that never fires fails here, not at the harness's own wait.
#[test]
fn a_stalled_commit_is_closed_by_the_watchdog() {
    const WATCHDOG_MS: u64 = 300;
    let sandbox = tree_sandbox("tx-stalled");
    sandbox.write_stage(
        "commit",
        &commit_listing(&["tree-2.3.2-1"]),
        "waiting for something",
        0,
    );
    sandbox.write_fake("watchdog-ms", format!("{WATCHDOG_MS}\n").as_bytes());
    let mut live = sandbox.live(INSTALL, "ok");
    let (id, line) = install_tree(&mut live);
    confirm(&mut live, &line);
    let delay = Duration::from_millis(WATCHDOG_MS);
    let confirmed = Instant::now();
    // The delay, plus room for the unit and the runner to start.
    let ended = live.finish_within(delay + Duration::from_secs(10));
    assert!(
        confirmed.elapsed() >= delay,
        "ended before the watchdog's delay: {ended:?}"
    );
    assert_eq!(ended.last(), refused("changed", json!({})), "{ended:?}");
    assert_eq!(ended.code, Some(6), "{ended:?}");
    assert_eq!(sandbox.wait_for_result(&id), refused("changed", json!({})));
    assert_eq!(sandbox.read_fake("commit.replies"), "(eof)\n");
    assert_eq!(sandbox.local_entries(), Vec::<String>::new());
}

/// A downloaded database the runner cannot trust (writable by others, a
/// link, larger than any database) is never installed: `unsafe_install`
/// (`sync_database`), exit 10, before pacman runs.
#[test]
fn unsafe_sync_databases_are_never_installed() {
    type Spoil = fn(&std::path::Path);
    let ways: [(&str, Spoil); 3] = [
        ("writable", |db| {
            fs::set_permissions(db, fs::Permissions::from_mode(0o666)).unwrap()
        }),
        ("link", |db| {
            let target = db.with_extension("real");
            fs::rename(db, &target).unwrap();
            std::os::unix::fs::symlink(&target, db).unwrap();
        }),
        ("huge", |db| {
            fs::OpenOptions::new()
                .write(true)
                .open(db)
                .unwrap()
                .set_len(257 * 1024 * 1024)
                .unwrap()
        }),
    ];
    for (label, spoil) in ways {
        let sandbox = tree_sandbox(&format!("tx-unsafe-db-{label}"));
        let mut live = sandbox.live(INSTALL, "ok");
        let (id, line) = install_tree(&mut live);
        spoil(&sandbox.at(&format!("/run/hyprnux-store/{id}/db/sync/extra.db")));
        confirm(&mut live, &line);
        let ended = live.finish();
        assert_runner_refused(
            &sandbox,
            &ended,
            &id,
            refused("unsafe_install", json!({"reason": "sync_database"})),
            10,
        );
        assert!(!sandbox.at("/var/lib/pacman/db.lck").exists(), "{label}");
    }
}

/// A signature as the download leaves it beside a database: bytes pacman
/// would check, never read here.
const DB_SIG: &[u8] = &[0x89, 0x02, 0x33, 0x04, 0x00, 0x01, 0x08, 0x00, 0x1d, 0x16];

/// A signed download: each database goes in with its signature, the same
/// bytes, both 0644 and replacing the old ones; a database downloaded
/// without one takes the system's stale signature away.
#[test]
fn signatures_are_installed_with_their_databases() {
    let sandbox = tree_sandbox("tx-signed");
    sandbox.write_fake("sync/extra.db.sig", DB_SIG);
    sandbox.write_sync_db("core", &[SyncPkg::new("pacman", "7.1.0-1", 900)]);
    for (name, old) in [("extra.db.sig", "old"), ("core.db.sig", "stale")] {
        fs::write(sandbox.at(&format!("/var/lib/pacman/sync/{name}")), old).unwrap();
    }
    let mut live = sandbox.live(INSTALL, "ok");
    let (id, line) = install_tree(&mut live);
    confirm(&mut live, &line);
    let ended = live.finish();
    assert_result(&sandbox, &ended, &id, done(&["tree"]), 0);
    assert_eq!(
        system_sync_dbs(&sandbox),
        ["core.db", "extra.db", "extra.db.sig"]
    );
    let sig = sandbox.at("/var/lib/pacman/sync/extra.db.sig");
    assert_eq!(fs::read(&sig).unwrap(), DB_SIG);
    for name in ["extra.db", "extra.db.sig", "core.db"] {
        let meta =
            fs::symlink_metadata(sandbox.at(&format!("/var/lib/pacman/sync/{name}"))).unwrap();
        assert!(meta.is_file(), "{name}");
        assert_eq!(meta.permissions().mode() & 0o7777, 0o644, "{name}");
    }
}

/// A downloaded signature the runner cannot trust (a link, writable by
/// others, larger than any signature) is never installed, nor its
/// database: `unsafe_install` (`sync_database`), before pacman runs.
#[test]
fn unsafe_signatures_are_never_installed() {
    type Spoil = fn(&std::path::Path);
    let ways: [(&str, Spoil); 3] = [
        ("writable", |sig| {
            fs::set_permissions(sig, fs::Permissions::from_mode(0o666)).unwrap()
        }),
        ("link", |sig| {
            let target = sig.with_extension("real");
            fs::rename(sig, &target).unwrap();
            std::os::unix::fs::symlink(&target, sig).unwrap();
        }),
        ("huge", |sig| {
            fs::OpenOptions::new()
                .write(true)
                .open(sig)
                .unwrap()
                .set_len(64 * 1024 + 1)
                .unwrap()
        }),
    ];
    for (label, spoil) in ways {
        let sandbox = tree_sandbox(&format!("tx-unsafe-sig-{label}"));
        sandbox.write_fake("sync/extra.db.sig", DB_SIG);
        let mut live = sandbox.live(INSTALL, "ok");
        let (id, line) = install_tree(&mut live);
        spoil(&sandbox.at(&format!("/run/hyprnux-store/{id}/db/sync/extra.db.sig")));
        confirm(&mut live, &line);
        let ended = live.finish();
        assert_runner_refused(
            &sandbox,
            &ended,
            &id,
            refused("unsafe_install", json!({"reason": "sync_database"})),
            10,
        );
        assert!(!sandbox.at("/var/lib/pacman/db.lck").exists(), "{label}");
    }
}

/// The runner fails inside after pacman started: it writes `incomplete`
/// itself, with what the local database shows (here nothing: pacman read
/// end of file at its question). A failure the runner cannot make refuses
/// the run before anything: the helper's own `incomplete`, no commit.
#[test]
fn a_runner_failure_after_the_start_is_incomplete() {
    let incomplete = json!({"status": "incomplete", "changed": [], "pacnew": [],
                            "hook_failures": [], "store_updated": false});
    let sandbox = tree_sandbox("tx-runner-broke");
    sandbox.write_fake("runner-fail", b"after-start\n");
    let mut live = sandbox.live(INSTALL, "ok");
    let (id, line) = install_tree(&mut live);
    confirm(&mut live, &line);
    let ended = live.finish();
    assert_result(&sandbox, &ended, &id, incomplete.clone(), 11);
    assert!(
        !ended.stderr.contains("without a result"),
        "the runner wrote it: {ended:?}"
    );
    assert!(
        ended
            .seen
            .iter()
            .any(|l| l.contains("an injected failure after pacman started")),
        "{ended:?}"
    );
    // pacman was not interrupted: it read end of file at its question.
    assert_eq!(sandbox.read_fake("pacman.log").lines().count(), 3);
    assert_eq!(sandbox.read_fake("commit.replies"), "(eof)\n");
    assert_eq!(system_sync_dbs(&sandbox), ["extra.db"]);
    assert_eq!(sandbox.local_entries(), Vec::<String>::new());

    let sandbox = tree_sandbox("tx-runner-fail-unknown");
    sandbox.write_fake("runner-fail", b"somewhere\n");
    let mut live = sandbox.live(INSTALL, "ok");
    let (_, line) = install_tree(&mut live);
    confirm(&mut live, &line);
    let ended = live.finish();
    let mut expected = json!({"t": "result"});
    expected
        .as_object_mut()
        .unwrap()
        .extend(incomplete.as_object().unwrap().clone());
    assert_eq!(ended.last(), expected, "{ended:?}");
    assert_eq!(ended.code, Some(11), "{ended:?}");
    assert!(ended.stderr.contains("without a result"), "{ended:?}");
    assert_eq!(
        sandbox.run_entries(),
        Vec::<String>::new(),
        "no result file"
    );
    assert_no_commit(&sandbox);
    assert_eq!(system_sync_dbs(&sandbox), Vec::<String>::new());
}

/// Whatever umask the helper is started with, pacman runs with 022, in the
/// download step and in the commit, and the installed database is 0644.
#[test]
fn pacman_runs_with_umask_022() {
    for umask in ["0000", "0077"] {
        let sandbox = tree_sandbox(&format!("tx-umask-{umask}"));
        let mut live =
            sandbox.live_with(INSTALL, "ok", &[("FAKE_PKEXEC_UMASK", OsStr::new(umask))]);
        let (id, line) = install_tree(&mut live);
        confirm(&mut live, &line);
        let ended = live.finish();
        assert_result(&sandbox, &ended, &id, done(&["tree"]), 0);
        assert_eq!(sandbox.read_fake("download.umask"), "0022\n", "{umask}");
        assert_eq!(sandbox.read_fake("root-plan.umask"), "0022\n", "{umask}");
        assert_eq!(sandbox.read_fake("commit.umask"), "0022\n", "{umask}");
        let mode = fs::metadata(sandbox.at("/var/lib/pacman/sync/extra.db"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, 0o644, "{umask}");
    }
}

/// Past `confirm` nothing stops the commit: `cancel`, `SIGTERM` and
/// `SIGHUP` while pacman waits change nothing, and a helper killed outright
/// leaves the runner to finish and write the result file.
#[test]
fn nothing_stops_a_started_commit() {
    let sandbox = tree_sandbox("tx-commit-signals");
    sandbox.gate("commit.gate");
    let mut live = sandbox.live(INSTALL, "ok");
    let (id, line) = install_tree(&mut live);
    confirm(&mut live, &line);
    wait_for_line(&mut live, "Total Installed Size:  0.09 MiB");
    live.send("{\"t\":\"cancel\"}");
    live.signal(Signal::TERM);
    live.signal(Signal::HUP);
    sandbox.open_gate("commit.gate");
    let ended = live.finish();
    assert_result(&sandbox, &ended, &id, done(&["tree"]), 0);
    assert!(!types(&ended.seen).contains(&"cancelled".to_string()));

    let sandbox = tree_sandbox("tx-commit-kill");
    sandbox.gate("commit.gate");
    let mut live = sandbox.live(INSTALL, "ok");
    let (id, line) = install_tree(&mut live);
    confirm(&mut live, &line);
    wait_for_line(&mut live, "Total Installed Size:  0.09 MiB");
    live.signal(Signal::KILL);
    sandbox.open_gate("commit.gate");
    let mut expected = json!({"t": "result"});
    expected
        .as_object_mut()
        .unwrap()
        .extend(done(&["tree"]).as_object().unwrap().clone());
    assert_eq!(sandbox.wait_for_result(&id), expected);
    assert_eq!(sandbox.local_entries(), ["tree-2.3.2-1"]);
    let ended = live.finish();
    assert_eq!(ended.code, None, "killed: {ended:?}");
}

/// What the helper logs when `systemd-run` returned while the runner
/// still holds `<id>/`, right before it waits for it.
const WAITING: &str = "returned while the unit's runner still holds";

/// Kills the client `fake-systemd-run` (in its `client-dies` mode) with
/// `SIGTERM`, as a logout stops the app's scope: that pid only, once it is
/// known to be of `live`'s family.
fn kill_client(sandbox: &Sandbox, live: &Live) {
    let pid: i32 = sandbox
        .wait_for_fake("systemd-run.pid")
        .trim()
        .parse()
        .unwrap();
    assert!(
        live.family().iter().any(|member| member.pid == pid),
        "{pid} is not of the helper's family"
    );
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    rustix::process::kill_process(pid, Signal::TERM).unwrap();
}

/// `systemd-run`'s client killed by a `SIGTERM` the helper ignores, while
/// the runner holds `<id>/` under its run lock (pacman held at its
/// question): its end is not the unit's. The helper waits for the runner
/// to let go of `<id>/`, which stays there meanwhile and no answer leaves;
/// then it answers the result the runner wrote, not `incomplete`, and only
/// then removes `<id>/`.
#[test]
fn a_dead_client_is_not_the_end_of_its_unit() {
    let sandbox = tree_sandbox("tx-client-dies");
    sandbox.write_fake("client-dies", b"");
    sandbox.gate("commit.gate");
    let mut live = sandbox.live(INSTALL, "ok");
    let (id, line) = install_tree(&mut live);
    confirm(&mut live, &line);
    wait_for_line(&mut live, "Total Installed Size:  0.09 MiB");
    kill_client(&sandbox, &live);
    let waited = live.wait_for_stderr(WAITING);
    let folder_there = sandbox.at(&format!("/run/hyprnux-store/{id}")).is_dir();
    let early = live.lines_so_far();
    let result_there = sandbox
        .at(&format!("/run/hyprnux-store/{id}.json"))
        .exists();
    // The runner goes on whatever the helper did: nothing is left blocked.
    sandbox.open_gate("commit.gate");
    assert!(
        waited,
        "the helper did not wait for the runner: it sent {early:?}, <id>/ there: {folder_there}"
    );
    assert!(folder_there, "<id>/ removed while the runner held it");
    assert!(
        types(&early).iter().all(|t| t == "line" || t == "phase"),
        "an answer left before the runner let go: {early:?}"
    );
    assert!(!result_there, "the runner had not written its result yet");
    let ended = live.finish();
    assert_result(&sandbox, &ended, &id, done(&["tree"]), 0);
    assert!(!ended.stderr.contains("without a result"), "{ended:?}");
    assert_eq!(sandbox.wait_for_fake("unit.status"), "0\n");
    assert_eq!(sandbox.local_entries(), ["tree-2.3.2-1"]);
}

/// The client killed before the runner takes its run lock (an accepted
/// case): nothing holds `<id>/`, so the helper takes it at once, answers
/// its own `incomplete` (no result file) and removes it. The runner,
/// started after, finds no folder and refuses: no pacman, no database.
#[test]
fn a_client_dead_before_its_runner_leaves_it_nothing_to_run() {
    let sandbox = tree_sandbox("tx-client-dies-first");
    sandbox.write_fake("client-dies", b"");
    sandbox.gate("unit.gate");
    let mut live = sandbox.live(INSTALL, "ok");
    let (_, line) = install_tree(&mut live);
    confirm(&mut live, &line);
    kill_client(&sandbox, &live);
    let ended = live.finish();
    let entries = sandbox.run_entries();
    sandbox.open_gate("unit.gate");
    let runner = sandbox.wait_for_fake("unit.status");
    let mut incomplete = json!({"t": "result"});
    incomplete.as_object_mut().unwrap().extend(
        json!({"status": "incomplete", "changed": [], "pacnew": [], "hook_failures": [],
               "store_updated": false})
        .as_object()
        .unwrap()
        .clone(),
    );
    assert_eq!(ended.last(), incomplete, "{ended:?}");
    assert_eq!(ended.code, Some(11), "{ended:?}");
    assert!(ended.stderr.contains("without a result"), "{ended:?}");
    assert!(!ended.stderr.contains(WAITING), "nothing held: {ended:?}");
    assert_eq!(entries, Vec::<String>::new(), "<id>/ removed, no result");
    assert_eq!(runner, "1\n", "the runner refused, as an internal failure");
    assert_eq!(sandbox.run_entries(), Vec::<String>::new());
    assert_no_commit(&sandbox);
    assert_eq!(system_sync_dbs(&sandbox), Vec::<String>::new());
    assert_eq!(sandbox.local_entries(), Vec::<String>::new());
}
