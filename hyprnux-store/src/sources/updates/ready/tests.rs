//! `ready` on fixture local databases: which update counts as an app, which
//! as system, and the bounds of the read.

use std::fs;
use std::os::unix::fs::symlink;

use super::*;
use crate::backend::types::{Origin, PackageKind};
use crate::test_support::Scratch;

/// A sandbox root whose local database holds the given `(folder, files text)`
/// entries; `None` is a folder with no `files`.
fn root_with(scratch: &Scratch, entries: &[(&str, Option<&str>)]) -> SystemRoot {
    let base = scratch.path().join("system");
    let local = base.join("var/lib/pacman/local");
    fs::create_dir_all(&local).unwrap();
    for (folder, files) in entries {
        fs::create_dir_all(local.join(folder)).unwrap();
        fs::write(local.join(folder).join("desc"), b"").unwrap();
        if let Some(files) = files {
            fs::write(local.join(folder).join("files"), files).unwrap();
        }
    }
    SystemRoot::sandbox(base).unwrap()
}

fn files(paths: &[&str]) -> String {
    let mut text = String::from("%FILES%\n");
    for path in paths {
        text.push_str(path);
        text.push('\n');
    }
    text
}

fn update(name: &str, from: &str) -> AvailableUpdate {
    AvailableUpdate {
        name: name.parse().unwrap(),
        source: SourceId::Pacman,
        from: from.into(),
        to: "9-1".into(),
        kind: PackageKind::Unknown,
        origin: Origin::Repo("core".parse().unwrap()),
    }
}

const APP: &str = "usr/share/applications/zqxapp.desktop";

#[test]
fn an_app_is_an_app_and_a_library_is_system() {
    let scratch = Scratch::new("ready-split");
    let root = root_with(
        &scratch,
        &[
            ("zqxapp-1-1", Some(&files(&["usr/bin/zqxapp", APP]))),
            ("zqxlib-1-1", Some(&files(&["usr/lib/libzqx.so"]))),
        ],
    );
    let list = [update("zqxapp", "1-1"), update("zqxlib", "1-1")];
    let ready = ready_counts(&list, &LocalLaunchers::new(&root));
    assert_eq!(ready, Ready { apps: 1, system: 1 });
}

#[test]
fn a_desktop_file_elsewhere_does_not_count() {
    let scratch = Scratch::new("ready-elsewhere");
    let root = root_with(
        &scratch,
        &[
            (
                "a-1-1",
                Some(&files(&["usr/share/zqx/applications/a.desktop"])),
            ),
            (
                "b-1-1",
                Some(&files(&["usr/share/applications/sub/b.desktop"])),
            ),
            (
                "c-1-1",
                Some(&files(&["usr/share/applications/c.desktop.bak"])),
            ),
            ("d-1-1", Some(&files(&["usr/share/applications/.desktop"]))),
            ("e-1-1", Some(&files(&["usr/share/applications/"]))),
            ("f-1-1", Some(&files(&["etc/xdg/autostart/f.desktop"]))),
        ],
    );
    let list: Vec<_> = ["a", "b", "c", "d", "e", "f"]
        .iter()
        .map(|name| update(name, "1-1"))
        .collect();
    let ready = ready_counts(&list, &LocalLaunchers::new(&root));
    assert_eq!(ready, Ready { apps: 0, system: 6 });
}

#[test]
fn a_launcher_outside_the_files_section_does_not_count() {
    let scratch = Scratch::new("ready-sections");
    let text = format!("%FILES%\nusr/bin/zqxapp\n\n%BACKUP%\n{APP}\tabc\n");
    let root = root_with(&scratch, &[("zqxapp-1-1", Some(&text))]);
    let ready = ready_counts(&[update("zqxapp", "1-1")], &LocalLaunchers::new(&root));
    assert_eq!(ready, Ready { apps: 0, system: 1 });
}

