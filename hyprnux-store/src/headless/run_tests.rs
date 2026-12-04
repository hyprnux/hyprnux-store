//! Whole headless runs (`docs/headless-install.md` §14): the pacman
//! backend plans (its pacman a fixture), and the root helper built here
//! runs, started by `fake-pkexec` in a sandbox, as the runner's own
//! end-to-end tests do. Debug builds only, like them. Nothing is elevated
//! and no real pacman, pkexec or network call runs.

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use super::control::Input;
use super::line::{LINES_MAX, LINE_MAX};
use super::list::Allowed;
use super::run::{install, plan, PlanSeams, Seams};
use crate::ident::PackageName;
use crate::planner::journal::{Journal, Origin};
use crate::planner::pacman_runner::e2e_tests::{
    replacement_side, AppSide, HelperSide, KEY_STDERR, KEY_STDOUT,
};
use crate::planner::StepRunner;
use crate::private_dir::RuntimeDir;
use crate::state_dir::StateDir;
use crate::test_support::{Scratch, TestPkg};

/// What a run printed, line by line, and its exit.
struct Ran {
    lines: Vec<Value>,
    raw: Vec<Vec<u8>>,
    exit: u8,
}

impl Ran {
    fn types(&self) -> Vec<String> {
        self.lines
            .iter()
            .map(|line| line["t"].as_str().unwrap().to_string())
            .collect()
    }

    fn last(&self) -> &Value {
        self.lines.last().unwrap()
    }

    fn has(&self, wanted: &str) -> bool {
        self.types().iter().any(|t| t == wanted)
    }

    /// Exactly one terminal line, the last; every line under the caps.
    fn well_formed(&self) {
        let terminal = ["result", "refused", "cancelled"];
        let types = self.types();
        let count = types
            .iter()
            .filter(|t| terminal.contains(&t.as_str()))
            .count();
        assert_eq!(count, 1, "{types:?}");
        assert!(
            terminal.contains(&types.last().unwrap().as_str()),
            "{types:?}"
        );
        assert_eq!(types[0], "hello", "{types:?}");
        assert!(self.raw.len() <= LINES_MAX, "{types:?}");
        for (raw, value) in self.raw.iter().zip(&self.lines) {
            assert!(raw.ends_with(b"\n"));
            if value["t"] != "outcome" {
                assert!(raw.len() < LINE_MAX, "{}", raw.len());
            }
        }
    }
}

/// The app side whose pacman answers the plan of `extra/tree` with
/// `stdout` and `status`, `extra` holding `tree` and `vlc`, and `local`
/// installed.
fn app_answering(label: &str, local: &[TestPkg], stdout: &[u8], status: i32) -> AppSide {
    AppSide::answering(
        label,
        &[
            TestPkg::sync("tree", "2.3.2-1", "A tree"),
            TestPkg::sync("vlc", "3.0.21-1", "A player"),
        ],
        local,
        "tree",
        stdout,
        status,
    )
}

/// `tree` installed already: `-Sup --needed` lists nothing.
fn app_installed(label: &str) -> AppSide {
    app_answering(
        label,
        &[TestPkg::local("tree", "2.3.2-1", "A tree", None)],
        b"",
        0,
    )
}

/// `vlc` 3.0.20-1 installed, and its upgrade rides along with the plan.
fn app_with_upgrade(label: &str) -> AppSide {
    app_answering(
        label,
        &[TestPkg::local("vlc", "3.0.20-1", "A player", None)],
        b"extra/tree 2.3.2-1 44562\nextra/vlc 3.0.21-1 9000\n",
        0,
    )
}

/// The list the runner scenarios use: the sandbox's `extra/tree`, as the
/// runner's own end-to-end tests script it.
const TREE: &[Allowed] = &[Allowed {
    name: "tree",
    repos: &["extra"],
}];

/// NetworkManager as a test sets it; its network refuses every call.
#[cfg(feature = "net")]
struct Nm(crate::net::status::Connectivity);

#[cfg(feature = "net")]
impl crate::sources::updates::Network for Nm {
    fn read(&self) -> crate::net::status::NetSnapshot {
        crate::net::status::NetSnapshot {
            connectivity: self.0,
            metered: crate::net::status::Metered::Unknown,
            unreachable: false,
        }
    }

    fn net(&self, _: crate::net::status::NetSnapshot) -> crate::net::Net {
        crate::net::Net::Refuse
    }
}

