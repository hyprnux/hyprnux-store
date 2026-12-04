//! The Flatpak AppStream source's tests: each builds a Flatpak installation
//! in a scratch folder (`flatpak/appstream/<remote>/x86_64/<commit>/` with
//! the `active` link Flatpak makes, every folder `0755` and every file
//! `0644` whatever the umask), then hostile entries at run time. They read
//! the scratch folder only (`FlatpakAppStream::new` refuses another), run no
//! Flatpak and use no network.
//!
//! The AppStream data below is WRITTEN BY HAND in the shape of Flathub's
//! (`origin="flathub"`, one `<bundle type="flatpak">` per app, cached 64 and
//! 128 icons, a remote icon): the real extract is recorded on the bench
//! and replaces it then.

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};

use hyprnux_icons::ResolvedIcon;

use super::*;
use crate::catalog::appstream::{CachedIcons, Component, DropReason, Icon, OriginName, Truncation};
use crate::icons::CatalogIcons;
use crate::test_support::db::gzip;
use crate::test_support::Scratch;

/// A commit's checksum, 64 hexadecimal digits (written by hand).
const COMMIT: &str = "9d1e4c7a0b3f6258e1d4a7c0b3f6928c5e8b1d4a7c0f3b6925e8a1d4c7b0f3a6";
/// What a test icon holds: the PNG signature, which is all the resolver
/// checks of a PNG before handing it to the drawing (written by hand).
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nhand-written test image";

fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

fn lang(text: &str) -> Lang {
    text.parse().unwrap()
}

fn remote(name: &str) -> RemoteName {
    name.parse().unwrap()
}

fn unlimited() -> RetainedBudget {
    RetainedBudget::new(usize::MAX)
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// `below`, made one folder at a time under `base`, each one `0755`.
fn make_dirs(base: &Path, below: &[&str]) -> PathBuf {
    let mut path = base.to_path_buf();
    for part in below {
        path.push(part);
        if !path.exists() {
            fs::create_dir(&path).unwrap();
        }
        chmod(&path, 0o755);
    }
    path
}

fn write_file(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    chmod(path, 0o644);
}

/// A Flathub-shaped collection of two apps, then `more` components.
fn flathub(more: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<components version="0.16" origin="flathub">
  <component type="desktop-application">
    <id>org.mozilla.firefox</id>
    <name>Firefox</name>
    <summary>Fast, Private &amp; Safe Web Browser</summary>
    <bundle type="flatpak" runtime="org.freedesktop.Platform/x86_64/24.08" sdk="org.freedesktop.Sdk/x86_64/24.08">app/org.mozilla.firefox/x86_64/stable</bundle>
    <icon type="cached" width="64" height="64">org.mozilla.firefox.png</icon>
    <icon type="cached" width="128" height="128">org.mozilla.firefox.png</icon>
    <icon type="remote" width="128" height="128">https://dl.flathub.org/media/org/mozilla/firefox/9f2c1b/icons/128x128/org.mozilla.firefox.png</icon>
    <launchable type="desktop-id">org.mozilla.firefox.desktop</launchable>
  </component>
  <component type="desktop-application">
    <id>org.gnome.Calculator</id>
    <name>Calculator</name>
    <summary>Perform arithmetic, scientific or financial calculations</summary>
    <bundle type="flatpak">app/org.gnome.Calculator/x86_64/stable</bundle>
    <icon type="cached" width="64" height="64">org.gnome.Calculator.png</icon>
  </component>{more}
</components>
"#
    )
}

/// One component per path, each naming it as its one local icon.
fn local_icons(paths: &[&str]) -> String {
    paths
        .iter()
        .enumerate()
        .map(|(n, path)| {
            format!(
                "\n  <component type=\"desktop-application\"><id>org.example.Local{n}</id>\
                 <name>Local {n}</name>\
                 <icon type=\"local\" width=\"64\" height=\"64\">{path}</icon></component>"
            )
        })
        .collect()
}

/// A Flatpak user installation in a scratch folder.
struct Bench {
    scratch: Scratch,
}

impl Bench {
    fn new(label: &str) -> Self {
        Self {
            scratch: Scratch::new(label),
        }
    }

    /// The installation's folder, which may not exist yet.
    fn flatpak(&self) -> PathBuf {
        self.scratch.path().join("flatpak")
    }

