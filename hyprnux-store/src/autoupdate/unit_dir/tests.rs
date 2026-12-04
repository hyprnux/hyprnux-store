//! The drop-in's folder seam and its writes, in a sandbox under the tests'
//! scratch folder.

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};

use super::*;
use crate::autoupdate::schedule::{Frequency, Hm, MonthDay, Weekday};
use crate::test_support::Scratch;

fn weekly() -> Schedule {
    Schedule {
        frequency: Frequency::Weekly,
        weekday: Weekday::Sat,
        month_day: MonthDay::FIRST,
        time: Hm::new(9, 30).unwrap(),
    }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
#[should_panic(expected = "UserUnitDir::real() in a test")]
fn asking_for_the_real_folder_in_a_test_panics() {
    let _ = UserUnitDir::real();
}

#[test]
fn a_debug_build_gets_the_refusing_seam_and_only_release_the_real_one() {
    // The rule `real()` follows, for the two builds a test cannot be.
    assert_eq!(real_decision(false, true), RealDecision::Refuse);
    assert_eq!(real_decision(false, false), RealDecision::Real);
}

#[test]
fn the_refusing_seam_writes_nothing() {
    assert_eq!(
        UserUnitDir::Refuse.apply(&weekly()).unwrap(),
        Applied::Refuse
    );
    assert_eq!(
        UserUnitDir::Refuse.apply(&Schedule::DEFAULT).unwrap(),
        Applied::Refuse
    );
}

#[test]
fn the_dropin_is_written_private_then_left_alone_then_removed() {
    let scratch = Scratch::new("unit-dir-write");
    let config = scratch.path().join("config");
    let dir = UserUnitDir::Sandbox(config.clone());
    let folder = config.join("systemd/user").join(DROPIN_DIR);
    let file = folder.join(DROPIN_NAME);

    // The packaged schedule and no drop-in: nothing to do.
    assert_eq!(dir.apply(&Schedule::DEFAULT).unwrap(), Applied::Unchanged);
    assert!(!file.exists());

    assert_eq!(dir.apply(&weekly()).unwrap(), Applied::Written);
    assert_eq!(fs::read_to_string(&file).unwrap(), weekly().dropin());
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(&folder), 0o700);
    // No temporary file is left beside it.
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);

    // The same schedule again: not rewritten, so systemd is not reloaded.
    assert_eq!(dir.apply(&weekly()).unwrap(), Applied::Unchanged);

    // Another one replaces it.
    let monthly = Schedule {
        frequency: Frequency::Monthly,
        month_day: MonthDay::new(28).unwrap(),
        ..weekly()
    };
    assert_eq!(dir.apply(&monthly).unwrap(), Applied::Written);
    assert_eq!(fs::read_to_string(&file).unwrap(), monthly.dropin());

    // Back to the packaged schedule: the drop-in goes.
    assert_eq!(dir.apply(&Schedule::DEFAULT).unwrap(), Applied::Removed);
    assert!(!file.exists());
    assert_eq!(dir.apply(&Schedule::DEFAULT).unwrap(), Applied::Unchanged);
}

#[test]
fn a_foreign_dropin_is_replaced_whole_never_kept_or_merged() {
    let scratch = Scratch::new("unit-dir-foreign");
    let config = scratch.path().join("config");
    let dir = UserUnitDir::Sandbox(config.clone());
    assert_eq!(dir.apply(&weekly()).unwrap(), Applied::Written);
    let file = config
        .join("systemd/user")
        .join(DROPIN_DIR)
        .join(DROPIN_NAME);
    // Lines someone else added: the next write is ours alone.
    let mut planted = weekly().dropin();
    planted.push_str("[Install]\nWantedBy=default.target\nExecStart=/bin/sh\n");
    fs::write(&file, &planted).unwrap();
    assert_eq!(dir.apply(&weekly()).unwrap(), Applied::Written);
    assert_eq!(fs::read_to_string(&file).unwrap(), weekly().dropin());
    // The same text with another mode is ours again, 0600.
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(dir.apply(&weekly()).unwrap(), Applied::Written);
    assert_eq!(mode(&file), 0o600);
}

#[test]
fn a_link_at_the_dropins_name_is_replaced_not_followed() {
    let scratch = Scratch::new("unit-dir-link");
    let config = scratch.path().join("config");
    let dir = UserUnitDir::Sandbox(config.clone());
    let folder = config.join("systemd/user").join(DROPIN_DIR);
    fs::create_dir_all(&folder).unwrap();
    // Closed to writes by others whatever the umask.
    fs::set_permissions(
        config.join("systemd/user"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    let target = scratch.path().join("elsewhere.conf");
    fs::write(&target, "untouched").unwrap();
    symlink(&target, folder.join(DROPIN_NAME)).unwrap();
    assert_eq!(dir.apply(&weekly()).unwrap(), Applied::Written);
    assert_eq!(fs::read_to_string(&target).unwrap(), "untouched");
    let meta = fs::symlink_metadata(folder.join(DROPIN_NAME)).unwrap();
    assert!(meta.is_file());
}

#[test]
fn a_folder_open_to_others_or_a_link_is_refused() {
    let scratch = Scratch::new("unit-dir-refused");
    let config = scratch.path().join("config");
    let units = config.join("systemd/user");
    fs::create_dir_all(&units).unwrap();
    // The base is the user's and closed to writes by others whatever the
    // umask, so only the folder below it is refused.
    fs::set_permissions(&units, fs::Permissions::from_mode(0o755)).unwrap();
    let folder = units.join(DROPIN_DIR);
    fs::create_dir(&folder).unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    let dir = UserUnitDir::Sandbox(config.clone());
    let err = dir.apply(&weekly()).unwrap_err();
    assert_eq!(err.word(), "not-private", "{err}");
    // A link planted at the folder's name.
    fs::remove_dir(&folder).unwrap();
    let elsewhere = scratch.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&elsewhere, &folder).unwrap();
    let err = dir.apply(&weekly()).unwrap_err();
    assert_eq!(err.word(), "not-private", "{err}");
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    // A base others may write to.
    fs::remove_file(&folder).unwrap();
    fs::set_permissions(&units, fs::Permissions::from_mode(0o777)).unwrap();
    let err = dir.apply(&weekly()).unwrap_err();
    assert_eq!(err.word(), "untrusted-base", "{err}");
}
