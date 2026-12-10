//! The service over the real headless install: its pacman backend (a
//! fixture), the root helper built here and `fake-pkexec`, as the headless
//! runs' own end-to-end tests set them up (`headless/run_tests.rs`). Only
//! the three seams of the service stay fake: the entry (a package the
//! sandbox's `extra` holds), the folder (a scratch) and the user manager
//! ([`Probe`]). Debug builds only, like those tests. Nothing is elevated.

use std::time::Duration;

use super::*;
use crate::activation::testing::entry;
use crate::headless;
use crate::planner::journal::Journal;
use crate::planner::pacman_runner::e2e_tests::{AppSide, HelperSide, KEY_STDERR, KEY_STDOUT};
use crate::planner::StepRunner;
use crate::state_dir::StateDir;
use crate::test_support::TestPkg;

/// The sandbox's `extra/tree`, as the headless runs' tests list it: the
/// real list holds every entry to the Hyprnux repositories, which no
/// sandbox repository is.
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

/// The install and the plan of the entry's package over the sandbox, run by
/// `fake-pkexec` in `mode` against `helper`.
struct Store {
    app: AppSide,
    helper: HelperSide,
    mode: &'static str,
    /// The folder a cancellation is written into, and the phase that
    /// triggers it.
    cancel_at: Option<(PathBuf, &'static str)>,
    #[cfg(feature = "net")]
    connectivity: crate::net::status::Connectivity,
}

impl Store {
    fn new(label: &str, mode: &'static str) -> Self {
        Self::on(
            AppSide::new(label),
            HelperSide::tree(&format!("{label}-helper")),
            mode,
        )
    }

    fn on(app: AppSide, helper: HelperSide, mode: &'static str) -> Self {
        Self {
            app,
            helper,
            mode,
            cancel_at: None,
            #[cfg(feature = "net")]
            connectivity: crate::net::status::Connectivity::Full,
        }
    }
}

impl Installer for Store {
    fn install(
        &self,
        entry: &Entry,
        _list: &'static [Allowed],
        out: Out,
        inputs: Receiver<Input>,
    ) -> u8 {
        // The page's cancellation, written when the install says the phase:
        // the service's own watcher takes it, as it takes a page's.
        let out: Out = match self.cancel_at.clone() {
            Some((folder, phase)) => {
                let wanted = format!("\"phase\":\"{phase}\"");
                Arc::new(move |line: &[u8]| {
                    out(line);
                    if String::from_utf8_lossy(line).contains(&wanted) {
                        let temporary = folder.join(".cancel.json.put");
                        fs::write(&temporary, CANCEL_ANY).unwrap();
                        fs::rename(&temporary, folder.join(CANCEL)).unwrap();
                    }
                })
            }
            None => out,
        };
        let runner = Arc::new(self.app.runner(&self.helper, self.mode));
        let backend = Arc::clone(&self.app.backend);
        #[cfg(feature = "net")]
        let network = Nm(self.connectivity);
        headless::run::install(
            &entry.package,
            headless::run::Seams {
                list: TREE,
                store_version: "0.1.0",
                runtime: Some(self.app.sandbox.runtime()),
                backend: Box::new(move || Ok(backend)),
                #[cfg(feature = "net")]
                network: &network,
                runner: Box::new(move |_| Ok(runner as Arc<dyn StepRunner>)),
                journal: Journal::new(StateDir::Refuse),
                out,
                plan_cap: Duration::from_secs(90),
            },
            inputs,
        )
    }

    fn plan(&self, entry: &Entry, _list: &'static [Allowed]) -> String {
        let backend = Arc::clone(&self.app.backend);
        headless::run::plan(
            &entry.package,
            headless::run::PlanSeams {
                list: TREE,
                backend: Box::new(move || Ok(backend)),
                plan_cap: Duration::from_secs(90),
            },
        )
        .0
    }
}

const CANCEL_ANY: &str = r#"{"v":1,"op":"cancel"}"#;
const INSTALL_TREE: &str = r#"{"v":1,"op":"install","entry":"tree"}"#;

fn tree() -> Entry {
    entry(
        "tree",
        "tree",
        "hyprnux-tree.service",
        "tree/tree.json",
        "tree.enabled",
        1,
    )
}

/// One cycle with `tree` the only entry.
fn run(home: &Home, store: &Store, systemd: &Probe) -> Value {
    let entries = vec![tree()];
    let service = Service {
        dir: home.dir(),
        list: allowed_list(&entries),
        entries: Arc::new(entries),
        installer: store,
        systemd,
        config_home: Some(home.config()),
        interrupt: Interrupt::default(),
    };
    ask(home, INSTALL_TREE);
    assert_eq!(service.cycle(), 0);
    home.read_state()
}

fn tree_key(home: &Home) -> PathBuf {
    home.config().join("hyprnux/tree/tree.json")
}

/// The run of a state that failed, on `tree`, with `error`, and nothing
/// done on the machine.
fn assert_failed(state: &Value, error: &str, store: &Store, systemd: &Probe, home: &Home) {
    assert_eq!(shown(state), failed_with(error), "{state}");
    assert_eq!(state["run"]["entry"], "tree");
    assert!(systemd.calls().is_empty());
    assert!(!tree_key(home).exists());
    assert!(!store.helper.committed());
}

#[test]
fn ok_installs_then_writes_the_key_reloads_and_starts_the_unit() {
    let home = Home::new("svc-e2e-ok");
    let store = Store::new("svc-e2e-ok-app", "ok");
    let systemd = Probe::new(&home);
    let state = run(&home, &store, &systemd);
    assert_eq!(shown(&state), at("done", false, false), "{state}");
    assert_eq!(store.helper.local_entries(), ["tree-2.3.2-1"]);
    assert_eq!(
        systemd.calls(),
        ["Reload", "StartUnit hyprnux-tree.service replace"]
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(tree_key(&home)).unwrap()).unwrap(),
        json!({"version": 1, "tree": {"enabled": true}})
    );
    assert_eq!(
        state["plans"]["tree"],
        json!({"state": "ready", "downloadMegabytes": 1})
    );
}