    fn user_dir(&self) -> FlatpakUserDir {
        FlatpakUserDir::at(self.flatpak()).expect("the scratch root is absolute and plain")
    }

    /// `<flatpak>/appstream/<remote>/x86_64`, made.
    fn arch(&self, remote: &str) -> PathBuf {
        make_dirs(
            self.scratch.path(),
            &["flatpak", "appstream", remote, "x86_64"],
        )
    }

    /// The folder `active/icons` names, by name (it holds nothing until a
    /// test puts icons in the commit).
    fn icons_path(&self, remote: &str) -> PathBuf {
        self.arch(remote).join(ACTIVE).join(ICONS)
    }

    /// The commit folder `name` of `remote`, holding `xml` as its
    /// `appstream.xml.gz`, with no `active` link to it.
    fn commit(&self, remote: &str, name: &str, xml: &str) -> PathBuf {
        let folder = make_dirs(&self.arch(remote), &[name]);
        write_file(&folder.join(FILE), &gzip(xml.as_bytes()));
        folder
    }

    /// A remote Flatpak has fetched: the commit and `active` pointing at it.
    fn deploy(&self, remote: &str, xml: &str) -> PathBuf {
        let folder = self.commit(remote, COMMIT, xml);
        symlink(COMMIT, self.arch(remote).join(ACTIVE)).unwrap();
        folder
    }

    /// An icon of the deployed commit.
    fn icon(&self, remote: &str, size: &str, name: &str, bytes: &[u8]) {
        let folder = make_dirs(&self.arch(remote), &[COMMIT, ICONS, size]);
        write_file(&folder.join(name), bytes);
    }

    fn source(&self, remotes: &[&str]) -> Arc<FlatpakAppStream> {
        Arc::new(FlatpakAppStream::new(
            self.user_dir(),
            remotes.iter().map(|name| remote(name)).collect(),
            uid(),
        ))
    }
}

/// The icons of `source`'s trees, for the resolver.
fn resolver(source: &Arc<FlatpakAppStream>) -> CatalogIcons {
    CatalogIcons::none().following_flatpak(Arc::clone(source))
}

fn component<'a>(collection: &'a Collection, id: &str) -> &'a Component {
    collection
        .components
        .iter()
        .find(|component| component.id.as_str() == id)
        .unwrap_or_else(|| panic!("no component {id}"))
}

/// What the resolver is handed for the component `id`.
fn cached(collection: &Collection, id: &str) -> CachedIcons {
    CachedIcons::of(
        collection.tree,
        collection.origin.as_ref(),
        &component(collection, id).icons,
    )
    .expect("a component with cached icons and an origin")
}

/// The tree number of the one collection of a read.
fn number(collection: &Collection) -> u64 {
    match collection.tree {
        IconTree::Flatpak(read) => read,
        other => panic!("not a Flatpak tree: {other:?}"),
    }
}

/// Reads the one remote `flathub` and returns why it was not read.
fn refused(source: &FlatpakAppStream) -> FlatpakSourceError {
    let mut catalog = source.read(&mut unlimited(), &lang("en"));
    assert!(catalog.per_remote.is_empty(), "{:?}", catalog.per_remote);
    assert_eq!(catalog.unread.len(), 1, "{:?}", catalog.unread);
    catalog.unread.remove(0).1
}

/// Why `flathub` is refused after `change` is made to its deployed
/// commit folder (the second argument).
fn refusal_after(label: &str, change: impl FnOnce(&Bench, &Path)) -> FlatpakSourceError {
    let bench = Bench::new(label);
    let commit = bench.deploy("flathub", &flathub(""));
    change(&bench, &commit);
    refused(&bench.source(&["flathub"]))
}

// ---- what is read -------------------------------------------------------

#[test]
fn an_active_link_to_one_commit_is_read() {
    let bench = Bench::new("flatpak-source-read");
    bench.deploy("flathub", &flathub(""));
    let source = bench.source(&["flathub"]);
    let catalog = source.read(&mut unlimited(), &lang("en"));
    assert!(catalog.unread.is_empty(), "{:?}", catalog.unread);
    let [(name, collection)] = &catalog.per_remote[..] else {
        panic!("{catalog:?}");
    };
    assert_eq!(name.as_str(), "flathub");
    let ids: Vec<&str> = collection
        .components
        .iter()
        .map(|component| component.id.as_str())
        .collect();
    assert_eq!(ids, ["org.mozilla.firefox", "org.gnome.Calculator"]);
    assert_eq!(
        collection.origin.as_ref().map(OriginName::as_str),
        Some("flathub")
    );
    assert_eq!(collection.truncated, None);
    // One tree per remote and read, the caller's, never the file's.
    assert!(matches!(collection.tree, IconTree::Flatpak(_)));
    assert_eq!(
        component(collection, "org.mozilla.firefox").bundles[0].as_str(),
        "app/org.mozilla.firefox/x86_64/stable"
    );
}

