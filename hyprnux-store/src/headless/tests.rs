//! The headless mode's unit tests (`docs/headless-install.md` §14): the
//! list, the rule as a pure function, the exit mappings over every failure
//! and refusal code, the line renderer against golden lines, the stdin
//! reader and the root lane's lock. Whole runs are `run_tests.rs`.

use std::fs;
use std::sync::Mutex;

use serde_json::Value;

use super::control::{read_controls, Input, STDIN_LINES_MAX, STDIN_LINE_MAX};
use super::line::{failure_code, render, Code, Line, LINE_MAX, PROTOCOL};
use super::list::{find, of_system, Allowed, HYPRNUX};
use super::rule::{check, check_outcome, differs, Facts, Reason};
use crate::activation::entries;
use crate::backend::SystemRoot;
use crate::helper::exit::Exit;
use crate::helper::protocol::{
    self, Action, Outcome, Phase as HelperPhase, PlanPackage, PlanRemoval, PlanReplacement,
    RefusalCode,
};
use crate::ident::{PackageName, TransactionId};
use crate::planner::pacman_runner::HelperFailure;
use crate::planner::PasswordStep;
use crate::private_dir::RuntimeDir;
use crate::test_support::{runtime_fixture, Scratch};

// ---------------------------------------------------------------------------
// The closed list

/// A sandbox standing for `/`, with the entries' folder made (0755 at
/// every level) and one entry file per `(id, package)`.
fn system_with(packages: &[(&str, &str)]) -> (Scratch, SystemRoot) {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("headless-list");
    fs::set_permissions(scratch.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let mut dir = scratch.path().to_path_buf();
    for part in entries::DIR.trim_start_matches('/').split('/') {
        dir.push(part);
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    }
    for (id, package) in packages {
        let text = format!(
            "{{\"v\":1,\"id\":\"{id}\",\"package\":\"{package}\",\
             \"unit\":\"{package}.service\",\"file\":\"{id}/{id}.json\",\
             \"key\":\"{id}.enabled\",\"version\":1}}"
        );
        let path = dir.join(format!("{id}.json"));
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let root = SystemRoot::sandbox(scratch.path()).unwrap();
    (scratch, root)
}

#[test]
fn the_list_is_the_entries_packages_from_the_hyprnux_repositories_alone() {
    let (_scratch, root) = system_with(&[("demo", "hyprnux-example"), ("other", "hyprnux-other")]);
    let list = of_system(&root);
    let names: Vec<&str> = list.iter().map(|allowed| allowed.name).collect();
    assert_eq!(names, ["hyprnux-example", "hyprnux-other"]);
    for allowed in list {
        assert_eq!(
            allowed.repos,
            [
                "hyprnux-core",
                "hyprnux-pro",
                "hyprnux-enterprise",
                "hyprnux-testing"
            ]
        );
        assert_eq!(allowed.repos, HYPRNUX);
    }
}

#[test]
fn an_entry_that_is_not_valid_adds_nothing_to_the_list() {
    use std::os::unix::fs::PermissionsExt;
    let (scratch, root) = system_with(&[("demo", "hyprnux-example")]);
    let dir = scratch.path().join(entries::DIR.trim_start_matches('/'));
    // An unknown field, and an id that is not the name of the file.
    for (name, text) in [
        (
            "extra.json",
            r#"{"v":1,"id":"extra","package":"hyprnux-extra","unit":"a.service","file":"a.json","key":"a","version":1,"more":1}"#,
        ),
        (
            "wrong.json",
            r#"{"v":1,"id":"other","package":"hyprnux-wrong","unit":"a.service","file":"a.json","key":"a","version":1}"#,
        ),
    ] {
        let path = dir.join(name);
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let names: Vec<&str> = of_system(&root).iter().map(|a| a.name).collect();
    assert_eq!(names, ["hyprnux-example"]);
}

#[test]
fn a_system_without_entries_has_an_empty_list() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("headless-list-none");
    fs::set_permissions(scratch.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let root = SystemRoot::sandbox(scratch.path()).unwrap();
    assert!(of_system(&root).is_empty());
    let (_scratch, root) = system_with(&[]);
    assert!(of_system(&root).is_empty());
}

/// The group is the shipped protected list's `HYPRNUX`.
#[test]
fn hyprnux_is_the_protected_list_s_group() {
    let shipped: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/data/helper/protected-packages.json"
    )))
    .unwrap();
    let group: Vec<&str> = shipped["repo_groups"]["HYPRNUX"]
        .as_array()
        .unwrap()
        .iter()
        .map(|repo| repo.as_str().unwrap())
        .collect();
    assert_eq!(group, HYPRNUX);
}

