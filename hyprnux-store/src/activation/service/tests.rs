use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Value};

use super::*;
use crate::activation::entries::UnitName;
use crate::activation::folder::{CANCEL, REQUEST};
use crate::activation::steps::SystemdError;
use crate::activation::testing::{demo, id, other, wait_gone, Home};

#[cfg(debug_assertions)]
mod e2e;

// ---------------------------------------------------------------------------
// The scripted install: the lines a real one writes, with the state read at
// the points that matter, and what a page does meanwhile.

#[derive(Clone)]
enum Act {
    /// A line of the stream.
    Line(&'static str),
    /// `state.json` as it is now.
    Snap,
    /// A page writes a file in the folder.
    Put(&'static str, &'static str),
    /// Waits until the service has taken the file away.
    Gone(&'static str),
    /// Waits for the input.
    Await(Input),
    /// A SIGTERM comes.
    Fire,
}

#[derive(Default)]
struct Log {
    installs: Vec<String>,
    lists: Vec<Vec<(&'static str, bool)>>,
    request_at_install: Vec<bool>,
    snaps: Vec<Value>,
    inputs: Vec<Input>,
    plan_calls: Vec<String>,
    plan_states: Vec<Value>,
}

/// The plan a scripted run answers for an entry and a cycle.
type PlanAnswer = Box<dyn Fn(&str, usize) -> String>;

struct Scripted {
    folder: PathBuf,
    acts: Vec<Act>,
    interrupt: Interrupt,
    plan: PlanAnswer,
    log: Mutex<Log>,
}

const HELLO: &str = r#"{"t":"hello","protocol":"headless.1","store":"0.1.0"}"#;
const ASKED: &str = r#"{"t":"password","state":"asked"}"#;
const GIVEN: &str = r#"{"t":"password","state":"given"}"#;
const WAITING: &str = r#"{"t":"waiting_for_lock"}"#;
const SYNCING: &str = r#"{"t":"phase","phase":"syncing"}"#;
const DOWNLOADING: &str = r#"{"t":"phase","phase":"downloading"}"#;
const CHECKING: &str = r#"{"t":"phase","phase":"checking"}"#;
const CONFIRM: &str = r#"{"t":"confirm","hash":"00"}"#;
const NOT_CANCELLABLE: &str = r#"{"t":"cancellable","value":false}"#;
const COMMITTING: &str = r#"{"t":"phase","phase":"committing"}"#;
const FINISHING: &str = r#"{"t":"phase","phase":"finishing"}"#;
const DONE: &str = r#"{"t":"result","status":"done","changed":[],"pacnew":[],"hook_failures":[],"store_updated":false}"#;
const CANCELLED: &str = r#"{"t":"cancelled"}"#;
const CANCEL_DEMO: &str = r#"{"v":1,"op":"cancel","entry":"demo"}"#;
const INSTALLED: &str = r#"{"version":1,"state":"installed"}"#;

fn refused(code: &str, reason: Option<&str>) -> &'static str {
    let line = match reason {
        Some(reason) => {
            format!(r#"{{"t":"refused","code":"{code}","detail":{{"reason":"{reason}"}}}}"#)
        }
        None => format!(r#"{{"t":"refused","code":"{code}","detail":{{}}}}"#),
    };
    Box::leak(line.into_boxed_str())
}

fn read_state(folder: &Path) -> Value {
    serde_json::from_slice(&fs::read(folder.join(STATE)).unwrap()).unwrap()
}

fn plan_by_default(id: &str, _nth: usize) -> String {
    match id {
        "demo" => INSTALLED.to_string(),
        _ => r#"{"version":1,"state":"ready","downloadBytes":2000001,"packages":1,"upgrades":0}"#
            .to_string(),
    }
}

impl Scripted {
    fn new(home: &Home, acts: Vec<Act>) -> Self {
        Self {
            folder: home
                .scratch
                .path()
                .join("state/org.hyprnux.store/activation"),
            acts,
            interrupt: Interrupt::default(),
            plan: Box::new(plan_by_default),
            log: Mutex::new(Log::default()),
        }
    }

    fn log(&self) -> std::sync::MutexGuard<'_, Log> {
        lock(&self.log)
    }
}

impl Installer for Scripted {
    fn install(
        &self,
        entry: &Entry,
        list: &'static [Allowed],
        out: Out,
        inputs: Receiver<Input>,
    ) -> u8 {
        {
            let mut log = self.log();
            log.installs.push(entry.id.as_str().to_string());
            log.lists.push(
                list.iter()
                    .map(|allowed| {
                        (
                            allowed.name,
                            allowed.repos == crate::headless::list::HYPRNUX,
                        )
                    })
                    .collect(),
            );
            log.request_at_install
                .push(fs::symlink_metadata(self.folder.join(REQUEST)).is_ok());
        }
        for act in &self.acts {
            match act {
                Act::Line(line) => out(format!("{line}\n").as_bytes()),
                Act::Snap => {
                    let state = read_state(&self.folder);
                    self.log().snaps.push(state);
                }
                Act::Put(name, text) => {
                    // As a page writes: whole, by a rename. A file that is
                    // written in place may be taken while it is still empty.
                    let temporary = self.folder.join(format!(".{name}.put"));
                    fs::write(&temporary, text).unwrap();
                    fs::rename(&temporary, self.folder.join(name)).unwrap();
                }
                Act::Gone(name) => wait_gone(&self.folder, name),
                Act::Await(wanted) => {
                    let got = inputs
                        .recv_timeout(std::time::Duration::from_secs(20))
                        .expect("the input the script waits for");
                    self.log().inputs.push(got);
                    assert_eq!(&got, wanted);
                }
                Act::Fire => self.interrupt.fire(),
            }
        }
        // Whatever else came meanwhile.
        while let Ok(input) = inputs.try_recv() {
            self.log().inputs.push(input);
        }
        0
    }

    fn plan(&self, entry: &Entry, _list: &'static [Allowed]) -> String {
        let id = entry.id.as_str();
        let nth = {
            let mut log = self.log();
            let nth = log.plan_calls.iter().filter(|call| *call == id).count();
            log.plan_calls.push(id.to_string());
            let state = read_state(&self.folder);
            log.plan_states.push(state["plans"][id]["state"].clone());
            nth
        };
        (self.plan)(id, nth)
    }
}

/// A systemd that records the state it is called in.
struct Probe {
    folder: PathBuf,
    seen: Mutex<Vec<Value>>,
    calls: Mutex<Vec<String>>,
    reload_fails: bool,
    start_fails: bool,
}

impl Probe {
    fn new(home: &Home) -> Self {
        Self {
            folder: home
                .scratch
                .path()
                .join("state/org.hyprnux.store/activation"),
            seen: Mutex::new(Vec::new()),
            calls: Mutex::new(Vec::new()),
            reload_fails: false,
            start_fails: false,
        }
    }

    fn calls(&self) -> Vec<String> {
        lock(&self.calls).clone()
    }
}

impl Systemd for Probe {
    fn reload(&self) -> Result<(), SystemdError> {
        lock(&self.seen).push(read_state(&self.folder));
        lock(&self.calls).push("Reload".to_string());
        if self.reload_fails {
            Err(SystemdError::Call("Reload"))
        } else {
            Ok(())
        }
    }

    fn start(&self, unit: &UnitName) -> Result<(), SystemdError> {
        lock(&self.calls).push(format!("StartUnit {} replace", unit.as_str()));
        if self.start_fails {
            Err(SystemdError::Timeout)
        } else {
            Ok(())
        }
    }
}

fn service_with<'a>(home: &Home, installer: &'a dyn Installer, systemd: &'a Probe) -> Service<'a> {
    let entries = vec![demo(), other()];
    Service {
        dir: home.dir(),
        list: allowed_list(&entries),
        entries: Arc::new(entries),
        installer,
        systemd,
        config_home: Some(home.config()),
        interrupt: Interrupt::default(),
    }
}

fn service<'a>(home: &Home, installer: &'a Scripted, systemd: &'a Probe) -> Service<'a> {
    let mut service = service_with(home, installer, systemd);
    service.interrupt = installer.interrupt.clone();
    service
}

fn ask(home: &Home, text: &str) {
    home.folder().write(REQUEST, text.as_bytes()).unwrap();
}

const INSTALL_DEMO: &str = r#"{"v":1,"op":"install","entry":"demo"}"#;

fn key_file(home: &Home) -> PathBuf {
    home.config().join("hyprnux/demo/demo.json")
}

type Shown = (String, bool, bool, Option<String>);

/// `run` of a state: phase, busy, cancellable, error.
fn shown(state: &Value) -> Shown {
    let run = &state["run"];
    (
        run["phase"].as_str().unwrap().to_string(),
        run["busy"].as_bool().unwrap(),
        run["cancellable"].as_bool().unwrap(),
        run["error"].as_str().map(str::to_string),
    )
}

fn at(phase: &str, busy: bool, cancellable: bool) -> Shown {
    (phase.to_string(), busy, cancellable, None)
}

fn failed_with(error: &str) -> Shown {
    ("failed".to_string(), false, false, Some(error.to_string()))
}

fn plans(state: &Value) -> Value {
    state["plans"].clone()
}

// ---------------------------------------------------------------------------
// A whole run

#[test]
fn an_install_walks_every_state_in_order_and_ends_done() {
    let home = Home::new("service-ok");
    let installer = Scripted::new(
        &home,
        vec![
            Act::Snap,
            Act::Line(HELLO),
            Act::Snap,
            Act::Line(WAITING),
            Act::Snap,
            Act::Line(ASKED),
            Act::Line(GIVEN),
            Act::Snap,
            Act::Line(SYNCING),
            Act::Line(DOWNLOADING),
            Act::Snap,
            Act::Line(CHECKING),
            Act::Snap,
            Act::Line(CONFIRM),
            Act::Line(NOT_CANCELLABLE),
            Act::Snap,
            Act::Line(COMMITTING),
            Act::Snap,
            Act::Line(FINISHING),
            Act::Snap,
            Act::Line(DONE),
        ],
    );
    let systemd = Probe::new(&home);
    ask(&home, INSTALL_DEMO);
    assert_eq!(service(&home, &installer, &systemd).cycle(), 0);
    let log = installer.log();
    let seen: Vec<Shown> = log.snaps.iter().map(shown).collect();
    assert_eq!(
        seen,
        [
            at("authorizing", true, false),
            at("authorizing", true, true),
            at("authorizing", true, true),
            at("syncing", true, true),
            at("downloading", true, true),
            at("checking", true, true),
            at("checking", true, false),
            at("committing", true, false),
            at("finishing", true, false),
        ]
    );
    // A snapshot reads the last write: the number never goes back, and it
    // moves on whenever what the page shows changed (a line that changes
    // nothing writes nothing).
    let seqs: Vec<u64> = log
        .snaps
        .iter()
        .map(|s| s["seq"].as_u64().unwrap())
        .collect();
    assert!(seqs.windows(2).all(|pair| pair[0] <= pair[1]), "{seqs:?}");
    for (pair, shown) in seqs.windows(2).zip(seen.windows(2)) {
        if shown[0] != shown[1] {
            assert!(pair[0] < pair[1], "{seqs:?}");
        }
    }
    drop(log);
    // The three steps, with the run `activating` while they go on.
    assert_eq!(
        systemd.calls(),
        ["Reload", "StartUnit hyprnux-demo.service replace"]
    );
    assert_eq!(
        shown(&lock(&systemd.seen)[0]),
        at("activating", true, false)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(key_file(&home)).unwrap()).unwrap(),
        json!({"version": 1, "demo": {"enabled": true}})
    );
    let state = home.read_state();
    assert_eq!(shown(&state), at("done", false, false));
    assert_eq!(state["run"]["entry"], "demo");
    // The plan is computed again once it is on, and the other one's too.
    assert_eq!(
        plans(&state),
        json!({
            "demo": {"state": "ready", "downloadMegabytes": 0},
            "other": {"state": "ready", "downloadMegabytes": 3}
        })
    );
    assert_eq!(installer.log().plan_calls, ["demo", "other"]);
    // The request is gone, and so is everything of ours but the state and the
    // mark that tells the page to read the pages again.
    let mut names: Vec<String> = fs::read_dir(&installer.folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["reload.pending", "state.json"]);
}

#[test]
fn the_install_is_held_to_the_loaded_packages_of_the_hyprnux_repositories() {
    let home = Home::new("service-list");
    let installer = Scripted::new(&home, vec![Act::Line(HELLO), Act::Line(DONE)]);
    let systemd = Probe::new(&home);
    ask(&home, INSTALL_DEMO);
    service(&home, &installer, &systemd).cycle();
    assert_eq!(
        installer.log().lists,
        [[("hyprnux-demo", true), ("hyprnux-other", true)]]
    );
}

#[test]
fn done_with_problems_is_done_and_activates() {
    let home = Home::new("service-problems");
    let installer = Scripted::new(
        &home,
        vec![
            Act::Line(HELLO),
            Act::Line(r#"{"t":"result","status":"done_with_problems"}"#),
        ],
    );
    let systemd = Probe::new(&home);
    ask(&home, INSTALL_DEMO);
    service(&home, &installer, &systemd).cycle();
    assert_eq!(shown(&home.read_state()), at("done", false, false));
    assert_eq!(systemd.calls().len(), 2);
}

#[test]
fn a_request_is_deleted_before_any_work() {
    let home = Home::new("service-delete-first");
    let installer = Scripted::new(&home, vec![Act::Line(HELLO), Act::Line(DONE)]);
    let systemd = Probe::new(&home);
    ask(&home, INSTALL_DEMO);
    service(&home, &installer, &systemd).cycle();
    assert_eq!(installer.log().request_at_install, [false]);
}

// ---------------------------------------------------------------------------
// Plans

#[test]
fn with_no_request_every_plan_is_computed_and_nothing_is_installed() {
    let home = Home::new("service-plans");
    let mut installer = Scripted::new(&home, Vec::new());
    installer.plan = Box::new(|id, _| match id {
        "demo" => {
            r#"{"version":1,"state":"ready","downloadBytes":12345678,"packages":2,"upgrades":0}"#
                .to_string()
        }
        "other" => r#"{"version":1,"state":"refused","cause":"rule","reason":"updates_pending"}"#
            .to_string(),
        _ => unreachable!(),
    });
    let systemd = Probe::new(&home);
    assert_eq!(service(&home, &installer, &systemd).cycle(), 0);
    let state = home.read_state();
    assert_eq!(state["run"], Value::Null);
    assert_eq!(
        plans(&state),
        json!({
            "demo": {"state": "ready", "downloadMegabytes": 13},
            "other": {"state": "failed", "downloadMegabytes": null}
        })
    );
    let log = installer.log();
    assert!(log.installs.is_empty());
    // Each was `loading` when its computation began.
    assert_eq!(log.plan_calls, ["demo", "other"]);
    assert_eq!(log.plan_states, ["loading", "loading"]);
    assert!(systemd.calls().is_empty());
}

#[test]
fn a_plan_request_recomputes_that_entry_first() {
    let home = Home::new("service-plan-op");
    // A state from an earlier session: both plans ready.
    let folder = home.folder();
    folder
        .write(
            STATE,
            br#"{"v":1,"seq":40,"run":null,"plans":{"demo":{"state":"ready","downloadMegabytes":1},"other":{"state":"ready","downloadMegabytes":1}}}"#,
        )
        .unwrap();
    let installer = Scripted::new(&home, Vec::new());
    let systemd = Probe::new(&home);
    ask(&home, r#"{"v":1,"op":"plan","entry":"other"}"#);
    service(&home, &installer, &systemd).cycle();
    let log = installer.log();
    assert_eq!(log.plan_calls, ["other", "demo"]);
    // The asked one shows `loading` while it is computed; the other keeps
    // what it had until its turn.
    assert_eq!(log.plan_states, ["loading", "ready"]);
    assert!(log.installs.is_empty());
    assert!(home.read_state()["seq"].as_u64().unwrap() > 40);
}

#[test]
fn a_plan_that_is_not_a_plan_is_a_failed_plan() {
    let home = Home::new("service-plan-garbage");
    let mut installer = Scripted::new(&home, Vec::new());
    installer.plan = Box::new(|_, _| "<html>".to_string());
    let systemd = Probe::new(&home);
    service(&home, &installer, &systemd).cycle();
    assert_eq!(
        plans(&home.read_state()),
        json!({
            "demo": {"state": "failed", "downloadMegabytes": null},
            "other": {"state": "failed", "downloadMegabytes": null}
        })
    );
}

// ---------------------------------------------------------------------------
// Requests that are not accepted

#[test]
fn an_invalid_request_runs_nothing_and_is_a_failed_run_of_no_entry() {
    for (number, text) in [
        "",
        "{",
        "not json",
        "[]",
        r#"{"v":1,"op":"install"}"#,
        r#"{"v":1,"op":"install","entry":"absent"}"#,
        r#"{"v":1,"op":"install-demo","entry":"demo"}"#,
        r#"{"v":1,"op":"install","entry":"demo","extra":true}"#,
        r#"{"v":2,"op":"install","entry":"demo"}"#,
        r#"{"v":1,"op":"plan","entry":"../demo"}"#,
    ]
    .into_iter()
    .enumerate()
    {
        let home = Home::new(&format!("service-invalid-{number}"));
        let installer = Scripted::new(&home, vec![Act::Line(HELLO), Act::Line(DONE)]);
        let systemd = Probe::new(&home);
        ask(&home, text);
        assert_eq!(service(&home, &installer, &systemd).cycle(), 0, "{text}");
        let state = home.read_state();
        assert_eq!(state["run"]["entry"], Value::Null, "{text}");
        assert_eq!(shown(&state), failed_with("failed"), "{text}");
        assert!(installer.log().installs.is_empty(), "{text}");
        assert!(systemd.calls().is_empty(), "{text}");
        assert!(!home.folder().exists(REQUEST), "{text}");
        assert!(!key_file(&home).exists(), "{text}");
    }
}

#[test]
fn a_request_that_is_not_a_plain_file_is_refused_and_removed() {
    let home = Home::new("service-odd-request");
    let installer = Scripted::new(&home, Vec::new());
    let systemd = Probe::new(&home);
    let folder = home.folder();
    let target = home.scratch.path().join("elsewhere.json");
    fs::write(&target, INSTALL_DEMO).unwrap();
    symlink(&target, folder.path().join(REQUEST)).unwrap();
    service(&home, &installer, &systemd).cycle();
    assert_eq!(shown(&home.read_state()), failed_with("failed"));
    assert!(installer.log().installs.is_empty());
    assert!(!folder.exists(REQUEST));
    // What it pointed to is untouched.
    assert_eq!(fs::read_to_string(&target).unwrap(), INSTALL_DEMO);
    // And a request over the size cap.
    fs::write(folder.path().join(REQUEST), vec![b' '; 4096]).unwrap();
    service(&home, &installer, &systemd).cycle();
    assert_eq!(shown(&home.read_state()), failed_with("failed"));
    assert!(!folder.exists(REQUEST));
    assert!(installer.log().installs.is_empty());
}

#[test]
fn a_cancellation_with_nothing_to_cancel_changes_nothing() {
    let home = Home::new("service-idle-cancel");
    let installer = Scripted::new(&home, Vec::new());
    let systemd = Probe::new(&home);
    for text in [r#"{"v":1,"op":"cancel"}"#, CANCEL_DEMO] {
        ask(&home, text);
        service(&home, &installer, &systemd).cycle();
        assert_eq!(home.read_state()["run"], Value::Null, "{text}");
        assert!(!home.folder().exists(REQUEST));
    }
}

// ---------------------------------------------------------------------------
// How a run fails

#[test]
fn each_failure_is_a_word_and_leaves_the_machine_as_it_was() {
    let cases: Vec<(&str, Vec<Act>, &str)> = vec![
        (
            "deny",
            vec![
                Act::Line(HELLO),
                Act::Line(ASKED),
                Act::Line(refused("password_dismissed", None)),
            ],
            "denied",
        ),
        (
            "wrong",
            vec![
                Act::Line(HELLO),
                Act::Line(ASKED),
                Act::Line(refused("password_refused", None)),
            ],
            "denied",
        ),
        (
            "not-admin",
            vec![Act::Line(HELLO), Act::Line(refused("not_admin", None))],
            "denied",
        ),
        (
            "offline",
            vec![Act::Line(HELLO), Act::Line(refused("offline", None))],
            "offline",
        ),
        (
            "refused",
            vec![
                Act::Line(HELLO),
                Act::Line(refused("rule", Some("other_repo"))),
            ],
            "refused",
        ),
        (
            "updates",
            vec![
                Act::Line(HELLO),
                Act::Line(refused("rule", Some("updates_pending"))),
            ],
            "updates-pending",
        ),
        (
            "busy",
            vec![Act::Line(HELLO), Act::Line(refused("busy", None))],
            "store-busy",
        ),
        (
            "locked",
            vec![
                Act::Line(HELLO),
                Act::Line(GIVEN),
                Act::Line(DOWNLOADING),
                Act::Line(refused("locked", None)),
            ],
            "store-busy",
        ),
        (
            "unsettled",
            vec![Act::Line(HELLO), Act::Line(refused("unsettled", None))],
            "unsettled",
        ),
        (
            "no-last-line",
            vec![Act::Line(HELLO), Act::Line(GIVEN), Act::Line(COMMITTING)],
            "unsettled",
        ),
        (
            "fail",
            vec![
                Act::Line(HELLO),
                Act::Line(GIVEN),
                Act::Line(refused("failed", None)),
            ],
            "failed",
        ),
        ("silent", Vec::new(), "failed"),
    ];
    for (name, acts, error) in cases {
        let home = Home::new(&format!("service-fail-{name}"));
        let installer = Scripted::new(&home, acts);
        let systemd = Probe::new(&home);
        ask(&home, INSTALL_DEMO);
        assert_eq!(service(&home, &installer, &systemd).cycle(), 0, "{name}");
        let state = home.read_state();
        assert_eq!(shown(&state), failed_with(error), "{name}");
        assert_eq!(state["run"]["entry"], "demo", "{name}");
        assert!(systemd.calls().is_empty(), "{name}");
        assert!(!key_file(&home).exists(), "{name}");
        // The plans are still computed, the failed entry's included.
        assert_eq!(installer.log().plan_calls, ["demo", "other"], "{name}");
    }
}

#[test]
fn a_key_that_cannot_be_written_is_an_activation_failure_and_calls_nothing() {
    let home = Home::new("service-key-version");
    let path = key_file(&home);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, r#"{"version":7}"#).unwrap();
    let installer = Scripted::new(&home, vec![Act::Line(HELLO), Act::Line(DONE)]);
    let systemd = Probe::new(&home);
    ask(&home, INSTALL_DEMO);
    service(&home, &installer, &systemd).cycle();
    assert_eq!(shown(&home.read_state()), failed_with("activate-failed"));
    assert!(systemd.calls().is_empty());
    assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"version":7}"#);
    // Nothing was turned on: the page has nothing to read again.
    assert!(!installer.folder.join("reload.pending").exists());
}

#[test]
fn a_reload_or_a_start_that_fails_is_an_activation_failure() {
    for (name, reload_fails, start_fails, calls) in
        [("reload", true, false, 1), ("start", false, true, 2)]
    {
        let home = Home::new(&format!("service-systemd-{name}"));
        let installer = Scripted::new(&home, vec![Act::Line(HELLO), Act::Line(DONE)]);
        let mut systemd = Probe::new(&home);
        systemd.reload_fails = reload_fails;
        systemd.start_fails = start_fails;
        ask(&home, INSTALL_DEMO);
        service(&home, &installer, &systemd).cycle();
        let state = home.read_state();
        assert_eq!(shown(&state), failed_with("activate-failed"), "{name}");
        assert_eq!(systemd.calls().len(), calls, "{name}");
        // The package is in: the plan is computed, and a new click tries the
        // steps again.
        assert_eq!(state["plans"]["demo"]["state"], "ready", "{name}");
    }
}

// ---------------------------------------------------------------------------
// Cancelling

#[test]
fn a_cancellation_during_the_download_reaches_the_install_once_and_ends_cancelled() {
    let home = Home::new("service-cancel-download");
    let installer = Scripted::new(
        &home,
        vec![
            Act::Line(HELLO),
            Act::Line(GIVEN),
            Act::Line(DOWNLOADING),
            Act::Put(CANCEL, CANCEL_DEMO),
            Act::Await(Input::Cancel),
            Act::Line(CANCELLED),
        ],
    );
    let systemd = Probe::new(&home);
    ask(&home, INSTALL_DEMO);
    service(&home, &installer, &systemd).cycle();
    let state = home.read_state();
    assert_eq!(shown(&state), at("cancelled", false, false));
    assert_eq!(state["run"]["entry"], "demo");
    assert_eq!(installer.log().inputs, [Input::Cancel]);
    assert!(systemd.calls().is_empty());
    assert!(!key_file(&home).exists());
    assert!(!home.folder().exists(CANCEL));
}

#[test]
fn a_cancellation_while_waiting_for_the_lock_or_the_password_counts() {
    for (name, acts) in [
        ("lock", vec![Act::Line(HELLO), Act::Line(WAITING)]),
        ("password", vec![Act::Line(HELLO), Act::Line(ASKED)]),
    ] {
        let home = Home::new(&format!("service-cancel-{name}"));
        let mut script = acts;
        script.extend([
            Act::Put(CANCEL, r#"{"v":1,"op":"cancel"}"#),
            Act::Await(Input::Cancel),
            Act::Line(CANCELLED),
        ]);
        let installer = Scripted::new(&home, script);
        let systemd = Probe::new(&home);
        ask(&home, INSTALL_DEMO);
        service(&home, &installer, &systemd).cycle();
        assert_eq!(
            shown(&home.read_state()),
            at("cancelled", false, false),
            "{name}"
        );
    }
}

#[test]
fn a_cancellation_may_come_as_a_request_too() {
    let home = Home::new("service-cancel-request");
    let installer = Scripted::new(
        &home,
        vec![
            Act::Line(HELLO),
            Act::Put(REQUEST, r#"{"v":1,"op":"cancel"}"#),
            Act::Await(Input::Cancel),
            Act::Line(CANCELLED),
        ],
    );
    let systemd = Probe::new(&home);
    ask(&home, INSTALL_DEMO);
    service(&home, &installer, &systemd).cycle();
    assert_eq!(shown(&home.read_state()), at("cancelled", false, false));
    assert_eq!(installer.log().installs, ["demo"]);
}

#[test]
fn nothing_cancels_after_the_point_of_no_return() {
    let home = Home::new("service-cancel-late");
    let installer = Scripted::new(
        &home,
        vec![
            Act::Line(HELLO),
            Act::Line(CONFIRM),
            Act::Put(CANCEL, CANCEL_DEMO),
            Act::Gone(CANCEL),
            Act::Line(DONE),
        ],
    );
    let systemd = Probe::new(&home);
    ask(&home, INSTALL_DEMO);
    service(&home, &installer, &systemd).cycle();
    // The install went through, and the cancellation was dropped unread by it.
    assert_eq!(shown(&home.read_state()), at("done", false, false));
    assert!(installer.log().inputs.is_empty());
}

#[test]
fn a_cancellation_of_another_entry_is_not_one_for_this_run() {
    let home = Home::new("service-cancel-other");
    let installer = Scripted::new(
        &home,
        vec![
            Act::Line(HELLO),
            Act::Put(CANCEL, r#"{"v":1,"op":"cancel","entry":"other"}"#),
            Act::Gone(CANCEL),
            Act::Line(DONE),
        ],
    );
    let systemd = Probe::new(&home);
    ask(&home, INSTALL_DEMO);
    service(&home, &installer, &systemd).cycle();
    assert_eq!(shown(&home.read_state()), at("done", false, false));
    assert!(installer.log().inputs.is_empty());
}

#[test]
fn a_request_that_comes_during_a_run_is_deleted_without_effect() {
    let home = Home::new("service-stray");
    let installer = Scripted::new(
        &home,
        vec![
            Act::Line(HELLO),
            Act::Put(REQUEST, r#"{"v":1,"op":"install","entry":"other"}"#),
            Act::Gone(REQUEST),
            Act::Put(REQUEST, r#"{"v":1,"op":"plan","entry":"other"}"#),
            Act::Gone(REQUEST),
            Act::Put(REQUEST, "garbage"),
            Act::Gone(REQUEST),
            Act::Line(DONE),
        ],
    );
    let systemd = Probe::new(&home);
    ask(&home, INSTALL_DEMO);
    service(&home, &installer, &systemd).cycle();
    let log = installer.log();
    assert_eq!(log.installs, ["demo"]);
    assert!(log.inputs.is_empty());
    assert_eq!(shown(&home.read_state()), at("done", false, false));
    assert_eq!(home.read_state()["run"]["entry"], "demo");
}

#[test]
fn a_cancellation_left_from_before_belongs_to_no_run() {
    let home = Home::new("service-stale-cancel");
    let folder = home.folder();
    folder.write(CANCEL, CANCEL_DEMO.as_bytes()).unwrap();
    let installer = Scripted::new(&home, vec![Act::Line(HELLO), Act::Line(DONE)]);
    let systemd = Probe::new(&home);
    ask(&home, INSTALL_DEMO);
    service(&home, &installer, &systemd).cycle();
    assert!(installer.log().inputs.is_empty());
    assert!(!folder.exists(CANCEL));
    assert_eq!(shown(&home.read_state()), at("done", false, false));
}

#[test]
fn a_cancellation_is_sent_once_and_only_while_it_can_still_be_sent() {
    let home = Home::new("service-cancel-once");
    let folder = Arc::new(home.folder());
    let live = Live::new(Arc::clone(&folder), State::default());
    let (input, inputs) = mpsc::channel();
    {
        let mut inner = lock(&live.inner);
        inner.input = Some(input);
        inner.state.run = Some(Run::started(id("demo")));
    }
    let entries = [demo(), other()];
    // Not yet cancellable: dropped.
    folder.write(CANCEL, CANCEL_DEMO.as_bytes()).unwrap();
    handle_pending(&live, &entries, &id("demo"));
    assert!(inputs.try_recv().is_err());
    assert!(!folder.exists(CANCEL));
    lock(&live.inner).state.run.as_mut().unwrap().cancellable = true;
    // Cancellable: sent, once.
    for _ in 0..3 {
        folder.write(CANCEL, CANCEL_DEMO.as_bytes()).unwrap();
        handle_pending(&live, &entries, &id("demo"));
        assert!(!folder.exists(CANCEL));
    }
    assert_eq!(inputs.try_recv(), Ok(Input::Cancel));
    assert!(inputs.try_recv().is_err());
}

#[test]
fn a_signal_stops_the_run_and_starts_no_other() {
    let home = Home::new("service-signal");
    let installer = Scripted::new(
        &home,
        vec![
            Act::Line(HELLO),
            Act::Fire,
            Act::Await(Input::Signal),
            Act::Line(CANCELLED),
        ],
    );
    let systemd = Probe::new(&home);
    ask(&home, INSTALL_DEMO);
    assert_eq!(service(&home, &installer, &systemd).cycle(), 0);
    assert_eq!(shown(&home.read_state()), at("cancelled", false, false));
    // No plan is computed after it: the service is leaving.
    assert!(installer.log().plan_calls.is_empty());
    assert!(systemd.calls().is_empty());
}

#[test]
fn a_signal_before_the_first_request_leaves_it_where_it_is() {
    let home = Home::new("service-signal-early");
    let installer = Scripted::new(&home, vec![Act::Line(HELLO), Act::Line(DONE)]);
    let systemd = Probe::new(&home);
    ask(&home, INSTALL_DEMO);
    installer.interrupt.fire();
    assert_eq!(service(&home, &installer, &systemd).cycle(), 0);
    assert!(installer.log().installs.is_empty());
    assert!(home.folder().exists(REQUEST));
}

// ---------------------------------------------------------------------------
// Recovery

const BUSY_STATE: &str = r#"{"v":1,"seq":5,"run":{"entry":"demo","phase":"downloading","busy":true,"cancellable":true,"error":null},"plans":{"demo":{"state":"ready","downloadMegabytes":9},"other":{"state":"ready","downloadMegabytes":4}}}"#;

#[test]
fn settling_closes_a_run_that_was_busy_and_changes_nothing_else() {
    let home = Home::new("service-settle");
    let installer = Scripted::new(&home, Vec::new());
    let systemd = Probe::new(&home);
    home.folder().write(STATE, BUSY_STATE.as_bytes()).unwrap();
    assert_eq!(service(&home, &installer, &systemd).settle(), 0);
    let state = home.read_state();
    assert_eq!(shown(&state), failed_with("unsettled"));
    assert_eq!(state["run"]["entry"], "demo");
    assert_eq!(state["seq"], 6);
    assert_eq!(
        plans(&state),
        json!({
            "demo": {"state": "ready", "downloadMegabytes": 9},
            "other": {"state": "ready", "downloadMegabytes": 4}
        })
    );
    // Only that rule: no plan, no install, no step.
    assert!(installer.log().plan_calls.is_empty());
    assert!(installer.log().installs.is_empty());
    assert!(systemd.calls().is_empty());
}

#[test]
fn settling_leaves_a_state_that_is_not_busy_byte_for_byte() {
    let home = Home::new("service-settle-idle");
    let installer = Scripted::new(&home, Vec::new());
    let systemd = Probe::new(&home);
    let idle = br#"{"v":1,"seq":8,"run":{"entry":"demo","phase":"done","busy":false,"cancellable":false,"error":null},"plans":{}}"#;
    home.folder().write(STATE, idle).unwrap();
    service(&home, &installer, &systemd).settle();
    assert_eq!(
        fs::read(home.folder().path().join(STATE)).unwrap(),
        idle.to_vec()
    );
    // And no state at all makes none.
    let empty = Home::new("service-settle-none");
    service(&empty, &installer, &systemd).settle();
    assert!(!empty.folder().exists(STATE));
}

#[test]
fn settling_does_nothing_while_another_service_holds_the_folder() {
    let home = Home::new("service-settle-held");
    let installer = Scripted::new(&home, Vec::new());
    let systemd = Probe::new(&home);
    let alive = home.folder();
    alive.write(STATE, BUSY_STATE.as_bytes()).unwrap();
    let _held = alive.try_lock().unwrap().expect("free");
    assert_eq!(service(&home, &installer, &systemd).settle(), 0);
    assert_eq!(
        fs::read_to_string(alive.path().join(STATE)).unwrap(),
        BUSY_STATE
    );
}

#[test]
fn a_cycle_recovers_a_dead_run_before_anything_else() {
    let home = Home::new("service-recover");
    let installer = Scripted::new(&home, Vec::new());
    let systemd = Probe::new(&home);
    home.folder().write(STATE, BUSY_STATE.as_bytes()).unwrap();
    service(&home, &installer, &systemd).cycle();
    let state = home.read_state();
    assert_eq!(shown(&state), failed_with("unsettled"));
    assert!(state["seq"].as_u64().unwrap() > 5);
}

#[test]
fn a_state_that_is_not_ours_is_started_over() {
    let home = Home::new("service-garbage-state");
    let installer = Scripted::new(&home, Vec::new());
    let systemd = Probe::new(&home);
    home.folder().write(STATE, b"{\"v\":9}").unwrap();
    service(&home, &installer, &systemd).cycle();
    let state = home.read_state();
    assert_eq!(state["v"], 1);
    assert_eq!(state["run"], Value::Null);
    assert_eq!(state["plans"].as_object().unwrap().len(), 2);
}

#[test]
fn a_plan_of_an_entry_that_is_gone_is_dropped() {
    let home = Home::new("service-gone-entry");
    let installer = Scripted::new(&home, Vec::new());
    let systemd = Probe::new(&home);
    home.folder()
        .write(
            STATE,
            br#"{"v":1,"seq":1,"run":null,"plans":{"vanished":{"state":"ready","downloadMegabytes":1}}}"#,
        )
        .unwrap();
    service(&home, &installer, &systemd).cycle();
    let plans = home.read_state()["plans"].clone();
    assert!(plans.get("vanished").is_none());
    assert!(plans.get("demo").is_some());
}

// ---------------------------------------------------------------------------
// The folder

#[test]
fn a_service_that_finds_the_folder_held_leaves_at_once() {
    let home = Home::new("service-held");
    let installer = Scripted::new(&home, vec![Act::Line(HELLO), Act::Line(DONE)]);
    let systemd = Probe::new(&home);
    ask(&home, INSTALL_DEMO);
    let first = home.folder();
    let _held = first.try_lock().unwrap().expect("free");
    assert_eq!(service(&home, &installer, &systemd).cycle(), 0);
    assert!(installer.log().installs.is_empty());
    assert!(installer.log().plan_calls.is_empty());
    // The request waits for the one that holds the folder.
    assert!(first.exists(REQUEST));
}

#[test]
fn the_refusing_seam_and_an_unusable_folder_run_nothing() {
    let home = Home::new("service-refuse");
    let installer = Scripted::new(&home, vec![Act::Line(HELLO), Act::Line(DONE)]);
    let systemd = Probe::new(&home);
    let mut refusing = service(&home, &installer, &systemd);
    refusing.dir = ActivationDir::Refuse;
    assert_eq!(refusing.cycle(), 0);
    assert_eq!(refusing.settle(), 0);
    // A base that is a file: the folder cannot be made.
    let broken = Home::new("service-unusable");
    fs::remove_dir(broken.scratch.path().join("state")).unwrap();
    fs::write(broken.scratch.path().join("state"), b"a file").unwrap();
    let mut unusable = service(&broken, &installer, &systemd);
    unusable.dir = broken.dir();
    assert_eq!(unusable.cycle(), 1);
    assert_eq!(unusable.settle(), 1);
    assert!(installer.log().installs.is_empty());
    assert!(systemd.calls().is_empty());
}

#[test]
fn the_service_line_runs_a_cycle_or_a_settle() {
    let home = Home::new("service-run");
    let installer = Scripted::new(&home, Vec::new());
    let systemd = Probe::new(&home);
    home.folder().write(STATE, BUSY_STATE.as_bytes()).unwrap();
    let service = service(&home, &installer, &systemd);
    assert_eq!(service.run(true), 0);
    assert!(installer.log().plan_calls.is_empty());
    assert_eq!(service.run(false), 0);
    assert_eq!(installer.log().plan_calls, ["demo", "other"]);
}