/// `<provides><id>` are read from Flathub's data only: a
/// remote added by hand could name any app it likes.
#[test]
fn only_flathub_s_provided_ids_are_read() {
    let bench = Bench::new("flatpak-source-provides");
    let xml = flathub(
        r#"
  <component type="desktop-application">
    <id>org.example.Reader</id>
    <name>Reader</name>
    <summary>Reads</summary>
    <bundle type="flatpak">app/org.example.Reader/x86_64/stable</bundle>
    <provides><id>reader.desktop</id></provides>
  </component>"#,
    );
    bench.deploy("flathub", &xml);
    bench.deploy("other", &xml);
    let catalog = bench
        .source(&["flathub", "other"])
        .read(&mut unlimited(), &lang("en"));
    let provided = |remote: &str| {
        let (_, collection) = catalog
            .per_remote
            .iter()
            .find(|(name, _)| name.as_str() == remote)
            .unwrap();
        component(collection, "org.example.Reader").provides.clone()
    };
    assert_eq!(provided("flathub"), ["reader.desktop".parse().unwrap()]);
    assert!(provided("other").is_empty());
}

#[test]
fn each_read_numbers_its_remotes_trees_and_forgets_the_older_ones() {
    let bench = Bench::new("flatpak-source-numbers");
    bench.deploy("flathub", &flathub(""));
    bench.deploy("second", &flathub(""));
    bench.icon("flathub", "64x64", "org.mozilla.firefox.png", PNG);
    bench.icon("second", "64x64", "org.mozilla.firefox.png", PNG);
    let source = bench.source(&["flathub", "second"]);

    let first = source.read(&mut unlimited(), &lang("en"));
    let [(_, one), (_, two)] = &first.per_remote[..] else {
        panic!("{first:?}");
    };
    let (n1, n2) = (number(one), number(two));
    assert_ne!(n1, n2);
    let (fd, owner) = source.icons(n1).expect("the first remote's icon folder");
    assert_eq!(owner, uid());
    drop(fd);
    assert!(source.icons(n2).is_some());
    assert!(source.icons(n2 + 1000).is_none());

    // A new read: the old numbers are not looked up, the new ones are.
    let second = source.read(&mut unlimited(), &lang("en"));
    assert!(source.icons(n1).is_none());
    assert!(source.icons(n2).is_none());
    for (_, collection) in &second.per_remote {
        let read = number(collection);
        assert!(read != n1 && read != n2);
        assert!(source.icons(read).is_some());
    }
}

#[test]
fn the_watch_follows_each_remote_s_architecture_folder() {
    let bench = Bench::new("flatpak-source-watch");
    let source = bench.source(&["flathub", "second"]);
    let flatpak = bench.flatpak();
    assert_eq!(
        source.watch_dirs(),
        [
            flatpak.join("appstream/flathub/x86_64"),
            flatpak.join("appstream/second/x86_64")
        ]
    );
}

#[test]
fn the_remotes_can_change_under_one_shared_source() {
    let bench = Bench::new("flatpak-source-set");
    bench.deploy("flathub", &flathub(""));
    bench.deploy("second", &flathub(""));
    bench.deploy("third", &flathub(""));
    let source = bench.source(&["flathub"]);
    let names = |source: &FlatpakAppStream| -> Vec<String> {
        source
            .read(&mut unlimited(), &lang("en"))
            .per_remote
            .iter()
            .map(|(name, _)| name.as_str().to_string())
            .collect()
    };
    assert_eq!(names(source.as_ref()), ["flathub"]);
    // Flathub is read first, whatever the order given.
    source.set_remotes(vec![remote("second"), remote("flathub")]);
    assert_eq!(names(source.as_ref()), ["flathub", "second"]);
    assert_eq!(source.watch_dirs().len(), 2);
    // The others keep the order they were given in, after Flathub.
    source.set_remotes(vec![remote("third"), remote("second"), remote("flathub")]);
    assert_eq!(names(source.as_ref()), ["flathub", "third", "second"]);
    assert_eq!(source.watch_dirs().len(), 3);
    source.set_remotes(Vec::new());
    assert!(names(source.as_ref()).is_empty());
    assert!(source.watch_dirs().is_empty());
}

