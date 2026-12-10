use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::time::Duration;

use serde_json::{json, Value};

use super::fake::FakeSystemd;
use super::*;
use crate::activation::testing::{demo, entry, other, Home};
use crate::autoupdate::systemd::fake::FakeManager;
use crate::bus::test_bus::TestBus;

fn config(home: &Home) -> Option<PathBuf> {
    Some(home.config())
}

fn file(home: &Home, relative: &str) -> PathBuf {
    home.config().join("hyprnux").join(relative)
}

fn put(home: &Home, relative: &str, text: &str) -> PathBuf {
    let path = file(home, relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

// ---------------------------------------------------------------------------
// The key

#[test]
fn a_missing_file_is_made_with_the_key_and_the_version() {
    let home = Home::new("steps-key-new");
    write_key(config(&home).as_deref(), &demo()).unwrap();
    let path = file(&home, "demo/demo.json");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "{\n  \"demo\": {\n    \"enabled\": true\n  },\n  \"version\": 1\n}\n"
    );
    // The temporary file is gone.
    assert_eq!(names(path.parent().unwrap()), ["demo.json"]);
    // The owner reads and writes it.
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o600,
        0o600
    );
}

#[test]
fn the_other_keys_of_the_file_are_kept() {
    let home = Home::new("steps-key-keeps");
    let path = put(
        &home,
        "demo/demo.json",
        r#"{"version":1,"theme":"dark","list":[1,2,{"a":null}],"demo":{"enabled":false,"size":3.5,"name":"x"}}"#,
    );
    write_key(config(&home).as_deref(), &demo()).unwrap();
    assert_eq!(
        read(&path),
        json!({
            "version": 1,
            "theme": "dark",
            "list": [1, 2, {"a": null}],
            "demo": {"enabled": true, "size": 3.5, "name": "x"}
        })
    );
}

#[test]
fn a_deep_key_makes_the_objects_on_its_path() {
    let home = Home::new("steps-key-deep");
    let path = put(
        &home,
        "other.json",
        r#"{"version":2,"features":{"keep":1}}"#,
    );
    write_key(config(&home).as_deref(), &other()).unwrap();
    assert_eq!(
        read(&path),
        json!({"version": 2, "features": {"keep": 1, "other": {"on": true}}})
    );
}