#[test]
fn a_missing_entry_a_link_and_another_source_count_as_system() {
    let scratch = Scratch::new("ready-missing");
    let root = root_with(
        &scratch,
        &[
            ("nofiles-1-1", None),
            ("linked-1-1", None),
            ("other-1-1", Some(&files(&[APP]))),
        ],
    );
    let local = root.pacman_local_dir();
    let real = scratch.path().join("real-files");
    fs::write(&real, files(&[APP])).unwrap();
    symlink(&real, local.join("linked-1-1/files")).unwrap();
    // A link in place of the package folder.
    symlink(local.join("other-1-1"), local.join("folderlink-1-1")).unwrap();
    // A source the split does not sort as an app (a Flatpak or a community
    // update is one, and never asks pacman's database).
    let mut foreign = update("other", "1-1");
    foreign.source = SourceId::Snap;
    let list = [
        update("nofiles", "1-1"),
        update("linked", "1-1"),
        update("folderlink", "1-1"),
        update("absent", "1-1"),
        update("nofiles", "../x"),
        foreign,
    ];
    let ready = ready_counts(&list, &LocalLaunchers::new(&root));
    assert_eq!(ready, Ready { apps: 0, system: 6 });
}

#[test]
fn a_missing_local_database_counts_everything_as_system() {
    let scratch = Scratch::new("ready-no-db");
    let root = SystemRoot::sandbox(scratch.path().join("empty")).unwrap();
    let ready = ready_counts(&[update("zqxapp", "1-1")], &LocalLaunchers::new(&root));
    assert_eq!(ready, Ready { apps: 0, system: 1 });
}

#[test]
fn the_version_in_the_folder_name_is_the_installed_one() {
    let scratch = Scratch::new("ready-version");
    let root = root_with(&scratch, &[("zqxapp-1:2.0-1", Some(&files(&[APP])))]);
    let launchers = LocalLaunchers::new(&root);
    let name: PackageName = "zqxapp".parse().unwrap();
    assert!(launchers.provides_launcher(&name, "1:2.0-1"));
    assert!(!launchers.provides_launcher(&name, "2.0-1"));
}

#[test]
fn the_read_stops_at_the_first_launcher() {
    let text = format!(
        "%FILES%\n{APP}\n{}",
        "usr/share/doc/zqxapp/page\n".repeat(10_000)
    );
    let mut used = 0;
    assert!(has_launcher(&mut text.as_bytes(), &mut used));
    assert_eq!(used, "%FILES%\n".len() as u64 + APP.len() as u64 + 1);
}

#[test]
fn one_entry_per_update_is_read_and_the_rest_count_as_system() {
    let scratch = Scratch::new("ready-file-cap");
    let root = root_with(
        &scratch,
        &[
            ("a-1-1", Some(&files(&[APP]))),
            ("b-1-1", Some(&files(&[APP]))),
            ("c-1-1", Some(&files(&[APP]))),
        ],
    );
    let list = [update("a", "1-1"), update("b", "1-1"), update("c", "1-1")];
    let launchers = LocalLaunchers::bounded(&root, 2, MAX_FILES_BYTES, MAX_TOTAL_BYTES);
    assert_eq!(
        ready_counts(&list, &launchers),
        Ready { apps: 2, system: 1 }
    );
}

#[test]
fn an_entry_that_does_not_open_is_not_counted_against_the_bound() {
    let scratch = Scratch::new("ready-file-cap-open");
    let root = root_with(&scratch, &[("a-1-1", Some(&files(&[APP])))]);
    let list = [update("gone", "1-1"), update("a", "1-1")];
    let launchers = LocalLaunchers::bounded(&root, 1, MAX_FILES_BYTES, MAX_TOTAL_BYTES);
    assert_eq!(
        ready_counts(&list, &launchers),
        Ready { apps: 1, system: 1 }
    );
}

#[test]
fn the_bytes_of_all_the_entries_are_bounded_and_the_check_goes_on() {
    let scratch = Scratch::new("ready-total-cap");
    let text = files(&[APP]);
    let root = root_with(
        &scratch,
        &[
            ("a-1-1", Some(&text)),
            ("b-1-1", Some(&text)),
            ("c-1-1", Some(&text)),
        ],
    );
    let list = [update("a", "1-1"), update("b", "1-1"), update("c", "1-1")];
    // Room for the first two entries' launcher lines, not the third.
    let total = 2 * text.len() as u64;
    let launchers = LocalLaunchers::bounded(&root, 10, MAX_FILES_BYTES, total);
    assert_eq!(
        ready_counts(&list, &launchers),
        Ready { apps: 2, system: 1 }
    );
}