#[test]
fn only_the_text_of_the_language_asked_is_kept() {
    let bench = Bench::new("flatpak-source-lang");
    bench.deploy(
        "flathub",
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
         <components version=\"0.16\" origin=\"flathub\">\
         <component type=\"desktop-application\"><id>org.example.Fire</id>\
         <name>Fire</name><name xml:lang=\"fr\">Feu</name>\
         <name xml:lang=\"de\">Feuer</name></component></components>",
    );
    let catalog = bench
        .source(&["flathub"])
        .read(&mut unlimited(), &lang("fr"));
    let fire = &catalog.per_remote[0].1.components[0];
    assert_eq!(fire.name.get(&lang("fr")).map(String::as_str), Some("Feu"));
    // The German name is gone: that lookup falls back to the untranslated.
    assert_eq!(fire.name.get(&lang("de")).map(String::as_str), Some("Fire"));
}

// ---- what is not there --------------------------------------------------

#[test]
fn a_remote_with_no_data_is_missing_and_the_others_are_still_read() {
    let bench = Bench::new("flatpak-source-missing");
    // Flatpak was never used: no installation folder at all.
    assert!(matches!(
        refused(&bench.source(&["flathub"])),
        FlatpakSourceError::Missing
    ));

    bench.deploy("flathub", &flathub(""));
    // A remote Flatpak has not fetched yet: folders, no `active`.
    bench.arch("fresh");
    // A link to a commit folder holding no file.
    make_dirs(&bench.arch("empty"), &[COMMIT]);
    symlink(COMMIT, bench.arch("empty").join(ACTIVE)).unwrap();

    let catalog = bench
        .source(&["fresh", "flathub", "empty", "absent"])
        .read(&mut unlimited(), &lang("en"));
    assert_eq!(catalog.per_remote.len(), 1);
    assert_eq!(catalog.per_remote[0].0.as_str(), "flathub");
    let unread: Vec<&str> = catalog
        .unread
        .iter()
        .map(|(name, why)| {
            assert!(
                matches!(why, FlatpakSourceError::Missing),
                "{name}: {why:?}"
            );
            name.as_str()
        })
        .collect();
    assert_eq!(unread, ["fresh", "empty", "absent"]);
}

#[test]
fn a_file_that_is_no_collection_costs_only_its_remote() {
    let bench = Bench::new("flatpak-source-doctype");
    bench.deploy("broken", "<?xml version=\"1.0\"?><!DOCTYPE x><components/>");
    bench.deploy("flathub", &flathub(""));
    let catalog = bench
        .source(&["broken", "flathub"])
        .read(&mut unlimited(), &lang("en"));
    assert_eq!(catalog.per_remote.len(), 1);
    let [(name, why)] = &catalog.unread[..] else {
        panic!("{:?}", catalog.unread);
    };
    assert_eq!(name.as_str(), "broken");
    assert!(
        matches!(why, FlatpakSourceError::Read(ReadError::Collection(_))),
        "{why:?}"
    );
}

// ---- links are never followed -------------------------------------------

#[test]
fn an_active_link_that_is_not_one_commit_is_refused() {
    let short = &COMMIT[..63];
    let upper_g = format!("{short}g");
    let dotted = format!("{COMMIT}/..");
    let slashed = format!("{COMMIT}/");
    let beside = format!("../x86_64/{COMMIT}");
    let targets = [
        // The escaping cases: the absolute path and the dots.
        "../../etc",
        "/etc",
        "..",
        ".",
        // A good commit folder, reached as a path: still not a name.
        beside.as_str(),
        dotted.as_str(),
        slashed.as_str(),
        // Not 64 hexadecimal digits.
        short,
        upper_g.as_str(),
        "active",
        "latest",
    ];
    for target in targets {
        let bench = Bench::new("flatpak-source-active");
        // A good commit folder is there: a link that were followed as a
        // path would give it.
        bench.commit("flathub", COMMIT, &flathub(""));
        symlink(target, bench.arch("flathub").join(ACTIVE)).unwrap();
        let why = refused(&bench.source(&["flathub"]));
        assert!(
            matches!(why, FlatpakSourceError::BadActive),
            "{target}: {why:?}"
        );
    }
}

