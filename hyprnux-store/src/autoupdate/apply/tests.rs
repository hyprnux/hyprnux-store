//! `--apply-schedule` end to end in a sandbox: the settings file and lock
//! files of a config fixture, the drop-in folder under the same scratch, a
//! fake systemd manager on a private bus.

use std::fs;

use super::*;
use crate::autoupdate::schedule::{DROPIN_DIR, DROPIN_NAME};
use crate::autoupdate::systemd::fake::FakeManager;
use crate::bus::test_bus::TestBus;
use crate::config::fixture::{Fixture, Lock};
use crate::test_support::Scratch;

const RESTART: &str = "TryRestartUnit hyprnux-store-updates.timer replace";

#[test]
fn a_root_run_is_refused() {
    assert!(refuse_root(0).is_err());
    assert!(refuse_root(1000).is_ok());
}

#[test]
fn each_change_of_the_settings_rewrites_the_dropin_and_reloads_once() {
    let fixture = Fixture::new("apply-cycle");
    let scratch = Scratch::new("apply-cycle-units");
    let units = UserUnitDir::Sandbox(scratch.path().join("config"));
    let file = scratch
        .path()
        .join("config/systemd/user")
        .join(DROPIN_DIR)
        .join(DROPIN_NAME);
    let bus = TestBus::start("apply-cycle");
    let manager = FakeManager::serve(&bus);

    // No settings: the packaged timer, nothing written, systemd not asked.
    let report = run(&fixture.source(), &units, &bus.bus()).unwrap();
    assert_eq!(report.calendar, "*-*-* 12:00:00");
    assert_eq!(report.dropin, "unchanged");
    assert_eq!(report.systemd, "not-needed");
    assert!(manager.calls().is_empty());

    fixture.write_user(r#"{"updates":{"frequency":"weekly","weekday":"wed","time":"07:45"}}"#);
    let report = run(&fixture.source(), &units, &bus.bus()).unwrap();
    assert_eq!(report.calendar, "Wed *-*-* 07:45:00");
    assert_eq!(report.dropin, "written");
    assert_eq!(report.systemd, "reloaded");
    assert!(!report.failed());
    assert!(fs::read_to_string(&file)
        .unwrap()
        .contains("\nOnCalendar=Wed *-*-* 07:45:00\n"));
    assert_eq!(manager.calls(), ["Reload", RESTART]);

    // The same settings read again: nothing to tell systemd.
    let report = run(&fixture.source(), &units, &bus.bus()).unwrap();
    assert_eq!(report.systemd, "not-needed");
    assert_eq!(manager.calls().len(), 2);

    // Back to the defaults: the drop-in goes, systemd reloads.
    fixture.write_user(r#"{"updates":{"frequency":"daily"}}"#);
    let report = run(&fixture.source(), &units, &bus.bus()).unwrap();
    assert_eq!(report.dropin, "removed");
    assert!(!file.exists());
    assert_eq!(manager.calls().len(), 4);
}

/// A save that lands while a run applies the settings starts no new run
/// (systemd merges it into the running one): the run reads the settings
/// again and applies the change itself.
#[test]
fn a_save_during_a_run_is_read_again_and_applied() {
    let fixture = Fixture::new("apply-reread");
    let scratch = Scratch::new("apply-reread-units");
    let units = UserUnitDir::Sandbox(scratch.path().join("config"));
    let file = scratch
        .path()
        .join("config/systemd/user")
        .join(DROPIN_DIR)
        .join(DROPIN_NAME);
    let bus = TestBus::start("apply-reread");
    let manager = FakeManager::serve(&bus);
    fixture.write_user(r#"{"updates":{"frequency":"weekly","weekday":"wed","time":"07:45"}}"#);
    let mut passes = Vec::new();
    let report = run_passes(&fixture.source(), &units, &bus.bus(), |pass| {
        passes.push(pass);
        if pass == 1 {
            fixture
                .write_user(r#"{"updates":{"frequency":"monthly","monthDay":3,"time":"02:00"}}"#);
        }
    })
    .unwrap();
    assert_eq!(passes, [1, 2]);
    assert_eq!(report.calendar, "*-*-03 02:00:00");
    assert_eq!(report.dropin, "written");
    assert_eq!(report.systemd, "reloaded");
    assert!(fs::read_to_string(&file)
        .unwrap()
        .contains("\nOnCalendar=*-*-03 02:00:00\n"));
    assert_eq!(manager.calls(), ["Reload", RESTART, "Reload", RESTART]);

    // Nothing changed during the run: one pass.
    let mut passes = Vec::new();
    let report = run_passes(&fixture.source(), &units, &bus.bus(), |pass| {
        passes.push(pass)
    })
    .unwrap();
    assert_eq!(passes, [1]);
    assert_eq!(report.dropin, "unchanged");
    assert_eq!(manager.calls().len(), 4);
}

/// Settings that change during every pass end the run after three passes,
/// with the last one applied: no wait, no loop past the bound.
#[test]
fn a_run_reads_the_settings_again_three_times_at_most() {
    let fixture = Fixture::new("apply-bound");
    let scratch = Scratch::new("apply-bound-units");
    let units = UserUnitDir::Sandbox(scratch.path().join("config"));
    let saves = [
        r#"{"updates":{"frequency":"weekly","weekday":"mon"}}"#,
        r#"{"updates":{"frequency":"weekly","weekday":"tue"}}"#,
        r#"{"updates":{"frequency":"weekly","weekday":"wed"}}"#,
        r#"{"updates":{"frequency":"weekly","weekday":"thu"}}"#,
    ];
    fixture.write_user(saves[0]);
    let mut passes = Vec::new();
    let report = run_passes(&fixture.source(), &units, &Bus::Refuse, |pass| {
        passes.push(pass);
        fixture.write_user(saves[pass]);
    })
    .unwrap();
    assert_eq!(passes, [1, 2, 3]);
    assert_eq!(report.calendar, "Wed *-*-* 12:00:00");
    assert_eq!(report.dropin, "written");
}

#[test]
fn an_administrators_lock_wins_over_the_persons_schedule() {
    let fixture = Fixture::new("apply-lock");
    let scratch = Scratch::new("apply-lock-units");
    let units = UserUnitDir::Sandbox(scratch.path().join("config"));
    fixture.write_user(r#"{"updates":{"frequency":"weekly","weekday":"sun"}}"#);
    fixture.write_lock(
        Lock::Etc,
        r#"{"updates":{"frequency":"monthly","monthDay":3,"time":"02:00"}}"#,
    );
    let report = run(&fixture.source(), &units, &Bus::Refuse).unwrap();
    assert_eq!(report.calendar, "*-*-03 02:00:00");
    assert_eq!(report.dropin, "written");
    // The refusing bus asks nothing; the drop-in is still in place.
    assert_eq!(report.systemd, "refuse");
}

#[test]
fn a_hostile_value_never_reaches_the_dropin_and_is_named() {
    let fixture = Fixture::new("apply-hostile");
    let scratch = Scratch::new("apply-hostile-units");
    let units = UserUnitDir::Sandbox(scratch.path().join("config"));
    fixture.write_user(
        r#"{"updates":{"frequency":"weekly","weekday":"mon\n[Install]\nWantedBy=default.target",
            "time":"08:00\nExecStart=/bin/sh","monthDay":"1\n"}}"#,
    );
    let report = run(&fixture.source(), &units, &Bus::Refuse).unwrap();
    // Each refused value is its default: Monday, noon.
    assert_eq!(report.calendar, "Mon *-*-* 12:00:00");
    assert_eq!(
        report.bad_keys,
        ["updates.monthDay", "updates.time", "updates.weekday"]
    );
    let text = fs::read_to_string(
        scratch
            .path()
            .join("config/systemd/user")
            .join(DROPIN_DIR)
            .join(DROPIN_NAME),
    )
    .unwrap();
    assert_eq!(text.lines().count(), 6);
    assert!(!text.contains("Install") && !text.contains("ExecStart"));
}

#[test]
fn a_refused_folder_leaves_systemd_alone_and_the_refusing_seam_writes_nothing() {
    let fixture = Fixture::new("apply-refused");
    fixture.write_user(r#"{"updates":{"frequency":"monthly"}}"#);
    let bus = TestBus::start("apply-refused");
    let manager = FakeManager::serve(&bus);
    let scratch = Scratch::new("apply-refused-units");
    let units_dir = scratch.path().join("config/systemd/user");
    fs::create_dir_all(&units_dir).unwrap();
    std::os::unix::fs::symlink(scratch.path(), units_dir.join(DROPIN_DIR)).unwrap();
    let units = UserUnitDir::Sandbox(scratch.path().join("config"));
    assert!(run(&fixture.source(), &units, &bus.bus()).is_err());
    assert!(manager.calls().is_empty());

    let report = run(&fixture.source(), &UserUnitDir::Refuse, &bus.bus()).unwrap();
    assert_eq!(report.dropin, "refuse");
    assert_eq!(report.systemd, "not-needed");
    assert!(manager.calls().is_empty());
}

#[test]
fn the_report_is_fixed_words_and_the_calendar() {
    let report = Report {
        calendar: "*-*-01 06:00:00".into(),
        dropin: "written",
        systemd: "reloaded",
        bad_keys: vec!["updates.time"],
        reloaded: Some(Reloaded::Done),
    };
    let value: serde_json::Value = serde_json::from_str(&report.render()).unwrap();
    assert_eq!(
        value,
        serde_json::json!({
            "calendar": "*-*-01 06:00:00",
            "dropin": "written",
            "systemd": "reloaded",
            "bad_keys": ["updates.time"],
        })
    );
}