#[test]
fn one_entry_is_read_up_to_its_own_bound_only() {
    let scratch = Scratch::new("ready-per-file-cap");
    let padding = "usr/share/doc/zqx/page\n".repeat(100);
    let late = format!("{}{APP}\n", files(&[]) + &padding);
    let early = format!("{}{APP}\n", files(&[]));
    let root = root_with(
        &scratch,
        &[("late-1-1", Some(&late)), ("early-1-1", Some(&early))],
    );
    let list = [update("late", "1-1"), update("early", "1-1")];
    let launchers = LocalLaunchers::bounded(&root, 10, early.len() as u64, MAX_TOTAL_BYTES);
    assert_eq!(
        ready_counts(&list, &launchers),
        Ready { apps: 1, system: 1 }
    );
}

#[test]
fn a_line_cut_by_the_bound_is_never_a_launcher() {
    let text = format!("%FILES%\n{APP}");
    let mut used = 0;
    assert!(!has_launcher(&mut text.as_bytes(), &mut used));
}

#[test]
fn the_counts_are_held_at_the_bound() {
    assert_eq!(
        Ready::clamped(MAX_UPDATES + 5, 3),
        Ready {
            apps: MAX_UPDATES as u32,
            system: 3
        }
    );
    assert!(Ready::clamped(usize::MAX, usize::MAX).in_range());
    assert!(!Ready {
        apps: MAX_UPDATES as u32 + 1,
        system: 0
    }
    .in_range());
}

#[test]
fn no_launchers_counts_everything_as_system() {
    let list = [update("a", "1-1"), update("b", "1-1")];
    assert_eq!(
        ready_counts(&list, &NoLaunchers),
        Ready { apps: 0, system: 2 }
    );
    assert_eq!(ready_counts(&[], &NoLaunchers), Ready::default());
}

/// A community app is updated on its own line, never with the system: it
/// counts as an app with or without a launcher.
#[test]
fn an_aur_update_counts_in_apps() {
    let scratch = Scratch::new("ready-aur");
    let root = root_with(
        &scratch,
        &[
            ("zqxaur-1-1", Some(&files(&[APP]))),
            ("zqxaurlib-1-1", Some(&files(&["usr/lib/libzqx.so"]))),
        ],
    );
    let mut app = update("zqxaur", "1-1");
    app.source = SourceId::Aur;
    let mut lib = update("zqxaurlib", "1-1");
    lib.source = SourceId::Aur;
    let list = [app, lib];
    let split = split(&list, &LocalLaunchers::new(&root));
    assert_eq!(split.apps, [&list[0], &list[1]]);
    assert!(split.system.is_empty());
    assert_eq!(
        ready_counts(&list, &NoLaunchers),
        Ready { apps: 2, system: 0 }
    );
}