#[test]
fn an_active_that_is_a_folder_and_not_a_link_is_refused() {
    let bench = Bench::new("flatpak-source-active-folder");
    let active = make_dirs(&bench.arch("flathub"), &[ACTIVE]);
    write_file(&active.join(FILE), &gzip(flathub("").as_bytes()));
    assert!(matches!(
        refused(&bench.source(&["flathub"])),
        FlatpakSourceError::BadActive
    ));
}

#[test]
fn a_commit_folder_that_is_a_link_is_refused() {
    let bench = Bench::new("flatpak-source-commit-link");
    bench.commit("flathub", "elsewhere", &flathub(""));
    let arch = bench.arch("flathub");
    symlink("elsewhere", arch.join(COMMIT)).unwrap();
    symlink(COMMIT, arch.join(ACTIVE)).unwrap();
    assert!(matches!(
        refused(&bench.source(&["flathub"])),
        FlatpakSourceError::Link
    ));
}

#[test]
fn an_appstream_file_that_is_a_link_is_refused() {
    let why = refusal_after("flatpak-source-file-link", |_, commit| {
        let file = commit.join(FILE);
        fs::rename(&file, commit.join("real.xml.gz")).unwrap();
        symlink("real.xml.gz", &file).unwrap();
    });
    assert!(matches!(why, FlatpakSourceError::Link), "{why:?}");
}

#[test]
fn a_linked_level_of_the_installation_is_refused() {
    // The installation's folder itself.
    let bench = Bench::new("flatpak-source-user-link");
    bench.deploy("flathub", &flathub(""));
    fs::rename(bench.flatpak(), bench.scratch.path().join("moved")).unwrap();
    symlink("moved", bench.flatpak()).unwrap();
    assert!(matches!(
        refused(&bench.source(&["flathub"])),
        FlatpakSourceError::Link
    ));

    // The remote's folder.
    let bench = Bench::new("flatpak-source-remote-link");
    bench.deploy("real", &flathub(""));
    let appstream = bench.flatpak().join("appstream");
    symlink("real", appstream.join("flathub")).unwrap();
    assert!(matches!(
        refused(&bench.source(&["flathub"])),
        FlatpakSourceError::Link
    ));
}

// ---- the person's, closed to others -------------------------------------

#[test]
fn what_another_account_owns_is_refused() {
    let bench = Bench::new("flatpak-source-owner");
    bench.deploy("flathub", &flathub(""));
    // The same files, for an owner that is not whoever made them.
    let source = FlatpakAppStream::new(bench.user_dir(), vec![remote("flathub")], uid() + 1);
    assert!(matches!(refused(&source), FlatpakSourceError::NotOwned));
}

#[test]
fn what_the_group_or_others_could_change_is_refused() {
    type Target = fn(&Bench, &Path) -> PathBuf;
    let cases: [(&str, u32, Target); 4] = [
        ("file", 0o666, |_, commit| commit.join(FILE)),
        ("commit", 0o775, |_, commit| commit.to_path_buf()),
        ("architecture", 0o757, |_, commit| {
            commit.parent().unwrap().to_path_buf()
        }),
        ("installation", 0o777, |bench, _| bench.flatpak()),
    ];
    for (what, mode, target) in cases {
        let why = refusal_after("flatpak-source-writable", |bench, commit| {
            chmod(&target(bench, commit), mode);
        });
        assert!(
            matches!(why, FlatpakSourceError::NotOwned),
            "{what}: {why:?}"
        );
    }
}

// ---- the icons ------------------------------------------------------------

#[test]
fn a_local_icon_outside_the_remote_s_icon_folder_is_refused() {
    let bench = Bench::new("flatpak-source-local");
    let icons = bench.icons_path("flathub");
    let inside = format!("{}/64x64/org.example.Local.png", icons.display());
    let other_remote = format!(
        "{}/appstream/other/x86_64/active/icons/64x64/x.png",
        bench.flatpak().display()
    );
    let escaping = format!("{}/../../../../secret.png", icons.display());
    bench.deploy(
        "flathub",
        &flathub(&local_icons(&[
            // A local icon outside the trusted folders.
            "/home/x/secret.png",
            &inside,
            &other_remote,
            &escaping,
        ])),
    );
    let catalog = bench
        .source(&["flathub"])
        .read(&mut unlimited(), &lang("en"));
    let collection = &catalog.per_remote[0].1;
    for (n, kept) in [(0, false), (1, true), (2, false), (3, false)] {
        let local = component(collection, &format!("org.example.Local{n}"));
        assert_eq!(local.icons.len(), usize::from(kept), "Local{n}");
    }
    assert_eq!(collection.dropped(DropReason::IconPath), 3);
    // The one kept is the folder under `active/icons` and a plain relative path.
    let [Icon::Local(local)] = &component(collection, "org.example.Local1").icons[..] else {
        panic!("not a local icon");
    };
    assert_eq!(local.dir.path(), icons.as_path());
    assert_eq!(local.path.as_str(), "64x64/org.example.Local.png");
}