#[test]
fn only_a_listed_name_is_found() {
    let (_scratch, root) = system_with(&[("demo", "hyprnux-example")]);
    let list = of_system(&root);
    let example: PackageName = "hyprnux-example".parse().unwrap();
    assert_eq!(
        find(list, &example).map(|a| a.name),
        Some("hyprnux-example")
    );
    for other in [
        "vlc",
        "hyprnux-example-extra",
        "Hyprnux-example",
        "hyprnux-exampl",
    ] {
        let name: PackageName = other.parse().unwrap();
        assert!(find(list, &name).is_none(), "{other}");
    }
}

// ---------------------------------------------------------------------------
// The rule, a pure function

const EXAMPLE: Allowed = Allowed {
    name: "hyprnux-example",
    repos: HYPRNUX,
};

fn line(repo: &str, name: &str, action: Action, third: bool) -> PlanPackage {
    PlanPackage {
        repo: repo.parse().unwrap(),
        name: name.parse().unwrap(),
        version: "0.1.0-12".into(),
        action,
        third_party: third.then(|| repo.parse().unwrap()),
    }
}

fn example() -> PlanPackage {
    line("hyprnux-core", "hyprnux-example", Action::Install, false)
}

fn outcome_of(targets: &[&str], plan: Vec<PlanPackage>) -> Outcome {
    Outcome {
        id: "0123456789abcdef0123456789abcdef"
            .parse::<TransactionId>()
            .unwrap(),
        verb: "install".into(),
        targets: targets.iter().map(|t| t.to_string()).collect(),
        plan,
        replacements: Vec::new(),
        removals: Vec::new(),
        download_bytes: 1,
        commit_argv: Vec::new(),
    }
}

fn facts<'a>(targets: &'a [String], plan: &'a [PlanPackage]) -> Facts<'a> {
    Facts {
        install: true,
        targets,
        plan,
        replacements: false,
        removals: false,
    }
}

#[test]
fn the_plain_install_of_the_listed_package_passes() {
    let targets = vec!["hyprnux-example".to_string()];
    let plan = [
        example(),
        line("extra", "libexample", Action::Install, false),
    ];
    assert_eq!(check(&EXAMPLE, &facts(&targets, &plan)), Ok(()));
    // Pinned to a repository of its entry, too.
    let pinned = vec!["hyprnux-pro/hyprnux-example".to_string()];
    let plan = [line(
        "hyprnux-pro",
        "hyprnux-example",
        Action::Install,
        false,
    )];
    assert_eq!(check(&EXAMPLE, &facts(&pinned, &plan)), Ok(()));
}

#[test]
fn condition_1_a_removal_is_refused() {
    let targets = vec!["hyprnux-example".to_string()];
    let plan = [example()];
    let mut with = facts(&targets, &plan);
    with.removals = true;
    assert_eq!(check(&EXAMPLE, &with), Err(Reason::Removal));
    let mut outcome = outcome_of(&["hyprnux-example"], vec![example()]);
    outcome.removals.push(PlanRemoval {
        name: "man".parse().unwrap(),
        version: "1.0-1".into(),
    });
    assert_eq!(check_outcome(&EXAMPLE, &outcome), Err(Reason::Removal));
}

#[test]
fn condition_2_a_replacement_is_refused() {
    let targets = vec!["hyprnux-example".to_string()];
    let plan = [example()];
    let mut with = facts(&targets, &plan);
    with.replacements = true;
    assert_eq!(check(&EXAMPLE, &with), Err(Reason::Replacement));
    let mut outcome = outcome_of(&["hyprnux-example"], vec![example()]);
    outcome.replacements.push(PlanReplacement {
        old: "man".parse().unwrap(),
        new: "core/man-db".parse().unwrap(),
    });
    assert_eq!(check_outcome(&EXAMPLE, &outcome), Err(Reason::Replacement));
}