/// The example of `docs/updates-json.md`: 5 apps and 309 others.
#[test]
fn five_apps_and_309_others_are_ready_5_and_309() {
    let scratch = Scratch::new("ready-example");
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut list = Vec::new();
    for n in 0..314 {
        let (name, path) = if n < 5 {
            (
                format!("zqxapp{n}"),
                format!("usr/share/applications/zqxapp{n}.desktop"),
            )
        } else {
            (format!("zqxlib{n}"), format!("usr/lib/libzqx{n}.so"))
        };
        entries.push((format!("{name}-1-1"), files(&[&path])));
        list.push(update(&name, "1-1"));
    }
    let borrowed: Vec<(&str, Option<&str>)> = entries
        .iter()
        .map(|(folder, text)| (folder.as_str(), Some(text.as_str())))
        .collect();
    let root = root_with(&scratch, &borrowed);
    let launchers = LocalLaunchers::new(&root);
    let split = split(&list, &launchers);
    assert_eq!((split.apps.len(), split.system.len()), (5, 309));
    assert_eq!(
        split.ready(),
        Ready {
            apps: 5,
            system: 309
        }
    );
    let json = serde_json::to_string(&split.ready()).unwrap();
    assert_eq!(json, r#"{"apps":5,"system":309}"#);
}

/// What the catalog asks of the local database: every launcher a package
/// lists, in the list's order, whole or nothing.
#[test]
fn launcher_files_lists_every_launcher_of_the_package_in_order() {
    let scratch = Scratch::new("ready-launcher-files");
    let text = files(&[
        "usr/bin/app",
        "usr/share/applications/b.desktop",
        "usr/share/applications/sub/c.desktop",
        "usr/share/applications/a.desktop",
        "usr/share/applications/.desktop",
        "usr/share/applications/notes.txt",
        "usr/share/applications/",
    ]);
    let root = root_with(
        &scratch,
        &[("app-1-1", Some(&text)), ("empty-1-1", Some("%FILES%\n"))],
    );
    let launchers = LocalLaunchers::for_catalog(&root);
    let app = "app".parse().unwrap();
    assert_eq!(
        launchers.launcher_files(&app, "1-1"),
        ["b.desktop", "a.desktop"]
    );
    assert!(launchers
        .launcher_files(&"empty".parse().unwrap(), "1-1")
        .is_empty());
    // Another version, a package that is not there, a version that walks.
    assert!(launchers.launcher_files(&app, "2-1").is_empty());
    assert!(launchers
        .launcher_files(&"nothere".parse().unwrap(), "1-1")
        .is_empty());
    assert!(launchers.launcher_files(&app, "../x").is_empty());
}

#[test]
fn launcher_files_lists_nothing_for_a_doubt() {
    let scratch = Scratch::new("ready-launcher-files-doubt");
    let many: Vec<String> = (0..=LAUNCHERS_MAX)
        .map(|n| format!("usr/share/applications/l{n}.desktop"))
        .collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let few: Vec<String> = (0..LAUNCHERS_MAX)
        .map(|n| format!("usr/share/applications/l{n}.desktop"))
        .collect();
    let few: Vec<&str> = few.iter().map(String::as_str).collect();
    let root = root_with(
        &scratch,
        &[
            ("many-1-1", Some(&files(&many))),
            ("few-1-1", Some(&files(&few))),
            // No newline at the end: a line cut off is never trusted.
            ("cut-1-1", Some("%FILES%\nusr/share/applications/a.desktop")),
            ("nofiles-1-1", None),
        ],
    );
    let launchers = LocalLaunchers::for_catalog(&root);
    let list = |name: &str| launchers.launcher_files(&name.parse().unwrap(), "1-1");
    assert_eq!(list("few").len(), LAUNCHERS_MAX);
    assert!(list("many").is_empty());
    assert!(list("cut").is_empty());
    assert!(list("nofiles").is_empty());
}

#[test]
fn launcher_files_stops_at_the_bounds_and_refuses_links() {
    let scratch = Scratch::new("ready-launcher-files-bounds");
    let text = files(&["usr/share/applications/a.desktop"]);
    let root = root_with(
        &scratch,
        &[("one-1-1", Some(&text)), ("two-1-1", Some(&text))],
    );
    // One entry only: the second package is not read.
    let launchers = LocalLaunchers::bounded(&root, 1, MAX_FILES_BYTES, MAX_TOTAL_BYTES);
    assert_eq!(
        launchers.launcher_files(&"one".parse().unwrap(), "1-1"),
        ["a.desktop"]
    );
    assert!(launchers
        .launcher_files(&"two".parse().unwrap(), "1-1")
        .is_empty());
    // A file larger than the room is cut: nothing is listed.
    let small = LocalLaunchers::bounded(&root, 10, 8, MAX_TOTAL_BYTES);
    assert!(small
        .launcher_files(&"one".parse().unwrap(), "1-1")
        .is_empty());
    // A `files` that is a link is not followed.
    let local = scratch.path().join("system/var/lib/pacman/local");
    fs::remove_file(local.join("two-1-1/files")).unwrap();
    symlink(local.join("one-1-1/files"), local.join("two-1-1/files")).unwrap();
    let again = LocalLaunchers::for_catalog(&root);
    assert!(again
        .launcher_files(&"two".parse().unwrap(), "1-1")
        .is_empty());
}