#[test]
fn a_cached_icon_is_found_under_the_remote_s_active_icons() {
    let bench = Bench::new("flatpak-source-icon");
    bench.deploy("flathub", &flathub(""));
    bench.icon("flathub", "64x64", "org.mozilla.firefox.png", PNG);
    let source = bench.source(&["flathub"]);
    let catalog = source.read(&mut unlimited(), &lang("en"));
    let collection = &catalog.per_remote[0].1;
    let icons = resolver(&source);
    let firefox = cached(collection, "org.mozilla.firefox");
    // At 64 and, with no 128 folder, at 128 too: the next size is tried.
    for side in [64, 128] {
        match icons.resolve(&firefox, side, 0) {
            Some(ResolvedIcon::Png(bytes)) => assert_eq!(&bytes[..], PNG, "{side}"),
            other => panic!("{side}: {other:?}"),
        }
    }
    // An app with no file: no icon, and nothing refused.
    assert!(icons
        .resolve(&cached(collection, "org.gnome.Calculator"), 64, 0)
        .is_none());
    assert!(icons.refusals().is_empty());
}

#[test]
fn a_remote_s_icon_is_never_looked_for_in_another_remote_s_folder() {
    let bench = Bench::new("flatpak-source-icon-remotes");
    bench.deploy("flathub", &flathub(""));
    bench.deploy("second", &flathub(""));
    bench.icon("flathub", "64x64", "org.mozilla.firefox.png", PNG);
    // The second remote has the size folder and no file.
    bench.icon("second", "64x64", "other.png", PNG);
    let source = bench.source(&["flathub", "second"]);
    let catalog = source.read(&mut unlimited(), &lang("en"));
    let [(_, flathub_tree), (_, second_tree)] = &catalog.per_remote[..] else {
        panic!("{catalog:?}");
    };
    let icons = resolver(&source);
    assert!(icons
        .resolve(&cached(flathub_tree, "org.mozilla.firefox"), 64, 0)
        .is_some());
    assert!(icons
        .resolve(&cached(second_tree, "org.mozilla.firefox"), 64, 0)
        .is_none());
    // And a read older than the last is not looked up at all.
    let stale = cached(flathub_tree, "org.mozilla.firefox");
    source.read(&mut unlimited(), &lang("en"));
    assert!(icons.resolve(&stale, 64, 0).is_none());
    assert!(icons.refusals().is_empty());
}

#[test]
fn a_linked_icon_folder_or_file_is_refused() {
    // The `icons` folder is a link: the remote is read, with no icon.
    let bench = Bench::new("flatpak-source-icons-link");
    let commit = bench.deploy("flathub", &flathub(""));
    let real = make_dirs(bench.scratch.path(), &["real-icons", "64x64"]);
    write_file(&real.join("org.mozilla.firefox.png"), PNG);
    symlink(bench.scratch.path().join("real-icons"), commit.join(ICONS)).unwrap();
    let source = bench.source(&["flathub"]);
    let catalog = source.read(&mut unlimited(), &lang("en"));
    assert_eq!(catalog.per_remote.len(), 1);
    let collection = &catalog.per_remote[0].1;
    assert!(source.icons(number(collection)).is_none());
    assert!(resolver(&source)
        .resolve(&cached(collection, "org.mozilla.firefox"), 64, 0)
        .is_none());

    // The icon file is a link: refused and counted, the lookup ends.
    let bench = Bench::new("flatpak-source-icon-link");
    bench.deploy("flathub", &flathub(""));
    let outside = bench.scratch.path().join("outside.png");
    write_file(&outside, PNG);
    let folder = make_dirs(&bench.arch("flathub"), &[COMMIT, ICONS, "64x64"]);
    symlink(&outside, folder.join("org.mozilla.firefox.png")).unwrap();
    let source = bench.source(&["flathub"]);
    let catalog = source.read(&mut unlimited(), &lang("en"));
    let icons = resolver(&source);
    assert!(icons
        .resolve(
            &cached(&catalog.per_remote[0].1, "org.mozilla.firefox"),
            64,
            0
        )
        .is_none());
    let refusals: Vec<_> = icons
        .refusals()
        .into_iter()
        .map(|(why, count)| (why.word(), count))
        .collect();
    assert_eq!(refusals, [("link", 1)]);
}

