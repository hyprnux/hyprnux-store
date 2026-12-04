//! The list of what the store installed from the community, on a sandbox
//! state folder: written after an install, read back, and read as empty
//! for any deviation.

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};

use super::*;
use crate::test_support::Scratch;

fn state(scratch: &Scratch) -> StateDir {
    StateDir::Sandbox(scratch.path().join("state"))
}

fn path(scratch: &Scratch) -> std::path::PathBuf {
    scratch.path().join("state/hyprnux-store").join(NAME)
}

fn name(text: &str) -> PackageName {
    text.parse().unwrap()
}

fn installed(packages: &[(&str, &str)]) -> Change {
    Change::Installed(
        packages
            .iter()
            .map(|(name, version)| Install::for_test(name, version))
            .collect(),
    )
}

/// Writes `text` as the file, made by hand.
fn plant(scratch: &Scratch, text: &str) {
    let state = state(scratch);
    state.open().unwrap().unwrap();
    fs::write(path(scratch), text).unwrap();
    fs::set_permissions(path(scratch), fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn an_install_is_recorded_with_its_version_and_read_back() {
    let scratch = Scratch::new("store-installs-round-trip");
    let state = state(&scratch);
    assert!(StoreInstalls::read(&state).is_empty());
    StoreInstalls::record(&state, &installed(&[("zqxpaint-bin", "1.2-1")])).unwrap();
    let read = StoreInstalls::read(&state);
    assert!(read.holds(&name("zqxpaint-bin"), "1.2-1"));
    // Another version is not what the store installed.
    assert!(!read.holds(&name("zqxpaint-bin"), "1.3-1"));
    assert!(!read.holds(&name("zqxpaint"), "1.2-1"));
    // A new version replaces the old one, other names stay.
    StoreInstalls::record(
        &state,
        &installed(&[("zqxpaint-bin", "1.3-1"), ("zqxlib", "2-1")]),
    )
    .unwrap();
    let read = StoreInstalls::read(&state);
    assert!(read.holds(&name("zqxpaint-bin"), "1.3-1"));
    assert!(!read.holds(&name("zqxpaint-bin"), "1.2-1"));
    assert!(read.holds(&name("zqxlib"), "2-1"));
    // A removal drops its names.
    StoreInstalls::record(&state, &Change::Removed(vec![name("zqxlib")])).unwrap();
    let read = StoreInstalls::read(&state);
    assert!(!read.holds(&name("zqxlib"), "2-1"));
    assert!(read.holds(&name("zqxpaint-bin"), "1.3-1"));
    let mode = fs::metadata(path(&scratch)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn the_refusing_seam_reads_nothing_and_writes_nothing() {
    StoreInstalls::record(&StateDir::Refuse, &installed(&[("zqxpaint", "1-1")])).unwrap();
    assert!(StoreInstalls::read(&StateDir::Refuse).is_empty());
}

#[test]
fn a_missing_or_corrupt_file_reads_as_empty() {
    let scratch = Scratch::new("store-installs-corrupt");
    let state = state(&scratch);
    // Missing.
    assert!(StoreInstalls::read(&state).is_empty());
    let good = r#"{"version":1,"packages":[{"name":"zqxpaint","version":"1-1"}]}"#;
    plant(&scratch, good);
    assert!(StoreInstalls::read(&state).holds(&name("zqxpaint"), "1-1"));
    for bad in [
        "not json",
        "",
        r#"{"version":3,"packages":[{"name":"zqxpaint","version":"1-1"}]}"#,
        r#"{"packages":[{"name":"zqxpaint","version":"1-1"}]}"#,
        // One entry out of the rules spoils the whole file.
        r#"{"version":1,"packages":[{"name":"zqxpaint","version":"1-1"},{"name":"bad name","version":"1-1"}]}"#,
        r#"{"version":1,"packages":[{"name":"zqxpaint","version":"no release"}]}"#,
        r#"{"version":1,"packages":[{"name":"zqxpaint","version":"1-1","from":"elsewhere"}]}"#,
    ] {
        plant(&scratch, bad);
        assert!(StoreInstalls::read(&state).is_empty(), "{bad}");
    }
    // Open to others.
    plant(&scratch, good);
    fs::set_permissions(path(&scratch), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(StoreInstalls::read(&state).is_empty());
    // Too large.
    let filler = " ".repeat(MAX_FILE);
    plant(&scratch, &format!("{good}{filler}"));
    assert!(StoreInstalls::read(&state).is_empty());
    // Too many entries.
    let many: Vec<String> = (0..=MAX_ENTRIES)
        .map(|n| format!(r#"{{"name":"zqx{n}","version":"1-1"}}"#))
        .collect();
    plant(
        &scratch,
        &format!(r#"{{"version":1,"packages":[{}]}}"#, many.join(",")),
    );
    assert!(StoreInstalls::read(&state).is_empty());
}

#[test]
fn a_link_at_the_name_is_never_followed() {
    let scratch = Scratch::new("store-installs-link");
    let state = state(&scratch);
    state.open().unwrap().unwrap();
    let elsewhere = scratch.path().join("elsewhere.json");
    fs::write(
        &elsewhere,
        r#"{"version":1,"packages":[{"name":"zqxpaint","version":"1-1"}]}"#,
    )
    .unwrap();
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&elsewhere, path(&scratch)).unwrap();
    assert!(StoreInstalls::read(&state).is_empty());
    // A write replaces the link, never writes through it.
    StoreInstalls::record(&state, &installed(&[("zqxtool", "2-1")])).unwrap();
    assert!(fs::symlink_metadata(path(&scratch))
        .unwrap()
        .file_type()
        .is_file());
    assert!(fs::read_to_string(&elsewhere).unwrap().contains("zqxpaint"));
    assert!(StoreInstalls::read(&state).holds(&name("zqxtool"), "2-1"));
}

#[test]
fn a_corrupt_file_is_not_widened_by_a_write() {
    // A write over a corrupt file starts from an empty list: what it held
    // is never read back as the store's.
    let scratch = Scratch::new("store-installs-rewrite");
    let state = state(&scratch);
    plant(
        &scratch,
        r#"{"version":1,"packages":[{"name":"zqxother","version":"1-1"},{"name":"bad name","version":"1-1"}]}"#,
    );
    StoreInstalls::record(&state, &installed(&[("zqxpaint", "1-1")])).unwrap();
    let read = StoreInstalls::read(&state);
    assert!(read.holds(&name("zqxpaint"), "1-1"));
    assert!(!read.holds(&name("zqxother"), "1-1"));
}

// ----------------------------------------------------------------- version 2

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn install(name: &str, version: &str, base: &str, commit: &str, at: u64) -> Install {
    Install {
        name: name.parse().unwrap(),
        version: version.parse().unwrap(),
        recipe: Recipe {
            base: base.parse().unwrap(),
            commit: commit.parse().unwrap(),
            installed_at: at,
        },
    }
}

fn file_text(scratch: &Scratch) -> String {
    fs::read_to_string(path(scratch)).unwrap()
}

#[test]
fn an_install_is_written_as_version_2_with_its_recipe_and_read_back() {
    let scratch = Scratch::new("store-installs-v2");
    let state = state(&scratch);
    let one = install("zqxpaint-bin", "1.2-1", "zqxpaint", COMMIT, 1_790_000_000);
    StoreInstalls::record(&state, &Change::Installed(vec![one.clone()])).unwrap();
    assert_eq!(
        file_text(&scratch),
        format!(
            r#"{{"version":2,"packages":[{{"name":"zqxpaint-bin","version":"1.2-1","base":"zqxpaint","commit":"{COMMIT}","installed_at":1790000000}}]}}"#
        ) + "\n"
    );
    let read = StoreInstalls::read(&state);
    assert!(read.holds(&name("zqxpaint-bin"), "1.2-1"));
    assert_eq!(
        read.recipe(&name("zqxpaint-bin"), "1.2-1"),
        Some(&one.recipe)
    );
    // Only for the version the store installed.
    assert_eq!(read.recipe(&name("zqxpaint-bin"), "1.3-1"), None);
    assert_eq!(read.recipe(&name("zqxother"), "1.2-1"), None);
    // A newer install of the name replaces its recipe whole.
    let newer = install(
        "zqxpaint-bin",
        "1.3-1",
        "zqxpaint",
        &"ab".repeat(20),
        1_790_000_500,
    );
    StoreInstalls::record(&state, &Change::Installed(vec![newer.clone()])).unwrap();
    let read = StoreInstalls::read(&state);
    assert!(!read.holds(&name("zqxpaint-bin"), "1.2-1"));
    assert_eq!(
        read.recipe(&name("zqxpaint-bin"), "1.3-1"),
        Some(&newer.recipe)
    );
    let mode = fs::metadata(path(&scratch)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn a_version_1_file_is_read_as_it_was_and_its_entries_survive_a_write() {
    let scratch = Scratch::new("store-installs-v1-kept");
    let state = state(&scratch);
    plant(
        &scratch,
        r#"{"version":1,"packages":[{"name":"zqxold","version":"1-1"}]}"#,
    );
    // Held as before; no recipe is known for it.
    let read = StoreInstalls::read(&state);
    assert!(read.holds(&name("zqxold"), "1-1"));
    assert_eq!(read.recipe(&name("zqxold"), "1-1"), None);
    // A write carries it over into version 2, still without a recipe, next
    // to the new install.
    let one = install("zqxnew", "2-1", "zqxnew", COMMIT, 5);
    StoreInstalls::record(&state, &Change::Installed(vec![one.clone()])).unwrap();
    assert!(file_text(&scratch).starts_with(r#"{"version":2,"#));
    let read = StoreInstalls::read(&state);
    assert!(read.holds(&name("zqxold"), "1-1"));
    assert_eq!(read.recipe(&name("zqxold"), "1-1"), None);
    assert_eq!(read.recipe(&name("zqxnew"), "2-1"), Some(&one.recipe));
}

#[test]
fn a_recipe_is_all_there_or_not_at_all_and_never_in_version_1() {
    let scratch = Scratch::new("store-installs-v2-rules");
    let state = state(&scratch);
    let entry = |extra: &str| {
        format!(r#"{{"version":2,"packages":[{{"name":"zqxpaint","version":"1-1"{extra}}}]}}"#)
    };
    let full = format!(r#","base":"zqxpaint","commit":"{COMMIT}","installed_at":7"#);
    plant(&scratch, &entry(&full));
    assert!(StoreInstalls::read(&state).holds(&name("zqxpaint"), "1-1"));
    // None of them is a version 1 entry kept as it was.
    plant(&scratch, &entry(""));
    assert!(StoreInstalls::read(&state).holds(&name("zqxpaint"), "1-1"));
    for bad in [
        // One or two of the three.
        r#","base":"zqxpaint","installed_at":7"#.to_string(),
        format!(r#","commit":"{COMMIT}","installed_at":7"#),
        format!(r#","base":"zqxpaint","commit":"{COMMIT}""#),
        format!(r#","commit":"{COMMIT}""#),
        r#","installed_at":7"#.to_string(),
        // Out of the types' rules.
        format!(r#","base":"Bad Base","commit":"{COMMIT}","installed_at":7"#),
        r#","base":"zqxpaint","commit":"0123","installed_at":7"#.to_string(),
        format!(
            r#","base":"zqxpaint","commit":"{}","installed_at":7"#,
            COMMIT.to_uppercase()
        ),
        format!(r#","base":"zqxpaint","commit":"{COMMIT}","installed_at":-1"#),
        format!(r#","base":"zqxpaint","commit":"{COMMIT}","installed_at":7,"from":"x""#),
    ] {
        plant(&scratch, &entry(&bad));
        assert!(StoreInstalls::read(&state).is_empty(), "{bad}");
    }
    // Version 1 never had them.
    plant(
        &scratch,
        &format!(r#"{{"version":1,"packages":[{{"name":"zqxpaint","version":"1-1"{full}}}]}}"#),
    );
    assert!(StoreInstalls::read(&state).is_empty());
    // Nor does a version that does not exist.
    plant(
        &scratch,
        r#"{"version":3,"packages":[{"name":"zqxpaint","version":"1-1"}]}"#,
    );
    assert!(StoreInstalls::read(&state).is_empty());
}

/// There is no way to hand the registry an install without its commit: the
/// type has none to leave out, and everything written has all three recipe
/// fields except what version 1 had.
#[test]
fn nothing_is_written_without_a_commit() {
    let scratch = Scratch::new("store-installs-no-commit");
    let state = state(&scratch);
    // The caller builds an `Install` only from a package that has its
    // commit (`update_queue::installs_noted`); an empty list is no change.
    StoreInstalls::record(&state, &Change::Installed(Vec::new())).unwrap();
    assert!(!path(&scratch).exists());
    StoreInstalls::record(
        &state,
        &Change::Installed(vec![install("zqxpaint", "1-1", "zqxpaint", COMMIT, 7)]),
    )
    .unwrap();
    let text = file_text(&scratch);
    assert_eq!(text.matches(r#""commit":"#).count(), 1);
    assert_eq!(text.matches(r#""base":"#).count(), 1);
    assert_eq!(text.matches(r#""installed_at":"#).count(), 1);
}
