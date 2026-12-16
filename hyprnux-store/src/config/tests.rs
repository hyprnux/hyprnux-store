//! The config as the store reads it: `store.json` read tolerantly, the
//! administrator's locks over it, and a lock file that cannot be used
//! failing closed.

use std::fs;
use std::path::Path;

use super::fixture::{Fixture, Lock};
use super::*;
use crate::ident::{FlatpakInstallation, SourceId};
use SourceId::*;

fn order(config: &EffectiveConfig) -> Vec<SourceId> {
    config.config.sources.order.as_slice().to_vec()
}

fn every_key_locked_by(config: &EffectiveConfig, file: &Path) -> bool {
    KEYS.iter()
        .all(|(key, _)| config.locked_by(key) == Some(file))
}

/// Values that differ from the default at every key.
const ALL_CHANGED: &str = r#"{
  "sources": {
    "order": ["aur", "snap", "pacman"],
    "pacman": { "enabled": false },
    "flatpak": { "enabled": false, "scope": "user" },
    "appimage": { "enabled": false },
    "snap": { "enabled": true },
    "aur": { "browse": true, "enabled": true, "showBuildScript": true, "confirmEachInstall": false,
             "preferredVariant": "nightly" },
    "apt": { "enabled": true }
  },
  "updates": { "mode": "install-apps", "frequency": "monthly", "weekday": "fri", "monthDay": 14,
               "time": "06:30", "notify": false, "includeApps": false, "onMetered": true },
  "images": { "remote": "off" }
}"#;

#[test]
fn no_file_at_all_is_the_defaults_without_a_problem() {
    let fixture = Fixture::new("config-none");
    let loaded = fixture.source().load();
    assert_eq!(loaded.config, StoreConfig::default());
    assert_eq!(loaded.locks, LockState::Free);
    assert_eq!(loaded.problems, Problems::default());
    assert!(KEYS.iter().all(|(key, _)| loaded.locked_by(key).is_none()));
}

#[test]
fn every_key_is_read_from_the_path_settings_writes_it_to() {
    // The default config serialized is store.json's own nesting: reading it
    // back after changing every key proves each key's path and type.
    let fixture = Fixture::new("config-roundtrip");
    fixture.write_user(ALL_CHANGED);
    let loaded = fixture.source().load();
    assert_eq!(loaded.problems, Problems::default());
    let changed = serde_json::to_value(&loaded.config).unwrap();
    let default = serde_json::to_value(StoreConfig::default()).unwrap();
    for (key, _) in KEYS {
        assert_ne!(
            lookup(&changed, key),
            lookup(&default, key),
            "{key} was not read"
        );
    }
    // The order keeps the person's choice first and appends the rest, with
    // the AUR and Snap rule.
    assert_eq!(order(&loaded), [Pacman, Flatpak, AppImage, Aur, Snap, Apt]);
    // The person's « Seulement moi » is kept: the default is everyone.
    assert_eq!(
        loaded.config.sources.flatpak.scope,
        FlatpakInstallation::User
    );
    // And the file Settings would write from the config reads back the same.
    fixture.write_user(&serde_json::to_string(&loaded.config).unwrap());
    assert_eq!(fixture.source().load().config, loaded.config);
}

fn lookup<'a>(root: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    key.split('.').try_fold(root, |node, part| node.get(part))
}

#[test]
fn without_a_lock_file_the_users_values_apply() {
    let fixture = Fixture::new("config-user");
    fixture.write_user(
        r#"{ "sources": { "aur": { "enabled": true } }, "images": { "remote": "on" } }"#,
    );
    let loaded = fixture.source().load();
    assert!(loaded.config.sources.aur.enabled);
    assert!(loaded.config.sources.enabled(Aur));
    assert_eq!(loaded.config.images.remote, RemoteImages::On);
    assert_eq!(loaded.locks, LockState::Free);
}

#[test]
fn a_lock_wins_over_what_store_json_says() {
    let fixture = Fixture::new("config-lock-wins");
    fixture.write_user(
        r#"{ "sources": { "aur": { "enabled": true }, "snap": { "enabled": true } },
             "updates": { "notify": false }, "images": { "remote": "on" } }"#,
    );
    fixture.write_lock(
        Lock::Etc,
        r#"{ "sources": { "aur": { "enabled": false } }, "images": { "remote": "off" } }"#,
    );
    let loaded = fixture.source().load();
    let etc = fixture.lock_path(Lock::Etc);
    assert!(!loaded.config.sources.aur.enabled, "the lock imposes false");
    assert_eq!(loaded.config.images.remote, RemoteImages::Off);
    assert_eq!(loaded.locked_by("sources.aur.enabled"), Some(etc.as_path()));
    assert_eq!(loaded.locked_by("images.remote"), Some(etc.as_path()));
    // What no lock names stays the person's.
    assert!(loaded.config.sources.snap.enabled);
    assert!(!loaded.config.updates.notify);
    assert_eq!(loaded.locked_by("sources.snap.enabled"), None);
    assert_eq!(loaded.locked_by("updates.notify"), None);
}