// ---- The bytes kept --------------------------------------------

#[test]
fn the_budget_is_shared_by_the_remotes_and_cuts_the_one_that_does_not_fit() {
    let bench = Bench::new("flatpak-source-budget");
    bench.deploy("flathub", &flathub(""));
    bench.deploy("second", &flathub(""));
    // What one remote keeps.
    let mut measured = unlimited();
    bench.source(&["flathub"]).read(&mut measured, &lang("en"));
    let one = measured.used();
    assert!(one > 0);

    // A budget of exactly that: the first remote fits, the second does not.
    let mut budget = RetainedBudget::new(one);
    let catalog = bench
        .source(&["flathub", "second"])
        .read(&mut budget, &lang("en"));
    let [(_, first), (_, second)] = &catalog.per_remote[..] else {
        panic!("{catalog:?}");
    };
    assert_eq!(first.components.len(), 2);
    assert_eq!(first.truncated, None);
    assert!(second.components.is_empty());
    assert_eq!(second.truncated, Some(Truncation::Budget));
    assert_eq!(budget.used(), one);
}

#[test]
fn a_small_file_that_keeps_much_is_cut_by_the_budget_not_by_its_size() {
    let bench = Bench::new("flatpak-source-retained");
    let apps: String = (0..3000)
        .map(|n| {
            format!(
                "\n  <component type=\"desktop-application\"><id>org.example.App{n}</id>\
                 <name>App {n}</name><summary>An app that does one thing well</summary>\
                 </component>"
            )
        })
        .collect();
    let commit = bench.deploy("flathub", &flathub(&apps));
    let stored = fs::metadata(commit.join(FILE)).unwrap().len() as usize;
    let source = bench.source(&["flathub"]);

    let mut whole = unlimited();
    let catalog = source.read(&mut whole, &lang("en"));
    assert_eq!(catalog.per_remote[0].1.components.len(), 3002);
    assert_eq!(catalog.per_remote[0].1.truncated, None);
    // The file is small; what it keeps is many times its size.
    assert!(stored < 64 * 1024, "{stored}");
    assert!(whole.used() > 2 * stored, "{} {stored}", whole.used());

    // A budget of a quarter of that cuts it, well inside the file's size cap.
    let limit = whole.used() / 4;
    let mut budget = RetainedBudget::new(limit);
    let catalog = source.read(&mut budget, &lang("en"));
    let collection = &catalog.per_remote[0].1;
    assert_eq!(collection.truncated, Some(Truncation::Budget));
    assert!(!collection.components.is_empty());
    assert!(collection.components.len() < 3002);
    assert!(budget.used() <= limit);
}

#[test]
fn flathub_is_read_before_the_other_remotes_whatever_the_order_given() {
    let bench = Bench::new("flatpak-source-flathub-first");
    bench.deploy("flathub", &flathub(""));
    bench.deploy("aaa-by-hand", &flathub(""));
    // What Flathub keeps alone.
    let mut measured = unlimited();
    bench.source(&["flathub"]).read(&mut measured, &lang("en"));
    let one = measured.used();

    // The remote added by hand is listed before Flathub, and the budget
    // holds one remote only: Flathub is the one read, not the one cut.
    let mut budget = RetainedBudget::new(one);
    let catalog = bench
        .source(&["aaa-by-hand", "flathub"])
        .read(&mut budget, &lang("en"));
    let names: Vec<&str> = catalog
        .per_remote
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(names, ["flathub", "aaa-by-hand"]);
    let [(_, first), (_, second)] = &catalog.per_remote[..] else {
        panic!("{catalog:?}");
    };
    assert_eq!(first.components.len(), 2);
    assert_eq!(first.truncated, None);
    assert!(second.components.is_empty());
    assert_eq!(second.truncated, Some(Truncation::Budget));
    assert_eq!(budget.used(), one);
}