#[test]
fn condition_3_a_third_party_line_is_refused_even_a_dependency() {
    let targets = vec!["hyprnux-example".to_string()];
    let plan = [example(), line("mine", "libexample", Action::Install, true)];
    assert_eq!(
        check(&EXAMPLE, &facts(&targets, &plan)),
        Err(Reason::ThirdParty)
    );
    let outcome = outcome_of(
        &["hyprnux-example"],
        vec![line(
            "hyprnux-core",
            "hyprnux-example",
            Action::Install,
            true,
        )],
    );
    assert_eq!(check_outcome(&EXAMPLE, &outcome), Err(Reason::ThirdParty));
}

#[test]
fn condition_4_the_target_must_be_exactly_the_listed_package() {
    let plan = [example()];
    for targets in [
        vec![],
        vec!["vlc".to_string()],
        vec!["hyprnux-example".to_string(), "vlc".to_string()],
        vec!["extra/hyprnux-example".to_string()],
        vec!["hyprnux-example-x".to_string()],
    ] {
        assert_eq!(
            check(&EXAMPLE, &facts(&targets, &plan)),
            Err(Reason::Target),
            "{targets:?}"
        );
    }
    let targets = vec!["hyprnux-example".to_string()];
    // Its line from a repository outside its entry, as an upgrade, or none.
    for plan in [
        vec![line("extra", "hyprnux-example", Action::Install, false)],
        vec![line(
            "hyprnux-core",
            "hyprnux-example",
            Action::Upgrade,
            false,
        )],
        vec![line("extra", "libexample", Action::Install, false)],
        vec![example(), example()],
    ] {
        assert_eq!(
            check(&EXAMPLE, &facts(&targets, &plan)),
            Err(Reason::Target),
            "{plan:?}"
        );
    }
    // Not an install.
    let plan = [example()];
    let mut with = facts(&targets, &plan);
    with.install = false;
    assert_eq!(check(&EXAMPLE, &with), Err(Reason::Target));
    let mut outcome = outcome_of(&["hyprnux-example"], vec![example()]);
    outcome.verb = "sysupgrade".into();
    assert_eq!(check_outcome(&EXAMPLE, &outcome), Err(Reason::Target));
}

#[test]
fn condition_6_a_pending_upgrade_riding_along_is_refused() {
    let targets = vec!["hyprnux-example".to_string()];
    let plan = [example(), line("core", "linux", Action::Upgrade, false)];
    assert_eq!(
        check(&EXAMPLE, &facts(&targets, &plan)),
        Err(Reason::UpdatesPending)
    );
    let outcome = outcome_of(&["hyprnux-example"], plan.to_vec());
    assert_eq!(
        check_outcome(&EXAMPLE, &outcome),
        Err(Reason::UpdatesPending)
    );
}

#[test]
fn an_outcome_that_differs_says_what_the_rule_sees_else_plan_differs() {
    let mut outcome = outcome_of(&["hyprnux-example"], vec![example()]);
    assert_eq!(differs(&outcome), Reason::PlanDiffers);
    outcome
        .plan
        .push(line("mine", "libexample", Action::Install, true));
    assert_eq!(differs(&outcome), Reason::ThirdParty);
    outcome.replacements.push(PlanReplacement {
        old: "man".parse().unwrap(),
        new: "core/man-db".parse().unwrap(),
    });
    assert_eq!(differs(&outcome), Reason::Replacement);
    // The helper lists the replaced package among its removals too: that
    // one is the replacement's.
    outcome.removals.push(PlanRemoval {
        name: "man".parse().unwrap(),
        version: "1.0-1".into(),
    });
    assert_eq!(differs(&outcome), Reason::Replacement);
    assert_eq!(check_outcome(&EXAMPLE, &outcome), Err(Reason::Replacement));
    outcome.removals.push(PlanRemoval {
        name: "nano".parse().unwrap(),
        version: "8.0-1".into(),
    });
    assert_eq!(differs(&outcome), Reason::Removal);
    // A pending upgrade alone is a plan that differs: only 1 to 3 are read.
    let outcome = outcome_of(
        &["hyprnux-example"],
        vec![example(), line("core", "linux", Action::Upgrade, false)],
    );
    assert_eq!(differs(&outcome), Reason::PlanDiffers);
}