#[cfg(feature = "net")]
const ONLINE: Nm = Nm(crate::net::status::Connectivity::Full);

/// How a run is set up beyond its sides.
struct Setup {
    list: &'static [Allowed],
    name: &'static str,
    journal: Journal,
    plan_cap: Duration,
    #[cfg(feature = "net")]
    network: Nm,
    /// What the test sends when a line of this type is printed.
    react: Vec<(&'static str, Input)>,
    /// What the test sends once fake-pkexec waits at its password gate.
    at_the_gate: Option<Input>,
}

impl Setup {
    fn tree() -> Self {
        Self {
            list: TREE,
            name: "tree",
            journal: Journal::new(StateDir::Refuse),
            plan_cap: Duration::from_secs(90),
            #[cfg(feature = "net")]
            network: ONLINE,
            react: Vec::new(),
            at_the_gate: None,
        }
    }

    fn on(mut self, line: &'static str, input: Input) -> Self {
        self.react.push((line, input));
        self
    }

    /// `input` once fake-pkexec is at its password gate, not at the
    /// `password` line: that line comes before the stand-in has started,
    /// and an interrupt then races with its start (the runner's own
    /// end-to-end cancel waits for the gate too).
    fn at_the_gate(mut self, input: Input) -> Self {
        self.at_the_gate = Some(input);
        self
    }
}

/// Sends `input` on `send` once the gate FIFO has its reader: opening it
/// to write blocks until fake-pkexec opens it in `gate`, past its traps.
/// The write end is kept open, unwritten, so the stand-in stays waiting in
/// its read until the input ends it; [`Gate::release`] lets it go.
struct Gate {
    path: std::path::PathBuf,
    writer: Arc<Mutex<Option<std::fs::File>>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Gate {
    fn new(helper: &HelperSide) -> Self {
        Self {
            path: helper.base().join("fake/password.gate"),
            writer: Arc::new(Mutex::new(None)),
            thread: Mutex::new(None),
        }
    }

    fn arm(&self, send: Sender<Input>, input: Input) {
        let mut thread = self.thread.lock().unwrap();
        if thread.is_some() {
            return;
        }
        let (path, writer) = (self.path.clone(), Arc::clone(&self.writer));
        *thread = Some(std::thread::spawn(move || {
            let Ok(file) = std::fs::OpenOptions::new().write(true).open(&path) else {
                return;
            };
            *writer.lock().unwrap() = Some(file);
            let _ = send.send(input);
        }));
    }

    /// After the run: a writer still waiting for a reader is let go by one
    /// (it then sends into a channel nobody reads), and the write end is
    /// closed.
    fn release(&self) {
        if let Some(thread) = self.thread.lock().unwrap().take() {
            let _reader = rustix::fs::open(
                &self.path,
                rustix::fs::OFlags::RDONLY
                    | rustix::fs::OFlags::NONBLOCK
                    | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            );
            thread.join().unwrap();
        }
        self.writer.lock().unwrap().take();
    }
}

/// One headless install of `setup.name` over `app`, run by `fake-pkexec` in
/// `mode` against `helper`.
fn run_install(app: &AppSide, helper: &HelperSide, mode: &str, setup: Setup) -> Ran {
    let (send, receive) = mpsc::channel::<Input>();
    let raw = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
    let gate = Arc::new(Gate::new(helper));
    let out = {
        let raw = Arc::clone(&raw);
        let send: Mutex<Sender<Input>> = Mutex::new(send.clone());
        let react = setup.react.clone();
        let (gate, at_the_gate) = (Arc::clone(&gate), setup.at_the_gate);
        Arc::new(move |line: &[u8]| {
            let value: Value = serde_json::from_slice(line).unwrap();
            raw.lock().unwrap().push(line.to_vec());
            if let (Some(input), true) = (at_the_gate, value["t"] == "password") {
                gate.arm(send.lock().unwrap().clone(), input);
            }
            for (wanted, input) in &react {
                let t = value["t"].as_str().unwrap();
                let phase = value["phase"].as_str().unwrap_or("");
                if *wanted == t || *wanted == format!("{t}:{phase}") {
                    let _ = send.lock().unwrap().send(*input);
                }
            }
        })
    };
    let runner = Arc::new(app.runner(helper, mode));
    let backend = Arc::clone(&app.backend);
    let seams = Seams {
        list: setup.list,
        store_version: "0.1.0",
        runtime: Some(app.sandbox.runtime()),
        backend: Box::new(move || Ok(backend)),
        #[cfg(feature = "net")]
        network: &setup.network,
        runner: Box::new(move |_| Ok(runner as Arc<dyn StepRunner>)),
        journal: setup.journal.clone(),
        out,
        plan_cap: setup.plan_cap,
    };
    let name: PackageName = setup.name.parse().unwrap();
    let exit = install(&name, seams, receive);
    drop(send);
    gate.release();
    let raw = raw.lock().unwrap().clone();
    let lines = raw
        .iter()
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect();
    Ran { lines, raw, exit }
}

#[test]
fn ok_installs_with_every_line_in_the_contract_s_order() {
    let app = AppSide::new("headless-ok");
    let helper = HelperSide::tree("headless-ok-helper");
    let ran = run_install(&app, &helper, "ok", Setup::tree());
    ran.well_formed();
    assert_eq!(ran.exit, 0, "{:?}", ran.lines);
    assert_eq!(helper.local_entries(), ["tree-2.3.2-1"]);
    let types = ran.types();
    let at = |t: &str, from: usize| {
        from + types[from..]
            .iter()
            .position(|x| x == t)
            .unwrap_or_else(|| panic!("{t} after {from}: {types:?}"))
    };
    let asked = at("password", 0);
    assert_eq!(ran.lines[asked]["state"], "asked");
    let given = at("password", asked + 1);
    assert_eq!(ran.lines[given]["state"], "given");
    assert_eq!(types[given + 1], "cancellable");
    assert_eq!(ran.lines[given + 1]["value"], true);
    let accepted = at("accepted", given);
    let outcome = at("outcome", accepted);
    let crossed = at("cancellable", outcome);
    assert_eq!(ran.lines[crossed]["value"], false);
    let confirm = at("confirm", crossed);
    assert_eq!(confirm, crossed + 1, "{types:?}");
    assert_eq!(ran.lines[confirm]["hash"].as_str().unwrap().len(), 64);
    let committing = ran
        .lines
        .iter()
        .position(|l| l["t"] == "phase" && l["phase"] == "committing")
        .unwrap();
    assert!(committing > confirm, "{types:?}");
    assert!(ran
        .lines
        .iter()
        .any(|l| l["t"] == "phase" && l["phase"] == "syncing"));
    assert_eq!(ran.last()["status"], "done");
    assert_eq!(ran.last()["changed"], serde_json::json!(["tree"]));
    // pacman's own text never reaches the stream.
    assert!(!types.iter().any(|t| t == "line"), "{types:?}");
    for raw in &ran.raw {
        let text = String::from_utf8_lossy(raw);
        assert!(!text.contains("installing tree"), "{text}");
    }
}

#[test]
fn a_name_off_the_list_is_refused_before_anything_is_read() {
    let app = AppSide::new("headless-off-list");
    let helper = HelperSide::tree("headless-off-list-helper");
    let mut setup = Setup::tree();
    setup.name = "vlc";
    let ran = run_install(&app, &helper, "ok", setup);
    ran.well_formed();
    assert_eq!(ran.types(), ["hello", "refused"]);
    assert_eq!(ran.last()["code"], "request");
    assert_eq!(ran.last()["detail"]["reason"], "not_allowed");
    assert_eq!(ran.exit, 2);
    assert!(!helper.pkexec_ran());
    // Not even the private copy was made.
    assert!(!app
        .sandbox
        .scratch
        .path()
        .join("run/hyprnux-store/pacman")
        .exists());
}

#[test]
fn a_held_root_lane_is_busy_before_any_prompt() {
    let app = AppSide::new("headless-busy");
    let helper = HelperSide::tree("headless-busy-helper");
    let held = crate::root_lane::try_take(&app.sandbox.runtime())
        .unwrap()
        .expect("free");
    let ran = run_install(&app, &helper, "ok", Setup::tree());
    ran.well_formed();
    assert_eq!(ran.types(), ["hello", "refused"]);
    assert_eq!(ran.last()["code"], "busy");
    assert_eq!(ran.exit, 6);
    assert!(!helper.pkexec_ran());
    drop(held);
    // A child another test forks right then shares the lock until its exec
    // closes the copy: wait for the lane before the next run.
    the_lane_comes_free(&app.sandbox.runtime());
    // Once let go, the next run takes it.
    let ran = run_install(&app, &helper, "ok", Setup::tree());
    assert_eq!(ran.exit, 0, "{:?}", ran.lines);
}

#[test]
fn the_root_lane_is_held_through_the_run_and_let_go_after() {
    let app = AppSide::new("headless-lane");
    let helper = HelperSide::tree("headless-lane-helper");
    let runtime = app.sandbox.runtime();
    let seen_busy = Arc::new(Mutex::new(None));
    // A second take during the password prompt finds it held.
    helper.fifo("password.gate");
    let gate = helper.base().join("fake/password.gate");
    let watcher = {
        let seen_busy = Arc::clone(&seen_busy);
        let path = runtime.path().to_owned();
        move || {
            let again =
                RuntimeDir::from_value(Some(path.as_os_str()), rustix::process::geteuid().as_raw())
                    .unwrap();
            *seen_busy.lock().unwrap() =
                Some(crate::root_lane::try_take(&again).unwrap().is_none());
            std::fs::write(&gate, b"go\n").unwrap();
        }
    };
    let (send, receive) = mpsc::channel::<Input>();
    let raw = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
    let watcher = Mutex::new(Some(watcher));
    let out = {
        let raw = Arc::clone(&raw);
        Arc::new(move |line: &[u8]| {
            raw.lock().unwrap().push(line.to_vec());
            if line.starts_with(b"{\"t\":\"password\",\"state\":\"asked\"") {
                if let Some(watch) = watcher.lock().unwrap().take() {
                    std::thread::spawn(watch);
                }
            }
        })
    };
    let runner = Arc::new(app.runner(&helper, "password-gate"));
    let backend = Arc::clone(&app.backend);
    #[cfg(feature = "net")]
    let network = ONLINE;
    let exit = install(
        &"tree".parse().unwrap(),
        Seams {
            list: TREE,
            store_version: "0.1.0",
            runtime: Some(runtime),
            backend: Box::new(move || Ok(backend)),
            #[cfg(feature = "net")]
            network: &network,
            runner: Box::new(move |_| Ok(runner as Arc<dyn StepRunner>)),
            journal: Journal::new(StateDir::Refuse),
            out,
            plan_cap: Duration::from_secs(90),
        },
        receive,
    );
    drop(send);
    assert_eq!(exit, 0, "{:?}", raw.lock().unwrap());
    assert_eq!(*seen_busy.lock().unwrap(), Some(true));
    the_lane_comes_free(&app.sandbox.runtime());
}

/// The lane is let go within a bound ([`crate::flock::comes_free`]): not a
/// single try, as a child another test forks right then shares the lock
/// until its exec closes the copy; and the wait lets go of its own take by
/// name, so a child forked during it holds nothing the next run would meet.
fn the_lane_comes_free(runtime: &RuntimeDir) {
    crate::flock::comes_free(
        &runtime.path().join("hyprnux-store/root-lane.lock"),
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    );
}

#[test]
fn already_installed_is_done_with_nothing_changed_and_no_password() {
    let app = app_installed("headless-installed");
    let helper = HelperSide::tree("headless-installed-helper");
    let ran = run_install(&app, &helper, "ok", Setup::tree());
    ran.well_formed();
    assert_eq!(ran.types(), ["hello", "result"]);
    assert_eq!(ran.last()["status"], "done");
    assert_eq!(ran.last()["changed"], serde_json::json!([]));
    assert_eq!(ran.exit, 0);
    assert!(!helper.pkexec_ran());
}

#[test]
fn a_pending_upgrade_is_refused_before_the_password() {
    let app = app_with_upgrade("headless-upgrades");
    let helper = HelperSide::tree("headless-upgrades-helper");
    let ran = run_install(&app, &helper, "ok", Setup::tree());
    ran.well_formed();
    assert_eq!(ran.types(), ["hello", "refused"]);
    assert_eq!(ran.last()["code"], "rule");
    assert_eq!(ran.last()["detail"]["reason"], "updates_pending");
    assert_eq!(ran.exit, 6);
    assert!(!helper.pkexec_ran());
}

#[test]
fn a_target_from_another_repository_than_its_entry_is_refused() {
    const ELSEWHERE: &[Allowed] = &[Allowed {
        name: "tree",
        repos: &["hyprnux-core"],
    }];
    let app = AppSide::new("headless-target");
    let helper = HelperSide::tree("headless-target-helper");
    let mut setup = Setup::tree();
    setup.list = ELSEWHERE;
    let ran = run_install(&app, &helper, "ok", setup);
    ran.well_formed();
    assert_eq!(ran.last()["code"], "rule");
    assert_eq!(ran.last()["detail"]["reason"], "target");
    assert!(!helper.pkexec_ran());
}

#[cfg(feature = "net")]
#[test]
fn offline_or_a_portal_is_refused_before_the_prompt() {
    use crate::net::status::Connectivity;
    for connectivity in [Connectivity::None, Connectivity::Portal] {
        let app = AppSide::new("headless-offline");
        let helper = HelperSide::tree("headless-offline-helper");
        let mut setup = Setup::tree();
        setup.network = Nm(connectivity);
        let ran = run_install(&app, &helper, "ok", setup);
        ran.well_formed();
        assert_eq!(ran.types(), ["hello", "refused"]);
        assert_eq!(ran.last()["code"], "offline");
        assert_eq!(ran.exit, 14);
        assert!(!helper.pkexec_ran());
    }
}

#[test]
fn the_plan_past_its_cap_is_a_timeout_before_the_prompt() {
    let app = AppSide::new("headless-plan-cap");
    let helper = HelperSide::tree("headless-plan-cap-helper");
    let mut setup = Setup::tree();
    setup.plan_cap = Duration::ZERO;
    let ran = run_install(&app, &helper, "ok", setup);
    ran.well_formed();
    assert_eq!(ran.last()["code"], "timeout");
    assert_eq!(ran.exit, 8);
    assert!(!helper.pkexec_ran());
}

#[test]
fn dismiss_is_password_dismissed() {
    let app = AppSide::new("headless-dismiss");
    let helper = HelperSide::tree("headless-dismiss-helper");
    let ran = run_install(&app, &helper, "dismiss", Setup::tree());
    ran.well_formed();
    assert_eq!(ran.types(), ["hello", "password", "refused"]);
    assert_eq!(ran.last()["code"], "password_dismissed");
    assert_eq!(ran.exit, 13);
    assert!(!helper.committed());
}

#[test]
fn denied_and_no_agent_are_password_refused() {
    for mode in ["denied", "no-agent"] {
        let app = AppSide::new("headless-denied");
        let helper = HelperSide::tree("headless-denied-helper");
        let ran = run_install(&app, &helper, mode, Setup::tree());
        ran.well_formed();
        assert_eq!(ran.last()["code"], "password_refused", "{mode}");
        assert_eq!(ran.exit, 13);
        assert!(!helper.committed());
    }
}

#[test]
fn plan_changed_and_version_mismatch_are_changed() {
    for mode in ["plan-changed", "version-mismatch"] {
        let app = AppSide::new("headless-changed");
        let helper = HelperSide::tree("headless-changed-helper");
        let root_plan = if mode == "plan-changed" {
            "extra/tree 2.3.2-1\nextra/vlc 3.0.21-1\n"
        } else {
            "extra/tree 2.3.3-1\n"
        };
        helper.stage("root-plan", root_plan, "", 0);
        let ran = run_install(&app, &helper, mode, Setup::tree());
        ran.well_formed();
        assert_eq!(ran.last()["code"], "changed", "{mode}: {:?}", ran.lines);
        assert_eq!(ran.exit, 6);
        assert!(!ran.has("confirm"));
        assert!(!helper.committed());
    }
}

/// The helper's plan replaces `man`, which print mode could not see: the
/// outcome differs, nothing is confirmed, and headless adopts nothing.
#[test]
fn replacement_is_refused_by_the_rule_and_never_adopted() {
    let app = AppSide::new("headless-replacement");
    let helper = replacement_side("headless-replacement-helper");
    let ran = run_install(&app, &helper, "replacement", Setup::tree());
    ran.well_formed();
    assert_eq!(ran.last()["code"], "rule");
    assert_eq!(ran.last()["detail"]["reason"], "replacement");
    assert_eq!(ran.exit, 6);
    assert!(!ran.has("outcome") && !ran.has("confirm"));
    assert!(!helper.committed());
    assert_eq!(helper.local_entries(), ["man-1.0-1"]);
}

#[test]
fn hook_failure_is_done_with_problems() {
    let app = AppSide::new("headless-hook");
    let helper = HelperSide::tree("headless-hook-helper");
    helper.fake(
        "commit.after",
        b":: Processing package changes...\ninstalling tree...\n\
          stderr: warning: /etc/tree.conf installed as /etc/tree.conf.pacnew\n\
          :: Running post-transaction hooks...\n(1/2) Arming ConditionNeedsUpdate...\n\
          (2/2) Updating the MIME type database...\n\
          stderr: error: command failed to execute correctly\n",
    );
    let ran = run_install(&app, &helper, "hook-failure", Setup::tree());
    ran.well_formed();
    assert_eq!(ran.last()["status"], "done_with_problems");
    assert_eq!(ran.last()["hook_failures"], serde_json::json!([2]));
    assert_eq!(
        ran.last()["pacnew"],
        serde_json::json!(["/etc/tree.conf.pacnew"])
    );
    assert_eq!(ran.exit, 7);
}

#[test]
fn key_missing_is_keyring_needed() {
    let app = AppSide::new("headless-key");
    let helper = HelperSide::tree("headless-key-helper");
    // pacman stopped on a key import, as the update's own test records it.
    helper.stage("download", KEY_STDOUT, KEY_STDERR, 1);
    let ran = run_install(&app, &helper, "ok", Setup::tree());
    ran.well_formed();
    assert_eq!(ran.last()["code"], "keyring_needed", "{:?}", ran.lines);
    assert_eq!(ran.exit, 6);
    assert!(!helper.committed());
}

#[test]
fn a_cancel_at_the_password_prompt_is_cancelled() {
    for input in [Input::Cancel, Input::Eof, Input::Signal] {
        let app = AppSide::new("headless-cancel-prompt");
        let helper = HelperSide::tree("headless-cancel-prompt-helper");
        helper.fifo("password.gate");
        let setup = Setup::tree().at_the_gate(input);
        let ran = run_install(&app, &helper, "password-gate", setup);
        ran.well_formed();
        assert_eq!(ran.types(), ["hello", "password", "cancelled"], "{input:?}");
        assert_eq!(ran.exit, 8);
        assert!(helper.pacman_log().is_empty());
    }
}

#[test]
fn a_cancel_mid_download_is_cancelled_and_changes_nothing() {
    let app = AppSide::new("headless-slow");
    let helper = HelperSide::tree("headless-slow-helper");
    let setup = Setup::tree().on("phase:downloading", Input::Cancel);
    let ran = run_install(&app, &helper, "slow", setup);
    ran.well_formed();
    assert_eq!(ran.last()["t"], "cancelled", "{:?}", ran.lines);
    assert_eq!(ran.exit, 8);
    assert!(!ran.has("confirm"));
    assert!(!helper.committed());
}

#[test]
fn a_bad_stdin_line_before_the_crossing_is_a_protocol_refusal() {
    let app = AppSide::new("headless-bad-stdin");
    let helper = HelperSide::tree("headless-bad-stdin-helper");
    let setup = Setup::tree().on("phase:downloading", Input::Bad);
    let ran = run_install(&app, &helper, "slow", setup);
    ran.well_formed();
    assert_eq!(ran.last()["code"], "protocol", "{:?}", ran.lines);
    assert_eq!(ran.last()["detail"]["reason"], "bad_message");
    assert_eq!(ran.exit, 3);
    assert!(!helper.committed());
}

/// Past `cancellable:false`, a cancel, an EOF, a signal or a bad line
/// changes nothing: the run reaches its result.
#[test]
fn after_the_crossing_every_input_is_ignored() {
    for input in [Input::Cancel, Input::Eof, Input::Signal, Input::Bad] {
        let app = AppSide::new("headless-crossed");
        let helper = HelperSide::tree("headless-crossed-helper");
        let setup = Setup::tree().on("confirm", input);
        let ran = run_install(&app, &helper, "ok", setup);
        ran.well_formed();
        assert_eq!(ran.last()["status"], "done", "{input:?}: {:?}", ran.lines);
        assert_eq!(ran.exit, 0);
        assert_eq!(helper.local_entries(), ["tree-2.3.2-1"]);
    }
}

#[test]
fn a_headless_run_is_journalled_as_installed_by_settings() {
    let app = AppSide::new("headless-journal");
    let helper = HelperSide::tree("headless-journal-helper");
    let state = Scratch::new("headless-journal-state");
    let journal = Journal::new(StateDir::Sandbox(state.path().to_owned()));
    let mut setup = Setup::tree();
    setup.journal = journal.clone();
    let ran = run_install(&app, &helper, "ok", setup);
    assert_eq!(ran.exit, 0, "{:?}", ran.lines);
    let records = journal.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].origin(), Some(Origin::Settings));
    assert_eq!(records[0].lane(), crate::planner::action::Lane::Root);
    assert_eq!(
        records[0].state(),
        Some(crate::planner::journal::EndState::Done)
    );
}