#[test]
fn the_other_remotes_keep_the_order_they_were_given() {
    let names = |remotes: &[&str]| -> Vec<String> {
        flathub_first(remotes.iter().map(|name| remote(name)).collect())
            .iter()
            .map(|name| name.as_str().to_string())
            .collect()
    };
    assert_eq!(
        names(&["zzz", "mmm", "flathub", "aaa"]),
        ["flathub", "zzz", "mmm", "aaa"]
    );
    assert_eq!(names(&["flathub", "b", "a"]), ["flathub", "b", "a"]);
    // No Flathub: the order is the one given.
    assert_eq!(names(&["b", "a", "c"]), ["b", "a", "c"]);
    assert!(names(&[]).is_empty());

    let bench = Bench::new("flatpak-source-others-in-order");
    for name in ["zzz", "flathub", "aaa"] {
        bench.deploy(name, &flathub(""));
    }
    let catalog = bench
        .source(&["zzz", "flathub", "aaa"])
        .read(&mut unlimited(), &lang("en"));
    let read: Vec<&str> = catalog
        .per_remote
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(read, ["flathub", "zzz", "aaa"]);
}

/// A collection of the app `org.example.Many`, its name in each of `tags`
/// and untranslated, 40 bytes each.
fn many_names(tags: &[String]) -> String {
    let pad = "a".repeat(40);
    let names: String = tags
        .iter()
        .map(|tag| format!("<name xml:lang=\"{tag}\">{pad}</name>"))
        .collect();
    format!(
        "<components version=\"0.16\" origin=\"flathub\">\
         <component type=\"desktop-application\"><id>org.example.Many</id>\
         <name>{pad}</name>{names}\
         <bundle type=\"flatpak\">app/org.example.Many/x86_64/stable</bundle>\
         </component></components>"
    )
}

#[test]
fn the_budget_counts_the_languages_that_are_kept_and_not_the_ones_dropped() {
    // Fifty languages in the data the person never sees, and the person's.
    let others: Vec<String> = (0..50u8)
        .map(|n| format!("{}{}", char::from(b'a' + n / 26), char::from(b'a' + n % 26)))
        .collect();
    let mut with_others = others.clone();
    with_others.push("fr".to_string());
    let heavy = Bench::new("flatpak-source-lang-heavy");
    heavy.deploy("flathub", &many_names(&with_others));
    let light = Bench::new("flatpak-source-lang-light");
    light.deploy("flathub", &many_names(&["fr".to_string()]));

    let counted = |bench: &Bench, tag: &str| {
        let mut budget = unlimited();
        let catalog = bench.source(&["flathub"]).read(&mut budget, &lang(tag));
        assert_eq!(catalog.per_remote[0].1.components.len(), 1);
        budget.used()
    };
    // In French the fifty others cost nothing: what is counted is what the
    // store keeps.
    assert_eq!(counted(&heavy, "fr"), counted(&light, "fr"));
    // Whereas a read that names no language pays for all fifty.
    let mut everything = unlimited();
    let parsed = crate::catalog::appstream::parse_budgeted(
        many_names(&with_others).as_bytes(),
        &Origin::default(),
        &mut everything,
    )
    .unwrap();
    assert_eq!(parsed.components.len(), 1);
    assert!(everything.used() >= counted(&light, "fr") + 50 * 40);

    // So a budget of what the light data keeps is enough for the heavy
    // data's read in French, and no component is cut.
    let limit = counted(&light, "fr");
    let mut budget = RetainedBudget::new(limit);
    let catalog = heavy.source(&["flathub"]).read(&mut budget, &lang("fr"));
    let collection = &catalog.per_remote[0].1;
    assert_eq!(collection.components.len(), 1);
    assert_eq!(collection.truncated, None);
    assert_eq!(budget.used(), limit);
    // The component holds the name in French, and none of the fifty.
    let name = &collection.components[0].name;
    assert_eq!(name.get(&lang("fr")).unwrap().len(), 40);
    assert_eq!(budget.language(), Some(&lang("fr")));
}

#[test]
#[should_panic(expected = "a test asked for the real Flatpak folder")]
fn a_test_cannot_read_the_real_flatpak_folder() {
    let real = FlatpakUserDir::at(PathBuf::from("/home/x/.local/share/flatpak")).unwrap();
    let _ = FlatpakAppStream::new(real, vec![remote("flathub")], uid());
}