#[test]
fn the_reasons_are_the_contract_s_words() {
    let words: Vec<&str> = Reason::ALL.iter().map(|r| r.word()).collect();
    assert_eq!(
        words,
        [
            "removal",
            "replacement",
            "third_party",
            "target",
            "plan_differs",
            "updates_pending"
        ]
    );
}

// ---------------------------------------------------------------------------
// Codes and exits

#[test]
fn every_code_has_the_contract_s_exit() {
    let table: Vec<(&str, u8)> = Code::ALL.iter().map(|c| (c.word(), c.exit())).collect();
    assert_eq!(
        table,
        [
            ("internal", 1),
            ("request", 2),
            ("protocol", 3),
            ("policy", 4),
            ("locks_unusable", 4),
            ("protected", 5),
            ("rule", 6),
            ("question", 6),
            ("changed", 6),
            ("locked", 6),
            ("busy", 6),
            ("key", 6),
            ("keyring_needed", 6),
            ("failed", 6),
            ("timeout", 8),
            ("unsafe_install", 10),
            ("not_installed", 10),
            ("incomplete", 11),
            ("unsettled", 11),
            ("password_dismissed", 13),
            ("password_refused", 13),
            ("not_admin", 13),
            ("offline", 14),
        ]
    );
    // Never pkexec's own.
    assert!(Code::ALL.iter().all(|c| c.exit() != 126 && c.exit() != 127));
}

#[test]
fn every_helper_failure_has_a_code() {
    let table: Vec<(HelperFailure, &str)> = HelperFailure::ALL
        .iter()
        .map(|&f| (f, failure_code(f).word()))
        .collect();
    use crate::planner::pacman_runner::BuildStop;
    let expected = [
        (HelperFailure::Launch, "internal"),
        (HelperFailure::AuthFailed, "password_refused"),
        (HelperFailure::NotAdmin, "not_admin"),
        (HelperFailure::VersionMismatch, "protocol"),
        (HelperFailure::Protocol, "protocol"),
        (HelperFailure::Request, "request"),
        (HelperFailure::Policy, "policy"),
        (HelperFailure::LocksUnusable, "locks_unusable"),
        (HelperFailure::Protected, "protected"),
        (HelperFailure::Busy, "locked"),
        (HelperFailure::Question, "question"),
        (HelperFailure::UnreadableOutput, "question"),
        (HelperFailure::KeyNeeded, "key"),
        (HelperFailure::KeyringNeeded, "keyring_needed"),
        (HelperFailure::KeyringUpdated, "keyring_needed"),
        (HelperFailure::KeyringUncertain, "keyring_needed"),
        (HelperFailure::KeyringFiles, "keyring_needed"),
        (HelperFailure::Stopped, "timeout"),
        (HelperFailure::UnsafeInstall, "unsafe_install"),
        (HelperFailure::UnsignedSource, "unsafe_install"),
        (HelperFailure::NotInstalled, "not_installed"),
        (HelperFailure::AurNotInstalled, "not_installed"),
        (HelperFailure::Failed, "failed"),
        (HelperFailure::BuildStopped(BuildStop::Mismatch), "failed"),
        (HelperFailure::BuildStopped(BuildStop::Unsafe), "failed"),
        (HelperFailure::BuildStopped(BuildStop::Machine), "failed"),
        (
            HelperFailure::BuildStopped(BuildStop::SystemOutdated),
            "failed",
        ),
        (HelperFailure::BuildStopped(BuildStop::Network), "failed"),
        (HelperFailure::BuildStopped(BuildStop::Sandbox), "failed"),
        (HelperFailure::BuildStopped(BuildStop::Other), "failed"),
        (HelperFailure::BuildFailed, "failed"),
        (HelperFailure::Incomplete, "incomplete"),
        (HelperFailure::Unsettled, "unsettled"),
    ];
    assert_eq!(table, expected);
}