#[test]
fn the_origin_reads_installed_by_settings_in_english_and_french() {
    use crate::i18n::{keys, I18n};
    assert_eq!(Origin::Settings.title_key(), keys::ACTIVITY_SETTINGS);
    assert_eq!(
        I18n::builtin_for("en").t(keys::ACTIVITY_SETTINGS),
        "Installed by Settings"
    );
    assert_eq!(
        I18n::builtin_for("fr").t(keys::ACTIVITY_SETTINGS),
        "Installé par Réglages"
    );
}

// ---------------------------------------------------------------------------
// --plan

fn run_plan(app: &AppSide, list: &'static [Allowed], name: &str, cap: Duration) -> (Value, u8) {
    let backend = Arc::clone(&app.backend);
    let (json, exit) = plan(
        &name.parse().unwrap(),
        PlanSeams {
            list,
            backend: Box::new(move || Ok(backend)),
            plan_cap: cap,
        },
    );
    assert!(
        json.ends_with('\n') && json.matches('\n').count() == 1,
        "{json}"
    );
    (serde_json::from_str(&json).unwrap(), exit)
}

#[test]
fn plan_says_ready_with_its_sizes() {
    let app = AppSide::new("headless-plan-ready");
    let (value, exit) = run_plan(&app, TREE, "tree", Duration::from_secs(90));
    assert_eq!(
        value,
        serde_json::json!({"version":1,"state":"ready","downloadBytes":44562,"packages":1,"upgrades":0})
    );
    assert_eq!(exit, 0);
}