#[test]
fn a_lock_replaces_a_branch_the_user_file_made_a_value() {
    let fixture = Fixture::new("config-branch");
    fixture.write_user(r#"{ "sources": 5, "images": [] }"#);
    fixture.write_lock(
        Lock::Etc,
        r#"{ "sources": { "aur": { "enabled": true } } }"#,
    );
    let loaded = fixture.source().load();
    assert!(loaded.config.sources.aur.enabled);
    assert_eq!(loaded.config.images, StoreConfig::default().images);
    assert_eq!(loaded.problems.user_file, None);
}

#[test]
fn an_empty_lock_file_locks_nothing_but_still_shadows_the_other() {
    let fixture = Fixture::new("config-empty-lock");
    fixture.write_user(r#"{ "sources": { "aur": { "enabled": true } } }"#);
    fixture.write_lock(Lock::Etc, "{}");
    fixture.write_lock(
        Lock::UsrLib,
        r#"{ "sources": { "aur": { "enabled": false } } }"#,
    );
    let loaded = fixture.source().load();
    assert!(loaded.config.sources.aur.enabled, "/etc wins whole");
    assert!(KEYS.iter().all(|(key, _)| loaded.locked_by(key).is_none()));
    assert!(matches!(loaded.locks, LockState::Applied { .. }));
}

#[test]
fn when_etc_has_no_file_usr_lib_applies() {
    let fixture = Fixture::new("config-usr-lib");
    fixture.write_user(r#"{ "updates": { "mode": "off" } }"#);
    fixture.write_lock(Lock::UsrLib, r#"{ "updates": { "mode": "notify" } }"#);
    let loaded = fixture.source().load();
    assert_eq!(loaded.config.updates.mode, UpdateMode::Notify);
    assert_eq!(
        loaded.locked_by("updates.mode"),
        Some(fixture.lock_path(Lock::UsrLib).as_path())
    );
}

#[test]
fn an_etc_file_wins_whole_with_no_merge_with_usr_lib() {
    let fixture = Fixture::new("config-etc-whole");
    fixture.write_lock(Lock::Etc, r#"{ "updates": { "notify": true } }"#);
    fixture.write_lock(
        Lock::UsrLib,
        r#"{ "sources": { "aur": { "enabled": true } } }"#,
    );
    fixture.write_user(r#"{ "updates": { "notify": false } }"#);
    let loaded = fixture.source().load();
    assert!(loaded.config.updates.notify);
    assert!(!loaded.config.sources.aur.enabled);
    assert_eq!(loaded.locked_by("sources.aur.enabled"), None);
}

#[test]
fn an_invalid_etc_file_locks_everything_to_the_defaults_and_never_falls_back() {
    let fixture = Fixture::new("config-fail-closed");
    // Non-default values everywhere, in the person's file and in a valid
    // /usr/lib file: neither may show through.
    fixture.write_user(ALL_CHANGED);
    fixture.write_lock(
        Lock::UsrLib,
        r#"{ "sources": { "aur": { "enabled": true } }, "images": { "remote": "on" } }"#,
    );
    fixture.write_lock(
        Lock::Etc,
        r#"{ "sources": { "aur": { "autoBuild": true } } }"#,
    );
    let loaded = fixture.source().load();
    let etc = fixture.lock_path(Lock::Etc);
    assert_eq!(loaded.config, StoreConfig::default());
    assert!(every_key_locked_by(&loaded, &etc));
    match &loaded.locks {
        LockState::Unusable(error) => {
            assert_eq!(error.code(), "unknown_key");
            assert_eq!(error.path(), etc);
        }
        other => panic!("expected an unusable lock file, got {other:?}"),
    }
    assert!(loaded.problems.bad_values.is_empty());
}

#[test]
fn a_lock_file_that_cannot_be_trusted_fails_closed_too() {
    let fixture = Fixture::new("config-untrusted");
    fixture.write_user(ALL_CHANGED);
    fixture.write_lock(
        Lock::UsrLib,
        r#"{ "sources": { "aur": { "enabled": true } } }"#,
    );
    // Group-writable: root would refuse it.
    let lib = fixture.lock_path(Lock::UsrLib);
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&lib, fs::Permissions::from_mode(0o664)).unwrap();
    let loaded = fixture.source().load();
    assert_eq!(loaded.config, StoreConfig::default());
    assert!(every_key_locked_by(&loaded, &lib));
    assert!(matches!(&loaded.locks, LockState::Unusable(e) if e.code() == "writable"));
}

/// The settings with `enabled` and `browse` as given and `locks` over them.
fn aur_config(enabled: bool, browse: bool, locks: LockState) -> EffectiveConfig {
    let mut config = StoreConfig::default();
    config.sources.aur.enabled = enabled;
    config.sources.aur.browse = browse;
    EffectiveConfig {
        config,
        locks,
        problems: Problems::default(),
    }
}

/// An applied lock file that fixes `keys`.
fn locking(keys: &[&str]) -> LockState {
    LockState::Applied {
        source: std::path::PathBuf::from("/etc/hyprnux/store-locks.json"),
        keys: keys.iter().map(|key| key.to_string()).collect(),
    }
}

#[test]
fn the_aur_is_shown_when_it_is_turned_on_or_browsed() {
    const ENABLED: &str = "sources.aur.enabled";
    const BROWSE: &str = "sources.aur.browse";
    // (enabled, browse) as the effective settings hold them: a lock fixes
    // the value, so the table reads the same with or without one.
    for (enabled, browse, free) in [
        (false, false, false),
        (false, true, true),
        (true, false, true),
        (true, true, true),
    ] {
        let at = |locks| aur_config(enabled, browse, locks).aur_shown();
        assert_eq!(at(LockState::Free), free, "free {enabled} {browse}");
        // Any lock but `browse` off leaves the same answer.
        assert_eq!(at(locking(&[ENABLED])), free, "enabled locked");
        assert_eq!(at(locking(&[])), free, "an empty lock file");
        assert_eq!(at(locking(&["updates.mode"])), free, "another key locked");
        // `browse` locked: on shows it; off hides it, even with `enabled`
        // on (the administrator's word), and `enabled` off changes nothing.
        let browse_locked = at(locking(&[BROWSE]));
        assert_eq!(
            browse_locked, browse,
            "browse locked at {browse}, enabled {enabled}"
        );
        assert_eq!(at(locking(&[BROWSE, ENABLED])), browse);
    }
}

#[test]
fn an_unusable_lock_file_never_shows_the_aur() {
    let fixture = Fixture::new("config-shown-unusable");
    fixture.write_user(r#"{ "sources": { "aur": { "enabled": true, "browse": true } } }"#);
    fixture.write_lock(
        Lock::Etc,
        r#"{ "sources": { "aur": { "autoBuild": true } } }"#,
    );
    let loaded = fixture.source().load();
    assert!(matches!(loaded.locks, LockState::Unusable(_)));
    assert!(!loaded.aur_shown(), "every key is its default: off");
}

#[test]
fn the_aur_shown_follows_the_files_the_store_reads() {
    // Turned on in the person's file: shown, with `browse` left off.
    let fixture = Fixture::new("config-shown-on");
    fixture.write_user(r#"{ "sources": { "aur": { "enabled": true } } }"#);
    let loaded = fixture.source().load();
    assert!(!loaded.config.sources.aur.browse);
    assert!(loaded.aur_shown());

    // An administrator who locked `browse` off hides it, `enabled` on or
    // not; `enabled` still turns installing on.
    let fixture = Fixture::new("config-shown-locked");
    fixture.write_user(r#"{ "sources": { "aur": { "enabled": true, "browse": true } } }"#);
    fixture.write_lock(
        Lock::Etc,
        r#"{ "sources": { "aur": { "browse": false } } }"#,
    );
    let loaded = fixture.source().load();
    assert!(loaded.config.sources.aur.enabled);
    assert!(!loaded.config.sources.aur.browse, "the lock imposes false");
    assert!(!loaded.aur_shown());

    // Locking `enabled` off leaves `browse` alone.
    let fixture = Fixture::new("config-shown-enabled-locked");
    fixture.write_user(r#"{ "sources": { "aur": { "enabled": true, "browse": true } } }"#);
    fixture.write_lock(
        Lock::Etc,
        r#"{ "sources": { "aur": { "enabled": false } } }"#,
    );
    let loaded = fixture.source().load();
    assert!(!loaded.config.sources.aur.enabled);
    assert!(loaded.aur_shown(), "browse still shows it");
}

#[test]
fn the_users_file_is_read_in_the_config_folder_and_skipped_without_one() {
    let fixture = Fixture::new("config-home");
    // The system's trust fails a sandbox's locks closed, which drops what
    // the person wrote: a file that is not JSON still shows it was read.
    fixture.write_user("{ not json");
    // `<config folder>/hyprnux/store.json`.
    let config_home = fixture.user_path().ancestors().nth(2).unwrap();
    let with_home = ConfigSource::for_config_home(fixture.root(), Some(config_home));
    let loaded = with_home.load();
    assert_eq!(loaded.problems.user_file, Some(UserFileProblem::NotJson));
    assert!(matches!(loaded.locks, LockState::Unusable(_)));
    assert_eq!(with_home.watched()[0], fixture.user_path());

    // No configuration folder: no file read, and only the lock files are
    // followed.
    let without = ConfigSource::for_config_home(fixture.root(), None);
    assert_eq!(without.load().problems, Problems::default());
    assert_eq!(
        without.watched(),
        fixture.root().store_lock_files().to_vec()
    );
}

/// The file the store reads is the one Settings' Store pages write
/// (`~/.config/hyprnux/store.json`, which Settings puts in `$XDG_CONFIG_HOME`
/// when absolute, else `$HOME/.config`: its `config::tilde` test
/// `the_store_pages_file_follows_xdg_config_home`). The store's folder is
/// `i18n::language::user_config_home`, the pure rule `xdg::base_dir` over
/// the environment; here over the values given, the environment untouched.
#[test]
fn the_users_file_follows_xdg_config_home_as_settings_writes_it() {
    use hyprnux_appearance::xdg;
    let fixture = Fixture::new("config-xdg");
    let read = |config: Option<&str>, home: Option<&str>| {
        let config_home = xdg::base_dir(
            config.map(Path::new),
            home.map(Path::new),
            xdg::CONFIG_HOME_SUFFIX,
        );
        let watched =
            ConfigSource::for_config_home(fixture.root(), config_home.as_deref()).watched();
        // The person's file comes first, before the two lock files.
        (watched.len() == 3).then(|| watched[0].clone())
    };
    let store = |path: &str| Some(std::path::PathBuf::from(path));
    // An absolute variable: the file is in it, a home folder known or not.
    assert_eq!(read(Some("/c"), Some("/h")), store("/c/hyprnux/store.json"));
    assert_eq!(read(Some("/c"), None), store("/c/hyprnux/store.json"));
    // A relative or empty one is not used: `$HOME/.config`.
    for relative in ["conf", "", "./c"] {
        assert_eq!(
            read(Some(relative), Some("/h")),
            store("/h/.config/hyprnux/store.json"),
            "{relative:?}"
        );
    }
    // No variable: `$HOME/.config`; no home folder either: the locks alone.
    assert_eq!(
        read(None, Some("/h")),
        store("/h/.config/hyprnux/store.json")
    );
    assert_eq!(read(None, None), None);
}

#[test]
fn a_sandbox_cannot_hold_system_trusted_locks() {
    // The system trust (root, below /etc or /usr/lib) is not the sandbox's:
    // its lock file reads as unusable, never as trusted.
    let fixture = Fixture::new("config-system-trust");
    fixture.write_lock(Lock::Etc, "{}");
    let source = ConfigSource::of(fixture.root(), fixture.user_path().to_owned());
    let loaded = source.load();
    assert!(matches!(&loaded.locks, LockState::Unusable(e) if e.code() == "path_outside_prefixes"));
    assert_eq!(loaded.config, StoreConfig::default());
}

#[test]
fn a_bad_value_falls_back_for_that_key_only() {
    let fixture = Fixture::new("config-bad-value");
    fixture.write_user(
        r#"{ "sources": { "aur": { "enabled": "yes", "preferredVariant": "source", "showBuildScript": true },
                          "flatpak": { "scope": "banana", "enabled": false } },
             "updates": { "notify": false, "mode": 3, "onMetered": null },
             "images": { "remote": "on" } }"#,
    );
    let loaded = fixture.source().load();
    let default = StoreConfig::default();
    assert_eq!(
        loaded.config.sources.aur.enabled,
        default.sources.aur.enabled
    );
    assert_eq!(
        loaded.config.sources.aur.preferred_variant,
        default.sources.aur.preferred_variant
    );
    assert_eq!(
        loaded.config.sources.flatpak.scope,
        default.sources.flatpak.scope
    );
    assert_eq!(loaded.config.updates.mode, default.updates.mode);
    assert_eq!(loaded.config.updates.on_metered, default.updates.on_metered);
    // The keys beside them keep what the person wrote.
    assert!(loaded.config.sources.aur.show_build_script);
    assert!(!loaded.config.sources.flatpak.enabled);
    assert!(!loaded.config.updates.notify);
    assert_eq!(loaded.config.images.remote, RemoteImages::On);
    assert_eq!(
        loaded.problems.bad_values,
        [
            "sources.aur.enabled",
            "sources.aur.preferredVariant",
            "sources.flatpak.scope",
            "updates.mode",
            "updates.onMetered"
        ]
    );
    assert_eq!(loaded.problems.user_file, None);
}

#[test]
fn a_lock_holding_a_value_the_store_does_not_know_uses_the_default_and_is_counted() {
    let fixture = Fixture::new("config-bad-lock-value");
    fixture.write_user(r#"{ "images": { "remote": "on" } }"#);
    fixture.write_lock(Lock::Etc, r#"{ "images": { "remote": "maybe" } }"#);
    let loaded = fixture.source().load();
    assert_eq!(loaded.config.images.remote, RemoteImages::Ask);
    assert_eq!(loaded.problems.bad_values, ["images.remote"]);
    assert!(loaded.locked_by("images.remote").is_some());
}

#[test]
fn sources_order_is_read_one_entry_at_a_time() {
    let default = vec![Pacman, Flatpak, AppImage, Snap, Aur, Apt];
    for (text, expected) in [
        // Missing sources follow in the default order.
        (
            r#"["flatpak"]"#,
            vec![Flatpak, Pacman, AppImage, Snap, Aur, Apt],
        ),
        // A repeat keeps its first place.
        (
            r#"["appimage","flatpak","appimage","pacman","flatpak"]"#,
            vec![AppImage, Flatpak, Pacman, Snap, Aur, Apt],
        ),
        // An id this build does not know, and a non-string, are skipped.
        (
            r#"["flatpak","dnf",7,null,"pacman",["aur"]]"#,
            vec![Flatpak, Pacman, AppImage, Snap, Aur, Apt],
        ),
        // AUR and Snap never above the three first-class sources.
        (
            r#"["aur","snap","pacman"]"#,
            vec![Pacman, Flatpak, AppImage, Aur, Snap, Apt],
        ),
        (r#"[]"#, default.clone()),
    ] {
        let fixture = Fixture::new("config-order");
        fixture.write_user(&format!(r#"{{ "sources": {{ "order": {text} }} }}"#));
        let loaded = fixture.source().load();
        assert_eq!(order(&loaded), expected, "{text}");
        assert!(loaded.problems.bad_values.is_empty(), "{text}");
    }
    // Not a list: that key's default, counted.
    for text in [r#""pacman""#, "5", r#"{"0":"pacman"}"#, "null"] {
        let fixture = Fixture::new("config-order-bad");
        fixture.write_user(&format!(r#"{{ "sources": {{ "order": {text} }} }}"#));
        let loaded = fixture.source().load();
        assert_eq!(order(&loaded), default, "{text}");
        assert_eq!(loaded.problems.bad_values, ["sources.order"], "{text}");
    }
}

#[test]
fn a_locked_order_goes_through_the_same_reader() {
    let fixture = Fixture::new("config-order-lock");
    fixture.write_user(r#"{ "sources": { "order": ["pacman"] } }"#);
    fixture.write_lock(
        Lock::UsrLib,
        r#"{ "sources": { "order": ["appimage", "appimage", "dnf"] } }"#,
    );
    let loaded = fixture.source().load();
    assert_eq!(order(&loaded), [AppImage, Pacman, Flatpak, Snap, Aur, Apt]);
}

#[test]
fn a_store_json_that_cannot_be_used_is_the_defaults_with_its_reason() {
    for (text, expected) in [
        ("{ not json", UserFileProblem::NotJson),
        ("", UserFileProblem::NotJson),
        ("[1, 2]", UserFileProblem::NotAnObject),
        ("\"text\"", UserFileProblem::NotAnObject),
    ] {
        let fixture = Fixture::new("config-unusable-user");
        fixture.write_user(text);
        let loaded = fixture.source().load();
        assert_eq!(loaded.config, StoreConfig::default(), "{text:?}");
        assert_eq!(loaded.problems.user_file, Some(expected), "{text:?}");
    }

    let fixture = Fixture::new("config-huge-user");
    fixture.write_user(&format!(r#"{{ "pad": "{}" }}"#, "x".repeat(300 * 1024)));
    assert_eq!(
        fixture.source().load().problems.user_file,
        Some(UserFileProblem::TooLarge)
    );

    // A folder where the file should be: unreadable, never a hang or a panic.
    let fixture = Fixture::new("config-dir-user");
    fs::create_dir_all(fixture.user_path()).unwrap();
    assert!(matches!(
        fixture.source().load().problems.user_file,
        Some(UserFileProblem::Unreadable(_))
    ));
}

#[test]
fn a_unusable_store_json_does_not_unlock_anything() {
    let fixture = Fixture::new("config-unusable-user-lock");
    fixture.write_user("{ not json");
    fixture.write_lock(
        Lock::Etc,
        r#"{ "sources": { "aur": { "enabled": true } } }"#,
    );
    let loaded = fixture.source().load();
    assert!(loaded.config.sources.aur.enabled);
    assert!(loaded.locked_by("sources.aur.enabled").is_some());
    assert_eq!(loaded.problems.user_file, Some(UserFileProblem::NotJson));
}

#[test]
fn unknown_keys_are_ignored() {
    let fixture = Fixture::new("config-unknown");
    fixture.write_user(
        r#"{ "sources": { "aur": { "enabled": true, "autoBuild": true }, "dnf": { "enabled": true } },
             "future": { "x": 1 }, "updates": { "notify": false } }"#,
    );
    let loaded = fixture.source().load();
    assert!(loaded.config.sources.aur.enabled);
    assert!(!loaded.config.updates.notify);
    assert_eq!(loaded.problems, Problems::default());
}

#[test]
fn the_defaults_are_the_documented_ones() {
    let default = StoreConfig::default();
    assert_eq!(default.sources.order, SourceOrder::default());
    let on = [Pacman, Flatpak, AppImage];
    for source in SourceId::ALL {
        assert_eq!(
            default.sources.enabled(source),
            on.contains(&source),
            "{source}"
        );
    }
    // Apps for everyone by default.
    assert_eq!(default.sources.flatpak.scope, FlatpakInstallation::System);
    assert!(!default.sources.aur.show_build_script);
    assert!(default.sources.aur.confirm_each_install);
    assert_eq!(default.sources.aur.preferred_variant, VariantKind::Binary);
    assert_eq!(default.updates.mode, UpdateMode::Notify);
    assert_eq!(default.updates.schedule(), Schedule::DEFAULT);
    assert!(default.updates.notify && default.updates.include_apps && !default.updates.on_metered);
    assert_eq!(default.images.remote, RemoteImages::Ask);
}

/// The settings page shows the store's own default for who Flatpak apps
/// are installed for, outside Advanced. An administrator gets
/// that default. A standard account sees the switch greyed on "user" with
/// the reason. Fails if the page and the store disagree on the
/// default, the page hides the choice, or the two controls drift apart.
#[test]
fn the_settings_page_has_the_stores_default_for_who_apps_are_for() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/settings.d/hyprnux-store/sources.json"
    );
    let text = fs::read_to_string(path).unwrap();
    let manifest: serde_json::Value = serde_json::from_str(&text).unwrap();
    let controls: Vec<&serde_json::Value> = manifest["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|section| section["controls"].as_array().unwrap())
        .filter(|control| control["key"] == "sources.flatpak.scope")
        .collect();
    assert_eq!(
        controls.len(),
        2,
        "one control per kind of account on the key"
    );
    for control in &controls {
        assert_eq!(
            control["type"], "segmented",
            "the control for {} is a segmented one",
            control["condition"]
        );
        assert_ne!(
            control["advanced"], true,
            "the control for {} is outside Advanced",
            control["condition"]
        );
    }
    let administrator = serde_json::json!({ "present": { "admin": true } });
    let standard = serde_json::json!({ "absent": { "admin": true } });
    let for_administrator = controls
        .iter()
        .copied()
        .find(|control| control["condition"] == administrator)
        .expect("a control for the administrator");
    let for_standard = controls
        .iter()
        .copied()
        .find(|control| control["condition"] == standard)
        .expect("a control for a standard account");
    let option_values = |control: &serde_json::Value| -> Vec<serde_json::Value> {
        control["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|option| option["value"].clone())
            .collect()
    };
    assert_eq!(
        option_values(for_administrator),
        option_values(for_standard),
        "both controls offer the same options"
    );

    let default = serde_json::to_value(StoreConfig::default().sources.flatpak.scope).unwrap();
    assert_eq!(
        for_administrator["default"], default,
        "the administrator's control has the store's default"
    );
    assert_eq!(default, "system", "the store's default is for everyone");
    assert!(
        for_administrator.get("defaultWhen").is_none(),
        "no defaultWhen overrides the administrator's default"
    );

    assert!(
        for_standard.get("default").is_none(),
        "the standard account's control has no default of its own"
    );
    assert_eq!(
        for_standard["defaultWhen"],
        serde_json::json!([{ "condition": { "absent": { "admin": true } }, "value": "user" }]),
        "the standard account's control defaults to user"
    );
    assert_eq!(
        for_standard["enabledWhen"],
        serde_json::json!({ "present": { "admin": true } }),
        "the standard account's control is greyed unless an administrator looks at it"
    );
    assert_eq!(
        for_standard["disabledReason"], "$store.sources.flatpakScope.adminReason",
        "the standard account's control says why it is greyed"
    );
}

/// The repository around this crate, for the tests that read what the
/// editions ship (`packages/hyprnux-edition`, `configs/`, `iso/`). It is not
/// part of this repository; when it is absent (this repository, the
/// package's `check()` on an exported tree) the test says on stderr that it
/// is skipped, naming `relative`, and `None` is returned.
fn repo_root(relative: &str) -> Option<std::path::PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    if root.join("packages/hyprnux-edition/PKGBUILD").is_file() {
        return Some(root);
    }
    eprintln!("skipped: {relative} is not in this repository");
    None
}

/// The store's Settings page that holds the sources, read from its file.
fn sources_page() -> serde_json::Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("settings.d/hyprnux-store/sources.json");
    serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap()
}

/// What a `$store.…` reference of those pages reads in the store's `tag`
/// Settings catalog.
fn settings_text(tag: &str, reference: &serde_json::Value) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("settings.d/hyprnux-store/locales/{tag}.json"));
    let catalog: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let key = reference
        .as_str()
        .and_then(|text| text.strip_prefix('$'))
        .unwrap_or_else(|| panic!("{reference} is not a $key"));
    lookup(&catalog, key)
        .and_then(|text| text.as_str())
        .unwrap_or_else(|| panic!("{tag}: no {key}"))
        .to_owned()
}

/// The AUR switch's `default` on its Settings page, read from the manifest.
fn aur_default_shown_by_settings() -> bool {
    let page = sources_page();
    let mut controls = page["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|section| section["controls"].as_array().unwrap())
        .filter(|control| control["key"] == "sources.aur.enabled");
    let control = controls.next().expect("no sources.aur.enabled control");
    assert!(
        controls.next().is_none(),
        "two sources.aur.enabled controls"
    );
    control["default"]
        .as_bool()
        .expect("sources.aur.enabled has no boolean default")
}

#[test]
fn the_aur_is_off_by_default_in_every_edition() {
    // An edition is os-release's VARIANT_ID, which the installed
    // hyprnux-edition-* package writes to /usr/lib/os-release. Each case's
    // sandbox carries that edition's own file; the config reads no edition,
    // so the switch loads off in each, as its Settings page shows it.
    let shown = aur_default_shown_by_settings();
    assert!(!shown, "the Settings page shows the AUR on by default");
    let Some(root) = repo_root("packages/hyprnux-edition/os-release") else {
        return;
    };
    let editions = root.join("packages/hyprnux-edition/os-release");
    for edition in ["community", "pro", "enterprise"] {
        let os_release = fs::read_to_string(editions.join(edition)).unwrap();
        assert!(
            os_release
                .lines()
                .any(|line| line == format!("VARIANT_ID={edition}")),
            "{edition}: not that edition's os-release"
        );
        let fixture = Fixture::new(&format!("config-edition-{edition}"));
        let file = fixture.root().base().join("usr/lib/os-release");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, os_release).unwrap();
        let loaded = fixture.source().load();
        assert!(!loaded.config.sources.aur.enabled, "{edition}: AUR on");
        assert_eq!(loaded.config.sources.aur.enabled, shown, "{edition}");
        assert!(
            loaded.locked_by("sources.aur.enabled").is_none(),
            "{edition}: locked"
        );
        assert_eq!(loaded.problems, Problems::default(), "{edition}");
    }
}

#[test]
fn the_aur_switch_is_named_and_its_warning_shows_whenever_it_does() {
    let page = sources_page();
    let controls = page["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|section| section["controls"].as_array().unwrap())
        .find(|controls| {
            controls
                .iter()
                .any(|control| control["key"] == "sources.aur.enabled")
        })
        .expect("no sources.aur.enabled control");
    let at = controls
        .iter()
        .position(|control| control["key"] == "sources.aur.enabled")
        .unwrap();
    let switch = &controls[at];
    // Right under the switch, in its section: a full-width warning notice
    // with no condition of its own, so it shows whenever the switch's row
    // does, on or off, and only in Advanced like the row.
    let notice = controls.get(at + 1).expect("nothing after the AUR switch");
    let mut fields: Vec<&str> = notice
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    fields.sort_unstable();
    assert_eq!(fields, ["advanced", "label", "type", "value", "variant"]);
    assert_eq!(notice["type"], "info");
    assert_eq!(notice["variant"], "warning");
    assert_eq!(notice["label"], "");
    assert_eq!(switch["advanced"], true);
    assert_eq!(notice["advanced"], switch["advanced"]);
    // The warning, word for word.
    for (tag, warning) in [
        (
            "fr",
            "Construit sur votre ordinateur des logiciels non relus par Hyprnux.",
        ),
        (
            "en",
            "Builds on your computer software not reviewed by Hyprnux.",
        ),
    ] {
        assert_eq!(settings_text(tag, &notice["value"]), warning, "{tag}");
    }
    // The switch is named after the source; its « i » keeps the long text.
    for (tag, name) in [
        ("fr", "Applications de la communauté (AUR)"),
        ("en", "Community apps (AUR)"),
    ] {
        assert_eq!(settings_text(tag, &switch["label"]), name, "{tag}");
        let info = settings_text(tag, &switch["info"]);
        assert!(info.chars().count() <= 220, "{tag}: {info}");
    }
}

/// The page says what each AUR switch does: `enabled` shows the apps and
/// lets the person install them; `browse` is to see without installing, and
/// is greyed, with a short reason, while `enabled` is on. Keys and defaults
/// are the store's own, and no information box is added.
#[test]
fn the_page_says_the_aur_switch_shows_and_installs_and_browse_only_shows() {
    let page = sources_page();
    let controls: Vec<&serde_json::Value> = page["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|section| section["controls"].as_array().unwrap())
        .collect();
    let at = |key: &str| {
        controls
            .iter()
            .position(|control| control["key"] == key)
            .unwrap_or_else(|| panic!("no {key} control"))
    };
    let (enabled, browse) = (at("sources.aur.enabled"), at("sources.aur.browse"));
    assert!(
        enabled < browse,
        "the switch that shows and installs comes first"
    );
    // Only the switch's warning sits between them: no box was added.
    let between: Vec<_> = controls[enabled + 1..browse]
        .iter()
        .map(|control| control["type"].as_str().unwrap())
        .collect();
    assert_eq!(between, ["info"], "the warning alone");
    let infos = controls.iter().filter(|c| c["type"] == "info").count();
    assert_eq!(infos, 2, "the Flatpak offer and the AUR warning");

    let browse = controls[browse];
    let defaults = StoreConfig::default().sources.aur;
    assert_eq!(browse["default"], serde_json::json!(defaults.browse));
    assert_eq!(
        controls[enabled]["default"],
        serde_json::json!(defaults.enabled)
    );
    assert_eq!(
        browse["enabledWhen"],
        serde_json::json!({ "key": "sources.aur.enabled", "ne": true }),
        "greyed while the AUR is on"
    );
    for (tag, label, reason, info) in [
        (
            "fr",
            "Voir les applications de l’AUR sans pouvoir les installer",
            "Déjà affichées : les applications de la communauté sont activées.",
            "Affiche ces applications et permet de les installer, après relecture de chacune.",
        ),
        (
            "en",
            "See AUR apps without installing them",
            "Already shown: community apps are turned on.",
            "Shows these apps, and lets you install them after you review each.",
        ),
    ] {
        assert_eq!(settings_text(tag, &browse["label"]), label, "{tag}");
        assert_eq!(
            settings_text(tag, &browse["disabledReason"]),
            reason,
            "{tag}"
        );
        assert_eq!(
            settings_text(tag, &controls[enabled]["info"]),
            info,
            "{tag}"
        );
    }
}

/// The files that could turn the AUR on: the user's config (also from
/// /etc/skel), the two lock files, and the edition policy architecture.md
/// once described.
const STORE_CONFIG_NAMES: [&str; 3] = ["store.json", "store-locks.json", "store-policy.json"];

fn walk_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            walk_files(&entry.path(), out);
        } else {
            out.push(entry.path());
        }
    }
}

#[test]
fn no_edition_ships_a_store_config_or_lock() {
    let Some(root) = repo_root("packages/hyprnux-edition") else {
        return;
    };
    // The ISO trees (each edition's and the common ones) and the edition
    // packages' own files; a folder that is absent is skipped, but not all
    // three.
    let mut files = Vec::new();
    let mut walked = 0;
    for tree in ["configs", "iso", "packages/hyprnux-edition"] {
        let dir = root.join(tree);
        if dir.is_dir() {
            walk_files(&dir, &mut files);
            walked += 1;
        }
    }
    assert!(
        walked > 0,
        "none of the edition trees is under {}",
        root.display()
    );
    // The walk saw every edition's tree, when configs/ is there.
    if root.join("configs").is_dir() {
        for edition in ["core", "pro", "enterprise"] {
            let conf = root.join(format!(
                "configs/editions/{edition}/airootfs/etc/hyprnux/edition.conf"
            ));
            assert!(files.contains(&conf), "{} not walked", conf.display());
        }
    }
    let shipped: Vec<_> = files
        .iter()
        .filter(|file| {
            file.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| STORE_CONFIG_NAMES.contains(&name))
        })
        .collect();
    assert!(shipped.is_empty(), "edition trees ship {shipped:?}");
    // And no package installs one.
    let mut packaging = Vec::new();
    for package in fs::read_dir(root.join("packages")).unwrap() {
        let package = package.unwrap().path();
        let pkgbuild = package.join("PKGBUILD");
        if pkgbuild.is_file() {
            packaging.push(pkgbuild);
        }
        for entry in fs::read_dir(&package).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "install") {
                packaging.push(path);
            }
        }
    }
    assert!(packaging.len() > 10, "{} PKGBUILDs", packaging.len());
    for file in &packaging {
        let text = fs::read_to_string(file).unwrap();
        for name in STORE_CONFIG_NAMES {
            assert!(!text.contains(name), "{} names {name}", file.display());
        }
    }
}

#[test]
fn every_schema_key_is_a_field_of_the_config_and_back() {
    let json = serde_json::to_value(StoreConfig::default()).unwrap();
    let mut leaves = Vec::new();
    collect_leaves(&json, String::new(), &mut leaves);
    leaves.sort();
    let mut keys: Vec<&str> = KEYS.iter().map(|(key, _)| *key).collect();
    keys.sort_unstable();
    assert_eq!(
        leaves, keys,
        "StoreConfig's fields and the key table differ"
    );
    for (key, leaf) in KEYS {
        let value = lookup(&json, key).unwrap();
        let ok = match leaf {
            hyprnux_policy::LeafType::Bool => value.is_boolean(),
            hyprnux_policy::LeafType::String => value.is_string(),
            hyprnux_policy::LeafType::StringArray => value
                .as_array()
                .is_some_and(|a| a.iter().all(|v| v.is_string())),
            hyprnux_policy::LeafType::Number | hyprnux_policy::LeafType::Integer => {
                value.is_number()
            }
        };
        assert!(ok, "{key} is not a {} in StoreConfig", leaf.name());
    }
}

fn collect_leaves(node: &serde_json::Value, path: String, out: &mut Vec<String>) {
    match node {
        serde_json::Value::Object(map) => {
            for (name, child) in map {
                let next = if path.is_empty() {
                    name.clone()
                } else {
                    format!("{path}.{name}")
                };
                collect_leaves(child, next, out);
            }
        }
        _ => out.push(path),
    }
}

#[test]
fn the_reserved_install_all_mode_reads_as_notify_never_more() {
    for (user, lock) in [
        (Some(r#"{ "updates": { "mode": "install-all" } }"#), None),
        (None, Some(r#"{ "updates": { "mode": "install-all" } }"#)),
    ] {
        let fixture = Fixture::new("config-install-all");
        if let Some(user) = user {
            fixture.write_user(user);
        }
        if let Some(lock) = lock {
            fixture.write_lock(Lock::Etc, lock);
        }
        let loaded = fixture.source().load();
        assert_eq!(loaded.config.updates.mode, UpdateMode::Notify);
        assert_eq!(loaded.problems.bad_values, ["updates.mode"]);
    }
}

#[test]
fn a_schedule_value_the_types_cannot_hold_is_that_keys_default() {
    let fixture = Fixture::new("config-bad-schedule");
    fixture.write_user(
        r#"{ "updates": { "frequency": "hourly", "weekday": "Mon\n[Install]",
             "monthDay": 31, "time": "12:00\nOnCalendar=minutely" } }"#,
    );
    let loaded = fixture.source().load();
    assert_eq!(loaded.config.updates.schedule(), Schedule::DEFAULT);
    assert_eq!(
        loaded.problems.bad_values,
        [
            "updates.frequency",
            "updates.monthDay",
            "updates.time",
            "updates.weekday"
        ]
    );
    // Good values beside a bad one are kept.
    let fixture = Fixture::new("config-good-schedule");
    fixture.write_user(
        r#"{ "updates": { "frequency": "weekly", "weekday": "sun", "monthDay": 3.0,
             "time": "25:00" } }"#,
    );
    let loaded = fixture.source().load();
    let schedule = loaded.config.updates.schedule();
    assert_eq!(schedule.frequency, Frequency::Weekly);
    assert_eq!(schedule.weekday, Weekday::Sun);
    assert_eq!(schedule.month_day.get(), 3);
    assert_eq!(schedule.time, Schedule::DEFAULT.time);
    assert_eq!(loaded.problems.bad_values, ["updates.time"]);
}