#[test]
fn deny_is_denied_whatever_the_way_the_password_was_refused() {
    for mode in ["dismiss", "denied", "no-agent"] {
        let home = Home::new("svc-e2e-deny");
        let store = Store::new("svc-e2e-deny-app", mode);
        let systemd = Probe::new(&home);
        let state = run(&home, &store, &systemd);
        assert_failed(&state, "denied", &store, &systemd, &home);
    }
}

#[cfg(feature = "net")]
#[test]
fn offline_or_a_portal_is_offline_before_any_prompt() {
    use crate::net::status::Connectivity;
    for connectivity in [Connectivity::None, Connectivity::Portal] {
        let home = Home::new("svc-e2e-offline");
        let mut store = Store::new("svc-e2e-offline-app", "ok");
        store.connectivity = connectivity;
        let systemd = Probe::new(&home);
        let state = run(&home, &store, &systemd);
        assert_failed(&state, "offline", &store, &systemd, &home);
        assert!(!store.helper.pkexec_ran());
    }
}

/// `vlc` 3.0.20-1 installed, and its upgrade rides along with the plan.
#[test]
fn refused_for_a_pending_upgrade_is_updates_pending() {
    let app = AppSide::answering(
        "svc-e2e-upgrades-app",
        &[
            TestPkg::sync("tree", "2.3.2-1", "A tree"),
            TestPkg::sync("vlc", "3.0.21-1", "A player"),
        ],
        &[TestPkg::local("vlc", "3.0.20-1", "A player", None)],
        "tree",
        b"extra/tree 2.3.2-1 44562\nextra/vlc 3.0.21-1 9000\n",
        0,
    );
    let home = Home::new("svc-e2e-upgrades");
    let store = Store::on(app, HelperSide::tree("svc-e2e-upgrades-helper"), "ok");
    let systemd = Probe::new(&home);
    let state = run(&home, &store, &systemd);
    assert_failed(&state, "updates-pending", &store, &systemd, &home);
    assert!(!store.helper.pkexec_ran());
    // The plan says so too: nothing to show as a size.
    assert_eq!(
        state["plans"]["tree"],
        json!({"state": "failed", "downloadMegabytes": null})
    );
}

#[test]
fn fail_is_failed_and_leaves_the_machine_as_it_was() {
    // The plan the helper makes is not the one the app showed.
    let home = Home::new("svc-e2e-fail-changed");
    let store = Store::new("svc-e2e-fail-changed-app", "plan-changed");
    store.helper.stage(
        "root-plan",
        "extra/tree 2.3.2-1\nextra/vlc 3.0.21-1\n",
        "",
        0,
    );
    let systemd = Probe::new(&home);
    let state = run(&home, &store, &systemd);
    assert_failed(&state, "failed", &store, &systemd, &home);

    // pacman stopped on a key import.
    let home = Home::new("svc-e2e-fail-key");
    let store = Store::new("svc-e2e-fail-key-app", "ok");
    store.helper.stage("download", KEY_STDOUT, KEY_STDERR, 1);
    let systemd = Probe::new(&home);
    let state = run(&home, &store, &systemd);
    assert_failed(&state, "failed", &store, &systemd, &home);
}

#[test]
fn a_hook_that_failed_is_done_and_activates() {
    let home = Home::new("svc-e2e-hook");
    let store = Store::new("svc-e2e-hook-app", "hook-failure");
    store.helper.fake(
        "commit.after",
        b":: Processing package changes...\ninstalling tree...\n\
          stderr: warning: /etc/tree.conf installed as /etc/tree.conf.pacnew\n\
          :: Running post-transaction hooks...\n(1/2) Arming ConditionNeedsUpdate...\n\
          (2/2) Updating the MIME type database...\n\
          stderr: error: command failed to execute correctly\n",
    );
    let systemd = Probe::new(&home);
    let state = run(&home, &store, &systemd);
    assert_eq!(shown(&state), at("done", false, false), "{state}");
    assert_eq!(systemd.calls().len(), 2);
    assert!(tree_key(&home).exists());
}

#[test]
fn slow_download_is_cancelled_from_the_page_and_changes_nothing() {
    let home = Home::new("svc-e2e-slow");
    let mut store = Store::new("svc-e2e-slow-app", "slow");
    store.cancel_at = Some((
        home.scratch
            .path()
            .join("state/org.hyprnux.store/activation"),
        "downloading",
    ));
    let systemd = Probe::new(&home);
    let state = run(&home, &store, &systemd);
    assert_eq!(shown(&state), at("cancelled", false, false), "{state}");
    assert_eq!(state["run"]["entry"], "tree");
    assert!(systemd.calls().is_empty());
    assert!(!tree_key(&home).exists());
    assert!(!store.helper.committed());
    assert!(!home.folder().exists(CANCEL));
}

#[test]
fn slow_lock_is_store_busy_before_any_prompt() {
    let home = Home::new("svc-e2e-lock");
    let store = Store::new("svc-e2e-lock-app", "ok");
    // The Store's own window holds the root lane.
    let held = crate::root_lane::try_take(&store.app.sandbox.runtime())
        .unwrap()
        .expect("free");
    let systemd = Probe::new(&home);
    let state = run(&home, &store, &systemd);
    assert_failed(&state, "store-busy", &store, &systemd, &home);
    assert!(!store.helper.pkexec_ran());
    drop(held);
}