/// The headless exit of each helper refusal, through the client's own
/// mapping, is the helper's exit for it; `hash` alone differs: the client
/// reads a refused hash as a protocol error (exit 3, the Store's), which is
/// what it means here.
#[test]
fn the_exit_of_each_helper_refusal_is_the_helper_s() {
    use crate::planner::pacman_runner::client::refusal_error;
    use crate::planner::StoreError;
    for code in RefusalCode::ALL {
        let refusal = protocol::Refusal {
            code,
            detail: Default::default(),
        };
        let ours = match refusal_error(&refusal) {
            StoreError::Helper(failure) => failure_code(failure),
            StoreError::StalePlan => Code::Changed,
            other => panic!("{code:?}: {other:?}"),
        };
        if code == RefusalCode::Hash {
            assert_eq!(ours, Code::Protocol);
            continue;
        }
        assert_eq!(ours.exit(), Exit::for_refusal(code).code(), "{code:?}");
    }
}

// ---------------------------------------------------------------------------
// The line renderer, golden lines

fn text(line: &Line) -> String {
    String::from_utf8(render(line)).unwrap()
}

#[test]
fn each_line_is_its_golden_line() {
    assert_eq!(
        text(&Line::Hello { store: "0.1.0" }),
        "{\"t\":\"hello\",\"protocol\":\"headless.1\",\"store\":\"0.1.0\"}\n"
    );
    assert_eq!(PROTOCOL, "headless.1");
    assert_eq!(
        text(&Line::WaitingForLock),
        "{\"t\":\"waiting_for_lock\"}\n"
    );
    assert_eq!(
        text(&Line::Password(PasswordStep::Asked)),
        "{\"t\":\"password\",\"state\":\"asked\"}\n"
    );
    assert_eq!(
        text(&Line::Password(PasswordStep::Given)),
        "{\"t\":\"password\",\"state\":\"given\"}\n"
    );
    assert_eq!(
        text(&Line::Cancellable(true)),
        "{\"t\":\"cancellable\",\"value\":true}\n"
    );
    assert_eq!(
        text(&Line::Cancellable(false)),
        "{\"t\":\"cancellable\",\"value\":false}\n"
    );
    let id: TransactionId = "00112233445566778899aabbccddeeff".parse().unwrap();
    assert_eq!(
        text(&Line::Accepted(&id)),
        "{\"t\":\"accepted\",\"id\":\"00112233445566778899aabbccddeeff\"}\n"
    );
    for (phase, word) in [
        (HelperPhase::Syncing, "syncing"),
        (HelperPhase::Downloading, "downloading"),
        (HelperPhase::Checking, "checking"),
        (HelperPhase::Committing, "committing"),
        (HelperPhase::Finishing, "finishing"),
    ] {
        assert_eq!(
            text(&Line::Phase(phase)),
            format!("{{\"t\":\"phase\",\"phase\":\"{word}\"}}\n")
        );
    }
    assert_eq!(
        text(&Line::Confirm("ab12")),
        "{\"t\":\"confirm\",\"hash\":\"ab12\"}\n"
    );
    assert_eq!(text(&Line::Cancelled), "{\"t\":\"cancelled\"}\n");
    assert_eq!(
        text(&Line::Refused {
            code: Code::Rule,
            reason: Some("third_party")
        }),
        "{\"t\":\"refused\",\"code\":\"rule\",\"detail\":{\"reason\":\"third_party\"}}\n"
    );
    assert_eq!(
        text(&Line::Refused {
            code: Code::Busy,
            reason: None
        }),
        "{\"t\":\"refused\",\"code\":\"busy\",\"detail\":{}}\n"
    );
    assert_eq!(
        text(&Line::Result {
            problems: false,
            changed: &["hyprnux-example".parse().unwrap()],
            pacnew: &[],
            hook_failures: &[],
            store_updated: false,
        }),
        "{\"t\":\"result\",\"status\":\"done\",\"changed\":[\"hyprnux-example\"],\
         \"pacnew\":[],\"hook_failures\":[],\"store_updated\":false}\n"
    );
    assert_eq!(
        text(&Line::Result {
            problems: true,
            changed: &[],
            pacnew: &[],
            hook_failures: &[2],
            store_updated: true,
        }),
        "{\"t\":\"result\",\"status\":\"done_with_problems\",\"changed\":[],\
         \"pacnew\":[],\"hook_failures\":[2],\"store_updated\":true}\n"
    );
}

#[test]
fn the_outcome_line_is_the_helper_s_own_shape() {
    let outcome = outcome_of(&["hyprnux-example"], vec![example()]);
    assert_eq!(
        render(&Line::Outcome(&outcome)),
        protocol::to_line(&protocol::HelperMessage::Outcome(outcome.clone()))
    );
}