#[test]
fn plan_says_installed_refused_and_failed() {
    let app = app_installed("headless-plan-installed");
    let (value, exit) = run_plan(&app, TREE, "tree", Duration::from_secs(90));
    assert_eq!(value, serde_json::json!({"version":1,"state":"installed"}));
    assert_eq!(exit, 0);

    let app = AppSide::new("headless-plan-off-list");
    let (value, exit) = run_plan(&app, TREE, "vlc", Duration::from_secs(90));
    assert_eq!(
        value,
        serde_json::json!({"version":1,"state":"refused","cause":"request","reason":"not_allowed"})
    );
    assert_eq!(exit, 2);

    let app = app_with_upgrade("headless-plan-upgrades");
    let (value, exit) = run_plan(&app, TREE, "tree", Duration::from_secs(90));
    assert_eq!(
        value,
        serde_json::json!({"version":1,"state":"refused","cause":"rule","reason":"updates_pending"})
    );
    assert_eq!(exit, 6);

    let app = app_answering("headless-plan-failed", &[], b"", 1);
    let (value, exit) = run_plan(&app, TREE, "tree", Duration::from_secs(90));
    assert_eq!(
        value,
        serde_json::json!({"version":1,"state":"failed","cause":"plan"})
    );
    assert_eq!(exit, 1);

    let app = AppSide::new("headless-plan-timeout");
    let (value, exit) = run_plan(&app, TREE, "tree", Duration::ZERO);
    assert_eq!(
        value,
        serde_json::json!({"version":1,"state":"failed","cause":"timeout"})
    );
    assert_eq!(exit, 1);
}

/// `--plan` makes no network call and no refresh: it takes no network seam
/// at all, and the plan is the copy's.
#[test]
fn plan_never_reads_the_network() {
    // PlanSeams has no network field: this compiles only while it has
    // none. The run above answered from the copy alone.
    let seams = |app: &AppSide| {
        let backend = Arc::clone(&app.backend);
        PlanSeams {
            list: TREE,
            backend: Box::new(move || Ok(backend)),
            plan_cap: Duration::from_secs(1),
        }
    };
    let app = AppSide::new("headless-plan-no-net");
    let _ = seams(&app);
}