#[test]
fn the_version_is_pinned_when_missing_and_never_overwritten_when_other() {
    let home = Home::new("steps-key-version");
    for (text, ok) in [
        (r#"{"x":1}"#, true),
        (r#"{"version":null}"#, true),
        (r#"{"version":1}"#, true),
        (r#"{"version":2}"#, false),
        (r#"{"version":0}"#, false),
        (r#"{"version":"1"}"#, false),
        (r#"{"version":1.5}"#, false),
        (r#"{"version":[1]}"#, false),
        (r#"{"version":true}"#, false),
    ] {
        let path = put(&home, "demo/demo.json", text);
        let result = write_key(config(&home).as_deref(), &demo());
        assert_eq!(result.is_ok(), ok, "{text}: {result:?}");
        if ok {
            let value = read(&path);
            assert_eq!(value["version"], 1, "{text}");
            assert_eq!(value["demo"]["enabled"], true, "{text}");
        } else {
            assert!(matches!(result, Err(KeyError::OtherVersion(_))), "{text}");
            // Left exactly as it was.
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }
}

#[test]
fn a_file_that_is_not_an_object_is_refused_and_left_alone() {
    let home = Home::new("steps-key-not-object");
    for text in [
        "", "  \n", "[]", "[1]", "\"text\"", "3", "null", "true", "{", "not json",
    ] {
        let path = put(&home, "demo/demo.json", text);
        let result = write_key(config(&home).as_deref(), &demo());
        assert!(
            matches!(result, Err(KeyError::NotAnObject(_))),
            "{text:?}: {result:?}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert_eq!(names(path.parent().unwrap()), ["demo.json"], "{text:?}");
    }
}

#[test]
fn a_value_where_the_path_needs_an_object_is_refused_and_left_alone() {
    let home = Home::new("steps-key-blocked");
    for text in [
        r#"{"demo":3}"#,
        r#"{"demo":null}"#,
        r#"{"demo":[]}"#,
        r#"{"demo":"on"}"#,
    ] {
        let path = put(&home, "demo/demo.json", text);
        let result = write_key(config(&home).as_deref(), &demo());
        assert!(
            matches!(result, Err(KeyError::PathBlocked(_))),
            "{text}: {result:?}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
}

#[test]
fn a_key_already_true_is_written_again_without_a_change_of_meaning() {
    let home = Home::new("steps-key-again");
    let path = put(
        &home,
        "demo/demo.json",
        r#"{"version":1,"demo":{"enabled":true}}"#,
    );
    write_key(config(&home).as_deref(), &demo()).unwrap();
    assert_eq!(
        read(&path),
        json!({"version": 1, "demo": {"enabled": true}})
    );
    write_key(config(&home).as_deref(), &demo()).unwrap();
    assert_eq!(
        read(&path),
        json!({"version": 1, "demo": {"enabled": true}})
    );
}

#[test]
fn the_mode_of_an_existing_file_is_kept() {
    let home = Home::new("steps-key-mode");
    let path = put(&home, "demo/demo.json", "{}");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    write_key(config(&home).as_deref(), &demo()).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
}

#[test]
fn a_final_link_is_followed_and_stays_a_link() {
    let home = Home::new("steps-key-link");
    let target = home.scratch.path().join("dotfiles/demo.json");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, r#"{"version":1,"keep":true}"#).unwrap();
    let link = file(&home, "demo/demo.json");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    symlink(&target, &link).unwrap();
    write_key(config(&home).as_deref(), &demo()).unwrap();
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        read(&target),
        json!({"version": 1, "keep": true, "demo": {"enabled": true}})
    );
    assert_eq!(names(target.parent().unwrap()), ["demo.json"]);
}

#[test]
fn a_link_that_leads_nowhere_makes_nothing() {
    let home = Home::new("steps-key-dangling");
    let link = file(&home, "demo/demo.json");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    let target = home.scratch.path().join("nowhere.json");
    symlink(&target, &link).unwrap();
    let result = write_key(config(&home).as_deref(), &demo());
    assert!(matches!(result, Err(KeyError::Io { .. })), "{result:?}");
    assert!(!target.exists());
}

#[test]
fn a_target_that_is_a_folder_or_too_large_is_refused() {
    let home = Home::new("steps-key-odd");
    let path = file(&home, "demo/demo.json");
    fs::create_dir_all(&path).unwrap();
    let result = write_key(config(&home).as_deref(), &demo());
    assert!(matches!(result, Err(KeyError::NotRegular(_))), "{result:?}");
    fs::remove_dir(&path).unwrap();
    let big = format!(r#"{{"pad":"{}"}}"#, "x".repeat(FILE_BYTES_MAX as usize));
    fs::write(&path, &big).unwrap();
    let result = write_key(config(&home).as_deref(), &demo());
    assert!(matches!(result, Err(KeyError::TooLarge(_))), "{result:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), big);
}

#[test]
fn no_usable_configuration_folder_writes_nothing() {
    let home = Home::new("steps-key-nohome");
    assert!(matches!(
        write_key(None, &demo()),
        Err(KeyError::NoConfigHome)
    ));
    assert!(matches!(
        write_key(Some(Path::new("relative/config")), &demo()),
        Err(KeyError::NoConfigHome)
    ));
    assert!(!file(&home, "demo/demo.json").exists());
}

#[test]
fn a_new_entry_file_may_sit_deep_in_the_folder() {
    let home = Home::new("steps-key-deepfile");
    let deep = entry(
        "deep",
        "hyprnux-deep",
        "hyprnux-deep.service",
        "a/b/c/d.json",
        "x",
        3,
    );
    write_key(config(&home).as_deref(), &deep).unwrap();
    assert_eq!(
        read(&file(&home, "a/b/c/d.json")),
        json!({"version": 3, "x": true})
    );
}

// ---------------------------------------------------------------------------
// The three steps

#[test]
fn the_steps_run_in_order_and_the_unit_is_started_last() {
    let home = Home::new("steps-all");
    let systemd = FakeSystemd::default();
    activate(&demo(), config(&home).as_deref(), &systemd).unwrap();
    assert_eq!(
        read(&file(&home, "demo/demo.json"))["demo"]["enabled"],
        true
    );
    assert_eq!(
        systemd.calls(),
        ["Reload", "StartUnit hyprnux-demo.service replace"]
    );
}

#[test]
fn a_key_that_fails_stops_before_any_call_to_systemd() {
    let home = Home::new("steps-stop-key");
    let path = put(&home, "demo/demo.json", r#"{"version":9}"#);
    let systemd = FakeSystemd::default();
    let result = activate(&demo(), config(&home).as_deref(), &systemd);
    assert!(matches!(
        result,
        Err(StepError::Key(KeyError::OtherVersion(_)))
    ));
    assert!(systemd.calls().is_empty());
    assert_eq!(fs::read_to_string(path).unwrap(), r#"{"version":9}"#);
}

#[test]
fn a_reload_that_fails_stops_before_the_start() {
    let home = Home::new("steps-stop-reload");
    let systemd = FakeSystemd {
        reload_fails: true,
        ..FakeSystemd::default()
    };
    let result = activate(&demo(), config(&home).as_deref(), &systemd);
    assert!(matches!(result, Err(StepError::Reload(_))), "{result:?}");
    assert_eq!(systemd.calls(), ["Reload"]);
    // The key was written: a second try finds it and goes on.
    assert_eq!(
        read(&file(&home, "demo/demo.json"))["demo"]["enabled"],
        true
    );
}

#[test]
fn a_start_that_fails_is_a_failed_step() {
    let home = Home::new("steps-stop-start");
    let systemd = FakeSystemd {
        start_fails: true,
        ..FakeSystemd::default()
    };
    let result = activate(&demo(), config(&home).as_deref(), &systemd);
    assert!(matches!(result, Err(StepError::Start(_))), "{result:?}");
    assert_eq!(systemd.calls().len(), 2);
}

// ---------------------------------------------------------------------------
// The real manager, on a private bus with a stand-in for systemd

fn manager(bus: &TestBus) -> UserManager {
    UserManager {
        bus: bus.bus(),
        job_timeout: Duration::from_secs(20),
    }
}

fn unit(name: &str) -> UnitName {
    name.parse().unwrap()
}

#[test]
fn the_real_manager_reloads_and_starts_and_waits_for_its_own_job() {
    let bus = TestBus::start("steps-manager");
    let fake = FakeManager::serve(&bus);
    let manager = manager(&bus);
    assert_eq!(manager.reload(), Ok(()));
    // Another job's end comes first, and failed: it is not this unit's.
    assert_eq!(manager.start(&unit("hyprnux-demo.service")), Ok(()));
    assert_eq!(
        fake.calls(),
        [
            "Reload",
            "Subscribe",
            "StartUnit hyprnux-demo.service replace"
        ]
    );
}

#[test]
fn a_job_that_ends_in_failure_is_a_failed_start() {
    let bus = TestBus::start("steps-manager-failing");
    let _fake = FakeManager::serve(&bus);
    assert_eq!(
        manager(&bus).start(&unit("failing.service")),
        Err(SystemdError::Job("failed"))
    );
}

#[test]
fn a_job_that_never_ends_is_a_timeout_within_the_bound() {
    let bus = TestBus::start("steps-manager-hanging");
    let _fake = FakeManager::serve(&bus);
    let manager = UserManager {
        bus: bus.bus(),
        job_timeout: Duration::from_millis(300),
    };
    let began = std::time::Instant::now();
    assert_eq!(
        manager.start(&unit("hanging.service")),
        Err(SystemdError::Timeout)
    );
    assert!(began.elapsed() < Duration::from_secs(15));
}

#[test]
fn a_unit_the_manager_refuses_is_a_refused_call() {
    let bus = TestBus::start("steps-manager-unknown");
    let _fake = FakeManager::serve(&bus);
    assert_eq!(
        manager(&bus).start(&unit("unknown.service")),
        Err(SystemdError::Call("StartUnit"))
    );
}

#[test]
fn no_manager_on_the_bus_and_the_refusing_seam_are_failures() {
    let bus = TestBus::start("steps-manager-none");
    let manager = manager(&bus);
    assert_eq!(manager.reload(), Err(SystemdError::Call("Reload")));
    assert_eq!(
        manager.start(&unit("hyprnux-demo.service")),
        Err(SystemdError::Call("Subscribe"))
    );
    let refusing = UserManager::new(Bus::Refuse);
    assert_eq!(refusing.reload(), Err(SystemdError::NoBus));
    assert_eq!(
        refusing.start(&unit("hyprnux-demo.service")),
        Err(SystemdError::NoBus)
    );
}