/// A result whose lists would pass the line cap keeps under it, its names
/// whole.
#[test]
fn a_long_result_is_trimmed_under_the_cap() {
    let changed: Vec<PackageName> = (0..400)
        .map(|n| format!("package-with-a-long-name-{n:04}").parse().unwrap())
        .collect();
    let line = render(&Line::Result {
        problems: false,
        changed: &changed,
        pacnew: &[],
        hook_failures: &[],
        store_updated: false,
    });
    assert!(line.len() < LINE_MAX, "{}", line.len());
    let value: Value = serde_json::from_slice(&line).unwrap();
    assert!(!value["changed"].as_array().unwrap().is_empty());
    assert_eq!(value["status"], "done");
}

// ---------------------------------------------------------------------------
// The stdin reader

fn inputs_of(bytes: &[u8]) -> Vec<Input> {
    let seen = Mutex::new(Vec::new());
    read_controls(bytes, &|input| seen.lock().unwrap().push(input));
    seen.into_inner().unwrap()
}

#[test]
fn stdin_takes_cancel_lines_then_eof() {
    assert_eq!(inputs_of(b""), [Input::Eof]);
    assert_eq!(
        inputs_of(b"{\"t\":\"cancel\"}\n"),
        [Input::Cancel, Input::Eof]
    );
    assert_eq!(
        inputs_of(&b"{\"t\":\"cancel\"}\n".repeat(STDIN_LINES_MAX)),
        [vec![Input::Cancel; STDIN_LINES_MAX], vec![Input::Eof]].concat()
    );
}

#[test]
fn stdin_refuses_anything_but_a_cancel() {
    for bad in [
        &b"{\"t\":\"confirm\",\"hash\":\"00\"}\n"[..],
        b"{\"t\":\"cancel\",\"x\":1}\n",
        b"cancel\n",
        b"\n",
        b"{\"t\":\"cancel\"}",
        b"\xff\n",
    ] {
        assert_eq!(
            inputs_of(bad),
            [Input::Bad],
            "{:?}",
            String::from_utf8_lossy(bad)
        );
    }
    // Past the line bound, or one line too many.
    let mut long = vec![b' '; STDIN_LINE_MAX + 1];
    long.push(b'\n');
    assert_eq!(inputs_of(&long), [Input::Bad]);
    let many = b"{\"t\":\"cancel\"}\n".repeat(STDIN_LINES_MAX + 1);
    assert_eq!(
        inputs_of(&many),
        [vec![Input::Cancel; STDIN_LINES_MAX], vec![Input::Bad]].concat()
    );
}

// ---------------------------------------------------------------------------
// The root lane lock

#[test]
fn the_root_lane_folder_is_private_and_its_lock_exclusive() {
    let scratch = Scratch::new("headless-lane-folder");
    let runtime = runtime_fixture(&scratch);
    let first = crate::root_lane::try_take(&runtime).unwrap().expect("free");
    let folder = runtime.path().join("hyprnux-store");
    let meta = std::fs::symlink_metadata(&folder).unwrap();
    assert!(meta.is_dir());
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(meta.permissions().mode() & 0o7777, 0o700);
    assert!(folder.join("root-lane.lock").is_file());
    assert!(crate::root_lane::try_take(&runtime).unwrap().is_none());
    drop(first);
    // A child another test forks right then shares the lock until its exec
    // closes the copy: wait for the lane before the next take.
    crate::flock::comes_free(
        &folder.join("root-lane.lock"),
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    );
    assert!(crate::root_lane::try_take(&runtime).unwrap().is_some());
}

#[test]
fn a_root_lane_folder_that_is_a_link_is_refused() {
    let scratch = Scratch::new("headless-lane-link");
    let runtime_path = scratch.path().join("run");
    std::fs::create_dir(&runtime_path).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&runtime_path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let elsewhere = scratch.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(&elsewhere, runtime_path.join("hyprnux-store")).unwrap();
    let runtime = RuntimeDir::from_value(
        Some(runtime_path.as_os_str()),
        rustix::process::geteuid().as_raw(),
    )
    .unwrap();
    assert!(crate::root_lane::try_take(&runtime).is_err());
    assert!(!elsewhere.join("root-lane.lock").exists());
}
